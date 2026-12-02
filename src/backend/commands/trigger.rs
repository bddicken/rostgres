/*-------------------------------------------------------------------------
 *
 * trigger.rs
 *	  PostgreSQL TRIGGERs support code.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/commands/trigger.rs
 *
 * Ported from trigger.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_ulong, c_void};
use core::mem::{MaybeUninit, align_of, offset_of, size_of, size_of_val, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset, strcmp, strcpy, strlen};
use pg_sys::*;

pg_check_decl!(CreateTrigger(_, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(CreateTriggerFiringOn(_, _, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(TriggerSetParentTrigger(_, _, _, _));
pg_check_decl!(RemoveTriggerById(_));
pg_check_decl!(get_trigger_oid(_, _, _));
pg_check_decl!(renametrig(_));
pg_check_decl!(EnableDisableTrigger(_, _, _, _, _, _, _));
pg_check_decl!(RelationBuildTriggers(_));
pg_check_decl!(CopyTriggerDesc(_));
pg_check_decl!(FreeTriggerDesc(_));
pg_check_decl!(FindTriggerIncompatibleWithInheritance(_));
pg_check_decl!(ExecBSInsertTriggers(_, _));
pg_check_decl!(ExecASInsertTriggers(_, _, _));
pg_check_decl!(ExecBRInsertTriggers(_, _, _));
pg_check_decl!(ExecARInsertTriggers(_, _, _, _, _));
pg_check_decl!(ExecIRInsertTriggers(_, _, _));
pg_check_decl!(ExecBSDeleteTriggers(_, _));
pg_check_decl!(ExecASDeleteTriggers(_, _, _));
pg_check_decl!(ExecBRDeleteTriggers(_, _, _, _, _, _, _, _, _));
pg_check_decl!(ExecARDeleteTriggers(_, _, _, _, _, _));
pg_check_decl!(ExecIRDeleteTriggers(_, _, _));
pg_check_decl!(ExecBSUpdateTriggers(_, _));
pg_check_decl!(ExecASUpdateTriggers(_, _, _));
pg_check_decl!(ExecBRUpdateTriggers(_, _, _, _, _, _, _, _, _));
pg_check_decl!(ExecARUpdateTriggers(_, _, _, _, _, _, _, _, _, _));
pg_check_decl!(ExecIRUpdateTriggers(_, _, _, _));
pg_check_decl!(ExecBSTruncateTriggers(_, _));
pg_check_decl!(ExecASTruncateTriggers(_, _));
pg_check_decl!(MakeTransitionCaptureState(_, _, _));
pg_check_decl!(AfterTriggerBeginXact());
pg_check_decl!(AfterTriggerBeginQuery());
pg_check_decl!(AfterTriggerEndQuery(_));
pg_check_decl!(AfterTriggerFireDeferred());
pg_check_decl!(AfterTriggerEndXact(_));
pg_check_decl!(AfterTriggerBeginSubXact());
pg_check_decl!(AfterTriggerEndSubXact(_));
pg_check_decl!(AfterTriggerSetState(_));
pg_check_decl!(AfterTriggerPendingOnRel(_));
pg_check_decl!(assign_session_replication_role(_, _));
pg_check_decl!(pg_trigger_depth(_));

/* GUC variables */
#[unsafe(no_mangle)]
pub static mut SessionReplicationRole: c_int = SESSION_REPLICATION_ROLE_ORIGIN;

/* How many levels deep into trigger execution are we? */
static mut MyTriggerDepth: c_int = 0;

/* Local function prototypes */
/* (Rust needs none: the static functions below are private `unsafe fn`s.) */

/*
 * Create a trigger.  Returns the address of the created trigger.
 *
 * queryString is the source text of the CREATE TRIGGER command.
 * This must be supplied if a whenClause is specified, else it can be NULL.
 *
 * relOid, if nonzero, is the relation on which the trigger should be
 * created.  If zero, the name provided in the statement will be looked up.
 *
 * refRelOid, if nonzero, is the relation to which the constraint trigger
 * refers.  If zero, the constraint relation name provided in the statement
 * will be looked up as needed.
 *
 * constraintOid, if nonzero, says that this trigger is being created
 * internally to implement that constraint.  A suitable pg_depend entry will
 * be made to link the trigger to that constraint.  constraintOid is zero when
 * executing a user-entered CREATE TRIGGER command.  (For CREATE CONSTRAINT
 * TRIGGER, we build a pg_constraint entry internally.)
 *
 * indexOid, if nonzero, is the OID of an index associated with the constraint.
 * We do nothing with this except store it into pg_trigger.tgconstrindid;
 * but when creating a trigger for a deferrable unique constraint on a
 * partitioned table, its children are looked up.  Note we don't cope with
 * invalid indexes in that case.
 *
 * funcoid, if nonzero, is the OID of the function to invoke.  When this is
 * given, stmt->funcname is ignored.
 *
 * parentTriggerOid, if nonzero, is a trigger that begets this one; so that
 * if that trigger is dropped, this one should be too.  There are two cases
 * when a nonzero value is passed for this: 1) when this function recurses to
 * create the trigger on partitions, 2) when creating child foreign key
 * triggers; see CreateFKCheckTrigger() and createForeignKeyActionTriggers().
 *
 * If whenClause is passed, it is an already-transformed expression for
 * WHEN.  In this case, we ignore any that may come in stmt->whenClause.
 *
 * If isInternal is true then this is an internally-generated trigger.
 * This argument sets the tgisinternal field of the pg_trigger entry, and
 * if true causes us to modify the given trigger name to ensure uniqueness.
 *
 * When isInternal is not true we require ACL_TRIGGER permissions on the
 * relation, as well as ACL_EXECUTE on the trigger function.  For internal
 * triggers the caller must apply any required permission checks.
 *
 * When called on partitioned tables, this function recurses to create the
 * trigger on all the partitions, except if isInternal is true, in which
 * case caller is expected to execute recursion on its own.  in_partition
 * indicates such a recursive call; outside callers should pass "false"
 * (but see CloneRowTriggersToPartition).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateTrigger(
    stmt: *const CreateTrigStmt,
    queryString: *const c_char,
    relOid: Oid,
    refRelOid: Oid,
    constraintOid: Oid,
    indexOid: Oid,
    funcoid: Oid,
    parentTriggerOid: Oid,
    whenClause: *mut Node,
    isInternal: bool,
    in_partition: bool,
) -> ObjectAddress {
    CreateTriggerFiringOn(
        stmt,
        queryString,
        relOid,
        refRelOid,
        constraintOid,
        indexOid,
        funcoid,
        parentTriggerOid,
        whenClause,
        isInternal,
        in_partition,
        TRIGGER_FIRES_ON_ORIGIN as c_char,
    )
}

/*
 * Like the above; additionally the firing condition
 * (always/origin/replica/disabled) can be specified.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateTriggerFiringOn(
    stmt: *const CreateTrigStmt,
    queryString: *const c_char,
    relOid: Oid,
    refRelOid: Oid,
    mut constraintOid: Oid,
    indexOid: Oid,
    mut funcoid: Oid,
    parentTriggerOid: Oid,
    mut whenClause: *mut Node,
    isInternal: bool,
    in_partition: bool,
    trigger_fires_when: c_char,
) -> ObjectAddress {
    pg_func!(CreateTriggerFiringOn);
    let mut tgtype: int16 = 0; /* uninitialized in the C */
    let ncolumns: c_int;
    let columns: *mut int16;
    let tgattr: *mut int2vector;
    let whenRtable: *mut List;
    let qual: *mut c_char;
    let mut values: [Datum; Natts_pg_trigger as usize] = [0; Natts_pg_trigger as usize]; /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_trigger as usize] = [false; Natts_pg_trigger as usize]; /* uninitialized in the C */
    let rel: Relation;
    let mut aclresult: AclResult;
    let tgrel: Relation;
    let pgrel: Relation;
    let mut tuple: HeapTuple = null_mut();
    let funcrettype: Oid;
    let mut trigoid: Oid = InvalidOid;
    let mut internaltrigname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize]; /* uninitialized in the C */
    let trigname: *mut c_char;
    let mut constrrelid: Oid = InvalidOid;
    let mut myself: ObjectAddress = zeroed(); /* uninitialized in the C */
    let mut referenced: ObjectAddress = zeroed(); /* uninitialized in the C */
    let mut oldtablename: *mut c_char = null_mut();
    let mut newtablename: *mut c_char = null_mut();
    let partition_recurse: bool;
    let mut trigger_exists: bool = false;
    let mut existing_constraint_oid: Oid = InvalidOid;
    let mut existing_isInternal: bool = false;
    let mut existing_isClone: bool = false;

    if OidIsValid(relOid) {
        rel = table_open(relOid, ShareRowExclusiveLock as LOCKMODE);
    } else {
        rel = table_openrv((*stmt).relation, ShareRowExclusiveLock as LOCKMODE);
    }

    /*
     * Triggers must be on tables or views, and there are additional
     * relation-type-specific restrictions.
     */
    if (*(*rel).rd_rel).relkind == RELKIND_RELATION as c_char {
        /* Tables can't have INSTEAD OF triggers */
        if (*stmt).timing as c_int != TRIGGER_TYPE_BEFORE
            && (*stmt).timing as c_int != TRIGGER_TYPE_AFTER
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("\"%s\" is a table", RelationGetRelationName(rel)),
                errdetail!("Tables cannot have INSTEAD OF triggers.")
            );
        }
    } else if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        /* Partitioned tables can't have INSTEAD OF triggers */
        if (*stmt).timing as c_int != TRIGGER_TYPE_BEFORE
            && (*stmt).timing as c_int != TRIGGER_TYPE_AFTER
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("\"%s\" is a table", RelationGetRelationName(rel)),
                errdetail!("Tables cannot have INSTEAD OF triggers.")
            );
        }

        /*
         * FOR EACH ROW triggers have further restrictions
         */
        if (*stmt).row {
            /*
             * Disallow use of transition tables.
             *
             * Note that we have another restriction about transition tables
             * in partitions; search for 'has_superclass' below for an
             * explanation.  The check here is just to protect from the fact
             * that if we allowed it here, the creation would succeed for a
             * partitioned table with no partitions, but would be blocked by
             * the other restriction when the first partition was created,
             * which is very unfriendly behavior.
             */
            if (*stmt).transitionRels != NIL {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "\"%s\" is a partitioned table",
                        RelationGetRelationName(rel)
                    ),
                    errdetail!(
                        "ROW triggers with transition tables are not supported on partitioned tables."
                    )
                );
            }
        }
    } else if (*(*rel).rd_rel).relkind == RELKIND_VIEW as c_char {
        /*
         * Views can have INSTEAD OF triggers (which we check below are
         * row-level), or statement-level BEFORE/AFTER triggers.
         */
        if (*stmt).timing as c_int != TRIGGER_TYPE_INSTEAD && (*stmt).row {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("\"%s\" is a view", RelationGetRelationName(rel)),
                errdetail!("Views cannot have row-level BEFORE or AFTER triggers.")
            );
        }
        /* Disallow TRUNCATE triggers on VIEWs */
        if TRIGGER_FOR_TRUNCATE((*stmt).events as c_int) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("\"%s\" is a view", RelationGetRelationName(rel)),
                errdetail!("Views cannot have TRUNCATE triggers.")
            );
        }
    } else if (*(*rel).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
        if (*stmt).timing as c_int != TRIGGER_TYPE_BEFORE
            && (*stmt).timing as c_int != TRIGGER_TYPE_AFTER
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("\"%s\" is a foreign table", RelationGetRelationName(rel)),
                errdetail!("Foreign tables cannot have INSTEAD OF triggers.")
            );
        }

        /*
         * We disallow constraint triggers to protect the assumption that
         * triggers on FKs can't be deferred.  See notes with AfterTriggers
         * data structures, below.
         */
        if (*stmt).isconstraint {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("\"%s\" is a foreign table", RelationGetRelationName(rel)),
                errdetail!("Foreign tables cannot have constraint triggers.")
            );
        }
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "relation \"%s\" cannot have triggers",
                RelationGetRelationName(rel)
            ),
            errdetail_relkind_not_supported((*(*rel).rd_rel).relkind)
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

    if (*stmt).isconstraint {
        /*
         * We must take a lock on the target relation to protect against
         * concurrent drop.  It's not clear that AccessShareLock is strong
         * enough, but we certainly need at least that much... otherwise, we
         * might end up creating a pg_constraint entry referencing a
         * nonexistent table.
         */
        if OidIsValid(refRelOid) {
            LockRelationOid(refRelOid, AccessShareLock as LOCKMODE);
            constrrelid = refRelOid;
        } else if !(*stmt).constrrel.is_null() {
            constrrelid = RangeVarGetRelid((*stmt).constrrel, AccessShareLock as LOCKMODE, false);
        }
    }

    /* permission checks */
    if !isInternal {
        aclresult = pg_class_aclcheck(RelationGetRelid(rel), GetUserId(), ACL_TRIGGER as AclMode);
        if aclresult != ACLCHECK_OK {
            aclcheck_error(
                aclresult,
                get_relkind_objtype((*(*rel).rd_rel).relkind),
                RelationGetRelationName(rel),
            );
        }

        if OidIsValid(constrrelid) {
            aclresult = pg_class_aclcheck(constrrelid, GetUserId(), ACL_TRIGGER as AclMode);
            if aclresult != ACLCHECK_OK {
                aclcheck_error(
                    aclresult,
                    get_relkind_objtype(get_rel_relkind(constrrelid)),
                    get_rel_name(constrrelid),
                );
            }
        }
    }

    /*
     * When called on a partitioned table to create a FOR EACH ROW trigger
     * that's not internal, we create one trigger for each partition, too.
     *
     * For that, we'd better hold lock on all of them ahead of time.
     */
    partition_recurse = !isInternal
        && (*stmt).row
        && (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char;
    if partition_recurse {
        list_free(find_all_inheritors(
            RelationGetRelid(rel),
            ShareRowExclusiveLock as LOCKMODE,
            null_mut(),
        ));
    }

    /* Compute tgtype */
    TRIGGER_CLEAR_TYPE(&raw mut tgtype);
    if (*stmt).row {
        TRIGGER_SETT_ROW(&raw mut tgtype);
    }
    tgtype = (tgtype as c_int | (*stmt).timing as c_int) as int16;
    tgtype = (tgtype as c_int | (*stmt).events as c_int) as int16;

    /* Disallow ROW-level TRUNCATE triggers */
    if TRIGGER_FOR_ROW(tgtype as c_int) != 0 && TRIGGER_FOR_TRUNCATE(tgtype as c_int) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("TRUNCATE FOR EACH ROW triggers are not supported")
        );
    }

    /* INSTEAD triggers must be row-level, and can't have WHEN or columns */
    if TRIGGER_FOR_INSTEAD(tgtype as c_int) {
        if TRIGGER_FOR_ROW(tgtype as c_int) == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("INSTEAD OF triggers must be FOR EACH ROW")
            );
        }
        if !(*stmt).whenClause.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("INSTEAD OF triggers cannot have WHEN conditions")
            );
        }
        if (*stmt).columns != NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("INSTEAD OF triggers cannot have column lists")
            );
        }
    }

    /*
     * We don't yet support naming ROW transition variables, but the parser
     * recognizes the syntax so we can give a nicer message here.
     *
     * Per standard, REFERENCING TABLE names are only allowed on AFTER
     * triggers.  Per standard, REFERENCING ROW names are not allowed with FOR
     * EACH STATEMENT.  Per standard, each OLD/NEW, ROW/TABLE permutation is
     * only allowed once.  Per standard, OLD may not be specified when
     * creating a trigger only for INSERT, and NEW may not be specified when
     * creating a trigger only for DELETE.
     *
     * Notice that the standard allows an AFTER ... FOR EACH ROW trigger to
     * reference both ROW and TABLE transition data.
     */
    if (*stmt).transitionRels != NIL {
        let varList: *mut List = (*stmt).transitionRels;
        let mut lc: *mut ListCell;

        foreach!(lc, varList, {
            let tt: *mut TriggerTransition = lfirst_node(T_TriggerTransition, lc);

            if !((*tt).isTable) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("ROW variable naming in the REFERENCING clause is not supported"),
                    errhint!("Use OLD TABLE or NEW TABLE for naming transition tables.")
                );
            }

            /*
             * Because of the above test, we omit further ROW-related testing
             * below.  If we later allow naming OLD and NEW ROW variables,
             * adjustments will be needed below.
             */

            if (*(*rel).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!("\"%s\" is a foreign table", RelationGetRelationName(rel)),
                    errdetail!("Triggers on foreign tables cannot have transition tables.")
                );
            }

            if (*(*rel).rd_rel).relkind == RELKIND_VIEW as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!("\"%s\" is a view", RelationGetRelationName(rel)),
                    errdetail!("Triggers on views cannot have transition tables.")
                );
            }

            /*
             * We currently don't allow row-level triggers with transition
             * tables on partition or inheritance children.  Such triggers
             * would somehow need to see tuples converted to the format of the
             * table they're attached to, and it's not clear which subset of
             * tuples each child should see.  See also the prohibitions in
             * ATExecAttachPartition() and ATExecAddInherit().
             */
            if TRIGGER_FOR_ROW(tgtype as c_int) != 0 && has_superclass((*rel).rd_id) {
                /* Use appropriate error message. */
                if (*(*rel).rd_rel).relispartition {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "ROW triggers with transition tables are not supported on partitions"
                        )
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "ROW triggers with transition tables are not supported on inheritance children"
                        )
                    );
                }
            }

            if (*stmt).timing as c_int != TRIGGER_TYPE_AFTER {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("transition table name can only be specified for an AFTER trigger")
                );
            }

            if TRIGGER_FOR_TRUNCATE(tgtype as c_int) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("TRUNCATE triggers with transition tables are not supported")
                );
            }

            /*
             * We currently don't allow multi-event triggers ("INSERT OR
             * UPDATE") with transition tables, because it's not clear how to
             * handle INSERT ... ON CONFLICT statements which can fire both
             * INSERT and UPDATE triggers.  We show the inserted tuples to
             * INSERT triggers and the updated tuples to UPDATE triggers, but
             * it's not yet clear what INSERT OR UPDATE trigger should see.
             * This restriction could be lifted if we can decide on the right
             * semantics in a later release.
             */
            if ((if TRIGGER_FOR_INSERT(tgtype as c_int) != 0 {
                1
            } else {
                0
            }) + (if TRIGGER_FOR_UPDATE(tgtype as c_int) != 0 {
                1
            } else {
                0
            }) + (if TRIGGER_FOR_DELETE(tgtype as c_int) != 0 {
                1
            } else {
                0
            })) != 1
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "transition tables cannot be specified for triggers with more than one event"
                    )
                );
            }

            /*
             * We currently don't allow column-specific triggers with
             * transition tables.  Per spec, that seems to require
             * accumulating separate transition tables for each combination of
             * columns, which is a lot of work for a rather marginal feature.
             */
            if (*stmt).columns != NIL {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("transition tables cannot be specified for triggers with column lists")
                );
            }

            /*
             * We disallow constraint triggers with transition tables, to
             * protect the assumption that such triggers can't be deferred.
             * See notes with AfterTriggers data structures, below.
             *
             * Currently this is enforced by the grammar, so just Assert here.
             */
            Assert!(!(*stmt).isconstraint);

            if (*tt).isNew {
                if !(TRIGGER_FOR_INSERT(tgtype as c_int) != 0
                    || TRIGGER_FOR_UPDATE(tgtype as c_int) != 0)
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!("NEW TABLE can only be specified for an INSERT or UPDATE trigger")
                    );
                }

                if !newtablename.is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!("NEW TABLE cannot be specified multiple times")
                    );
                }

                newtablename = (*tt).name;
            } else {
                if !(TRIGGER_FOR_DELETE(tgtype as c_int) != 0
                    || TRIGGER_FOR_UPDATE(tgtype as c_int) != 0)
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!("OLD TABLE can only be specified for a DELETE or UPDATE trigger")
                    );
                }

                if !oldtablename.is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!("OLD TABLE cannot be specified multiple times")
                    );
                }

                oldtablename = (*tt).name;
            }
        });

        if !newtablename.is_null()
            && !oldtablename.is_null()
            && strcmp(newtablename, oldtablename) == 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("OLD TABLE name and NEW TABLE name cannot be the same")
            );
        }
    }

    /*
     * Parse the WHEN clause, if any and we weren't passed an already
     * transformed one.
     *
     * Note that as a side effect, we fill whenRtable when parsing.  If we got
     * an already parsed clause, this does not occur, which is what we want --
     * no point in adding redundant dependencies below.
     */
    if whenClause.is_null() && !(*stmt).whenClause.is_null() {
        let pstate: *mut ParseState;
        let mut nsitem: *mut ParseNamespaceItem;
        let varList: *mut List;
        let mut lc: *mut ListCell;

        /* Set up a pstate to parse with */
        pstate = make_parsestate(null_mut());
        (*pstate).p_sourcetext = queryString;

        /*
         * Set up nsitems for OLD and NEW references.
         *
         * 'OLD' must always have varno equal to 1 and 'NEW' equal to 2.
         */
        nsitem = addRangeTableEntryForRelation(
            pstate,
            rel,
            AccessShareLock as LOCKMODE,
            makeAlias(c"old".as_ptr(), NIL),
            false,
            false,
        );
        addNSItemToQuery(pstate, nsitem, false, true, true);
        nsitem = addRangeTableEntryForRelation(
            pstate,
            rel,
            AccessShareLock as LOCKMODE,
            makeAlias(c"new".as_ptr(), NIL),
            false,
            false,
        );
        addNSItemToQuery(pstate, nsitem, false, true, true);

        /* Transform expression.  Copy to be sure we don't modify original */
        whenClause = transformWhereClause(
            pstate,
            copyObject((*stmt).whenClause),
            EXPR_KIND_TRIGGER_WHEN,
            c"WHEN".as_ptr(),
        );
        /* we have to fix its collations too */
        assign_expr_collations(pstate, whenClause);

        /*
         * Check for disallowed references to OLD/NEW.
         *
         * NB: pull_var_clause is okay here only because we don't allow
         * subselects in WHEN clauses; it would fail to examine the contents
         * of subselects.
         */
        varList = pull_var_clause(whenClause, 0);
        foreach!(lc, varList, {
            let var: *mut Var = *lfirst(lc) as *mut Var;

            match (*var).varno {
                PRS2_OLD_VARNO => {
                    if TRIGGER_FOR_ROW(tgtype as c_int) == 0 {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                            errmsg!(
                                "statement trigger's WHEN condition cannot reference column values"
                            ),
                            parser_errposition(pstate, (*var).location)
                        );
                    }
                    if TRIGGER_FOR_INSERT(tgtype as c_int) != 0 {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                            errmsg!("INSERT trigger's WHEN condition cannot reference OLD values"),
                            parser_errposition(pstate, (*var).location)
                        );
                    }
                    /* system columns are okay here */
                }
                PRS2_NEW_VARNO => {
                    if TRIGGER_FOR_ROW(tgtype as c_int) == 0 {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                            errmsg!(
                                "statement trigger's WHEN condition cannot reference column values"
                            ),
                            parser_errposition(pstate, (*var).location)
                        );
                    }
                    if TRIGGER_FOR_DELETE(tgtype as c_int) != 0 {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                            errmsg!("DELETE trigger's WHEN condition cannot reference NEW values"),
                            parser_errposition(pstate, (*var).location)
                        );
                    }
                    if ((*var).varattno as c_int) < 0 && TRIGGER_FOR_BEFORE(tgtype as c_int) {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                            errmsg!(
                                "BEFORE trigger's WHEN condition cannot reference NEW system columns"
                            ),
                            parser_errposition(pstate, (*var).location)
                        );
                    }
                    if TRIGGER_FOR_BEFORE(tgtype as c_int)
                        && (*var).varattno as c_int == 0
                        && !(*RelationGetDescr(rel)).constr.is_null()
                        && ((*(*RelationGetDescr(rel)).constr).has_generated_stored
                            || (*(*RelationGetDescr(rel)).constr).has_generated_virtual)
                    {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                            errmsg!(
                                "BEFORE trigger's WHEN condition cannot reference NEW generated columns"
                            ),
                            errdetail!(
                                "A whole-row reference is used and the table contains generated columns."
                            ),
                            parser_errposition(pstate, (*var).location)
                        );
                    }
                    /* varattno > 0 here, so varattno - 1 cannot overflow */
                    if TRIGGER_FOR_BEFORE(tgtype as c_int)
                        && (*var).varattno as c_int > 0
                        && (*TupleDescAttr(RelationGetDescr(rel), (*var).varattno as c_int - 1))
                            .attgenerated
                            != 0
                    {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                            errmsg!(
                                "BEFORE trigger's WHEN condition cannot reference NEW generated columns"
                            ),
                            errdetail!(
                                "Column \"%s\" is a generated column.",
                                NameStr(
                                    &raw const (*TupleDescAttr(
                                        RelationGetDescr(rel),
                                        (*var).varattno as c_int - 1
                                    ))
                                    .attname
                                )
                            ),
                            parser_errposition(pstate, (*var).location)
                        );
                    }
                }
                _ => {
                    /* can't happen without add_missing_from, so just elog */
                    elog!(
                        ERROR,
                        "trigger WHEN condition cannot contain references to other relations"
                    );
                }
            }
        });

        /* we'll need the rtable for recordDependencyOnExpr */
        whenRtable = (*pstate).p_rtable;

        qual = nodeToString(whenClause.cast());

        free_parsestate(pstate);
    } else if whenClause.is_null() {
        whenClause = null_mut();
        whenRtable = NIL;
        qual = null_mut();
    } else {
        qual = nodeToString(whenClause.cast());
        whenRtable = NIL;
    }

    /*
     * Find and validate the trigger function.
     */
    if !OidIsValid(funcoid) {
        funcoid = LookupFuncName((*stmt).funcname, 0, null_mut(), false);
    }
    if !isInternal {
        aclresult = object_aclcheck(
            ProcedureRelationId as Oid,
            funcoid,
            GetUserId(),
            ACL_EXECUTE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(
                aclresult,
                OBJECT_FUNCTION,
                NameListToString((*stmt).funcname),
            );
        }
    }
    funcrettype = get_func_rettype(funcoid);
    if funcrettype != TRIGGEROID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "function %s must return type %s",
                NameListToString((*stmt).funcname),
                c"trigger".as_ptr()
            )
        );
    }

    /*
     * Scan pg_trigger to see if there is already a trigger of the same name.
     * Skip this for internally generated triggers, since we'll modify the
     * name to be unique below.
     *
     * NOTE that this is cool only because we have ShareRowExclusiveLock on
     * the relation, so the trigger set won't be changing underneath us.
     */
    tgrel = table_open(TriggerRelationId as Oid, RowExclusiveLock as LOCKMODE);
    if !isInternal {
        let mut skeys = MaybeUninit::<[ScanKeyData; 2]>::uninit();
        let tgscan: SysScanDesc;

        ScanKeyInit(
            skeys.as_mut_ptr().cast::<ScanKeyData>(),
            Anum_pg_trigger_tgrelid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(RelationGetRelid(rel)),
        );

        ScanKeyInit(
            skeys.as_mut_ptr().cast::<ScanKeyData>().add(1),
            Anum_pg_trigger_tgname as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_NAMEEQ as RegProcedure,
            CStringGetDatum((*stmt).trigname),
        );

        tgscan = systable_beginscan(
            tgrel,
            TriggerRelidNameIndexId as Oid,
            true,
            null_mut(),
            2,
            skeys.as_mut_ptr().cast::<ScanKeyData>(),
        );

        /* There should be at most one matching tuple */
        tuple = systable_getnext(tgscan);
        if HeapTupleIsValid(tuple) {
            let oldtrigger: Form_pg_trigger = GETSTRUCT(tuple) as Form_pg_trigger;

            trigoid = (*oldtrigger).oid;
            existing_constraint_oid = (*oldtrigger).tgconstraint;
            existing_isInternal = (*oldtrigger).tgisinternal;
            existing_isClone = OidIsValid((*oldtrigger).tgparentid);
            trigger_exists = true;
            /* copy the tuple to use in CatalogTupleUpdate() */
            tuple = heap_copytuple(tuple);
        }
        systable_endscan(tgscan);
    }

    if !trigger_exists {
        /* Generate the OID for the new trigger. */
        trigoid = GetNewOidWithIndex(
            tgrel,
            TriggerOidIndexId as Oid,
            Anum_pg_trigger_oid as AttrNumber,
        );
    } else {
        /*
         * If OR REPLACE was specified, we'll replace the old trigger;
         * otherwise complain about the duplicate name.
         */
        if !(*stmt).replace {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!(
                    "trigger \"%s\" for relation \"%s\" already exists",
                    (*stmt).trigname,
                    RelationGetRelationName(rel)
                )
            );
        }

        /*
         * An internal trigger or a child trigger (isClone) cannot be replaced
         * by a user-defined trigger.  However, skip this test when
         * in_partition, because then we're recursing from a partitioned table
         * and the check was made at the parent level.
         */
        if (existing_isInternal || existing_isClone) && !isInternal && !in_partition {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!(
                    "trigger \"%s\" for relation \"%s\" is an internal or a child trigger",
                    (*stmt).trigname,
                    RelationGetRelationName(rel)
                )
            );
        }

        /*
         * It is not allowed to replace with a constraint trigger; gram.y
         * should have enforced this already.
         */
        Assert!(!(*stmt).isconstraint);

        /*
         * It is not allowed to replace an existing constraint trigger,
         * either.  (The reason for these restrictions is partly that it seems
         * difficult to deal with pending trigger events in such cases, and
         * partly that the command might imply changing the constraint's
         * properties as well, which doesn't seem nice.)
         */
        if OidIsValid(existing_constraint_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!(
                    "trigger \"%s\" for relation \"%s\" is a constraint trigger",
                    (*stmt).trigname,
                    RelationGetRelationName(rel)
                )
            );
        }
    }

    /*
     * If it's a user-entered CREATE CONSTRAINT TRIGGER command, make a
     * corresponding pg_constraint entry.
     */
    if (*stmt).isconstraint && !OidIsValid(constraintOid) {
        /* Internal callers should have made their own constraints */
        Assert!(!isInternal);
        constraintOid = CreateConstraintEntry(
            (*stmt).trigname,
            RelationGetNamespace(rel),
            CONSTRAINT_TRIGGER as c_char,
            (*stmt).deferrable,
            (*stmt).initdeferred,
            true, /* Is Enforced */
            true,
            InvalidOid, /* no parent */
            RelationGetRelid(rel),
            null_mut(), /* no conkey */
            0,
            0,
            InvalidOid, /* no domain */
            InvalidOid, /* no index */
            InvalidOid, /* no foreign key */
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            0,
            b' ' as c_char,
            b' ' as c_char,
            null_mut(),
            0,
            b' ' as c_char,
            null_mut(), /* no exclusion */
            null_mut(), /* no check constraint */
            null_mut(),
            true,       /* islocal */
            0,          /* inhcount */
            true,       /* noinherit */
            false,      /* conperiod */
            isInternal, /* is_internal */
        );
    }

    /*
     * If trigger is internally generated, modify the provided trigger name to
     * ensure uniqueness by appending the trigger OID.  (Callers will usually
     * supply a simple constant trigger name in these cases.)
     */
    if isInternal {
        snprintf!(
            internaltrigname.as_mut_ptr(),
            size_of_val(&internaltrigname),
            "%s_%u",
            (*stmt).trigname,
            trigoid
        );
        trigname = internaltrigname.as_mut_ptr();
    } else {
        /* user-defined trigger; use the specified trigger name as-is */
        trigname = (*stmt).trigname;
    }

    /*
     * Build the new pg_trigger tuple.
     */
    memset(
        nulls.as_mut_ptr().cast(),
        false as c_int,
        size_of_val(&nulls),
    );

    values[(Anum_pg_trigger_oid - 1) as usize] = ObjectIdGetDatum(trigoid);
    values[(Anum_pg_trigger_tgrelid - 1) as usize] = ObjectIdGetDatum(RelationGetRelid(rel));
    values[(Anum_pg_trigger_tgparentid - 1) as usize] = ObjectIdGetDatum(parentTriggerOid);
    values[(Anum_pg_trigger_tgname - 1) as usize] =
        DirectFunctionCall1(namein, CStringGetDatum(trigname));
    values[(Anum_pg_trigger_tgfoid - 1) as usize] = ObjectIdGetDatum(funcoid);
    values[(Anum_pg_trigger_tgtype - 1) as usize] = Int16GetDatum(tgtype);
    values[(Anum_pg_trigger_tgenabled - 1) as usize] = CharGetDatum(trigger_fires_when);
    values[(Anum_pg_trigger_tgisinternal - 1) as usize] = BoolGetDatum(isInternal);
    values[(Anum_pg_trigger_tgconstrrelid - 1) as usize] = ObjectIdGetDatum(constrrelid);
    values[(Anum_pg_trigger_tgconstrindid - 1) as usize] = ObjectIdGetDatum(indexOid);
    values[(Anum_pg_trigger_tgconstraint - 1) as usize] = ObjectIdGetDatum(constraintOid);
    values[(Anum_pg_trigger_tgdeferrable - 1) as usize] = BoolGetDatum((*stmt).deferrable);
    values[(Anum_pg_trigger_tginitdeferred - 1) as usize] = BoolGetDatum((*stmt).initdeferred);

    if !(*stmt).args.is_null() {
        let mut le: *mut ListCell;
        let args: *mut c_char;
        let nargs: c_int = list_length((*stmt).args);
        let mut len: c_int = 0;

        Assert!(nargs >= 0);
        if nargs > PG_INT16_MAX {
            ereport!(
                ERROR,
                errcode(ERRCODE_TOO_MANY_ARGUMENTS),
                errmsg_plural!(
                    "triggers cannot have more than %d argument",
                    "triggers cannot have more than %d arguments",
                    PG_INT16_MAX as c_ulong,
                    PG_INT16_MAX
                )
            );
        }

        foreach!(le, (*stmt).args, {
            let mut ar: *mut c_char = strVal(*lfirst(le));

            /* len += strlen(ar) + 4: computed in size_t, stored back as int */
            len = (len as usize).wrapping_add(strlen(ar).wrapping_add(4)) as c_int;
            while *ar != 0 {
                if *ar == b'\\' as c_char {
                    len = len.wrapping_add(1);
                }
                ar = ar.add(1);
            }
        });
        args = palloc(len.wrapping_add(1) as Size) as *mut c_char;
        *args.add(0) = b'\0' as c_char;
        foreach!(le, (*stmt).args, {
            let mut s: *mut c_char = strVal(*lfirst(le));
            let mut d: *mut c_char = args.add(strlen(args));

            while *s != 0 {
                if *s == b'\\' as c_char {
                    *d = b'\\' as c_char;
                    d = d.add(1);
                }
                *d = *s;
                d = d.add(1);
                s = s.add(1);
            }
            strcpy(d, c"\\000".as_ptr());
        });
        values[(Anum_pg_trigger_tgnargs - 1) as usize] = Int16GetDatum(nargs as int16);
        values[(Anum_pg_trigger_tgargs - 1) as usize] =
            DirectFunctionCall1(byteain, CStringGetDatum(args));
    } else {
        values[(Anum_pg_trigger_tgnargs - 1) as usize] = Int16GetDatum(0);
        values[(Anum_pg_trigger_tgargs - 1) as usize] =
            DirectFunctionCall1(byteain, CStringGetDatum(c"".as_ptr()));
    }

    /* build column number array if it's a column-specific trigger */
    ncolumns = list_length((*stmt).columns);
    if ncolumns == 0 {
        columns = null_mut();
    } else {
        let mut cell: *mut ListCell;
        let mut i: c_int = 0;

        columns = palloc((ncolumns as Size).wrapping_mul(size_of::<int16>())) as *mut int16;
        foreach!(cell, (*stmt).columns, {
            let name: *mut c_char = strVal(*lfirst(cell));
            let attnum: int16;
            let mut j: c_int;

            /* Lookup column name.  System columns are not allowed */
            attnum = attnameAttNum(rel, name, false) as int16;
            if attnum as c_int == InvalidAttrNumber {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_COLUMN),
                    errmsg!(
                        "column \"%s\" of relation \"%s\" does not exist",
                        name,
                        RelationGetRelationName(rel)
                    )
                );
            }

            /* Check for duplicates */
            j = i - 1;
            while j >= 0 {
                if *columns.offset(j as isize) == attnum {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DUPLICATE_COLUMN),
                        errmsg!("column \"%s\" specified more than once", name)
                    );
                }
                j -= 1;
            }

            *columns.offset(i as isize) = attnum;
            i += 1;
        });
    }
    tgattr = buildint2vector(columns, ncolumns);
    values[(Anum_pg_trigger_tgattr - 1) as usize] = PointerGetDatum(tgattr);

    /* set tgqual if trigger has WHEN clause */
    if !qual.is_null() {
        values[(Anum_pg_trigger_tgqual - 1) as usize] = CStringGetTextDatum(qual);
    } else {
        nulls[(Anum_pg_trigger_tgqual - 1) as usize] = true;
    }

    if !oldtablename.is_null() {
        values[(Anum_pg_trigger_tgoldtable - 1) as usize] =
            DirectFunctionCall1(namein, CStringGetDatum(oldtablename));
    } else {
        nulls[(Anum_pg_trigger_tgoldtable - 1) as usize] = true;
    }
    if !newtablename.is_null() {
        values[(Anum_pg_trigger_tgnewtable - 1) as usize] =
            DirectFunctionCall1(namein, CStringGetDatum(newtablename));
    } else {
        nulls[(Anum_pg_trigger_tgnewtable - 1) as usize] = true;
    }

    /*
     * Insert or replace tuple in pg_trigger.
     */
    if !trigger_exists {
        tuple = heap_form_tuple((*tgrel).rd_att, values.as_ptr(), nulls.as_ptr());
        CatalogTupleInsert(tgrel, tuple);
    } else {
        let newtup: HeapTuple;

        newtup = heap_form_tuple((*tgrel).rd_att, values.as_ptr(), nulls.as_ptr());
        CatalogTupleUpdate(tgrel, &raw mut (*tuple).t_self, newtup);
        heap_freetuple(newtup);
    }

    heap_freetuple(tuple); /* free either original or new tuple */
    table_close(tgrel, RowExclusiveLock as LOCKMODE);

    pfree(DatumGetPointer(values[(Anum_pg_trigger_tgname - 1) as usize]).cast());
    pfree(DatumGetPointer(values[(Anum_pg_trigger_tgargs - 1) as usize]).cast());
    pfree(DatumGetPointer(values[(Anum_pg_trigger_tgattr - 1) as usize]).cast());
    if !oldtablename.is_null() {
        pfree(DatumGetPointer(values[(Anum_pg_trigger_tgoldtable - 1) as usize]).cast());
    }
    if !newtablename.is_null() {
        pfree(DatumGetPointer(values[(Anum_pg_trigger_tgnewtable - 1) as usize]).cast());
    }

    /*
     * Update relation's pg_class entry; if necessary; and if not, send an SI
     * message to make other backends (and this one) rebuild relcache entries.
     */
    pgrel = table_open(RelationRelationId as Oid, RowExclusiveLock as LOCKMODE);
    tuple = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(RelationGetRelid(rel)));
    if !HeapTupleIsValid(tuple) {
        elog!(
            ERROR,
            "cache lookup failed for relation %u",
            RelationGetRelid(rel)
        );
    }
    if !(*(GETSTRUCT(tuple) as Form_pg_class)).relhastriggers {
        (*(GETSTRUCT(tuple) as Form_pg_class)).relhastriggers = true;

        CatalogTupleUpdate(pgrel, &raw mut (*tuple).t_self, tuple);

        CommandCounterIncrement();
    } else {
        CacheInvalidateRelcacheByTuple(tuple);
    }

    heap_freetuple(tuple);
    table_close(pgrel, RowExclusiveLock as LOCKMODE);

    /*
     * If we're replacing a trigger, flush all the old dependencies before
     * recording new ones.
     */
    if trigger_exists {
        deleteDependencyRecordsFor(TriggerRelationId as Oid, trigoid, true);
    }

    /*
     * Record dependencies for trigger.  Always place a normal dependency on
     * the function.
     */
    myself.classId = TriggerRelationId as Oid;
    myself.objectId = trigoid;
    myself.objectSubId = 0;

    referenced.classId = ProcedureRelationId as Oid;
    referenced.objectId = funcoid;
    referenced.objectSubId = 0;
    recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);

    if isInternal && OidIsValid(constraintOid) {
        /*
         * Internally-generated trigger for a constraint, so make it an
         * internal dependency of the constraint.  We can skip depending on
         * the relation(s), as there'll be an indirect dependency via the
         * constraint.
         */
        referenced.classId = ConstraintRelationId as Oid;
        referenced.objectId = constraintOid;
        referenced.objectSubId = 0;
        recordDependencyOn(
            &raw const myself,
            &raw const referenced,
            DEPENDENCY_INTERNAL,
        );
    } else {
        /*
         * User CREATE TRIGGER, so place dependencies.  We make trigger be
         * auto-dropped if its relation is dropped or if the FK relation is
         * dropped.  (Auto drop is compatible with our pre-7.3 behavior.)
         */
        referenced.classId = RelationRelationId as Oid;
        referenced.objectId = RelationGetRelid(rel);
        referenced.objectSubId = 0;
        recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_AUTO);

        if OidIsValid(constrrelid) {
            referenced.classId = RelationRelationId as Oid;
            referenced.objectId = constrrelid;
            referenced.objectSubId = 0;
            recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_AUTO);
        }
        /* Not possible to have an index dependency in this case */
        Assert!(!OidIsValid(indexOid));

        /*
         * If it's a user-specified constraint trigger, make the constraint
         * internally dependent on the trigger instead of vice versa.
         */
        if OidIsValid(constraintOid) {
            referenced.classId = ConstraintRelationId as Oid;
            referenced.objectId = constraintOid;
            referenced.objectSubId = 0;
            recordDependencyOn(
                &raw const referenced,
                &raw const myself,
                DEPENDENCY_INTERNAL,
            );
        }

        /*
         * If it's a partition trigger, create the partition dependencies.
         */
        if OidIsValid(parentTriggerOid) {
            ObjectAddressSet(
                &raw mut referenced,
                TriggerRelationId as Oid,
                parentTriggerOid,
            );
            recordDependencyOn(
                &raw const myself,
                &raw const referenced,
                DEPENDENCY_PARTITION_PRI,
            );
            ObjectAddressSet(
                &raw mut referenced,
                RelationRelationId as Oid,
                RelationGetRelid(rel),
            );
            recordDependencyOn(
                &raw const myself,
                &raw const referenced,
                DEPENDENCY_PARTITION_SEC,
            );
        }
    }

    /* If column-specific trigger, add normal dependencies on columns */
    if !columns.is_null() {
        let mut i: c_int;

        referenced.classId = RelationRelationId as Oid;
        referenced.objectId = RelationGetRelid(rel);
        i = 0;
        while i < ncolumns {
            referenced.objectSubId = *columns.offset(i as isize) as int32;
            recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);
            i += 1;
        }
    }

    /*
     * If it has a WHEN clause, add dependencies on objects mentioned in the
     * expression (eg, functions, as well as any columns used).
     */
    if whenRtable != NIL {
        if !isInternal {
            CheckUsageOnTypesInExpr(whenClause, whenRtable, GetUserId());
        }

        recordDependencyOnExpr(&raw const myself, whenClause, whenRtable, DEPENDENCY_NORMAL);
    }

    /* Post creation hook for new trigger */
    InvokeObjectPostCreateHookArg(TriggerRelationId as Oid, trigoid, 0, isInternal);

    /*
     * Lastly, create the trigger on child relations, if needed.
     */
    if partition_recurse {
        let partdesc: PartitionDesc = RelationGetPartitionDesc(rel, true);
        let mut i: c_int;
        let oldcxt: MemoryContext;
        let perChildCxt: MemoryContext;

        perChildCxt = AllocSetContextCreate(
            CurrentMemoryContext,
            c"part trig clone",
            /* ALLOCSET_SMALL_SIZES */
            ALLOCSET_SMALL_MINSIZE as Size,
            ALLOCSET_SMALL_INITSIZE as Size,
            ALLOCSET_SMALL_MAXSIZE as Size,
        );

        /*
         * We don't currently expect to be called with a valid indexOid.  If
         * that ever changes then we'll need to write code here to find the
         * corresponding child index.
         */
        Assert!(!OidIsValid(indexOid));

        oldcxt = MemoryContextSwitchTo(perChildCxt);

        /* Iterate to create the trigger on each existing partition */
        i = 0;
        while i < (*partdesc).nparts {
            let childStmt: *mut CreateTrigStmt;
            let childTbl: Relation;
            let mut qual: *mut Node;

            childTbl = table_open(
                *(*partdesc).oids.offset(i as isize),
                ShareRowExclusiveLock as LOCKMODE,
            );

            /*
             * Initialize our fabricated parse node by copying the original
             * one, then resetting fields that we pass separately.
             */
            childStmt = copyObject(stmt);
            (*childStmt).funcname = NIL;
            (*childStmt).whenClause = null_mut();

            /* If there is a WHEN clause, create a modified copy of it */
            qual = copyObject(whenClause);
            qual = map_partition_varattnos(qual as *mut List, PRS2_OLD_VARNO, childTbl, rel)
                as *mut Node;
            qual = map_partition_varattnos(qual as *mut List, PRS2_NEW_VARNO, childTbl, rel)
                as *mut Node;

            CreateTriggerFiringOn(
                childStmt,
                queryString,
                *(*partdesc).oids.offset(i as isize),
                refRelOid,
                InvalidOid,
                InvalidOid,
                funcoid,
                trigoid,
                qual,
                isInternal,
                true,
                trigger_fires_when,
            );

            table_close(childTbl, NoLock as LOCKMODE);

            MemoryContextReset(perChildCxt);
            i += 1;
        }

        MemoryContextSwitchTo(oldcxt);
        MemoryContextDelete(perChildCxt);
    }

    /* Keep lock on target rel until end of xact */
    table_close(rel, NoLock as LOCKMODE);

    myself
}

/*
 * TriggerSetParentTrigger
 *		Set a partition's trigger as child of its parent trigger,
 *		or remove the linkage if parentTrigId is InvalidOid.
 *
 * This updates the constraint's pg_trigger row to show it as inherited, and
 * adds PARTITION dependencies to prevent the trigger from being deleted
 * on its own.  Alternatively, reverse that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TriggerSetParentTrigger(
    trigRel: Relation,
    childTrigId: Oid,
    parentTrigId: Oid,
    childTableId: Oid,
) {
    pg_func!(TriggerSetParentTrigger);
    let tgscan: SysScanDesc;
    let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let trigForm: Form_pg_trigger;
    let tuple: HeapTuple;
    let newtup: HeapTuple;
    let mut depender: ObjectAddress = zeroed(); /* uninitialized in the C */
    let mut referenced: ObjectAddress = zeroed(); /* uninitialized in the C */

    /*
     * Find the trigger to delete.
     */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_trigger_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(childTrigId),
    );

    tgscan = systable_beginscan(
        trigRel,
        TriggerOidIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    tuple = systable_getnext(tgscan);
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "could not find tuple for trigger %u", childTrigId);
    }
    newtup = heap_copytuple(tuple);
    trigForm = GETSTRUCT(newtup) as Form_pg_trigger;
    if OidIsValid(parentTrigId) {
        /* don't allow setting parent for a constraint that already has one */
        if OidIsValid((*trigForm).tgparentid) {
            elog!(
                ERROR,
                "trigger %u already has a parent trigger",
                childTrigId
            );
        }

        (*trigForm).tgparentid = parentTrigId;

        CatalogTupleUpdate(trigRel, &raw mut (*tuple).t_self, newtup);

        ObjectAddressSet(&raw mut depender, TriggerRelationId as Oid, childTrigId);

        ObjectAddressSet(&raw mut referenced, TriggerRelationId as Oid, parentTrigId);
        recordDependencyOn(
            &raw const depender,
            &raw const referenced,
            DEPENDENCY_PARTITION_PRI,
        );

        ObjectAddressSet(&raw mut referenced, RelationRelationId as Oid, childTableId);
        recordDependencyOn(
            &raw const depender,
            &raw const referenced,
            DEPENDENCY_PARTITION_SEC,
        );
    } else {
        (*trigForm).tgparentid = InvalidOid;

        CatalogTupleUpdate(trigRel, &raw mut (*tuple).t_self, newtup);

        deleteDependencyRecordsForClass(
            TriggerRelationId as Oid,
            childTrigId,
            TriggerRelationId as Oid,
            DEPENDENCY_PARTITION_PRI as c_char,
        );
        deleteDependencyRecordsForClass(
            TriggerRelationId as Oid,
            childTrigId,
            RelationRelationId as Oid,
            DEPENDENCY_PARTITION_SEC as c_char,
        );
    }

    heap_freetuple(newtup);
    systable_endscan(tgscan);
}

/*
 * Guts of trigger deletion.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveTriggerById(trigOid: Oid) {
    pg_func!(RemoveTriggerById);
    let tgrel: Relation;
    let tgscan: SysScanDesc;
    let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let tup: HeapTuple;
    let relid: Oid;
    let rel: Relation;

    tgrel = table_open(TriggerRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /*
     * Find the trigger to delete.
     */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_trigger_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(trigOid),
    );

    tgscan = systable_beginscan(
        tgrel,
        TriggerOidIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    tup = systable_getnext(tgscan);
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "could not find tuple for trigger %u", trigOid);
    }

    /*
     * Open and exclusive-lock the relation the trigger belongs to.
     */
    relid = (*(GETSTRUCT(tup) as Form_pg_trigger)).tgrelid;

    rel = table_open(relid, AccessExclusiveLock as LOCKMODE);

    if (*(*rel).rd_rel).relkind != RELKIND_RELATION as c_char
        && (*(*rel).rd_rel).relkind != RELKIND_VIEW as c_char
        && (*(*rel).rd_rel).relkind != RELKIND_FOREIGN_TABLE as c_char
        && (*(*rel).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "relation \"%s\" cannot have triggers",
                RelationGetRelationName(rel)
            ),
            errdetail_relkind_not_supported((*(*rel).rd_rel).relkind)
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

    /*
     * Delete the pg_trigger tuple.
     */
    CatalogTupleDelete(tgrel, &raw mut (*tup).t_self);

    systable_endscan(tgscan);
    table_close(tgrel, RowExclusiveLock as LOCKMODE);

    /*
     * We do not bother to try to determine whether any other triggers remain,
     * which would be needed in order to decide whether it's safe to clear the
     * relation's relhastriggers.  (In any case, there might be a concurrent
     * process adding new triggers.)  Instead, just force a relcache inval to
     * make other backends (and this one too!) rebuild their relcache entries.
     * There's no great harm in leaving relhastriggers true even if there are
     * no triggers left.
     */
    CacheInvalidateRelcache(rel);

    /* Keep lock on trigger's rel until end of xact */
    table_close(rel, NoLock as LOCKMODE);
}

/*
 * get_trigger_oid - Look up a trigger by name to find its OID.
 *
 * If missing_ok is false, throw an error if trigger not found.  If
 * true, just return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_trigger_oid(
    relid: Oid,
    trigname: *const c_char,
    missing_ok: bool,
) -> Oid {
    pg_func!(get_trigger_oid);
    let tgrel: Relation;
    let mut skey = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let tgscan: SysScanDesc;
    let tup: HeapTuple;
    let oid: Oid;

    /*
     * Find the trigger, verify permissions, set up object address
     */
    tgrel = table_open(TriggerRelationId as Oid, AccessShareLock as LOCKMODE);

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_trigger_tgrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().add(1),
        Anum_pg_trigger_tgname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(trigname),
    );

    tgscan = systable_beginscan(
        tgrel,
        TriggerRelidNameIndexId as Oid,
        true,
        null_mut(),
        2,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    tup = systable_getnext(tgscan);

    if !HeapTupleIsValid(tup) {
        if !missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "trigger \"%s\" for table \"%s\" does not exist",
                    trigname,
                    get_rel_name(relid)
                )
            );
        }
        oid = InvalidOid;
    } else {
        oid = (*(GETSTRUCT(tup) as Form_pg_trigger)).oid;
    }

    systable_endscan(tgscan);
    table_close(tgrel, AccessShareLock as LOCKMODE);
    oid
}

/*
 * Perform permissions and integrity checks before acquiring a relation lock.
 */
#[allow(unused_variables)]
unsafe extern "C" fn RangeVarCallbackForRenameTrigger(
    rv: *const RangeVar,
    relid: Oid,
    oldrelid: Oid,
    arg: *mut c_void,
) {
    pg_func!(RangeVarCallbackForRenameTrigger);
    let tuple: HeapTuple;
    let form: Form_pg_class;

    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tuple) {
        return; /* concurrently dropped */
    }
    form = GETSTRUCT(tuple) as Form_pg_class;

    /* only tables and views can have triggers */
    if (*form).relkind != RELKIND_RELATION as c_char
        && (*form).relkind != RELKIND_VIEW as c_char
        && (*form).relkind != RELKIND_FOREIGN_TABLE as c_char
        && (*form).relkind != RELKIND_PARTITIONED_TABLE as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("relation \"%s\" cannot have triggers", (*rv).relname),
            errdetail_relkind_not_supported((*form).relkind)
        );
    }

    /* you must own the table to rename one of its triggers */
    if !object_ownercheck(RelationRelationId as Oid, relid, GetUserId()) {
        aclcheck_error(
            ACLCHECK_NOT_OWNER,
            get_relkind_objtype(get_rel_relkind(relid)),
            (*rv).relname,
        );
    }
    if !allowSystemTableMods && IsSystemClass(relid, form) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied: \"%s\" is a system catalog",
                (*rv).relname
            )
        );
    }

    ReleaseSysCache(tuple);
}

/*
 *		renametrig		- changes the name of a trigger on a relation
 *
 *		trigger name is changed in trigger catalog.
 *		No record of the previous name is kept.
 *
 *		get proper relrelation from relation catalog (if not arg)
 *		scan trigger catalog
 *				for name conflict (within rel)
 *				for original trigger (if not arg)
 *		modify tgname in trigger tuple
 *		update row in catalog
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn renametrig(stmt: *mut RenameStmt) -> ObjectAddress {
    pg_func!(renametrig);
    let tgoid: Oid;
    let targetrel: Relation;
    let tgrel: Relation;
    let tuple: HeapTuple;
    let tgscan: SysScanDesc;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let relid: Oid;
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */

    /*
     * Look up name, check permissions, and acquire lock (which we will NOT
     * release until end of transaction).
     */
    relid = RangeVarGetRelidExtended(
        (*stmt).relation,
        AccessExclusiveLock as LOCKMODE,
        0,
        Some(RangeVarCallbackForRenameTrigger),
        null_mut(),
    );

    /* Have lock already, so just need to build relcache entry. */
    targetrel = relation_open(relid, NoLock as LOCKMODE);

    /*
     * On partitioned tables, this operation recurses to partitions.  Lock all
     * tables upfront.
     */
    if (*(*targetrel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        let _ = find_all_inheritors(relid, AccessExclusiveLock as LOCKMODE, null_mut());
    }

    tgrel = table_open(TriggerRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /*
     * Search for the trigger to modify.
     */
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_trigger_tgrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().add(1),
        Anum_pg_trigger_tgname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        PointerGetDatum((*stmt).subname),
    );
    tgscan = systable_beginscan(
        tgrel,
        TriggerRelidNameIndexId as Oid,
        true,
        null_mut(),
        2,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );
    tuple = systable_getnext(tgscan);
    if HeapTupleIsValid(tuple) {
        let trigform: Form_pg_trigger;

        trigform = GETSTRUCT(tuple) as Form_pg_trigger;
        tgoid = (*trigform).oid;

        /*
         * If the trigger descends from a trigger on a parent partitioned
         * table, reject the rename.  We don't allow a trigger in a partition
         * to differ in name from that of its parent: that would lead to an
         * inconsistency that pg_dump would not reproduce.
         */
        if OidIsValid((*trigform).tgparentid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot rename trigger \"%s\" on table \"%s\"",
                    (*stmt).subname,
                    RelationGetRelationName(targetrel)
                ),
                errhint!(
                    "Rename the trigger on the partitioned table \"%s\" instead.",
                    get_rel_name(get_partition_parent(relid, false))
                )
            );
        }

        /* Rename the trigger on this relation ... */
        renametrig_internal(tgrel, targetrel, tuple, (*stmt).newname, (*stmt).subname);

        /* ... and if it is partitioned, recurse to its partitions */
        if (*(*targetrel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
            let partdesc: PartitionDesc = RelationGetPartitionDesc(targetrel, true);

            let mut i: c_int = 0;
            while i < (*partdesc).nparts {
                let partitionId: Oid = *(*partdesc).oids.offset(i as isize);

                renametrig_partition(
                    tgrel,
                    partitionId,
                    (*trigform).oid,
                    (*stmt).newname,
                    (*stmt).subname,
                );
                i += 1;
            }
        }
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "trigger \"%s\" for table \"%s\" does not exist",
                (*stmt).subname,
                RelationGetRelationName(targetrel)
            )
        );
    }

    ObjectAddressSet(&raw mut address, TriggerRelationId as Oid, tgoid);

    systable_endscan(tgscan);

    table_close(tgrel, RowExclusiveLock as LOCKMODE);

    /*
     * Close rel, but keep exclusive lock!
     */
    relation_close(targetrel, NoLock as LOCKMODE);

    address
}

/*
 * Subroutine for renametrig -- perform the actual work of renaming one
 * trigger on one table.
 *
 * If the trigger has a name different from the expected one, raise a
 * NOTICE about it.
 */
unsafe fn renametrig_internal(
    tgrel: Relation,
    targetrel: Relation,
    trigtup: HeapTuple,
    newname: *const c_char,
    expected_name: *const c_char,
) {
    pg_func!(renametrig_internal);
    let mut tuple: HeapTuple;
    let mut tgform: Form_pg_trigger;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let tgscan: SysScanDesc;

    /* If the trigger already has the new name, nothing to do. */
    tgform = GETSTRUCT(trigtup) as Form_pg_trigger;
    if strcmp(NameStr(&raw const (*tgform).tgname), newname) == 0 {
        return;
    }

    /*
     * Before actually trying the rename, search for triggers with the same
     * name.  The update would fail with an ugly message in that case, and it
     * is better to throw a nicer error.
     */
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_trigger_tgrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(targetrel)),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().add(1),
        Anum_pg_trigger_tgname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        PointerGetDatum(newname),
    );
    tgscan = systable_beginscan(
        tgrel,
        TriggerRelidNameIndexId as Oid,
        true,
        null_mut(),
        2,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );
    tuple = systable_getnext(tgscan);
    if HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!(
                "trigger \"%s\" for relation \"%s\" already exists",
                newname,
                RelationGetRelationName(targetrel)
            )
        );
    }
    systable_endscan(tgscan);

    /*
     * The target name is free; update the existing pg_trigger tuple with it.
     */
    tuple = heap_copytuple(trigtup); /* need a modifiable copy */
    tgform = GETSTRUCT(tuple) as Form_pg_trigger;

    /*
     * If the trigger has a name different from what we expected, let the user
     * know. (We can proceed anyway, since we must have reached here following
     * a tgparentid link.)
     */
    if strcmp(NameStr(&raw const (*tgform).tgname), expected_name) != 0 {
        ereport!(
            NOTICE,
            errmsg!(
                "renamed trigger \"%s\" on relation \"%s\"",
                NameStr(&raw const (*tgform).tgname),
                RelationGetRelationName(targetrel)
            )
        );
    }

    namestrcpy(&raw mut (*tgform).tgname, newname);

    CatalogTupleUpdate(tgrel, &raw mut (*tuple).t_self, tuple);

    InvokeObjectPostAlterHook(TriggerRelationId as Oid, (*tgform).oid, 0);

    /*
     * Invalidate relation's relcache entry so that other backends (and this
     * one too!) are sent SI message to make them rebuild relcache entries.
     * (Ideally this should happen automatically...)
     */
    CacheInvalidateRelcache(targetrel);
}

/*
 * Subroutine for renametrig -- Helper for recursing to partitions when
 * renaming triggers on a partitioned table.
 */
unsafe fn renametrig_partition(
    tgrel: Relation,
    partitionId: Oid,
    parentTriggerOid: Oid,
    newname: *const c_char,
    expected_name: *const c_char,
) {
    let tgscan: SysScanDesc;
    let mut key = MaybeUninit::<ScanKeyData>::uninit();
    let mut tuple: HeapTuple;

    /*
     * Given a relation and the OID of a trigger on parent relation, find the
     * corresponding trigger in the child and rename that trigger to the given
     * name.
     */
    ScanKeyInit(
        key.as_mut_ptr(),
        Anum_pg_trigger_tgrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(partitionId),
    );
    tgscan = systable_beginscan(
        tgrel,
        TriggerRelidNameIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr(),
    );
    loop {
        tuple = systable_getnext(tgscan);
        if !HeapTupleIsValid(tuple) {
            break;
        }
        let tgform: Form_pg_trigger = GETSTRUCT(tuple) as Form_pg_trigger;
        let partitionRel: Relation;

        if (*tgform).tgparentid != parentTriggerOid {
            continue; /* not our trigger */
        }

        partitionRel = table_open(partitionId, NoLock as LOCKMODE);

        /* Rename the trigger on this partition */
        renametrig_internal(tgrel, partitionRel, tuple, newname, expected_name);

        /* And if this relation is partitioned, recurse to its partitions */
        if (*(*partitionRel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
            let partdesc: PartitionDesc = RelationGetPartitionDesc(partitionRel, true);

            let mut i: c_int = 0;
            while i < (*partdesc).nparts {
                let partoid: Oid = *(*partdesc).oids.offset(i as isize);

                renametrig_partition(
                    tgrel,
                    partoid,
                    (*tgform).oid,
                    newname,
                    NameStr(&raw const (*tgform).tgname),
                );
                i += 1;
            }
        }
        table_close(partitionRel, NoLock as LOCKMODE);

        /* There should be at most one matching tuple */
        break;
    }
    systable_endscan(tgscan);
}

/*
 * EnableDisableTrigger()
 *
 *	Called by ALTER TABLE ENABLE/DISABLE [ REPLICA | ALWAYS ] TRIGGER
 *	to change 'tgenabled' field for the specified trigger(s)
 *
 * rel: relation to process (caller must hold suitable lock on it)
 * tgname: name of trigger to process, or NULL to scan all triggers
 * tgparent: if not zero, process only triggers with this tgparentid
 * fires_when: new value for tgenabled field. In addition to generic
 *			   enablement/disablement, this also defines when the trigger
 *			   should be fired in session replication roles.
 * skip_system: if true, skip "system" triggers (constraint triggers)
 * recurse: if true, recurse to partitions
 *
 * Caller should have checked permissions for the table; here we also
 * enforce that superuser privilege is required to alter the state of
 * system triggers
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EnableDisableTrigger(
    rel: Relation,
    tgname: *const c_char,
    tgparent: Oid,
    fires_when: c_char,
    skip_system: bool,
    recurse: bool,
    lockmode: LOCKMODE,
) {
    pg_func!(EnableDisableTrigger);
    let tgrel: Relation;
    let nkeys: c_int;
    let mut keys = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let tgscan: SysScanDesc;
    let mut tuple: HeapTuple;
    let mut found: bool;
    let mut changed: bool;

    /* Scan the relevant entries in pg_triggers */
    tgrel = table_open(TriggerRelationId as Oid, RowExclusiveLock as LOCKMODE);

    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_trigger_tgrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(rel)),
    );
    if !tgname.is_null() {
        ScanKeyInit(
            keys.as_mut_ptr().cast::<ScanKeyData>().add(1),
            Anum_pg_trigger_tgname as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_NAMEEQ as RegProcedure,
            CStringGetDatum(tgname),
        );
        nkeys = 2;
    } else {
        nkeys = 1;
    }

    tgscan = systable_beginscan(
        tgrel,
        TriggerRelidNameIndexId as Oid,
        true,
        null_mut(),
        nkeys,
        keys.as_mut_ptr().cast::<ScanKeyData>(),
    );

    changed = false;
    found = changed;

    loop {
        tuple = systable_getnext(tgscan);
        if !HeapTupleIsValid(tuple) {
            break;
        }
        let oldtrig: Form_pg_trigger = GETSTRUCT(tuple) as Form_pg_trigger;

        if OidIsValid(tgparent) && tgparent != (*oldtrig).tgparentid {
            continue;
        }

        if (*oldtrig).tgisinternal {
            /* system trigger ... ok to process? */
            if skip_system {
                continue;
            }
            if !superuser() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!(
                        "permission denied: \"%s\" is a system trigger",
                        NameStr(&raw const (*oldtrig).tgname)
                    )
                );
            }
        }

        found = true;

        if (*oldtrig).tgenabled != fires_when {
            /* need to change this one ... make a copy to scribble on */
            let newtup: HeapTuple = heap_copytuple(tuple);
            let newtrig: Form_pg_trigger = GETSTRUCT(newtup) as Form_pg_trigger;

            (*newtrig).tgenabled = fires_when;

            CatalogTupleUpdate(tgrel, &raw mut (*newtup).t_self, newtup);

            heap_freetuple(newtup);

            changed = true;
        }

        /*
         * When altering FOR EACH ROW triggers on a partitioned table, do the
         * same on the partitions as well, unless ONLY is specified.
         *
         * Note that we recurse even if we didn't change the trigger above,
         * because the partitions' copy of the trigger may have a different
         * value of tgenabled than the parent's trigger and thus might need to
         * be changed.
         */
        if recurse
            && (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char
            && (TRIGGER_FOR_ROW((*oldtrig).tgtype as c_int)) != 0
        {
            let partdesc: PartitionDesc = RelationGetPartitionDesc(rel, true);
            let mut i: c_int;

            i = 0;
            while i < (*partdesc).nparts {
                let part: Relation;

                part = relation_open(*(*partdesc).oids.offset(i as isize), lockmode);
                /* Match on child triggers' tgparentid, not their name */
                EnableDisableTrigger(
                    part,
                    null_mut(),
                    (*oldtrig).oid,
                    fires_when,
                    skip_system,
                    recurse,
                    lockmode,
                );
                table_close(part, NoLock as LOCKMODE); /* keep lock till commit */
                i += 1;
            }
        }

        InvokeObjectPostAlterHook(TriggerRelationId as Oid, (*oldtrig).oid, 0);
    }

    systable_endscan(tgscan);

    table_close(tgrel, RowExclusiveLock as LOCKMODE);

    if !tgname.is_null() && !found {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "trigger \"%s\" for table \"%s\" does not exist",
                tgname,
                RelationGetRelationName(rel)
            )
        );
    }

    /*
     * If we changed anything, broadcast a SI inval message to force each
     * backend (including our own!) to rebuild relation's relcache entry.
     * Otherwise they will fail to apply the change promptly.
     */
    if changed {
        CacheInvalidateRelcache(rel);
    }
}

/*
 * Build trigger data to attach to the given relcache entry.
 *
 * Note that trigger data attached to a relcache entry must be stored in
 * CacheMemoryContext to ensure it survives as long as the relcache entry.
 * But we should be running in a less long-lived working context.  To avoid
 * leaking cache memory if this routine fails partway through, we build a
 * temporary TriggerDesc in working memory and then copy the completed
 * structure into cache memory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationBuildTriggers(relation: Relation) {
    pg_func!(RelationBuildTriggers);
    let trigdesc: *mut TriggerDesc;
    let mut numtrigs: c_int;
    let mut maxtrigs: c_int;
    let mut triggers: *mut Trigger;
    let tgrel: Relation;
    let mut skey = MaybeUninit::<ScanKeyData>::uninit();
    let tgscan: SysScanDesc;
    let mut htup: HeapTuple;
    let oldContext: MemoryContext;
    let mut i: c_int;

    /*
     * Allocate a working array to hold the triggers (the array is extended if
     * necessary)
     */
    maxtrigs = 16;
    triggers = palloc((maxtrigs as Size).wrapping_mul(size_of::<Trigger>())) as *mut Trigger;
    numtrigs = 0;

    /*
     * Note: since we scan the triggers using TriggerRelidNameIndexId, we will
     * be reading the triggers in name order, except possibly during
     * emergency-recovery operations (ie, IgnoreSystemIndexes). This in turn
     * ensures that triggers will be fired in name order.
     */
    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_trigger_tgrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(relation)),
    );

    tgrel = table_open(TriggerRelationId as Oid, AccessShareLock as LOCKMODE);
    tgscan = systable_beginscan(
        tgrel,
        TriggerRelidNameIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr(),
    );

    loop {
        htup = systable_getnext(tgscan);
        if !HeapTupleIsValid(htup) {
            break;
        }
        let pg_trigger: Form_pg_trigger = GETSTRUCT(htup) as Form_pg_trigger;
        let build: *mut Trigger;
        let mut datum: Datum;
        let mut isnull: bool = false; /* uninitialized in the C */

        if numtrigs >= maxtrigs {
            maxtrigs = maxtrigs.wrapping_mul(2);
            triggers = repalloc(
                triggers.cast(),
                (maxtrigs as Size).wrapping_mul(size_of::<Trigger>()),
            ) as *mut Trigger;
        }
        build = triggers.offset(numtrigs as isize);

        (*build).tgoid = (*pg_trigger).oid;
        (*build).tgname = DatumGetCString(DirectFunctionCall1(
            nameout,
            NameGetDatum(&raw const (*pg_trigger).tgname),
        ));
        (*build).tgfoid = (*pg_trigger).tgfoid;
        (*build).tgtype = (*pg_trigger).tgtype;
        (*build).tgenabled = (*pg_trigger).tgenabled;
        (*build).tgisinternal = (*pg_trigger).tgisinternal;
        (*build).tgisclone = OidIsValid((*pg_trigger).tgparentid);
        (*build).tgconstrrelid = (*pg_trigger).tgconstrrelid;
        (*build).tgconstrindid = (*pg_trigger).tgconstrindid;
        (*build).tgconstraint = (*pg_trigger).tgconstraint;
        (*build).tgdeferrable = (*pg_trigger).tgdeferrable;
        (*build).tginitdeferred = (*pg_trigger).tginitdeferred;
        (*build).tgnargs = (*pg_trigger).tgnargs;
        /* tgattr is first var-width field, so OK to access directly */
        (*build).tgnattr = (*pg_trigger).tgattr.dim1 as int16;
        if (*build).tgnattr > 0 {
            (*build).tgattr =
                palloc(((*build).tgnattr as c_int as Size).wrapping_mul(size_of::<int16>()))
                    as *mut int16;
            memcpy(
                (*build).tgattr.cast(),
                (&raw const (*pg_trigger).tgattr.values).cast(),
                ((*build).tgnattr as c_int as Size).wrapping_mul(size_of::<int16>()),
            );
        } else {
            (*build).tgattr = null_mut();
        }
        if (*build).tgnargs > 0 {
            let val: *mut bytea;
            let mut p: *mut c_char;

            val = DatumGetByteaPP(fastgetattr(
                htup,
                Anum_pg_trigger_tgargs,
                (*tgrel).rd_att,
                &raw mut isnull,
            ));
            if isnull {
                elog!(
                    ERROR,
                    "tgargs is null in trigger for relation \"%s\"",
                    RelationGetRelationName(relation)
                );
            }
            p = VARDATA_ANY(val);
            (*build).tgargs =
                palloc(((*build).tgnargs as c_int as Size).wrapping_mul(size_of::<*mut c_char>()))
                    as *mut *mut c_char;
            i = 0;
            while i < (*build).tgnargs as c_int {
                *(*build).tgargs.offset(i as isize) = pstrdup(p);
                p = p.add(strlen(p).wrapping_add(1));
                i += 1;
            }
        } else {
            (*build).tgargs = null_mut();
        }

        datum = fastgetattr(
            htup,
            Anum_pg_trigger_tgoldtable,
            (*tgrel).rd_att,
            &raw mut isnull,
        );
        if !isnull {
            (*build).tgoldtable = DatumGetCString(DirectFunctionCall1(nameout, datum));
        } else {
            (*build).tgoldtable = null_mut();
        }

        datum = fastgetattr(
            htup,
            Anum_pg_trigger_tgnewtable,
            (*tgrel).rd_att,
            &raw mut isnull,
        );
        if !isnull {
            (*build).tgnewtable = DatumGetCString(DirectFunctionCall1(nameout, datum));
        } else {
            (*build).tgnewtable = null_mut();
        }

        datum = fastgetattr(
            htup,
            Anum_pg_trigger_tgqual,
            (*tgrel).rd_att,
            &raw mut isnull,
        );
        if !isnull {
            (*build).tgqual = TextDatumGetCString(datum);
        } else {
            (*build).tgqual = null_mut();
        }

        numtrigs += 1;
    }

    systable_endscan(tgscan);
    table_close(tgrel, AccessShareLock as LOCKMODE);

    /* There might not be any triggers */
    if numtrigs == 0 {
        pfree(triggers.cast());
        return;
    }

    /* Build trigdesc */
    trigdesc = palloc0_object::<TriggerDesc>();
    (*trigdesc).triggers = triggers;
    (*trigdesc).numtriggers = numtrigs;
    i = 0;
    while i < numtrigs {
        SetTriggerFlags(trigdesc, triggers.offset(i as isize));
        i += 1;
    }

    /* Copy completed trigdesc into cache storage */
    oldContext = MemoryContextSwitchTo(CacheMemoryContext);
    (*relation).trigdesc = CopyTriggerDesc(trigdesc);
    MemoryContextSwitchTo(oldContext);

    /* Release working memory */
    FreeTriggerDesc(trigdesc);
}

/*
 * Update the TriggerDesc's hint flags to include the specified trigger
 */
unsafe fn SetTriggerFlags(trigdesc: *mut TriggerDesc, trigger: *mut Trigger) {
    let tgtype: int16 = (*trigger).tgtype;

    (*trigdesc).trig_insert_before_row |= TRIGGER_TYPE_MATCHES(
        tgtype as c_int,
        TRIGGER_TYPE_ROW,
        TRIGGER_TYPE_BEFORE,
        TRIGGER_TYPE_INSERT,
    );
    (*trigdesc).trig_insert_after_row |= TRIGGER_TYPE_MATCHES(
        tgtype as c_int,
        TRIGGER_TYPE_ROW,
        TRIGGER_TYPE_AFTER,
        TRIGGER_TYPE_INSERT,
    );
    (*trigdesc).trig_insert_instead_row |= TRIGGER_TYPE_MATCHES(
        tgtype as c_int,
        TRIGGER_TYPE_ROW,
        TRIGGER_TYPE_INSTEAD,
        TRIGGER_TYPE_INSERT,
    );
    (*trigdesc).trig_insert_before_statement |= TRIGGER_TYPE_MATCHES(
        tgtype as c_int,
        TRIGGER_TYPE_STATEMENT,
        TRIGGER_TYPE_BEFORE,
        TRIGGER_TYPE_INSERT,
    );
    (*trigdesc).trig_insert_after_statement |= TRIGGER_TYPE_MATCHES(
        tgtype as c_int,
        TRIGGER_TYPE_STATEMENT,
        TRIGGER_TYPE_AFTER,
        TRIGGER_TYPE_INSERT,
    );
    (*trigdesc).trig_update_before_row |= TRIGGER_TYPE_MATCHES(
        tgtype as c_int,
        TRIGGER_TYPE_ROW,
        TRIGGER_TYPE_BEFORE,
        TRIGGER_TYPE_UPDATE,
    );
    (*trigdesc).trig_update_after_row |= TRIGGER_TYPE_MATCHES(
        tgtype as c_int,
        TRIGGER_TYPE_ROW,
        TRIGGER_TYPE_AFTER,
        TRIGGER_TYPE_UPDATE,
    );
    (*trigdesc).trig_update_instead_row |= TRIGGER_TYPE_MATCHES(
        tgtype as c_int,
        TRIGGER_TYPE_ROW,
        TRIGGER_TYPE_INSTEAD,
        TRIGGER_TYPE_UPDATE,
    );
    (*trigdesc).trig_update_before_statement |= TRIGGER_TYPE_MATCHES(
        tgtype as c_int,
        TRIGGER_TYPE_STATEMENT,
        TRIGGER_TYPE_BEFORE,
        TRIGGER_TYPE_UPDATE,
    );
    (*trigdesc).trig_update_after_statement |= TRIGGER_TYPE_MATCHES(
        tgtype as c_int,
        TRIGGER_TYPE_STATEMENT,
        TRIGGER_TYPE_AFTER,
        TRIGGER_TYPE_UPDATE,
    );
    (*trigdesc).trig_delete_before_row |= TRIGGER_TYPE_MATCHES(
        tgtype as c_int,
        TRIGGER_TYPE_ROW,
        TRIGGER_TYPE_BEFORE,
        TRIGGER_TYPE_DELETE,
    );
    (*trigdesc).trig_delete_after_row |= TRIGGER_TYPE_MATCHES(
        tgtype as c_int,
        TRIGGER_TYPE_ROW,
        TRIGGER_TYPE_AFTER,
        TRIGGER_TYPE_DELETE,
    );
    (*trigdesc).trig_delete_instead_row |= TRIGGER_TYPE_MATCHES(
        tgtype as c_int,
        TRIGGER_TYPE_ROW,
        TRIGGER_TYPE_INSTEAD,
        TRIGGER_TYPE_DELETE,
    );
    (*trigdesc).trig_delete_before_statement |= TRIGGER_TYPE_MATCHES(
        tgtype as c_int,
        TRIGGER_TYPE_STATEMENT,
        TRIGGER_TYPE_BEFORE,
        TRIGGER_TYPE_DELETE,
    );
    (*trigdesc).trig_delete_after_statement |= TRIGGER_TYPE_MATCHES(
        tgtype as c_int,
        TRIGGER_TYPE_STATEMENT,
        TRIGGER_TYPE_AFTER,
        TRIGGER_TYPE_DELETE,
    );
    /* there are no row-level truncate triggers */
    (*trigdesc).trig_truncate_before_statement |= TRIGGER_TYPE_MATCHES(
        tgtype as c_int,
        TRIGGER_TYPE_STATEMENT,
        TRIGGER_TYPE_BEFORE,
        TRIGGER_TYPE_TRUNCATE,
    );
    (*trigdesc).trig_truncate_after_statement |= TRIGGER_TYPE_MATCHES(
        tgtype as c_int,
        TRIGGER_TYPE_STATEMENT,
        TRIGGER_TYPE_AFTER,
        TRIGGER_TYPE_TRUNCATE,
    );

    (*trigdesc).trig_insert_new_table |= TRIGGER_FOR_INSERT(tgtype as c_int) != 0
        && TRIGGER_USES_TRANSITION_TABLE((*trigger).tgnewtable);
    (*trigdesc).trig_update_old_table |= TRIGGER_FOR_UPDATE(tgtype as c_int) != 0
        && TRIGGER_USES_TRANSITION_TABLE((*trigger).tgoldtable);
    (*trigdesc).trig_update_new_table |= TRIGGER_FOR_UPDATE(tgtype as c_int) != 0
        && TRIGGER_USES_TRANSITION_TABLE((*trigger).tgnewtable);
    (*trigdesc).trig_delete_old_table |= TRIGGER_FOR_DELETE(tgtype as c_int) != 0
        && TRIGGER_USES_TRANSITION_TABLE((*trigger).tgoldtable);
}

/*
 * Copy a TriggerDesc data structure.
 *
 * The copy is allocated in the current memory context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CopyTriggerDesc(trigdesc: *mut TriggerDesc) -> *mut TriggerDesc {
    let newdesc: *mut TriggerDesc;
    let mut trigger: *mut Trigger;
    let mut i: c_int;

    if trigdesc.is_null() || (*trigdesc).numtriggers <= 0 {
        return null_mut();
    }

    newdesc = palloc_object::<TriggerDesc>();
    memcpy(newdesc.cast(), trigdesc.cast(), size_of::<TriggerDesc>());

    trigger = palloc(((*trigdesc).numtriggers as Size).wrapping_mul(size_of::<Trigger>()))
        as *mut Trigger;
    memcpy(
        trigger.cast(),
        (*trigdesc).triggers.cast(),
        ((*trigdesc).numtriggers as Size).wrapping_mul(size_of::<Trigger>()),
    );
    (*newdesc).triggers = trigger;

    i = 0;
    while i < (*trigdesc).numtriggers {
        (*trigger).tgname = pstrdup((*trigger).tgname);
        if (*trigger).tgnattr > 0 {
            let newattr: *mut int16;

            newattr = palloc(((*trigger).tgnattr as c_int as Size).wrapping_mul(size_of::<int16>()))
                as *mut int16;
            memcpy(
                newattr.cast(),
                (*trigger).tgattr.cast(),
                ((*trigger).tgnattr as c_int as Size).wrapping_mul(size_of::<int16>()),
            );
            (*trigger).tgattr = newattr;
        }
        if (*trigger).tgnargs > 0 {
            let newargs: *mut *mut c_char;
            let mut j: int16;

            newargs = palloc(
                ((*trigger).tgnargs as c_int as Size).wrapping_mul(size_of::<*mut c_char>()),
            ) as *mut *mut c_char;
            j = 0;
            while j < (*trigger).tgnargs {
                *newargs.offset(j as isize) = pstrdup(*(*trigger).tgargs.offset(j as isize));
                j += 1;
            }
            (*trigger).tgargs = newargs;
        }
        if !(*trigger).tgqual.is_null() {
            (*trigger).tgqual = pstrdup((*trigger).tgqual);
        }
        if !(*trigger).tgoldtable.is_null() {
            (*trigger).tgoldtable = pstrdup((*trigger).tgoldtable);
        }
        if !(*trigger).tgnewtable.is_null() {
            (*trigger).tgnewtable = pstrdup((*trigger).tgnewtable);
        }
        trigger = trigger.add(1);
        i += 1;
    }

    newdesc
}

/*
 * Free a TriggerDesc data structure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FreeTriggerDesc(trigdesc: *mut TriggerDesc) {
    let mut trigger: *mut Trigger;
    let mut i: c_int;

    if trigdesc.is_null() {
        return;
    }

    trigger = (*trigdesc).triggers;
    i = 0;
    while i < (*trigdesc).numtriggers {
        pfree((*trigger).tgname.cast());
        if (*trigger).tgnattr > 0 {
            pfree((*trigger).tgattr.cast());
        }
        if (*trigger).tgnargs > 0 {
            /* while (--(trigger->tgnargs) >= 0): tgnargs ends at -1 */
            loop {
                (*trigger).tgnargs -= 1;
                if (*trigger).tgnargs < 0 {
                    break;
                }
                pfree((*(*trigger).tgargs.offset((*trigger).tgnargs as isize)).cast());
            }
            pfree((*trigger).tgargs.cast());
        }
        if !(*trigger).tgqual.is_null() {
            pfree((*trigger).tgqual.cast());
        }
        if !(*trigger).tgoldtable.is_null() {
            pfree((*trigger).tgoldtable.cast());
        }
        if !(*trigger).tgnewtable.is_null() {
            pfree((*trigger).tgnewtable.cast());
        }
        trigger = trigger.add(1);
        i += 1;
    }
    pfree((*trigdesc).triggers.cast());
    pfree(trigdesc.cast());
}

/*
 * Compare two TriggerDesc structures for logical equality.
 */
#[cfg(NOT_USED)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn equalTriggerDescs(
    trigdesc1: *mut TriggerDesc,
    trigdesc2: *mut TriggerDesc,
) -> bool {
    let mut i: c_int;
    let mut j: c_int;

    /*
     * We need not examine the hint flags, just the trigger array itself; if
     * we have the same triggers with the same types, the flags should match.
     *
     * As of 7.3 we assume trigger set ordering is significant in the
     * comparison; so we just compare corresponding slots of the two sets.
     *
     * Note: comparing the stringToNode forms of the WHEN clauses means that
     * parse column locations will affect the result.  This is okay as long as
     * this function is only used for detecting exact equality, as for example
     * in checking for staleness of a cache entry.
     */
    if !trigdesc1.is_null() {
        if trigdesc2.is_null() {
            return false;
        }
        if (*trigdesc1).numtriggers != (*trigdesc2).numtriggers {
            return false;
        }
        i = 0;
        while i < (*trigdesc1).numtriggers {
            let trig1: *mut Trigger = (*trigdesc1).triggers.offset(i as isize);
            let trig2: *mut Trigger = (*trigdesc2).triggers.offset(i as isize);

            if (*trig1).tgoid != (*trig2).tgoid {
                return false;
            }
            if strcmp((*trig1).tgname, (*trig2).tgname) != 0 {
                return false;
            }
            if (*trig1).tgfoid != (*trig2).tgfoid {
                return false;
            }
            if (*trig1).tgtype != (*trig2).tgtype {
                return false;
            }
            if (*trig1).tgenabled != (*trig2).tgenabled {
                return false;
            }
            if (*trig1).tgisinternal != (*trig2).tgisinternal {
                return false;
            }
            if (*trig1).tgisclone != (*trig2).tgisclone {
                return false;
            }
            if (*trig1).tgconstrrelid != (*trig2).tgconstrrelid {
                return false;
            }
            if (*trig1).tgconstrindid != (*trig2).tgconstrindid {
                return false;
            }
            if (*trig1).tgconstraint != (*trig2).tgconstraint {
                return false;
            }
            if (*trig1).tgdeferrable != (*trig2).tgdeferrable {
                return false;
            }
            if (*trig1).tginitdeferred != (*trig2).tginitdeferred {
                return false;
            }
            if (*trig1).tgnargs != (*trig2).tgnargs {
                return false;
            }
            if (*trig1).tgnattr != (*trig2).tgnattr {
                return false;
            }
            if (*trig1).tgnattr > 0
                && pg_sys::libc::memcmp(
                    (*trig1).tgattr.cast(),
                    (*trig2).tgattr.cast(),
                    ((*trig1).tgnattr as c_int as Size).wrapping_mul(size_of::<int16>()),
                ) != 0
            {
                return false;
            }
            j = 0;
            while j < (*trig1).tgnargs as c_int {
                if strcmp(
                    *(*trig1).tgargs.offset(j as isize),
                    *(*trig2).tgargs.offset(j as isize),
                ) != 0
                {
                    return false;
                }
                j += 1;
            }
            if (*trig1).tgqual.is_null() && (*trig2).tgqual.is_null() {
                /* ok */
            } else if (*trig1).tgqual.is_null() || (*trig2).tgqual.is_null() {
                return false;
            } else if strcmp((*trig1).tgqual, (*trig2).tgqual) != 0 {
                return false;
            }
            if (*trig1).tgoldtable.is_null() && (*trig2).tgoldtable.is_null() {
                /* ok */
            } else if (*trig1).tgoldtable.is_null() || (*trig2).tgoldtable.is_null() {
                return false;
            } else if strcmp((*trig1).tgoldtable, (*trig2).tgoldtable) != 0 {
                return false;
            }
            if (*trig1).tgnewtable.is_null() && (*trig2).tgnewtable.is_null() {
                /* ok */
            } else if (*trig1).tgnewtable.is_null() || (*trig2).tgnewtable.is_null() {
                return false;
            } else if strcmp((*trig1).tgnewtable, (*trig2).tgnewtable) != 0 {
                return false;
            }
            i += 1;
        }
    } else if !trigdesc2.is_null() {
        return false;
    }
    true
}

/*
 * Check if there is a row-level trigger with transition tables that prevents
 * a table from becoming an inheritance child or partition.  Return the name
 * of the first such incompatible trigger, or NULL if there is none.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FindTriggerIncompatibleWithInheritance(
    trigdesc: *mut TriggerDesc,
) -> *const c_char {
    if !trigdesc.is_null() {
        let mut i: c_int;

        i = 0;
        while i < (*trigdesc).numtriggers {
            let trigger: *mut Trigger = (*trigdesc).triggers.offset(i as isize);

            if TRIGGER_FOR_ROW((*trigger).tgtype as c_int) == 0 {
                i += 1;
                continue;
            }
            if !(*trigger).tgoldtable.is_null() || !(*trigger).tgnewtable.is_null() {
                return (*trigger).tgname;
            }
            i += 1;
        }
    }

    null_mut()
}

/*
 * Call a trigger function.
 *
 *		trigdata: trigger descriptor.
 *		tgindx: trigger's index in finfo and instr arrays.
 *		finfo: array of cached trigger function call information.
 *		instr: optional array of EXPLAIN ANALYZE instrumentation state.
 *		per_tuple_context: memory context to execute the function in.
 *
 * Returns the tuple (or NULL) as returned by the function.
 */
unsafe fn ExecCallTriggerFunc(
    trigdata: *mut TriggerData,
    tgindx: c_int,
    mut finfo: *mut FmgrInfo,
    instr: *mut TriggerInstrumentation,
    per_tuple_context: MemoryContext,
) -> HeapTuple {
    pg_func!(ExecCallTriggerFunc);
    LOCAL_FCINFO!(fcinfo, 0);
    let mut fcusage = MaybeUninit::<PgStat_FunctionCallUsage>::uninit();
    /* assigned in the PG_TRY body: an initializer, which the C's lacks */
    let mut result: Datum = 0;
    let oldContext: MemoryContext;

    /*
     * Protect against code paths that may fail to initialize transition table
     * info.
     */
    Assert!(
        ((TRIGGER_FIRED_BY_INSERT((*trigdata).tg_event)
            || TRIGGER_FIRED_BY_UPDATE((*trigdata).tg_event)
            || TRIGGER_FIRED_BY_DELETE((*trigdata).tg_event))
            && TRIGGER_FIRED_AFTER((*trigdata).tg_event)
            && ((*trigdata).tg_event & AFTER_TRIGGER_DEFERRABLE as TriggerEvent) == 0
            && ((*trigdata).tg_event & AFTER_TRIGGER_INITDEFERRED as TriggerEvent) == 0)
            || ((*trigdata).tg_oldtable.is_null() && (*trigdata).tg_newtable.is_null())
    );

    finfo = finfo.offset(tgindx as isize);

    /*
     * We cache fmgr lookup info, to avoid making the lookup again on each
     * call.
     */
    if (*finfo).fn_oid == InvalidOid {
        fmgr_info((*(*trigdata).tg_trigger).tgfoid, finfo);
    }

    Assert!((*finfo).fn_oid == (*(*trigdata).tg_trigger).tgfoid);

    /*
     * If doing EXPLAIN ANALYZE, start charging time to this trigger.
     */
    if !instr.is_null() {
        InstrStartTrigger(instr.offset(tgindx as isize));
    }

    /*
     * Do the function evaluation in the per-tuple memory context, so that
     * leaked memory will be reclaimed once per tuple. Note in particular that
     * any new tuple created by the trigger function will live till the end of
     * the tuple cycle.
     */
    oldContext = MemoryContextSwitchTo(per_tuple_context);

    /*
     * Call the function, passing no arguments but setting a context.
     */
    InitFunctionCallInfoData(
        fcinfo,
        finfo,
        0,
        InvalidOid,
        trigdata as *mut Node,
        null_mut(),
    );

    pgstat_init_function_usage(fcinfo, fcusage.as_mut_ptr());

    /* bounded by the stack depth: each level is a nested call of this */
    MyTriggerDepth += 1;
    let mut pg_try = PG_TRY(|| {
        result = FunctionCallInvoke(fcinfo);
    });
    PG_FINALLY(&mut pg_try);
    {
        MyTriggerDepth -= 1;
    }
    PG_END_TRY(pg_try);

    pgstat_end_function_usage(fcusage.as_mut_ptr(), true);

    MemoryContextSwitchTo(oldContext);

    /*
     * Trigger protocol allows function to return a null pointer, but NOT to
     * set the isnull result flag.
     */
    if (*fcinfo).isnull {
        ereport!(
            ERROR,
            errcode(ERRCODE_E_R_I_E_TRIGGER_PROTOCOL_VIOLATED),
            errmsg!(
                "trigger function %u returned null value",
                (*(*fcinfo).flinfo).fn_oid
            )
        );
    }

    /*
     * If doing EXPLAIN ANALYZE, stop charging time to this trigger, and count
     * the firing of the trigger.
     */
    if !instr.is_null() {
        InstrStopTrigger(instr.offset(tgindx as isize), 1);
    }

    DatumGetPointer(result) as HeapTuple
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBSInsertTriggers(estate: *mut EState, relinfo: *mut ResultRelInfo) {
    pg_func!(ExecBSInsertTriggers);
    let trigdesc: *mut TriggerDesc;
    let mut i: c_int;
    let mut LocTriggerData: TriggerData = zeroed(); /* = {0} */

    trigdesc = (*relinfo).ri_TrigDesc;

    if trigdesc.is_null() {
        return;
    }
    if !(*trigdesc).trig_insert_before_statement {
        return;
    }

    /* no-op if we already fired BS triggers in this context */
    if before_stmt_triggers_fired(RelationGetRelid((*relinfo).ri_RelationDesc), CMD_INSERT) {
        return;
    }

    LocTriggerData.type_ = T_TriggerData;
    LocTriggerData.tg_event = (TRIGGER_EVENT_INSERT | TRIGGER_EVENT_BEFORE) as TriggerEvent;
    LocTriggerData.tg_relation = (*relinfo).ri_RelationDesc;
    i = 0;
    while i < (*trigdesc).numtriggers {
        let trigger: *mut Trigger = (*trigdesc).triggers.offset(i as isize);
        let newtuple: HeapTuple;

        if !TRIGGER_TYPE_MATCHES(
            (*trigger).tgtype as c_int,
            TRIGGER_TYPE_STATEMENT,
            TRIGGER_TYPE_BEFORE,
            TRIGGER_TYPE_INSERT,
        ) {
            i += 1;
            continue;
        }
        if !TriggerEnabled(
            estate,
            relinfo,
            trigger,
            LocTriggerData.tg_event,
            null_mut(),
            null_mut(),
            null_mut(),
        ) {
            i += 1;
            continue;
        }

        LocTriggerData.tg_trigger = trigger;
        newtuple = ExecCallTriggerFunc(
            &raw mut LocTriggerData,
            i,
            (*relinfo).ri_TrigFunctions,
            (*relinfo).ri_TrigInstrument,
            GetPerTupleMemoryContext(estate),
        );

        if !newtuple.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_E_R_I_E_TRIGGER_PROTOCOL_VIOLATED),
                errmsg!("BEFORE STATEMENT trigger cannot return a value")
            );
        }
        i += 1;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecASInsertTriggers(
    estate: *mut EState,
    relinfo: *mut ResultRelInfo,
    transition_capture: *mut TransitionCaptureState,
) {
    let trigdesc: *mut TriggerDesc = (*relinfo).ri_TrigDesc;

    if !trigdesc.is_null() && (*trigdesc).trig_insert_after_statement {
        AfterTriggerSaveEvent(
            estate,
            relinfo,
            null_mut(),
            null_mut(),
            TRIGGER_EVENT_INSERT,
            false,
            null_mut(),
            null_mut(),
            NIL,
            null_mut(),
            transition_capture,
            false,
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBRInsertTriggers(
    estate: *mut EState,
    relinfo: *mut ResultRelInfo,
    slot: *mut TupleTableSlot,
) -> bool {
    pg_func!(ExecBRInsertTriggers);
    let trigdesc: *mut TriggerDesc = (*relinfo).ri_TrigDesc;
    let mut newtuple: HeapTuple = null_mut();
    let mut should_free: bool = false; /* uninitialized in the C */
    let mut LocTriggerData: TriggerData = zeroed(); /* = {0} */
    let mut i: c_int;

    LocTriggerData.type_ = T_TriggerData;
    LocTriggerData.tg_event =
        (TRIGGER_EVENT_INSERT | TRIGGER_EVENT_ROW | TRIGGER_EVENT_BEFORE) as TriggerEvent;
    LocTriggerData.tg_relation = (*relinfo).ri_RelationDesc;
    i = 0;
    while i < (*trigdesc).numtriggers {
        let trigger: *mut Trigger = (*trigdesc).triggers.offset(i as isize);
        let oldtuple: HeapTuple;

        if !TRIGGER_TYPE_MATCHES(
            (*trigger).tgtype as c_int,
            TRIGGER_TYPE_ROW,
            TRIGGER_TYPE_BEFORE,
            TRIGGER_TYPE_INSERT,
        ) {
            i += 1;
            continue;
        }
        if !TriggerEnabled(
            estate,
            relinfo,
            trigger,
            LocTriggerData.tg_event,
            null_mut(),
            null_mut(),
            slot,
        ) {
            i += 1;
            continue;
        }

        if newtuple.is_null() {
            newtuple = ExecFetchSlotHeapTuple(slot, true, &raw mut should_free);
        }

        LocTriggerData.tg_trigslot = slot;
        oldtuple = newtuple;
        LocTriggerData.tg_trigtuple = oldtuple;
        LocTriggerData.tg_trigger = trigger;
        newtuple = ExecCallTriggerFunc(
            &raw mut LocTriggerData,
            i,
            (*relinfo).ri_TrigFunctions,
            (*relinfo).ri_TrigInstrument,
            GetPerTupleMemoryContext(estate),
        );
        if newtuple.is_null() {
            if should_free {
                heap_freetuple(oldtuple);
            }
            return false; /* "do nothing" */
        } else if newtuple != oldtuple {
            newtuple = check_modified_virtual_generated(
                RelationGetDescr((*relinfo).ri_RelationDesc),
                newtuple,
            );

            ExecForceStoreHeapTuple(newtuple, slot, false);

            /*
             * After a tuple in a partition goes through a trigger, the user
             * could have changed the partition key enough that the tuple no
             * longer fits the partition.  Verify that.
             */
            if (*trigger).tgisclone && !ExecPartitionCheck(relinfo, slot, estate, false) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "moving row to another partition during a BEFORE FOR EACH ROW trigger is not supported"
                    ),
                    errdetail!(
                        "Before executing trigger \"%s\", the row was to be in partition \"%s.%s\".",
                        (*trigger).tgname,
                        get_namespace_name(RelationGetNamespace((*relinfo).ri_RelationDesc)),
                        RelationGetRelationName((*relinfo).ri_RelationDesc)
                    )
                );
            }

            if should_free {
                heap_freetuple(oldtuple);
            }

            /* signal tuple should be re-fetched if used */
            newtuple = null_mut();
        }
        i += 1;
    }

    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecARInsertTriggers(
    estate: *mut EState,
    relinfo: *mut ResultRelInfo,
    slot: *mut TupleTableSlot,
    recheckIndexes: *mut List,
    transition_capture: *mut TransitionCaptureState,
) {
    pg_func!(ExecARInsertTriggers);
    let trigdesc: *mut TriggerDesc = (*relinfo).ri_TrigDesc;

    if !(*relinfo).ri_FdwRoutine.is_null()
        && !transition_capture.is_null()
        && (*transition_capture).tcs_insert_new_table
    {
        Assert!(!(*relinfo).ri_RootResultRelInfo.is_null());
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot collect transition tuples from child foreign tables")
        );
    }

    if (!trigdesc.is_null() && (*trigdesc).trig_insert_after_row)
        || (!transition_capture.is_null() && (*transition_capture).tcs_insert_new_table)
    {
        AfterTriggerSaveEvent(
            estate,
            relinfo,
            null_mut(),
            null_mut(),
            TRIGGER_EVENT_INSERT,
            true,
            null_mut(),
            slot,
            recheckIndexes,
            null_mut(),
            transition_capture,
            false,
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecIRInsertTriggers(
    estate: *mut EState,
    relinfo: *mut ResultRelInfo,
    slot: *mut TupleTableSlot,
) -> bool {
    let trigdesc: *mut TriggerDesc = (*relinfo).ri_TrigDesc;
    let mut newtuple: HeapTuple = null_mut();
    let mut should_free: bool = false; /* uninitialized in the C */
    let mut LocTriggerData: TriggerData = zeroed(); /* = {0} */
    let mut i: c_int;

    LocTriggerData.type_ = T_TriggerData;
    LocTriggerData.tg_event =
        (TRIGGER_EVENT_INSERT | TRIGGER_EVENT_ROW | TRIGGER_EVENT_INSTEAD) as TriggerEvent;
    LocTriggerData.tg_relation = (*relinfo).ri_RelationDesc;
    i = 0;
    while i < (*trigdesc).numtriggers {
        let trigger: *mut Trigger = (*trigdesc).triggers.offset(i as isize);
        let oldtuple: HeapTuple;

        if !TRIGGER_TYPE_MATCHES(
            (*trigger).tgtype as c_int,
            TRIGGER_TYPE_ROW,
            TRIGGER_TYPE_INSTEAD,
            TRIGGER_TYPE_INSERT,
        ) {
            i += 1;
            continue;
        }
        if !TriggerEnabled(
            estate,
            relinfo,
            trigger,
            LocTriggerData.tg_event,
            null_mut(),
            null_mut(),
            slot,
        ) {
            i += 1;
            continue;
        }

        if newtuple.is_null() {
            newtuple = ExecFetchSlotHeapTuple(slot, true, &raw mut should_free);
        }

        LocTriggerData.tg_trigslot = slot;
        oldtuple = newtuple;
        LocTriggerData.tg_trigtuple = oldtuple;
        LocTriggerData.tg_trigger = trigger;
        newtuple = ExecCallTriggerFunc(
            &raw mut LocTriggerData,
            i,
            (*relinfo).ri_TrigFunctions,
            (*relinfo).ri_TrigInstrument,
            GetPerTupleMemoryContext(estate),
        );
        if newtuple.is_null() {
            if should_free {
                heap_freetuple(oldtuple);
            }
            return false; /* "do nothing" */
        } else if newtuple != oldtuple {
            ExecForceStoreHeapTuple(newtuple, slot, false);

            if should_free {
                heap_freetuple(oldtuple);
            }

            /* signal tuple should be re-fetched if used */
            newtuple = null_mut();
        }
        i += 1;
    }

    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBSDeleteTriggers(estate: *mut EState, relinfo: *mut ResultRelInfo) {
    pg_func!(ExecBSDeleteTriggers);
    let trigdesc: *mut TriggerDesc;
    let mut i: c_int;
    let mut LocTriggerData: TriggerData = zeroed(); /* = {0} */

    trigdesc = (*relinfo).ri_TrigDesc;

    if trigdesc.is_null() {
        return;
    }
    if !(*trigdesc).trig_delete_before_statement {
        return;
    }

    /* no-op if we already fired BS triggers in this context */
    if before_stmt_triggers_fired(RelationGetRelid((*relinfo).ri_RelationDesc), CMD_DELETE) {
        return;
    }

    LocTriggerData.type_ = T_TriggerData;
    LocTriggerData.tg_event = (TRIGGER_EVENT_DELETE | TRIGGER_EVENT_BEFORE) as TriggerEvent;
    LocTriggerData.tg_relation = (*relinfo).ri_RelationDesc;
    i = 0;
    while i < (*trigdesc).numtriggers {
        let trigger: *mut Trigger = (*trigdesc).triggers.offset(i as isize);
        let newtuple: HeapTuple;

        if !TRIGGER_TYPE_MATCHES(
            (*trigger).tgtype as c_int,
            TRIGGER_TYPE_STATEMENT,
            TRIGGER_TYPE_BEFORE,
            TRIGGER_TYPE_DELETE,
        ) {
            i += 1;
            continue;
        }
        if !TriggerEnabled(
            estate,
            relinfo,
            trigger,
            LocTriggerData.tg_event,
            null_mut(),
            null_mut(),
            null_mut(),
        ) {
            i += 1;
            continue;
        }

        LocTriggerData.tg_trigger = trigger;
        newtuple = ExecCallTriggerFunc(
            &raw mut LocTriggerData,
            i,
            (*relinfo).ri_TrigFunctions,
            (*relinfo).ri_TrigInstrument,
            GetPerTupleMemoryContext(estate),
        );

        if !newtuple.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_E_R_I_E_TRIGGER_PROTOCOL_VIOLATED),
                errmsg!("BEFORE STATEMENT trigger cannot return a value")
            );
        }
        i += 1;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecASDeleteTriggers(
    estate: *mut EState,
    relinfo: *mut ResultRelInfo,
    transition_capture: *mut TransitionCaptureState,
) {
    let trigdesc: *mut TriggerDesc = (*relinfo).ri_TrigDesc;

    if !trigdesc.is_null() && (*trigdesc).trig_delete_after_statement {
        AfterTriggerSaveEvent(
            estate,
            relinfo,
            null_mut(),
            null_mut(),
            TRIGGER_EVENT_DELETE,
            false,
            null_mut(),
            null_mut(),
            NIL,
            null_mut(),
            transition_capture,
            false,
        );
    }
}

/*
 * Execute BEFORE ROW DELETE triggers.
 *
 * True indicates caller can proceed with the delete.  False indicates caller
 * need to suppress the delete and additionally if requested, we need to pass
 * back the concurrently updated tuple if any.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBRDeleteTriggers(
    estate: *mut EState,
    epqstate: *mut EPQState,
    relinfo: *mut ResultRelInfo,
    tupleid: ItemPointer,
    fdw_trigtuple: HeapTuple,
    epqslot: *mut *mut TupleTableSlot,
    tmresult: *mut TM_Result,
    tmfd: *mut TM_FailureData,
    is_merge_delete: bool,
) -> bool {
    let slot: *mut TupleTableSlot = ExecGetTriggerOldSlot(estate, relinfo);
    let trigdesc: *mut TriggerDesc = (*relinfo).ri_TrigDesc;
    let mut result: bool = true;
    let mut LocTriggerData: TriggerData = zeroed(); /* = {0} */
    let trigtuple: HeapTuple;
    let mut should_free: bool = false;
    let mut i: c_int;

    Assert!(HeapTupleIsValid(fdw_trigtuple) ^ ItemPointerIsValid(tupleid));
    if fdw_trigtuple.is_null() {
        let mut epqslot_candidate: *mut TupleTableSlot = null_mut();

        /*
         * Get a copy of the on-disk tuple we are planning to delete.  In
         * general, if the tuple has been concurrently updated, we should
         * recheck it using EPQ.  However, if this is a MERGE DELETE action,
         * we skip this EPQ recheck and leave it to the caller (it must do
         * additional rechecking, and might end up executing a different
         * action entirely).
         */
        if !GetTupleForTrigger(
            estate,
            epqstate,
            relinfo,
            tupleid,
            LockTupleExclusive,
            slot,
            !is_merge_delete,
            &raw mut epqslot_candidate,
            tmresult,
            tmfd,
        ) {
            return false;
        }

        /*
         * If the tuple was concurrently updated and the caller of this
         * function requested for the updated tuple, skip the trigger
         * execution.
         */
        if !epqslot_candidate.is_null() && !epqslot.is_null() {
            *epqslot = epqslot_candidate;
            return false;
        }

        trigtuple = ExecFetchSlotHeapTuple(slot, true, &raw mut should_free);
    } else {
        trigtuple = fdw_trigtuple;
        ExecForceStoreHeapTuple(trigtuple, slot, false);
    }

    LocTriggerData.type_ = T_TriggerData;
    LocTriggerData.tg_event =
        (TRIGGER_EVENT_DELETE | TRIGGER_EVENT_ROW | TRIGGER_EVENT_BEFORE) as TriggerEvent;
    LocTriggerData.tg_relation = (*relinfo).ri_RelationDesc;
    i = 0;
    while i < (*trigdesc).numtriggers {
        let newtuple: HeapTuple;
        let trigger: *mut Trigger = (*trigdesc).triggers.offset(i as isize);

        if !TRIGGER_TYPE_MATCHES(
            (*trigger).tgtype as c_int,
            TRIGGER_TYPE_ROW,
            TRIGGER_TYPE_BEFORE,
            TRIGGER_TYPE_DELETE,
        ) {
            i += 1;
            continue;
        }
        if !TriggerEnabled(
            estate,
            relinfo,
            trigger,
            LocTriggerData.tg_event,
            null_mut(),
            slot,
            null_mut(),
        ) {
            i += 1;
            continue;
        }

        LocTriggerData.tg_trigslot = slot;
        LocTriggerData.tg_trigtuple = trigtuple;
        LocTriggerData.tg_trigger = trigger;
        newtuple = ExecCallTriggerFunc(
            &raw mut LocTriggerData,
            i,
            (*relinfo).ri_TrigFunctions,
            (*relinfo).ri_TrigInstrument,
            GetPerTupleMemoryContext(estate),
        );
        if newtuple.is_null() {
            result = false; /* tell caller to suppress delete */
            break;
        }
        if newtuple != trigtuple {
            heap_freetuple(newtuple);
        }
        i += 1;
    }
    if should_free {
        heap_freetuple(trigtuple);
    }

    result
}

/*
 * Note: is_crosspart_update must be true if the DELETE is being performed
 * as part of a cross-partition update.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecARDeleteTriggers(
    estate: *mut EState,
    relinfo: *mut ResultRelInfo,
    tupleid: ItemPointer,
    fdw_trigtuple: HeapTuple,
    transition_capture: *mut TransitionCaptureState,
    is_crosspart_update: bool,
) {
    pg_func!(ExecARDeleteTriggers);
    let trigdesc: *mut TriggerDesc = (*relinfo).ri_TrigDesc;

    if !(*relinfo).ri_FdwRoutine.is_null()
        && !transition_capture.is_null()
        && (*transition_capture).tcs_delete_old_table
    {
        Assert!(!(*relinfo).ri_RootResultRelInfo.is_null());
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot collect transition tuples from child foreign tables")
        );
    }

    if (!trigdesc.is_null() && (*trigdesc).trig_delete_after_row)
        || (!transition_capture.is_null() && (*transition_capture).tcs_delete_old_table)
    {
        let slot: *mut TupleTableSlot = ExecGetTriggerOldSlot(estate, relinfo);

        Assert!(HeapTupleIsValid(fdw_trigtuple) ^ ItemPointerIsValid(tupleid));
        if fdw_trigtuple.is_null() {
            GetTupleForTrigger(
                estate,
                null_mut(),
                relinfo,
                tupleid,
                LockTupleExclusive,
                slot,
                false,
                null_mut(),
                null_mut(),
                null_mut(),
            );
        } else {
            ExecForceStoreHeapTuple(fdw_trigtuple, slot, false);
        }

        AfterTriggerSaveEvent(
            estate,
            relinfo,
            null_mut(),
            null_mut(),
            TRIGGER_EVENT_DELETE,
            true,
            slot,
            null_mut(),
            NIL,
            null_mut(),
            transition_capture,
            is_crosspart_update,
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecIRDeleteTriggers(
    estate: *mut EState,
    relinfo: *mut ResultRelInfo,
    trigtuple: HeapTuple,
) -> bool {
    let trigdesc: *mut TriggerDesc = (*relinfo).ri_TrigDesc;
    let slot: *mut TupleTableSlot = ExecGetTriggerOldSlot(estate, relinfo);
    let mut LocTriggerData: TriggerData = zeroed(); /* = {0} */
    let mut i: c_int;

    LocTriggerData.type_ = T_TriggerData;
    LocTriggerData.tg_event =
        (TRIGGER_EVENT_DELETE | TRIGGER_EVENT_ROW | TRIGGER_EVENT_INSTEAD) as TriggerEvent;
    LocTriggerData.tg_relation = (*relinfo).ri_RelationDesc;

    ExecForceStoreHeapTuple(trigtuple, slot, false);

    i = 0;
    while i < (*trigdesc).numtriggers {
        let rettuple: HeapTuple;
        let trigger: *mut Trigger = (*trigdesc).triggers.offset(i as isize);

        if !TRIGGER_TYPE_MATCHES(
            (*trigger).tgtype as c_int,
            TRIGGER_TYPE_ROW,
            TRIGGER_TYPE_INSTEAD,
            TRIGGER_TYPE_DELETE,
        ) {
            i += 1;
            continue;
        }
        if !TriggerEnabled(
            estate,
            relinfo,
            trigger,
            LocTriggerData.tg_event,
            null_mut(),
            slot,
            null_mut(),
        ) {
            i += 1;
            continue;
        }

        LocTriggerData.tg_trigslot = slot;
        LocTriggerData.tg_trigtuple = trigtuple;
        LocTriggerData.tg_trigger = trigger;
        rettuple = ExecCallTriggerFunc(
            &raw mut LocTriggerData,
            i,
            (*relinfo).ri_TrigFunctions,
            (*relinfo).ri_TrigInstrument,
            GetPerTupleMemoryContext(estate),
        );
        if rettuple.is_null() {
            return false; /* Delete was suppressed */
        }
        if rettuple != trigtuple {
            heap_freetuple(rettuple);
        }
        i += 1;
    }
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBSUpdateTriggers(estate: *mut EState, relinfo: *mut ResultRelInfo) {
    pg_func!(ExecBSUpdateTriggers);
    let trigdesc: *mut TriggerDesc;
    let mut i: c_int;
    let mut LocTriggerData: TriggerData = zeroed(); /* = {0} */
    let updatedCols: *mut Bitmapset;

    trigdesc = (*relinfo).ri_TrigDesc;

    if trigdesc.is_null() {
        return;
    }
    if !(*trigdesc).trig_update_before_statement {
        return;
    }

    /* no-op if we already fired BS triggers in this context */
    if before_stmt_triggers_fired(RelationGetRelid((*relinfo).ri_RelationDesc), CMD_UPDATE) {
        return;
    }

    /* statement-level triggers operate on the parent table */
    Assert!((*relinfo).ri_RootResultRelInfo.is_null());

    updatedCols = ExecGetAllUpdatedCols(relinfo, estate);

    LocTriggerData.type_ = T_TriggerData;
    LocTriggerData.tg_event = (TRIGGER_EVENT_UPDATE | TRIGGER_EVENT_BEFORE) as TriggerEvent;
    LocTriggerData.tg_relation = (*relinfo).ri_RelationDesc;
    LocTriggerData.tg_updatedcols = updatedCols;
    i = 0;
    while i < (*trigdesc).numtriggers {
        let trigger: *mut Trigger = (*trigdesc).triggers.offset(i as isize);
        let newtuple: HeapTuple;

        if !TRIGGER_TYPE_MATCHES(
            (*trigger).tgtype as c_int,
            TRIGGER_TYPE_STATEMENT,
            TRIGGER_TYPE_BEFORE,
            TRIGGER_TYPE_UPDATE,
        ) {
            i += 1;
            continue;
        }
        if !TriggerEnabled(
            estate,
            relinfo,
            trigger,
            LocTriggerData.tg_event,
            updatedCols,
            null_mut(),
            null_mut(),
        ) {
            i += 1;
            continue;
        }

        LocTriggerData.tg_trigger = trigger;
        newtuple = ExecCallTriggerFunc(
            &raw mut LocTriggerData,
            i,
            (*relinfo).ri_TrigFunctions,
            (*relinfo).ri_TrigInstrument,
            GetPerTupleMemoryContext(estate),
        );

        if !newtuple.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_E_R_I_E_TRIGGER_PROTOCOL_VIOLATED),
                errmsg!("BEFORE STATEMENT trigger cannot return a value")
            );
        }
        i += 1;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecASUpdateTriggers(
    estate: *mut EState,
    relinfo: *mut ResultRelInfo,
    transition_capture: *mut TransitionCaptureState,
) {
    let trigdesc: *mut TriggerDesc = (*relinfo).ri_TrigDesc;

    /* statement-level triggers operate on the parent table */
    Assert!((*relinfo).ri_RootResultRelInfo.is_null());

    if !trigdesc.is_null() && (*trigdesc).trig_update_after_statement {
        AfterTriggerSaveEvent(
            estate,
            relinfo,
            null_mut(),
            null_mut(),
            TRIGGER_EVENT_UPDATE,
            false,
            null_mut(),
            null_mut(),
            NIL,
            ExecGetAllUpdatedCols(relinfo, estate),
            transition_capture,
            false,
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBRUpdateTriggers(
    estate: *mut EState,
    epqstate: *mut EPQState,
    relinfo: *mut ResultRelInfo,
    tupleid: ItemPointer,
    fdw_trigtuple: HeapTuple,
    newslot: *mut TupleTableSlot,
    tmresult: *mut TM_Result,
    tmfd: *mut TM_FailureData,
    is_merge_update: bool,
) -> bool {
    let trigdesc: *mut TriggerDesc = (*relinfo).ri_TrigDesc;
    let oldslot: *mut TupleTableSlot = ExecGetTriggerOldSlot(estate, relinfo);
    let mut newtuple: HeapTuple = null_mut();
    let trigtuple: HeapTuple;
    let mut should_free_trig: bool = false;
    let mut should_free_new: bool = false;
    let mut LocTriggerData: TriggerData = zeroed(); /* = {0} */
    let mut i: c_int;
    let updatedCols: *mut Bitmapset;
    let lockmode: LockTupleMode;

    /* Determine lock mode to use */
    lockmode = ExecUpdateLockMode(estate, relinfo);

    Assert!(HeapTupleIsValid(fdw_trigtuple) ^ ItemPointerIsValid(tupleid));
    if fdw_trigtuple.is_null() {
        let mut epqslot_candidate: *mut TupleTableSlot = null_mut();

        /*
         * Get a copy of the on-disk tuple we are planning to update.  In
         * general, if the tuple has been concurrently updated, we should
         * recheck it using EPQ.  However, if this is a MERGE UPDATE action,
         * we skip this EPQ recheck and leave it to the caller (it must do
         * additional rechecking, and might end up executing a different
         * action entirely).
         */
        if !GetTupleForTrigger(
            estate,
            epqstate,
            relinfo,
            tupleid,
            lockmode,
            oldslot,
            !is_merge_update,
            &raw mut epqslot_candidate,
            tmresult,
            tmfd,
        ) {
            return false; /* cancel the update action */
        }

        /*
         * In READ COMMITTED isolation level it's possible that target tuple
         * was changed due to concurrent update.  In that case we have a raw
         * subplan output tuple in epqslot_candidate, and need to form a new
         * insertable tuple using ExecGetUpdateNewTuple to replace the one we
         * received in newslot.  Neither we nor our callers have any further
         * interest in the passed-in tuple, so it's okay to overwrite newslot
         * with the newer data.
         */
        if !epqslot_candidate.is_null() {
            let epqslot_clean: *mut TupleTableSlot;

            epqslot_clean = ExecGetUpdateNewTuple(relinfo, epqslot_candidate, oldslot);

            /*
             * Typically, the caller's newslot was also generated by
             * ExecGetUpdateNewTuple, so that epqslot_clean will be the same
             * slot and copying is not needed.  But do the right thing if it
             * isn't.
             */
            if unlikely(newslot != epqslot_clean) {
                ExecCopySlot(newslot, epqslot_clean);
            }

            /*
             * At this point newslot contains a virtual tuple that may
             * reference some fields of oldslot's tuple in some disk buffer.
             * If that tuple is in a different page than the original target
             * tuple, then our only pin on that buffer is oldslot's, and we're
             * about to release it.  Hence we'd better materialize newslot to
             * ensure it doesn't contain references into an unpinned buffer.
             * (We'd materialize it below anyway, but too late for safety.)
             */
            ExecMaterializeSlot(newslot);
        }

        /*
         * Here we convert oldslot to a materialized slot holding trigtuple.
         * Neither slot passed to the triggers will hold any buffer pin.
         */
        trigtuple = ExecFetchSlotHeapTuple(oldslot, true, &raw mut should_free_trig);
    } else {
        /* Put the FDW-supplied tuple into oldslot to unify the cases */
        ExecForceStoreHeapTuple(fdw_trigtuple, oldslot, false);
        trigtuple = fdw_trigtuple;
    }

    LocTriggerData.type_ = T_TriggerData;
    LocTriggerData.tg_event =
        (TRIGGER_EVENT_UPDATE | TRIGGER_EVENT_ROW | TRIGGER_EVENT_BEFORE) as TriggerEvent;
    LocTriggerData.tg_relation = (*relinfo).ri_RelationDesc;
    updatedCols = ExecGetAllUpdatedCols(relinfo, estate);
    LocTriggerData.tg_updatedcols = updatedCols;
    i = 0;
    while i < (*trigdesc).numtriggers {
        let trigger: *mut Trigger = (*trigdesc).triggers.offset(i as isize);
        let oldtuple: HeapTuple;

        if !TRIGGER_TYPE_MATCHES(
            (*trigger).tgtype as c_int,
            TRIGGER_TYPE_ROW,
            TRIGGER_TYPE_BEFORE,
            TRIGGER_TYPE_UPDATE,
        ) {
            i += 1;
            continue;
        }
        if !TriggerEnabled(
            estate,
            relinfo,
            trigger,
            LocTriggerData.tg_event,
            updatedCols,
            oldslot,
            newslot,
        ) {
            i += 1;
            continue;
        }

        if newtuple.is_null() {
            newtuple = ExecFetchSlotHeapTuple(newslot, true, &raw mut should_free_new);
        }

        LocTriggerData.tg_trigslot = oldslot;
        LocTriggerData.tg_trigtuple = trigtuple;
        oldtuple = newtuple;
        LocTriggerData.tg_newtuple = oldtuple;
        LocTriggerData.tg_newslot = newslot;
        LocTriggerData.tg_trigger = trigger;
        newtuple = ExecCallTriggerFunc(
            &raw mut LocTriggerData,
            i,
            (*relinfo).ri_TrigFunctions,
            (*relinfo).ri_TrigInstrument,
            GetPerTupleMemoryContext(estate),
        );

        if newtuple.is_null() {
            if should_free_trig {
                heap_freetuple(trigtuple);
            }
            if should_free_new {
                heap_freetuple(oldtuple);
            }
            return false; /* "do nothing" */
        } else if newtuple != oldtuple {
            newtuple = check_modified_virtual_generated(
                RelationGetDescr((*relinfo).ri_RelationDesc),
                newtuple,
            );

            ExecForceStoreHeapTuple(newtuple, newslot, false);

            /*
             * If the tuple returned by the trigger / being stored, is the old
             * row version, and the heap tuple passed to the trigger was
             * allocated locally, materialize the slot. Otherwise we might
             * free it while still referenced by the slot.
             */
            if should_free_trig && newtuple == trigtuple {
                ExecMaterializeSlot(newslot);
            }

            if should_free_new {
                heap_freetuple(oldtuple);
            }

            /* signal tuple should be re-fetched if used */
            newtuple = null_mut();
        }
        i += 1;
    }
    if should_free_trig {
        heap_freetuple(trigtuple);
    }

    true
}

/*
 * Note: 'src_partinfo' and 'dst_partinfo', when non-NULL, refer to the source
 * and destination partitions, respectively, of a cross-partition update of
 * the root partitioned table mentioned in the query, given by 'relinfo'.
 * 'tupleid' in that case refers to the ctid of the "old" tuple in the source
 * partition, and 'newslot' contains the "new" tuple in the destination
 * partition.  This interface allows to support the requirements of
 * ExecCrossPartitionUpdateForeignKey(); is_crosspart_update must be true in
 * that case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecARUpdateTriggers(
    estate: *mut EState,
    relinfo: *mut ResultRelInfo,
    src_partinfo: *mut ResultRelInfo,
    dst_partinfo: *mut ResultRelInfo,
    tupleid: ItemPointer,
    fdw_trigtuple: HeapTuple,
    newslot: *mut TupleTableSlot,
    recheckIndexes: *mut List,
    transition_capture: *mut TransitionCaptureState,
    is_crosspart_update: bool,
) {
    pg_func!(ExecARUpdateTriggers);
    let trigdesc: *mut TriggerDesc = (*relinfo).ri_TrigDesc;

    if !(*relinfo).ri_FdwRoutine.is_null()
        && !transition_capture.is_null()
        && ((*transition_capture).tcs_update_old_table
            || (*transition_capture).tcs_update_new_table)
    {
        Assert!(!(*relinfo).ri_RootResultRelInfo.is_null());
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot collect transition tuples from child foreign tables")
        );
    }

    if (!trigdesc.is_null() && (*trigdesc).trig_update_after_row)
        || (!transition_capture.is_null()
            && ((*transition_capture).tcs_update_old_table
                || (*transition_capture).tcs_update_new_table))
    {
        /*
         * Note: if the UPDATE is converted into a DELETE+INSERT as part of
         * update-partition-key operation, then this function is also called
         * separately for DELETE and INSERT to capture transition table rows.
         * In such case, either old tuple or new tuple can be NULL.
         */
        let oldslot: *mut TupleTableSlot;
        let tupsrc: *mut ResultRelInfo;

        Assert!((!src_partinfo.is_null() && !dst_partinfo.is_null()) || !is_crosspart_update);

        tupsrc = if !src_partinfo.is_null() {
            src_partinfo
        } else {
            relinfo
        };
        oldslot = ExecGetTriggerOldSlot(estate, tupsrc);

        if fdw_trigtuple.is_null() && ItemPointerIsValid(tupleid) {
            GetTupleForTrigger(
                estate,
                null_mut(),
                tupsrc,
                tupleid,
                LockTupleExclusive,
                oldslot,
                false,
                null_mut(),
                null_mut(),
                null_mut(),
            );
        } else if !fdw_trigtuple.is_null() {
            ExecForceStoreHeapTuple(fdw_trigtuple, oldslot, false);
        } else {
            ExecClearTuple(oldslot);
        }

        AfterTriggerSaveEvent(
            estate,
            relinfo,
            src_partinfo,
            dst_partinfo,
            TRIGGER_EVENT_UPDATE,
            true,
            oldslot,
            newslot,
            recheckIndexes,
            ExecGetAllUpdatedCols(relinfo, estate),
            transition_capture,
            is_crosspart_update,
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecIRUpdateTriggers(
    estate: *mut EState,
    relinfo: *mut ResultRelInfo,
    trigtuple: HeapTuple,
    newslot: *mut TupleTableSlot,
) -> bool {
    let trigdesc: *mut TriggerDesc = (*relinfo).ri_TrigDesc;
    let oldslot: *mut TupleTableSlot = ExecGetTriggerOldSlot(estate, relinfo);
    let mut newtuple: HeapTuple = null_mut();
    let mut should_free: bool = false; /* uninitialized in the C */
    let mut LocTriggerData: TriggerData = zeroed(); /* = {0} */
    let mut i: c_int;

    LocTriggerData.type_ = T_TriggerData;
    LocTriggerData.tg_event =
        (TRIGGER_EVENT_UPDATE | TRIGGER_EVENT_ROW | TRIGGER_EVENT_INSTEAD) as TriggerEvent;
    LocTriggerData.tg_relation = (*relinfo).ri_RelationDesc;

    ExecForceStoreHeapTuple(trigtuple, oldslot, false);

    i = 0;
    while i < (*trigdesc).numtriggers {
        let trigger: *mut Trigger = (*trigdesc).triggers.offset(i as isize);
        let oldtuple: HeapTuple;

        if !TRIGGER_TYPE_MATCHES(
            (*trigger).tgtype as c_int,
            TRIGGER_TYPE_ROW,
            TRIGGER_TYPE_INSTEAD,
            TRIGGER_TYPE_UPDATE,
        ) {
            i += 1;
            continue;
        }
        if !TriggerEnabled(
            estate,
            relinfo,
            trigger,
            LocTriggerData.tg_event,
            null_mut(),
            oldslot,
            newslot,
        ) {
            i += 1;
            continue;
        }

        if newtuple.is_null() {
            newtuple = ExecFetchSlotHeapTuple(newslot, true, &raw mut should_free);
        }

        LocTriggerData.tg_trigslot = oldslot;
        LocTriggerData.tg_trigtuple = trigtuple;
        LocTriggerData.tg_newslot = newslot;
        oldtuple = newtuple;
        LocTriggerData.tg_newtuple = oldtuple;

        LocTriggerData.tg_trigger = trigger;
        newtuple = ExecCallTriggerFunc(
            &raw mut LocTriggerData,
            i,
            (*relinfo).ri_TrigFunctions,
            (*relinfo).ri_TrigInstrument,
            GetPerTupleMemoryContext(estate),
        );
        if newtuple.is_null() {
            return false; /* "do nothing" */
        } else if newtuple != oldtuple {
            ExecForceStoreHeapTuple(newtuple, newslot, false);

            if should_free {
                heap_freetuple(oldtuple);
            }

            /* signal tuple should be re-fetched if used */
            newtuple = null_mut();
        }
        i += 1;
    }

    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBSTruncateTriggers(estate: *mut EState, relinfo: *mut ResultRelInfo) {
    pg_func!(ExecBSTruncateTriggers);
    let trigdesc: *mut TriggerDesc;
    let mut i: c_int;
    let mut LocTriggerData: TriggerData = zeroed(); /* = {0} */

    trigdesc = (*relinfo).ri_TrigDesc;

    if trigdesc.is_null() {
        return;
    }
    if !(*trigdesc).trig_truncate_before_statement {
        return;
    }

    LocTriggerData.type_ = T_TriggerData;
    LocTriggerData.tg_event = (TRIGGER_EVENT_TRUNCATE | TRIGGER_EVENT_BEFORE) as TriggerEvent;
    LocTriggerData.tg_relation = (*relinfo).ri_RelationDesc;

    i = 0;
    while i < (*trigdesc).numtriggers {
        let trigger: *mut Trigger = (*trigdesc).triggers.offset(i as isize);
        let newtuple: HeapTuple;

        if !TRIGGER_TYPE_MATCHES(
            (*trigger).tgtype as c_int,
            TRIGGER_TYPE_STATEMENT,
            TRIGGER_TYPE_BEFORE,
            TRIGGER_TYPE_TRUNCATE,
        ) {
            i += 1;
            continue;
        }
        if !TriggerEnabled(
            estate,
            relinfo,
            trigger,
            LocTriggerData.tg_event,
            null_mut(),
            null_mut(),
            null_mut(),
        ) {
            i += 1;
            continue;
        }

        LocTriggerData.tg_trigger = trigger;
        newtuple = ExecCallTriggerFunc(
            &raw mut LocTriggerData,
            i,
            (*relinfo).ri_TrigFunctions,
            (*relinfo).ri_TrigInstrument,
            GetPerTupleMemoryContext(estate),
        );

        if !newtuple.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_E_R_I_E_TRIGGER_PROTOCOL_VIOLATED),
                errmsg!("BEFORE STATEMENT trigger cannot return a value")
            );
        }
        i += 1;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecASTruncateTriggers(estate: *mut EState, relinfo: *mut ResultRelInfo) {
    let trigdesc: *mut TriggerDesc = (*relinfo).ri_TrigDesc;

    if !trigdesc.is_null() && (*trigdesc).trig_truncate_after_statement {
        AfterTriggerSaveEvent(
            estate,
            relinfo,
            null_mut(),
            null_mut(),
            TRIGGER_EVENT_TRUNCATE,
            false,
            null_mut(),
            null_mut(),
            NIL,
            null_mut(),
            null_mut(),
            false,
        );
    }
}

/*
 * Fetch tuple into "oldslot", dealing with locking and EPQ if necessary
 */
#[allow(clippy::too_many_arguments)]
unsafe fn GetTupleForTrigger(
    estate: *mut EState,
    epqstate: *mut EPQState,
    relinfo: *mut ResultRelInfo,
    tid: ItemPointer,
    lockmode: LockTupleMode,
    oldslot: *mut TupleTableSlot,
    do_epq_recheck: bool,
    epqslot: *mut *mut TupleTableSlot,
    tmresultp: *mut TM_Result,
    tmfdp: *mut TM_FailureData,
) -> bool {
    pg_func!(GetTupleForTrigger);
    let relation: Relation = (*relinfo).ri_RelationDesc;

    if !epqslot.is_null() {
        let test: TM_Result;
        let mut tmfd: TM_FailureData = zeroed(); /* uninitialized in the C */
        let mut lockflags: c_int = 0;

        *epqslot = null_mut();

        /* caller must pass an epqstate if EvalPlanQual is possible */
        Assert!(!epqstate.is_null());

        /*
         * lock tuple for update
         */
        if !IsolationUsesXactSnapshot() {
            lockflags |= TUPLE_LOCK_FLAG_FIND_LAST_VERSION;
        }
        test = table_tuple_lock(
            relation,
            tid,
            (*estate).es_snapshot,
            oldslot,
            (*estate).es_output_cid,
            lockmode,
            LockWaitBlock,
            lockflags as uint8,
            &raw mut tmfd,
        );

        /* Let the caller know about the status of this operation */
        if !tmresultp.is_null() {
            *tmresultp = test;
        }
        if !tmfdp.is_null() {
            *tmfdp = tmfd;
        }

        match test {
            TM_SelfModified => {
                /*
                 * The target tuple was already updated or deleted by the
                 * current command, or by a later command in the current
                 * transaction.  We ignore the tuple in the former case, and
                 * throw error in the latter case, for the same reasons
                 * enumerated in ExecUpdate and ExecDelete in
                 * nodeModifyTable.c.
                 */
                if tmfd.cmax != (*estate).es_output_cid {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_TRIGGERED_DATA_CHANGE_VIOLATION),
                        errmsg!(
                            "tuple to be updated was already modified by an operation triggered by the current command"
                        ),
                        errhint!(
                            "Consider using an AFTER trigger instead of a BEFORE trigger to propagate changes to other rows."
                        )
                    );
                }

                /* treat it as deleted; do not process */
                return false;
            }

            TM_Ok => {
                if tmfd.traversed {
                    /*
                     * Recheck the tuple using EPQ, if requested.  Otherwise,
                     * just return that it was concurrently updated.
                     */
                    if do_epq_recheck {
                        *epqslot = EvalPlanQual(
                            epqstate,
                            relation,
                            (*relinfo).ri_RangeTableIndex,
                            oldslot,
                        );

                        /*
                         * If PlanQual failed for updated tuple - we must not
                         * process this tuple!
                         */
                        if TupIsNull(*epqslot) {
                            *epqslot = null_mut();
                            return false;
                        }
                    } else {
                        if !tmresultp.is_null() {
                            *tmresultp = TM_Updated;
                        }
                        return false;
                    }
                }
            }

            TM_Updated => {
                if IsolationUsesXactSnapshot() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_T_R_SERIALIZATION_FAILURE),
                        errmsg!("could not serialize access due to concurrent update")
                    );
                }
                elog!(ERROR, "unexpected table_tuple_lock status: %u", test);
            }

            TM_Deleted => {
                if IsolationUsesXactSnapshot() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_T_R_SERIALIZATION_FAILURE),
                        errmsg!("could not serialize access due to concurrent delete")
                    );
                }
                /* tuple was deleted */
                return false;
            }

            TM_Invisible => {
                elog!(ERROR, "attempted to lock invisible tuple");
            }

            _ => {
                elog!(ERROR, "unrecognized table_tuple_lock status: %u", test);
                /* return false: keep compiler quiet (unreachable after elog) */
            }
        }
    } else {
        /*
         * We expect the tuple to be present, thus very simple error handling
         * suffices.
         */
        if !table_tuple_fetch_row_version(relation, tid, SnapshotAny(), oldslot) {
            elog!(ERROR, "failed to fetch tuple for trigger");
        }
    }

    true
}

/*
 * Is trigger enabled to fire?
 */
unsafe fn TriggerEnabled(
    estate: *mut EState,
    relinfo: *mut ResultRelInfo,
    trigger: *mut Trigger,
    event: TriggerEvent,
    modifiedCols: *mut Bitmapset,
    oldslot: *mut TupleTableSlot,
    newslot: *mut TupleTableSlot,
) -> bool {
    /* Check replication-role-dependent enable state */
    if SessionReplicationRole == SESSION_REPLICATION_ROLE_REPLICA {
        if (*trigger).tgenabled == TRIGGER_FIRES_ON_ORIGIN as c_char
            || (*trigger).tgenabled == TRIGGER_DISABLED as c_char
        {
            return false;
        }
    } else {
        /* ORIGIN or LOCAL role */
        if (*trigger).tgenabled == TRIGGER_FIRES_ON_REPLICA as c_char
            || (*trigger).tgenabled == TRIGGER_DISABLED as c_char
        {
            return false;
        }
    }

    /*
     * Check for column-specific trigger (only possible for UPDATE, and in
     * fact we *must* ignore tgattr for other event types)
     */
    if (*trigger).tgnattr > 0 && TRIGGER_FIRED_BY_UPDATE(event) {
        let mut i: c_int;
        let mut modified: bool;

        modified = false;
        i = 0;
        while i < (*trigger).tgnattr as c_int {
            /* an int16 promoted to int, minus (-7): cannot overflow */
            if bms_is_member(
                *(*trigger).tgattr.offset(i as isize) as c_int - FirstLowInvalidHeapAttributeNumber,
                modifiedCols,
            ) {
                modified = true;
                break;
            }
            i += 1;
        }
        if !modified {
            return false;
        }
    }

    /* Check for WHEN clause */
    if !(*trigger).tgqual.is_null() {
        let predicate: *mut *mut ExprState;
        let econtext: *mut ExprContext;
        let oldContext: MemoryContext;
        let i: c_int;

        Assert!(!estate.is_null());

        /*
         * trigger is an element of relinfo->ri_TrigDesc->triggers[]; find the
         * matching element of relinfo->ri_TrigWhenExprs[]
         */
        i = trigger.offset_from((*(*relinfo).ri_TrigDesc).triggers) as c_int;
        predicate = (*relinfo).ri_TrigWhenExprs.offset(i as isize);

        /*
         * If first time through for this WHEN expression, build expression
         * nodetrees for it.  Keep them in the per-query memory context so
         * they'll survive throughout the query.
         */
        if (*predicate).is_null() {
            let mut tgqual: *mut Node;

            oldContext = MemoryContextSwitchTo((*estate).es_query_cxt);
            tgqual = stringToNode((*trigger).tgqual) as *mut Node;
            tgqual = expand_generated_columns_in_expr(
                tgqual,
                (*relinfo).ri_RelationDesc,
                PRS2_OLD_VARNO,
            );
            tgqual = expand_generated_columns_in_expr(
                tgqual,
                (*relinfo).ri_RelationDesc,
                PRS2_NEW_VARNO,
            );
            /* Change references to OLD and NEW to INNER_VAR and OUTER_VAR */
            ChangeVarNodes(tgqual, PRS2_OLD_VARNO, INNER_VAR, 0);
            ChangeVarNodes(tgqual, PRS2_NEW_VARNO, OUTER_VAR, 0);
            /* ExecPrepareQual wants implicit-AND form */
            tgqual = make_ands_implicit(tgqual as *mut Expr) as *mut Node;
            *predicate = ExecPrepareQual(tgqual as *mut List, estate);
            MemoryContextSwitchTo(oldContext);
        }

        /*
         * We will use the EState's per-tuple context for evaluating WHEN
         * expressions (creating it if it's not already there).
         */
        econtext = GetPerTupleExprContext(estate);

        /*
         * Finally evaluate the expression, making the old and/or new tuples
         * available as INNER_VAR/OUTER_VAR respectively.
         */
        (*econtext).ecxt_innertuple = oldslot;
        (*econtext).ecxt_outertuple = newslot;
        if !ExecQual(*predicate, econtext) {
            return false;
        }
    }

    true
}

/* ----------
 * After-trigger stuff
 *
 * The AfterTriggersData struct holds data about pending AFTER trigger events
 * during the current transaction tree.  (BEFORE triggers are fired
 * immediately so we don't need any persistent state about them.)  The struct
 * and most of its subsidiary data are kept in TopTransactionContext; however
 * some data that can be discarded sooner appears in the CurTransactionContext
 * of the relevant subtransaction.  Also, the individual event records are
 * kept in a separate sub-context of TopTransactionContext.  This is done
 * mainly so that it's easy to tell from a memory context dump how much space
 * is being eaten by trigger events.
 *
 * Because the list of pending events can grow large, we go to some
 * considerable effort to minimize per-event memory consumption.  The event
 * records are grouped into chunks and common data for similar events in the
 * same chunk is only stored once.
 *
 * XXX We need to be able to save the per-event data in a file if it grows too
 * large.
 * ----------
 */

/* Per-trigger SET CONSTRAINT status */
#[repr(C)]
struct SetConstraintTriggerData {
    sct_tgoid: Oid,
    sct_tgisdeferred: bool,
}

/* layout checked against the C (a C program compiled with the 19.0 headers) */
const _: () = assert!(size_of::<SetConstraintTriggerData>() == 8);
const _: () = assert!(offset_of!(SetConstraintTriggerData, sct_tgoid) == 0);
const _: () = assert!(offset_of!(SetConstraintTriggerData, sct_tgisdeferred) == 4);

#[allow(dead_code)] /* the C's typedef; the C itself never uses it */
type SetConstraintTrigger = *mut SetConstraintTriggerData;

/*
 * SET CONSTRAINT intra-transaction status.
 *
 * We make this a single palloc'd object so it can be copied and freed easily.
 *
 * all_isset and all_isdeferred are used to keep track
 * of SET CONSTRAINTS ALL {DEFERRED, IMMEDIATE}.
 *
 * trigstates[] stores per-trigger tgisdeferred settings.
 */
#[repr(C)]
struct SetConstraintStateData {
    all_isset: bool,
    all_isdeferred: bool,
    numstates: c_int, /* number of trigstates[] entries in use */
    numalloc: c_int,  /* allocated size of trigstates[] */
    trigstates: [SetConstraintTriggerData; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

const _: () = assert!(size_of::<SetConstraintStateData>() == 12);
const _: () = assert!(offset_of!(SetConstraintStateData, all_isset) == 0);
const _: () = assert!(offset_of!(SetConstraintStateData, all_isdeferred) == 1);
const _: () = assert!(offset_of!(SetConstraintStateData, numstates) == 4);
const _: () = assert!(offset_of!(SetConstraintStateData, numalloc) == 8);
const _: () = assert!(offset_of!(SetConstraintStateData, trigstates) == 12);

type SetConstraintState = *mut SetConstraintStateData;

/*
 * Per-trigger-event data
 *
 * The actual per-event data, AfterTriggerEventData, includes DONE/IN_PROGRESS
 * status bits, up to two tuple CTIDs, and optionally two OIDs of partitions.
 * Each event record also has an associated AfterTriggerSharedData that is
 * shared across all instances of similar events within a "chunk".
 *
 * For row-level triggers, we arrange not to waste storage on unneeded ctid
 * fields.  Updates of regular tables use two; inserts and deletes of regular
 * tables use one; foreign tables always use zero and save the tuple(s) to a
 * tuplestore.  AFTER_TRIGGER_FDW_FETCH directs AfterTriggerExecute() to
 * retrieve a fresh tuple or pair of tuples from that tuplestore, while
 * AFTER_TRIGGER_FDW_REUSE directs it to use the most-recently-retrieved
 * tuple(s).  This permits storing tuples once regardless of the number of
 * row-level triggers on a foreign table.
 *
 * When updates on partitioned tables cause rows to move between partitions,
 * the OIDs of both partitions are stored too, so that the tuples can be
 * fetched; such entries are marked AFTER_TRIGGER_CP_UPDATE (for "cross-
 * partition update").
 *
 * Note that we need triggers on foreign tables to be fired in exactly the
 * order they were queued, so that the tuples come out of the tuplestore in
 * the right order.  To ensure that, we forbid deferrable (constraint)
 * triggers on foreign tables.  This also ensures that such triggers do not
 * get deferred into outer trigger query levels, meaning that it's okay to
 * destroy the tuplestore at the end of the query level.
 *
 * Statement-level triggers always bear AFTER_TRIGGER_1CTID, though they
 * require no ctid field.  We lack the flag bit space to neatly represent that
 * distinct case, and it seems unlikely to be worth much trouble.
 *
 * Note: ats_firing_id is initially zero and is set to something else when
 * AFTER_TRIGGER_IN_PROGRESS is set.  It indicates which trigger firing
 * cycle the trigger will be fired in (or was fired in, if DONE is set).
 * Although this is mutable state, we can keep it in AfterTriggerSharedData
 * because all instances of the same type of event in a given event list will
 * be fired at the same time, if they were queued between the same firing
 * cycles.  So we need only ensure that ats_firing_id is zero when attaching
 * a new event to an existing AfterTriggerSharedData record.
 */
type TriggerFlags = uint32;

/*
 * The AFTER_TRIGGER_* flag bits.  In the C they are int literals (0x80000000
 * is an unsigned int), and every use combines them with the uint32 ate_flags
 * (or assigns them to it), so each use computes in uint32: they are written
 * here as TriggerFlags.
 */
const AFTER_TRIGGER_OFFSET: TriggerFlags = 0x07FFFFFF; /* must be low-order bits */
const AFTER_TRIGGER_DONE: TriggerFlags = 0x80000000;
const AFTER_TRIGGER_IN_PROGRESS: TriggerFlags = 0x40000000;
/* bits describing the size and tuple sources of this event */
const AFTER_TRIGGER_FDW_REUSE: TriggerFlags = 0x00000000;
const AFTER_TRIGGER_FDW_FETCH: TriggerFlags = 0x20000000;
const AFTER_TRIGGER_1CTID: TriggerFlags = 0x10000000;
const AFTER_TRIGGER_2CTID: TriggerFlags = 0x30000000;
const AFTER_TRIGGER_CP_UPDATE: TriggerFlags = 0x08000000;
const AFTER_TRIGGER_TUP_BITS: TriggerFlags = 0x38000000;
type AfterTriggerShared = *mut AfterTriggerSharedData;

#[repr(C)]
#[derive(Copy, Clone)]
struct AfterTriggerSharedData {
    ats_event: TriggerEvent,  /* event type indicator, see trigger.h */
    ats_tgoid: Oid,           /* the trigger's ID */
    ats_relid: Oid,           /* the relation it's on */
    ats_rolid: Oid,           /* role to execute the trigger */
    ats_firing_id: CommandId, /* ID for firing cycle */
    ats_table: *mut AfterTriggersTableData, /* transition table access */
    ats_modifiedcols: *mut Bitmapset, /* modified columns */
}

const _: () = assert!(size_of::<AfterTriggerSharedData>() == 40);
const _: () = assert!(align_of::<AfterTriggerSharedData>() == 8);
const _: () = assert!(offset_of!(AfterTriggerSharedData, ats_event) == 0);
const _: () = assert!(offset_of!(AfterTriggerSharedData, ats_tgoid) == 4);
const _: () = assert!(offset_of!(AfterTriggerSharedData, ats_relid) == 8);
const _: () = assert!(offset_of!(AfterTriggerSharedData, ats_rolid) == 12);
const _: () = assert!(offset_of!(AfterTriggerSharedData, ats_firing_id) == 16);
const _: () = assert!(offset_of!(AfterTriggerSharedData, ats_table) == 24);
const _: () = assert!(offset_of!(AfterTriggerSharedData, ats_modifiedcols) == 32);

type AfterTriggerEvent = *mut AfterTriggerEventData;

#[repr(C)]
struct AfterTriggerEventData {
    ate_flags: TriggerFlags,    /* status bits and offset to shared data */
    ate_ctid1: ItemPointerData, /* inserted, deleted, or old updated tuple */
    ate_ctid2: ItemPointerData, /* new updated tuple */

    /*
     * During a cross-partition update of a partitioned table, we also store
     * the OIDs of source and destination partitions that are needed to fetch
     * the old (ctid1) and the new tuple (ctid2) from, respectively.
     */
    ate_src_part: Oid,
    ate_dst_part: Oid,
}

const _: () = assert!(size_of::<AfterTriggerEventData>() == 24);
const _: () = assert!(align_of::<AfterTriggerEventData>() == 4);
const _: () = assert!(offset_of!(AfterTriggerEventData, ate_flags) == 0);
const _: () = assert!(offset_of!(AfterTriggerEventData, ate_ctid1) == 4);
const _: () = assert!(offset_of!(AfterTriggerEventData, ate_ctid2) == 10);
const _: () = assert!(offset_of!(AfterTriggerEventData, ate_src_part) == 16);
const _: () = assert!(offset_of!(AfterTriggerEventData, ate_dst_part) == 20);

/* AfterTriggerEventData, minus ate_src_part, ate_dst_part */
#[allow(dead_code)] /* only its size is used, as in the C */
#[repr(C)]
struct AfterTriggerEventDataNoOids {
    ate_flags: TriggerFlags,
    ate_ctid1: ItemPointerData,
    ate_ctid2: ItemPointerData,
}

const _: () = assert!(size_of::<AfterTriggerEventDataNoOids>() == 16);
const _: () = assert!(offset_of!(AfterTriggerEventDataNoOids, ate_flags) == 0);
const _: () = assert!(offset_of!(AfterTriggerEventDataNoOids, ate_ctid1) == 4);
const _: () = assert!(offset_of!(AfterTriggerEventDataNoOids, ate_ctid2) == 10);

/* AfterTriggerEventData, minus ate_*_part and ate_ctid2 */
#[allow(dead_code)] /* only its size is used, as in the C */
#[repr(C)]
struct AfterTriggerEventDataOneCtid {
    ate_flags: TriggerFlags,    /* status bits and offset to shared data */
    ate_ctid1: ItemPointerData, /* inserted, deleted, or old updated tuple */
}

const _: () = assert!(size_of::<AfterTriggerEventDataOneCtid>() == 12);
const _: () = assert!(offset_of!(AfterTriggerEventDataOneCtid, ate_flags) == 0);
const _: () = assert!(offset_of!(AfterTriggerEventDataOneCtid, ate_ctid1) == 4);

/* AfterTriggerEventData, minus ate_*_part, ate_ctid1 and ate_ctid2 */
#[allow(dead_code)] /* only its size is used, as in the C */
#[repr(C)]
struct AfterTriggerEventDataZeroCtids {
    ate_flags: TriggerFlags, /* status bits and offset to shared data */
}

const _: () = assert!(size_of::<AfterTriggerEventDataZeroCtids>() == 4);
const _: () = assert!(offset_of!(AfterTriggerEventDataZeroCtids, ate_flags) == 0);

/*
 * #define SizeofTriggerEvent(evt) \
 *	(((evt)->ate_flags & AFTER_TRIGGER_TUP_BITS) == AFTER_TRIGGER_CP_UPDATE ? \
 *	 sizeof(AfterTriggerEventData) : \
 *	 (((evt)->ate_flags & AFTER_TRIGGER_TUP_BITS) == AFTER_TRIGGER_2CTID ? \
 *	  sizeof(AfterTriggerEventDataNoOids) : \
 *	  (((evt)->ate_flags & AFTER_TRIGGER_TUP_BITS) == AFTER_TRIGGER_1CTID ? \
 *	   sizeof(AfterTriggerEventDataOneCtid) : \
 *	   sizeof(AfterTriggerEventDataZeroCtids))))
 */
#[inline(always)]
unsafe fn SizeofTriggerEvent(evt: AfterTriggerEvent) -> Size {
    if ((*evt).ate_flags & AFTER_TRIGGER_TUP_BITS) == AFTER_TRIGGER_CP_UPDATE {
        size_of::<AfterTriggerEventData>()
    } else if ((*evt).ate_flags & AFTER_TRIGGER_TUP_BITS) == AFTER_TRIGGER_2CTID {
        size_of::<AfterTriggerEventDataNoOids>()
    } else if ((*evt).ate_flags & AFTER_TRIGGER_TUP_BITS) == AFTER_TRIGGER_1CTID {
        size_of::<AfterTriggerEventDataOneCtid>()
    } else {
        size_of::<AfterTriggerEventDataZeroCtids>()
    }
}

/*
 * #define GetTriggerSharedData(evt) \
 *	((AfterTriggerShared) ((char *) (evt) + ((evt)->ate_flags & AFTER_TRIGGER_OFFSET)))
 *
 * The uint32 offset is added to the char pointer (zero-extended).
 */
#[inline(always)]
unsafe fn GetTriggerSharedData(evt: AfterTriggerEvent) -> AfterTriggerShared {
    (evt as *mut c_char).add(((*evt).ate_flags & AFTER_TRIGGER_OFFSET) as usize)
        as AfterTriggerShared
}

/*
 * To avoid palloc overhead, we keep trigger events in arrays in successively-
 * larger chunks (a slightly more sophisticated version of an expansible
 * array).  The space between CHUNK_DATA_START and freeptr is occupied by
 * AfterTriggerEventData records; the space between endfree and endptr is
 * occupied by AfterTriggerSharedData records.
 */
#[repr(C)]
struct AfterTriggerEventChunk {
    next: *mut AfterTriggerEventChunk, /* list link */
    freeptr: *mut c_char,              /* start of free space in chunk */
    endfree: *mut c_char,              /* end of free space in chunk */
    endptr: *mut c_char,               /* end of chunk */
                                       /* event data follows here */
}

const _: () = assert!(size_of::<AfterTriggerEventChunk>() == 32);
const _: () = assert!(offset_of!(AfterTriggerEventChunk, next) == 0);
const _: () = assert!(offset_of!(AfterTriggerEventChunk, freeptr) == 8);
const _: () = assert!(offset_of!(AfterTriggerEventChunk, endfree) == 16);
const _: () = assert!(offset_of!(AfterTriggerEventChunk, endptr) == 24);
/* MAXALIGN(sizeof(AfterTriggerEventChunk)) is 32 in the C */
const _: () = assert!(MAXALIGN(size_of::<AfterTriggerEventChunk>()) == 32);

/*
 * #define CHUNK_DATA_START(cptr) ((char *) (cptr) + MAXALIGN(sizeof(AfterTriggerEventChunk)))
 */
#[inline(always)]
unsafe fn CHUNK_DATA_START(cptr: *mut AfterTriggerEventChunk) -> *mut c_char {
    (cptr as *mut c_char).add(MAXALIGN(size_of::<AfterTriggerEventChunk>()))
}

/* A list of events */
#[repr(C)]
#[derive(Copy, Clone)]
struct AfterTriggerEventList {
    head: *mut AfterTriggerEventChunk,
    tail: *mut AfterTriggerEventChunk,
    tailfree: *mut c_char, /* freeptr of tail chunk */
}

const _: () = assert!(size_of::<AfterTriggerEventList>() == 24);
const _: () = assert!(offset_of!(AfterTriggerEventList, head) == 0);
const _: () = assert!(offset_of!(AfterTriggerEventList, tail) == 8);
const _: () = assert!(offset_of!(AfterTriggerEventList, tailfree) == 16);

/* Macros to help in iterating over a list of events */
/*
 * Each is a macro taking the loop body as its last argument.  As in the C
 * `for` statements they replace, the loop variable is assigned outside (it
 * is the caller's local), the condition is evaluated before every
 * iteration, re-reading `cptr->freeptr` (so events appended to the chunk
 * by the body are visited), and the step is taken after the body.  So that
 * a `continue` in the body still takes the step, the step is done at the
 * top of every iteration but the first, as in the foreach! twin.  `break`
 * and `continue` act on the innermost loop, as in the C.
 */
/*
 * #define for_each_chunk(cptr, evtlist) \
 *	for (cptr = (evtlist).head; cptr != NULL; cptr = cptr->next)
 */
macro_rules! for_each_chunk {
    ($cptr:ident, $evtlist:expr, $body:block) => {{
        $cptr = ($evtlist).head;
        for_each_chunk_from!($cptr, $body)
    }};
}
/*
 * #define for_each_event(eptr, cptr) \
 *	for (eptr = (AfterTriggerEvent) CHUNK_DATA_START(cptr); \
 *		 (char *) eptr < (cptr)->freeptr; \
 *		 eptr = (AfterTriggerEvent) (((char *) eptr) + SizeofTriggerEvent(eptr)))
 */
macro_rules! for_each_event {
    ($eptr:ident, $cptr:ident, $body:block) => {{
        $eptr = CHUNK_DATA_START($cptr) as AfterTriggerEvent;
        for_each_event_from!($eptr, $cptr, $body)
    }};
}
/* Use this if no special per-chunk processing is needed */
/*
 * #define for_each_event_chunk(eptr, cptr, evtlist) \
 *	for_each_chunk(cptr, evtlist) for_each_event(eptr, cptr)
 */
macro_rules! for_each_event_chunk {
    ($eptr:ident, $cptr:ident, $evtlist:expr, $body:block) => {
        for_each_chunk!($cptr, $evtlist, { for_each_event!($eptr, $cptr, $body) })
    };
}

/* Macros for iterating from a start point that might not be list start */
/*
 * #define for_each_chunk_from(cptr) \
 *	for (; cptr != NULL; cptr = cptr->next)
 */
macro_rules! for_each_chunk_from {
    ($cptr:ident, $body:block) => {{
        let mut __first: bool = true;
        loop {
            if !__first {
                $cptr = (*$cptr).next;
            }
            __first = false;
            if $cptr.is_null() {
                break;
            }
            $body
        }
    }};
}
/*
 * #define for_each_event_from(eptr, cptr) \
 *	for (; \
 *		 (char *) eptr < (cptr)->freeptr; \
 *		 eptr = (AfterTriggerEvent) (((char *) eptr) + SizeofTriggerEvent(eptr)))
 */
macro_rules! for_each_event_from {
    ($eptr:ident, $cptr:ident, $body:block) => {{
        let mut __first: bool = true;
        loop {
            if !__first {
                $eptr = ($eptr as *mut c_char).add(SizeofTriggerEvent($eptr)) as AfterTriggerEvent;
            }
            __first = false;
            if !(($eptr as *mut c_char) < (*$cptr).freeptr) {
                break;
            }
            $body
        }
    }};
}

/*
 * All per-transaction data for the AFTER TRIGGERS module.
 *
 * AfterTriggersData has the following fields:
 *
 * firing_counter is incremented for each call of afterTriggerInvokeEvents.
 * We mark firable events with the current firing cycle's ID so that we can
 * tell which ones to work on.  This ensures sane behavior if a trigger
 * function chooses to do SET CONSTRAINTS: the inner SET CONSTRAINTS will
 * only fire those events that weren't already scheduled for firing.
 *
 * state keeps track of the transaction-local effects of SET CONSTRAINTS.
 * This is saved and restored across failed subtransactions.
 *
 * events is the current list of deferred events.  This is global across
 * all subtransactions of the current transaction.  In a subtransaction
 * abort, we know that the events added by the subtransaction are at the
 * end of the list, so it is relatively easy to discard them.  The event
 * list chunks themselves are stored in event_cxt.
 *
 * query_depth is the current depth of nested AfterTriggerBeginQuery calls
 * (-1 when the stack is empty).
 *
 * query_stack[query_depth] is the per-query-level data, including these fields:
 *
 * events is a list of AFTER trigger events queued by the current query.
 * None of these are valid until the matching AfterTriggerEndQuery call
 * occurs.  At that point we fire immediate-mode triggers, and append any
 * deferred events to the main events list.
 *
 * fdw_tuplestore is a tuplestore containing the foreign-table tuples
 * needed by events queued by the current query.  (Note: we use just one
 * tuplestore even though more than one foreign table might be involved.
 * This is okay because tuplestores don't really care what's in the tuples
 * they store; but it's possible that someday it'd break.)
 *
 * tables is a List of AfterTriggersTableData structs for target tables
 * of the current query (see below).
 *
 * maxquerydepth is just the allocated length of query_stack.
 *
 * trans_stack holds per-subtransaction data, including these fields:
 *
 * state is NULL or a pointer to a saved copy of the SET CONSTRAINTS
 * state data.  Each subtransaction level that modifies that state first
 * saves a copy, which we use to restore the state if we abort.
 *
 * events is a copy of the events head/tail pointers,
 * which we use to restore those values during subtransaction abort.
 *
 * query_depth is the subtransaction-start-time value of query_depth,
 * which we similarly use to clean up at subtransaction abort.
 *
 * firing_counter is the subtransaction-start-time value of firing_counter.
 * We use this to recognize which deferred triggers were fired (or marked
 * for firing) within an aborted subtransaction.
 *
 * We use GetCurrentTransactionNestLevel() to determine the correct array
 * index in trans_stack.  maxtransdepth is the number of allocated entries in
 * trans_stack.  (By not keeping our own stack pointer, we can avoid trouble
 * in cases where errors during subxact abort cause multiple invocations
 * of AfterTriggerEndSubXact() at the same nesting depth.)
 *
 * We create an AfterTriggersTableData struct for each target table of the
 * current query, and each operation mode (INSERT/UPDATE/DELETE), that has
 * either transition tables or statement-level triggers.  This is used to
 * hold the relevant transition tables, as well as info tracking whether
 * we already queued the statement triggers.  (We use that info to prevent
 * firing the same statement triggers more than once per statement, or really
 * once per transition table set.)  These structs, along with the transition
 * table tuplestores, live in the (sub)transaction's CurTransactionContext.
 * That's sufficient lifespan because we don't allow transition tables to be
 * used by deferrable triggers, so they only need to survive until
 * AfterTriggerEndQuery.
 */

/*
 * AfterTriggersTableData is declared (incomplete) in commands/trigger.h,
 * so the bindings have an opaque type of that name, which
 * TransitionCaptureState's tcs_*_private fields point to.  The struct
 * defined below shadows it in this file; a pointer read from or stored into
 * those fields is converted where that happens.
 */
#[repr(C)]
struct AfterTriggersData {
    firing_counter: CommandId,     /* next firing ID to assign */
    state: SetConstraintState,     /* the active S C state */
    events: AfterTriggerEventList, /* deferred-event list */
    event_cxt: MemoryContext,      /* memory context for events, if any */

    /* per-query-level data: */
    query_stack: *mut AfterTriggersQueryData, /* array of structs shown below */
    query_depth: c_int,                       /* current index in above array */
    maxquerydepth: c_int,                     /* allocated len of above array */

    /* per-subtransaction-level data: */
    trans_stack: *mut AfterTriggersTransData, /* array of structs shown below */
    maxtransdepth: c_int,                     /* allocated len of above array */
}

const _: () = assert!(size_of::<AfterTriggersData>() == 80);
const _: () = assert!(offset_of!(AfterTriggersData, firing_counter) == 0);
const _: () = assert!(offset_of!(AfterTriggersData, state) == 8);
const _: () = assert!(offset_of!(AfterTriggersData, events) == 16);
const _: () = assert!(offset_of!(AfterTriggersData, event_cxt) == 40);
const _: () = assert!(offset_of!(AfterTriggersData, query_stack) == 48);
const _: () = assert!(offset_of!(AfterTriggersData, query_depth) == 56);
const _: () = assert!(offset_of!(AfterTriggersData, maxquerydepth) == 60);
const _: () = assert!(offset_of!(AfterTriggersData, trans_stack) == 64);
const _: () = assert!(offset_of!(AfterTriggersData, maxtransdepth) == 72);

#[repr(C)]
struct AfterTriggersQueryData {
    events: AfterTriggerEventList, /* events pending from this query */
    fdw_tuplestore: *mut Tuplestorestate, /* foreign tuples for said events */
    tables: *mut List,             /* list of AfterTriggersTableData, see below */
}

const _: () = assert!(size_of::<AfterTriggersQueryData>() == 40);
const _: () = assert!(offset_of!(AfterTriggersQueryData, events) == 0);
const _: () = assert!(offset_of!(AfterTriggersQueryData, fdw_tuplestore) == 24);
const _: () = assert!(offset_of!(AfterTriggersQueryData, tables) == 32);

#[repr(C)]
struct AfterTriggersTransData {
    /* these fields are just for resetting at subtrans abort: */
    state: SetConstraintState, /* saved S C state, or NULL if not yet saved */
    events: AfterTriggerEventList, /* saved list pointer */
    query_depth: c_int,        /* saved query_depth */
    firing_counter: CommandId, /* saved firing_counter */
}

const _: () = assert!(size_of::<AfterTriggersTransData>() == 40);
const _: () = assert!(offset_of!(AfterTriggersTransData, state) == 0);
const _: () = assert!(offset_of!(AfterTriggersTransData, events) == 8);
const _: () = assert!(offset_of!(AfterTriggersTransData, query_depth) == 32);
const _: () = assert!(offset_of!(AfterTriggersTransData, firing_counter) == 36);

#[repr(C)]
struct AfterTriggersTableData {
    /* relid + cmdType form the lookup key for these structs: */
    relid: Oid,                               /* target table's OID */
    cmdType: CmdType,                         /* event type, CMD_INSERT/UPDATE/DELETE */
    closed: bool,                             /* true when no longer OK to add tuples */
    before_trig_done: bool,                   /* did we already queue BS triggers? */
    after_trig_done: bool,                    /* did we already queue AS triggers? */
    after_trig_events: AfterTriggerEventList, /* if so, saved list pointer */

    /* "old" transition table for UPDATE/DELETE, if any */
    old_tuplestore: *mut Tuplestorestate,
    /* "new" transition table for INSERT/UPDATE, if any */
    new_tuplestore: *mut Tuplestorestate,

    storeslot: *mut TupleTableSlot, /* for converting to tuplestore's format */
}

const _: () = assert!(size_of::<AfterTriggersTableData>() == 64);
const _: () = assert!(offset_of!(AfterTriggersTableData, relid) == 0);
const _: () = assert!(offset_of!(AfterTriggersTableData, cmdType) == 4);
const _: () = assert!(offset_of!(AfterTriggersTableData, closed) == 8);
const _: () = assert!(offset_of!(AfterTriggersTableData, before_trig_done) == 9);
const _: () = assert!(offset_of!(AfterTriggersTableData, after_trig_done) == 10);
const _: () = assert!(offset_of!(AfterTriggersTableData, after_trig_events) == 16);
const _: () = assert!(offset_of!(AfterTriggersTableData, old_tuplestore) == 40);
const _: () = assert!(offset_of!(AfterTriggersTableData, new_tuplestore) == 48);
const _: () = assert!(offset_of!(AfterTriggersTableData, storeslot) == 56);

/* a file static, zero-initialized as in the C */
static mut afterTriggers: AfterTriggersData = AfterTriggersData {
    firing_counter: 0,
    state: null_mut(),
    events: AfterTriggerEventList {
        head: null_mut(),
        tail: null_mut(),
        tailfree: null_mut(),
    },
    event_cxt: null_mut(),
    query_stack: null_mut(),
    query_depth: 0,
    maxquerydepth: 0,
    trans_stack: null_mut(),
    maxtransdepth: 0,
};

/* (The C's prototypes of the static functions below need no Rust counterpart.) */

/*
 * Get the FDW tuplestore for the current trigger query level, creating it
 * if necessary.
 */
unsafe fn GetCurrentFDWTuplestore() -> *mut Tuplestorestate {
    let mut ret: *mut Tuplestorestate;

    ret = (*afterTriggers
        .query_stack
        .offset(afterTriggers.query_depth as isize))
    .fdw_tuplestore;
    if ret.is_null() {
        let oldcxt: MemoryContext;
        let saveResourceOwner: ResourceOwner;

        /*
         * Make the tuplestore valid until end of subtransaction.  We really
         * only need it until AfterTriggerEndQuery().
         */
        oldcxt = MemoryContextSwitchTo(CurTransactionContext);
        saveResourceOwner = CurrentResourceOwner;
        CurrentResourceOwner = CurTransactionResourceOwner;

        ret = tuplestore_begin_heap(false, false, work_mem);

        CurrentResourceOwner = saveResourceOwner;
        MemoryContextSwitchTo(oldcxt);

        (*afterTriggers
            .query_stack
            .offset(afterTriggers.query_depth as isize))
        .fdw_tuplestore = ret;
    }

    ret
}

/* ----------
 * afterTriggerCheckState()
 *
 *	Returns true if the trigger event is actually in state DEFERRED.
 * ----------
 */
unsafe fn afterTriggerCheckState(evtshared: AfterTriggerShared) -> bool {
    let tgoid: Oid = (*evtshared).ats_tgoid;
    let state: SetConstraintState = afterTriggers.state;
    let mut i: c_int;

    /*
     * For not-deferrable triggers (i.e. normal AFTER ROW triggers and
     * constraints declared NOT DEFERRABLE), the state is always false.
     */
    if ((*evtshared).ats_event & AFTER_TRIGGER_DEFERRABLE as TriggerEvent) == 0 {
        return false;
    }

    /*
     * If constraint state exists, SET CONSTRAINTS might have been executed
     * either for this trigger or for all triggers.
     */
    if !state.is_null() {
        /* Check for SET CONSTRAINTS for this specific trigger. */
        i = 0;
        while i < (*state).numstates {
            let trigstate: *mut SetConstraintTriggerData = (&raw mut (*state).trigstates)
                .cast::<SetConstraintTriggerData>()
                .offset(i as isize);

            if (*trigstate).sct_tgoid == tgoid {
                return (*trigstate).sct_tgisdeferred;
            }
            i += 1;
        }

        /* Check for SET CONSTRAINTS ALL. */
        if (*state).all_isset {
            return (*state).all_isdeferred;
        }
    }

    /*
     * Otherwise return the default state for the trigger.
     */
    ((*evtshared).ats_event & AFTER_TRIGGER_INITDEFERRED as TriggerEvent) != 0
}

/* ----------
 * afterTriggerCopyBitmap()
 *
 * Copy bitmap into AfterTriggerEvents memory context, which is where the after
 * trigger events are kept.
 * ----------
 */
unsafe fn afterTriggerCopyBitmap(src: *mut Bitmapset) -> *mut Bitmapset {
    let dst: *mut Bitmapset;
    let oldcxt: MemoryContext;

    if src.is_null() {
        return null_mut();
    }

    oldcxt = MemoryContextSwitchTo(afterTriggers.event_cxt);

    dst = bms_copy(src);

    MemoryContextSwitchTo(oldcxt);

    dst
}

/* ----------
 * afterTriggerAddEvent()
 *
 *	Add a new trigger event to the specified queue.
 *	The passed-in event data is copied.
 * ----------
 */
unsafe fn afterTriggerAddEvent(
    events: *mut AfterTriggerEventList,
    event: AfterTriggerEvent,
    evtshared: AfterTriggerShared,
) {
    let eventsize: Size = SizeofTriggerEvent(event);
    /* eventsize is one of four struct sizes (at most 24): cannot overflow */
    let needed: Size = eventsize + size_of::<AfterTriggerSharedData>();
    let mut chunk: *mut AfterTriggerEventChunk;
    let mut newshared: AfterTriggerShared;
    let newevent: AfterTriggerEvent;

    /*
     * If empty list or not enough room in the tail chunk, make a new chunk.
     * We assume here that a new shared record will always be needed.
     */
    chunk = (*events).tail;
    /* ptrdiff_t compared with Size: the C converts it to Size */
    if chunk.is_null() || ((*chunk).endfree.offset_from((*chunk).freeptr) as Size) < needed {
        let mut chunksize: Size;

        /* Create event context if we didn't already */
        if afterTriggers.event_cxt.is_null() {
            afterTriggers.event_cxt = AllocSetContextCreate(
                TopTransactionContext,
                c"AfterTriggerEvents",
                /* ALLOCSET_DEFAULT_SIZES */
                ALLOCSET_DEFAULT_MINSIZE as Size,
                ALLOCSET_DEFAULT_INITSIZE as Size,
                ALLOCSET_DEFAULT_MAXSIZE as Size,
            );
        }

        /*
         * Chunk size starts at 1KB and is allowed to increase up to 1MB.
         * These numbers are fairly arbitrary, though there is a hard limit at
         * AFTER_TRIGGER_OFFSET; else we couldn't link event records to their
         * shared records using the available space in ate_flags.  Another
         * constraint is that if the chunk size gets too huge, the search loop
         * below would get slow given a (not too common) usage pattern with
         * many distinct event types in a chunk.  Therefore, we double the
         * preceding chunk size only if there weren't too many shared records
         * in the preceding chunk; otherwise we halve it.  This gives us some
         * ability to adapt to the actual usage pattern of the current query
         * while still having large chunk sizes in typical usage.  All chunk
         * sizes used should be MAXALIGN multiples, to ensure that the shared
         * records will be aligned safely.
         */
        const MIN_CHUNK_SIZE: c_int = 1024;
        const MAX_CHUNK_SIZE: c_int = 1024 * 1024;

        /* #if MAX_CHUNK_SIZE > (AFTER_TRIGGER_OFFSET+1) #error ... #endif */
        const _: () = assert!(
            MAX_CHUNK_SIZE as i64 <= AFTER_TRIGGER_OFFSET as i64 + 1,
            "MAX_CHUNK_SIZE must not exceed AFTER_TRIGGER_OFFSET"
        );

        if chunk.is_null() {
            chunksize = MIN_CHUNK_SIZE as Size;
        } else {
            /* preceding chunk size... */
            chunksize = (*chunk).endptr.offset_from(chunk as *mut c_char) as Size;
            /* check number of shared records in preceding chunk */
            if ((*chunk).endptr.offset_from((*chunk).endfree) as Size)
                <= (100 * size_of::<AfterTriggerSharedData>())
            {
                chunksize = chunksize.wrapping_mul(2); /* okay, double it */
            } else {
                chunksize /= 2; /* too many shared records */
            }
            chunksize = Min(chunksize, MAX_CHUNK_SIZE as Size);
        }
        chunk =
            MemoryContextAlloc(afterTriggers.event_cxt, chunksize) as *mut AfterTriggerEventChunk;
        (*chunk).next = null_mut();
        (*chunk).freeptr = CHUNK_DATA_START(chunk);
        (*chunk).endfree = (chunk as *mut c_char).add(chunksize);
        (*chunk).endptr = (*chunk).endfree;
        Assert!(((*chunk).endfree.offset_from((*chunk).freeptr) as Size) >= needed);

        if (*events).tail.is_null() {
            Assert!((*events).head.is_null());
            (*events).head = chunk;
        } else {
            (*(*events).tail).next = chunk;
        }
        (*events).tail = chunk;
        /* events->tailfree is now out of sync, but we'll fix it below */
    }

    /*
     * Try to locate a matching shared-data record already in the chunk. If
     * none, make a new one. The search begins with the most recently added
     * record, since newer ones are most likely to match.
     */
    newshared = (*chunk).endfree as AfterTriggerShared;
    while (newshared as *mut c_char) < (*chunk).endptr {
        /* compare fields roughly by probability of them being different */
        if (*newshared).ats_tgoid == (*evtshared).ats_tgoid
            && (*newshared).ats_event == (*evtshared).ats_event
            && (*newshared).ats_firing_id == 0
            && (*newshared).ats_table == (*evtshared).ats_table
            && (*newshared).ats_relid == (*evtshared).ats_relid
            && (*newshared).ats_rolid == (*evtshared).ats_rolid
            && bms_equal((*newshared).ats_modifiedcols, (*evtshared).ats_modifiedcols)
        {
            break;
        }
        newshared = newshared.add(1);
    }
    if (newshared as *mut c_char) >= (*chunk).endptr {
        newshared = ((*chunk).endfree as AfterTriggerShared).sub(1);
        *newshared = *evtshared;
        /* now we must make a suitably-long-lived copy of the bitmap */
        (*newshared).ats_modifiedcols = afterTriggerCopyBitmap((*evtshared).ats_modifiedcols);
        (*newshared).ats_firing_id = 0; /* just to be sure */
        (*chunk).endfree = newshared as *mut c_char;
    }

    /* Insert the data */
    newevent = (*chunk).freeptr as AfterTriggerEvent;
    memcpy(
        newevent as *mut c_void,
        event as *const c_void,
        eventsize as _,
    );
    /* ... and link the new event to its shared record */
    (*newevent).ate_flags &= !AFTER_TRIGGER_OFFSET;
    /*
     * The ptrdiff_t is OR'ed with the uint32 in long and stored back
     * truncated: the same as OR'ing its low 32 bits.
     */
    (*newevent).ate_flags |=
        (newshared as *mut c_char).offset_from(newevent as *mut c_char) as TriggerFlags;

    (*chunk).freeptr = (*chunk).freeptr.add(eventsize);
    (*events).tailfree = (*chunk).freeptr;
}

/* ----------
 * afterTriggerFreeEventList()
 *
 *	Free all the event storage in the given list.
 * ----------
 */
unsafe fn afterTriggerFreeEventList(events: *mut AfterTriggerEventList) {
    let mut chunk: *mut AfterTriggerEventChunk;

    loop {
        chunk = (*events).head;
        if chunk.is_null() {
            break;
        }
        (*events).head = (*chunk).next;
        pfree(chunk as *mut c_void);
    }
    (*events).tail = null_mut();
    (*events).tailfree = null_mut();
}

/* ----------
 * afterTriggerRestoreEventList()
 *
 *	Restore an event list to its prior length, removing all the events
 *	added since it had the value old_events.
 * ----------
 */
unsafe fn afterTriggerRestoreEventList(
    events: *mut AfterTriggerEventList,
    old_events: *const AfterTriggerEventList,
) {
    let mut chunk: *mut AfterTriggerEventChunk;
    let mut next_chunk: *mut AfterTriggerEventChunk;

    if (*old_events).tail.is_null() {
        /* restoring to a completely empty state, so free everything */
        afterTriggerFreeEventList(events);
    } else {
        *events = *old_events;
        /* free any chunks after the last one we want to keep */
        chunk = (*(*events).tail).next;
        while !chunk.is_null() {
            next_chunk = (*chunk).next;
            pfree(chunk as *mut c_void);
            chunk = next_chunk;
        }
        /* and clean up the tail chunk to be the right length */
        (*(*events).tail).next = null_mut();
        (*(*events).tail).freeptr = (*events).tailfree;

        /*
         * We don't make any effort to remove now-unused shared data records.
         * They might still be useful, anyway.
         */
    }
}

/* ----------
 * afterTriggerDeleteHeadEventChunk()
 *
 *	Remove the first chunk of events from the query level's event list.
 *	Keep any event list pointers elsewhere in the query level's data
 *	structures in sync.
 * ----------
 */
unsafe fn afterTriggerDeleteHeadEventChunk(qs: *mut AfterTriggersQueryData) {
    let target: *mut AfterTriggerEventChunk = (*qs).events.head;
    let mut lc: *mut ListCell;

    Assert!(!target.is_null() && !(*target).next.is_null());

    /*
     * First, update any pointers in the per-table data, so that they won't be
     * dangling.  Resetting obsoleted pointers to NULL will make
     * cancel_prior_stmt_triggers start from the list head, which is fine.
     */
    foreach!(lc, (*qs).tables, {
        let table: *mut AfterTriggersTableData = *lfirst(lc) as *mut AfterTriggersTableData;

        if (*table).after_trig_done && (*table).after_trig_events.tail == target {
            (*table).after_trig_events.head = null_mut();
            (*table).after_trig_events.tail = null_mut();
            (*table).after_trig_events.tailfree = null_mut();
        }
    });

    /* Now we can flush the head chunk */
    (*qs).events.head = (*target).next;
    pfree(target as *mut c_void);
}

/* ----------
 * AfterTriggerExecute()
 *
 *	Fetch the required tuples back from the heap and fire one
 *	single trigger function.
 *
 *	Frequently, this will be fired many times in a row for triggers of
 *	a single relation.  Therefore, we cache the open relation and provide
 *	fmgr lookup cache space at the caller level.  (For triggers fired at
 *	the end of a query, we can even piggyback on the executor's state.)
 *
 *	When fired for a cross-partition update of a partitioned table, the old
 *	tuple is fetched using 'src_relInfo' (the source leaf partition) and
 *	the new tuple using 'dst_relInfo' (the destination leaf partition), though
 *	both are converted into the root partitioned table's format before passing
 *	to the trigger function.
 *
 *	event: event currently being fired.
 *	relInfo: result relation for event.
 *	src_relInfo: source partition of a cross-partition update
 *	dst_relInfo: its destination partition
 *	trigdesc: working copy of rel's trigger info.
 *	finfo: array of fmgr lookup cache entries (one per trigger in trigdesc).
 *	instr: array of EXPLAIN ANALYZE instrumentation nodes (one per trigger),
 *		or NULL if no instrumentation is wanted.
 *	per_tuple_context: memory context to call trigger function in.
 *	trig_tuple_slot1: scratch slot for tg_trigtuple (foreign tables only)
 *	trig_tuple_slot2: scratch slot for tg_newtuple (foreign tables only)
 * ----------
 */
#[allow(clippy::too_many_arguments)]
unsafe fn AfterTriggerExecute(
    estate: *mut EState,
    event: AfterTriggerEvent,
    relInfo: *mut ResultRelInfo,
    src_relInfo: *mut ResultRelInfo,
    dst_relInfo: *mut ResultRelInfo,
    trigdesc: *mut TriggerDesc,
    finfo: *mut FmgrInfo,
    instr: *mut TriggerInstrumentation,
    per_tuple_context: MemoryContext,
    trig_tuple_slot1: *mut TupleTableSlot,
    trig_tuple_slot2: *mut TupleTableSlot,
) {
    pg_func!(AfterTriggerExecute);
    let rel: Relation = (*relInfo).ri_RelationDesc;
    let src_rel: Relation = (*src_relInfo).ri_RelationDesc;
    let dst_rel: Relation = (*dst_relInfo).ri_RelationDesc;
    let evtshared: AfterTriggerShared = GetTriggerSharedData(event);
    let tgoid: Oid = (*evtshared).ats_tgoid;
    let mut LocTriggerData: TriggerData = zeroed(); /* = {0} */
    /* uninitialized in the C; GetUserIdAndSecContext() sets both */
    let mut save_rolid: Oid = InvalidOid;
    let mut save_sec_context: c_int = 0;
    let rettuple: HeapTuple;
    let mut tgindx: c_int;
    let mut should_free_trig: bool = false;
    let mut should_free_new: bool = false;

    /*
     * Locate trigger in trigdesc.  It might not be present, and in fact the
     * trigdesc could be NULL, if the trigger was dropped since the event was
     * queued.  In that case, silently do nothing.
     */
    if trigdesc.is_null() {
        return;
    }
    tgindx = 0;
    while tgindx < (*trigdesc).numtriggers {
        if (*(*trigdesc).triggers.offset(tgindx as isize)).tgoid == tgoid {
            LocTriggerData.tg_trigger = (*trigdesc).triggers.offset(tgindx as isize);
            break;
        }
        tgindx += 1;
    }
    if LocTriggerData.tg_trigger.is_null() {
        return;
    }

    /*
     * If doing EXPLAIN ANALYZE, start charging time to this trigger. We want
     * to include time spent re-fetching tuples in the trigger cost.
     */
    if !instr.is_null() {
        InstrStartTrigger(instr.offset(tgindx as isize));
    }

    /*
     * Fetch the required tuple(s).
     */
    match (*event).ate_flags & AFTER_TRIGGER_TUP_BITS {
        /*
         * case AFTER_TRIGGER_FDW_FETCH falls through to case
         * AFTER_TRIGGER_FDW_REUSE: one arm for both, with the FETCH case's
         * own code under a test of the switch value.
         */
        tupbits @ (AFTER_TRIGGER_FDW_FETCH | AFTER_TRIGGER_FDW_REUSE) => {
            if tupbits == AFTER_TRIGGER_FDW_FETCH {
                let fdw_tuplestore: *mut Tuplestorestate = GetCurrentFDWTuplestore();

                if !tuplestore_gettupleslot(fdw_tuplestore, true, false, trig_tuple_slot1) {
                    elog!(ERROR, "failed to fetch tuple1 for AFTER trigger");
                }

                if ((*evtshared).ats_event & TRIGGER_EVENT_OPMASK as TriggerEvent)
                    == TRIGGER_EVENT_UPDATE as TriggerEvent
                    && !tuplestore_gettupleslot(fdw_tuplestore, true, false, trig_tuple_slot2)
                {
                    elog!(ERROR, "failed to fetch tuple2 for AFTER trigger");
                }
            }
            /* pg_fallthrough; */
            /* case AFTER_TRIGGER_FDW_REUSE: */

            /*
             * Store tuple in the slot so that tg_trigtuple does not reference
             * tuplestore memory.  (It is formally possible for the trigger
             * function to queue trigger events that add to the same
             * tuplestore, which can push other tuples out of memory.)  The
             * distinction is academic, because we start with a minimal tuple
             * that is stored as a heap tuple, constructed in different memory
             * context, in the slot anyway.
             */
            LocTriggerData.tg_trigslot = trig_tuple_slot1;
            LocTriggerData.tg_trigtuple =
                ExecFetchSlotHeapTuple(trig_tuple_slot1, true, &raw mut should_free_trig);

            if ((*evtshared).ats_event & TRIGGER_EVENT_OPMASK as TriggerEvent)
                == TRIGGER_EVENT_UPDATE as TriggerEvent
            {
                LocTriggerData.tg_newslot = trig_tuple_slot2;
                LocTriggerData.tg_newtuple =
                    ExecFetchSlotHeapTuple(trig_tuple_slot2, true, &raw mut should_free_new);
            } else {
                LocTriggerData.tg_newtuple = null_mut();
            }
        }

        _ => {
            if ItemPointerIsValid(&raw const (*event).ate_ctid1) {
                let src_slot: *mut TupleTableSlot = ExecGetTriggerOldSlot(estate, src_relInfo);

                if !table_tuple_fetch_row_version(
                    src_rel,
                    &raw mut (*event).ate_ctid1,
                    SnapshotAny(),
                    src_slot,
                ) {
                    elog!(ERROR, "failed to fetch tuple1 for AFTER trigger");
                }

                /*
                 * Store the tuple fetched from the source partition into the
                 * target (root partitioned) table slot, converting if needed.
                 */
                if src_relInfo != relInfo {
                    let map: *mut TupleConversionMap = ExecGetChildToRootMap(src_relInfo);

                    LocTriggerData.tg_trigslot = ExecGetTriggerOldSlot(estate, relInfo);
                    if !map.is_null() {
                        execute_attr_map_slot((*map).attrMap, src_slot, LocTriggerData.tg_trigslot);
                    } else {
                        ExecCopySlot(LocTriggerData.tg_trigslot, src_slot);
                    }
                } else {
                    LocTriggerData.tg_trigslot = src_slot;
                }
                LocTriggerData.tg_trigtuple = ExecFetchSlotHeapTuple(
                    LocTriggerData.tg_trigslot,
                    false,
                    &raw mut should_free_trig,
                );
            } else {
                LocTriggerData.tg_trigtuple = null_mut();
            }

            /* don't touch ctid2 if not there */
            if (((*event).ate_flags & AFTER_TRIGGER_TUP_BITS) == AFTER_TRIGGER_2CTID
                || ((*event).ate_flags & AFTER_TRIGGER_CP_UPDATE) != 0)
                && ItemPointerIsValid(&raw const (*event).ate_ctid2)
            {
                let dst_slot: *mut TupleTableSlot = ExecGetTriggerNewSlot(estate, dst_relInfo);

                if !table_tuple_fetch_row_version(
                    dst_rel,
                    &raw mut (*event).ate_ctid2,
                    SnapshotAny(),
                    dst_slot,
                ) {
                    elog!(ERROR, "failed to fetch tuple2 for AFTER trigger");
                }

                /*
                 * Store the tuple fetched from the destination partition into
                 * the target (root partitioned) table slot, converting if
                 * needed.
                 */
                if dst_relInfo != relInfo {
                    let map: *mut TupleConversionMap = ExecGetChildToRootMap(dst_relInfo);

                    LocTriggerData.tg_newslot = ExecGetTriggerNewSlot(estate, relInfo);
                    if !map.is_null() {
                        execute_attr_map_slot((*map).attrMap, dst_slot, LocTriggerData.tg_newslot);
                    } else {
                        ExecCopySlot(LocTriggerData.tg_newslot, dst_slot);
                    }
                } else {
                    LocTriggerData.tg_newslot = dst_slot;
                }
                LocTriggerData.tg_newtuple = ExecFetchSlotHeapTuple(
                    LocTriggerData.tg_newslot,
                    false,
                    &raw mut should_free_new,
                );
            } else {
                LocTriggerData.tg_newtuple = null_mut();
            }
        }
    }

    /*
     * Set up the tuplestore information to let the trigger have access to
     * transition tables.  When we first make a transition table available to
     * a trigger, mark it "closed" so that it cannot change anymore.  If any
     * additional events of the same type get queued in the current trigger
     * query level, they'll go into new transition tables.
     */
    LocTriggerData.tg_newtable = null_mut();
    LocTriggerData.tg_oldtable = LocTriggerData.tg_newtable;
    if !(*evtshared).ats_table.is_null() {
        if !(*LocTriggerData.tg_trigger).tgoldtable.is_null() {
            LocTriggerData.tg_oldtable = (*(*evtshared).ats_table).old_tuplestore;
            (*(*evtshared).ats_table).closed = true;
        }

        if !(*LocTriggerData.tg_trigger).tgnewtable.is_null() {
            LocTriggerData.tg_newtable = (*(*evtshared).ats_table).new_tuplestore;
            (*(*evtshared).ats_table).closed = true;
        }
    }

    /*
     * Setup the remaining trigger information
     */
    LocTriggerData.type_ = T_TriggerData;
    LocTriggerData.tg_event =
        (*evtshared).ats_event & (TRIGGER_EVENT_OPMASK | TRIGGER_EVENT_ROW) as TriggerEvent;
    LocTriggerData.tg_relation = rel;
    if TRIGGER_FOR_UPDATE((*LocTriggerData.tg_trigger).tgtype as c_int) != 0 {
        LocTriggerData.tg_updatedcols = (*evtshared).ats_modifiedcols;
    }

    MemoryContextReset(per_tuple_context);

    /*
     * If necessary, become the role that was active when the trigger got
     * queued.  Note that the role might have been dropped since the trigger
     * was queued, but if that is a problem, we will get an error later.
     * Checking here would still leave a race condition.
     */
    GetUserIdAndSecContext(&raw mut save_rolid, &raw mut save_sec_context);
    if save_rolid != (*evtshared).ats_rolid {
        SetUserIdAndSecContext(
            (*evtshared).ats_rolid,
            save_sec_context | SECURITY_LOCAL_USERID_CHANGE,
        );
    }

    /*
     * Call the trigger and throw away any possibly returned updated tuple.
     * (Don't let ExecCallTriggerFunc measure EXPLAIN time.)
     */
    rettuple = ExecCallTriggerFunc(
        &raw mut LocTriggerData,
        tgindx,
        finfo,
        null_mut(),
        per_tuple_context,
    );
    if !rettuple.is_null()
        && rettuple != LocTriggerData.tg_trigtuple
        && rettuple != LocTriggerData.tg_newtuple
    {
        heap_freetuple(rettuple);
    }

    /* Restore the current role if necessary */
    if save_rolid != (*evtshared).ats_rolid {
        SetUserIdAndSecContext(save_rolid, save_sec_context);
    }

    /*
     * Release resources
     */
    if should_free_trig {
        heap_freetuple(LocTriggerData.tg_trigtuple);
    }
    if should_free_new {
        heap_freetuple(LocTriggerData.tg_newtuple);
    }

    /* don't clear slots' contents if foreign table */
    if trig_tuple_slot1.is_null() {
        if !LocTriggerData.tg_trigslot.is_null() {
            ExecClearTuple(LocTriggerData.tg_trigslot);
        }
        if !LocTriggerData.tg_newslot.is_null() {
            ExecClearTuple(LocTriggerData.tg_newslot);
        }
    }

    /*
     * If doing EXPLAIN ANALYZE, stop charging time to this trigger, and count
     * the firing of the trigger.
     */
    if !instr.is_null() {
        InstrStopTrigger(instr.offset(tgindx as isize), 1);
    }
}

/*
 * afterTriggerMarkEvents()
 *
 *	Scan the given event list for not yet invoked events.  Mark the ones
 *	that can be invoked now with the current firing ID.
 *
 *	If move_list isn't NULL, events that are not to be invoked now are
 *	transferred to move_list.
 *
 *	When immediate_only is true, do not invoke currently-deferred triggers.
 *	(This will be false only at main transaction exit.)
 *
 *	Returns true if any invokable events were found.
 */
unsafe fn afterTriggerMarkEvents(
    events: *mut AfterTriggerEventList,
    move_list: *mut AfterTriggerEventList,
    immediate_only: bool,
) -> bool {
    pg_func!(afterTriggerMarkEvents);
    let mut found: bool = false;
    let mut deferred_found: bool = false;
    let mut event: AfterTriggerEvent;
    let mut chunk: *mut AfterTriggerEventChunk;

    for_each_event_chunk!(event, chunk, (*events), {
        let evtshared: AfterTriggerShared = GetTriggerSharedData(event);
        let mut defer_it: bool = false;

        if ((*event).ate_flags & (AFTER_TRIGGER_DONE | AFTER_TRIGGER_IN_PROGRESS)) == 0 {
            /*
             * This trigger hasn't been called or scheduled yet. Check if we
             * should call it now.
             */
            if immediate_only && afterTriggerCheckState(evtshared) {
                defer_it = true;
            } else {
                /*
                 * Mark it as to be fired in this firing cycle.
                 */
                (*evtshared).ats_firing_id = afterTriggers.firing_counter;
                (*event).ate_flags |= AFTER_TRIGGER_IN_PROGRESS;
                found = true;
            }
        }

        /*
         * If it's deferred, move it to move_list, if requested.
         */
        if defer_it && !move_list.is_null() {
            deferred_found = true;
            /* add it to move_list */
            afterTriggerAddEvent(move_list, event, evtshared);
            /* mark original copy "done" so we don't do it again */
            (*event).ate_flags |= AFTER_TRIGGER_DONE;
        }
    });

    /*
     * We could allow deferred triggers if, before the end of the
     * security-restricted operation, we were to verify that a SET CONSTRAINTS
     * ... IMMEDIATE has fired all such triggers.  For now, don't bother.
     */
    if deferred_found && InSecurityRestrictedOperation() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("cannot fire deferred trigger within security-restricted operation")
        );
    }

    found
}

/*
 * afterTriggerInvokeEvents()
 *
 *	Scan the given event list for events that are marked as to be fired
 *	in the current firing cycle, and fire them.
 *
 *	If estate isn't NULL, we use its result relation info to avoid repeated
 *	openings and closing of trigger target relations.  If it is NULL, we
 *	make one locally to cache the info in case there are multiple trigger
 *	events per rel.
 *
 *	When delete_ok is true, it's safe to delete fully-processed events.
 *	(We are not very tense about that: we simply reset a chunk to be empty
 *	if all its events got fired.  The objective here is just to avoid useless
 *	rescanning of events when a trigger queues new events during transaction
 *	end, so it's not necessary to worry much about the case where only
 *	some events are fired.)
 *
 *	Returns true if no unfired events remain in the list (this allows us
 *	to avoid repeating afterTriggerMarkEvents).
 */
unsafe fn afterTriggerInvokeEvents(
    events: *mut AfterTriggerEventList,
    firing_id: CommandId,
    mut estate: *mut EState,
    delete_ok: bool,
) -> bool {
    let mut all_fired: bool = true;
    let mut chunk: *mut AfterTriggerEventChunk;
    let per_tuple_context: MemoryContext;
    let mut local_estate: bool = false;
    let mut rInfo: *mut ResultRelInfo = null_mut();
    let mut rel: Relation = null_mut();
    let mut trigdesc: *mut TriggerDesc = null_mut();
    let mut finfo: *mut FmgrInfo = null_mut();
    let mut instr: *mut TriggerInstrumentation = null_mut();
    let mut slot1: *mut TupleTableSlot = null_mut();
    let mut slot2: *mut TupleTableSlot = null_mut();

    /* Make a local EState if need be */
    if estate.is_null() {
        estate = CreateExecutorState();
        local_estate = true;
    }

    /* Make a per-tuple memory context for trigger function calls */
    per_tuple_context = AllocSetContextCreate(
        CurrentMemoryContext,
        c"AfterTriggerTupleContext",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    for_each_chunk!(chunk, (*events), {
        let mut event: AfterTriggerEvent;
        let mut all_fired_in_chunk: bool = true;

        for_each_event!(event, chunk, {
            let evtshared: AfterTriggerShared = GetTriggerSharedData(event);

            /*
             * Is it one for me to fire?
             */
            if ((*event).ate_flags & AFTER_TRIGGER_IN_PROGRESS) != 0
                && (*evtshared).ats_firing_id == firing_id
            {
                let src_rInfo: *mut ResultRelInfo;
                let dst_rInfo: *mut ResultRelInfo;

                /*
                 * So let's fire it... but first, find the correct relation if
                 * this is not the same relation as before.
                 */
                if rel.is_null() || RelationGetRelid(rel) != (*evtshared).ats_relid {
                    rInfo = ExecGetTriggerResultRel(estate, (*evtshared).ats_relid, null_mut());
                    rel = (*rInfo).ri_RelationDesc;
                    /* Catch calls with insufficient relcache refcounting */
                    Assert!(!RelationHasReferenceCountZero(rel));
                    trigdesc = (*rInfo).ri_TrigDesc;
                    /* caution: trigdesc could be NULL here */
                    finfo = (*rInfo).ri_TrigFunctions;
                    instr = (*rInfo).ri_TrigInstrument;
                    if !slot1.is_null() {
                        ExecDropSingleTupleTableSlot(slot1);
                        ExecDropSingleTupleTableSlot(slot2);
                        slot2 = null_mut();
                        slot1 = slot2;
                    }
                    if (*(*rel).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
                        slot1 =
                            MakeSingleTupleTableSlot((*rel).rd_att, &raw const TTSOpsMinimalTuple);
                        slot2 =
                            MakeSingleTupleTableSlot((*rel).rd_att, &raw const TTSOpsMinimalTuple);
                    }
                }

                /*
                 * Look up source and destination partition result rels of a
                 * cross-partition update event.
                 */
                if ((*event).ate_flags & AFTER_TRIGGER_TUP_BITS) == AFTER_TRIGGER_CP_UPDATE {
                    Assert!(OidIsValid((*event).ate_src_part) && OidIsValid((*event).ate_dst_part));
                    src_rInfo = ExecGetTriggerResultRel(estate, (*event).ate_src_part, rInfo);
                    dst_rInfo = ExecGetTriggerResultRel(estate, (*event).ate_dst_part, rInfo);
                } else {
                    dst_rInfo = rInfo;
                    src_rInfo = dst_rInfo;
                }

                /*
                 * Fire it.  Note that the AFTER_TRIGGER_IN_PROGRESS flag is
                 * still set, so recursive examinations of the event list
                 * won't try to re-fire it.
                 */
                AfterTriggerExecute(
                    estate,
                    event,
                    rInfo,
                    src_rInfo,
                    dst_rInfo,
                    trigdesc,
                    finfo,
                    instr,
                    per_tuple_context,
                    slot1,
                    slot2,
                );

                /*
                 * Mark the event as done.
                 */
                (*event).ate_flags &= !AFTER_TRIGGER_IN_PROGRESS;
                (*event).ate_flags |= AFTER_TRIGGER_DONE;
            } else if ((*event).ate_flags & AFTER_TRIGGER_DONE) == 0 {
                /* something remains to be done */
                all_fired_in_chunk = false;
                all_fired = all_fired_in_chunk;
            }
        });

        /* Clear the chunk if delete_ok and nothing left of interest */
        if delete_ok && all_fired_in_chunk {
            (*chunk).freeptr = CHUNK_DATA_START(chunk);
            (*chunk).endfree = (*chunk).endptr;

            /*
             * If it's last chunk, must sync event list's tailfree too.  Note
             * that delete_ok must NOT be passed as true if there could be
             * additional AfterTriggerEventList values pointing at this event
             * list, since we'd fail to fix their copies of tailfree.
             */
            if chunk == (*events).tail {
                (*events).tailfree = (*chunk).freeptr;
            }
        }
    });
    if !slot1.is_null() {
        ExecDropSingleTupleTableSlot(slot1);
        ExecDropSingleTupleTableSlot(slot2);
    }

    /* Release working resources */
    MemoryContextDelete(per_tuple_context);

    if local_estate {
        ExecCloseResultRelations(estate);
        ExecResetTupleTable((*estate).es_tupleTable, false);
        FreeExecutorState(estate);
    }

    all_fired
}

/*
 * GetAfterTriggersTableData
 *
 * Find or create an AfterTriggersTableData struct for the specified
 * trigger event (relation + operation type).  Ignore existing structs
 * marked "closed"; we don't want to put any additional tuples into them,
 * nor change their stmt-triggers-fired state.
 *
 * Note: the AfterTriggersTableData list is allocated in the current
 * (sub)transaction's CurTransactionContext.  This is OK because
 * we don't need it to live past AfterTriggerEndQuery.
 */
unsafe fn GetAfterTriggersTableData(relid: Oid, cmdType: CmdType) -> *mut AfterTriggersTableData {
    let mut table: *mut AfterTriggersTableData;
    let qs: *mut AfterTriggersQueryData;
    let oldcxt: MemoryContext;
    let mut lc: *mut ListCell;

    /* At this level, cmdType should not be, eg, CMD_MERGE */
    Assert!(cmdType == CMD_INSERT || cmdType == CMD_UPDATE || cmdType == CMD_DELETE);

    /* Caller should have ensured query_depth is OK. */
    Assert!(
        afterTriggers.query_depth >= 0 && afterTriggers.query_depth < afterTriggers.maxquerydepth
    );
    qs = afterTriggers
        .query_stack
        .offset(afterTriggers.query_depth as isize);

    foreach!(lc, (*qs).tables, {
        table = *lfirst(lc) as *mut AfterTriggersTableData;
        if (*table).relid == relid && (*table).cmdType == cmdType && !(*table).closed {
            return table;
        }
    });

    oldcxt = MemoryContextSwitchTo(CurTransactionContext);

    table = palloc0_object::<AfterTriggersTableData>();
    (*table).relid = relid;
    (*table).cmdType = cmdType;
    (*qs).tables = lappend((*qs).tables, table as *mut c_void);

    MemoryContextSwitchTo(oldcxt);

    table
}

/*
 * Returns a TupleTableSlot suitable for holding the tuples to be put
 * into AfterTriggersTableData's transition table tuplestores.
 */
unsafe fn GetAfterTriggersStoreSlot(
    table: *mut AfterTriggersTableData,
    mut tupdesc: TupleDesc,
) -> *mut TupleTableSlot {
    /* Create it if not already done. */
    if (*table).storeslot.is_null() {
        let oldcxt: MemoryContext;

        /*
         * We need this slot only until AfterTriggerEndQuery, but making it
         * last till end-of-subxact is good enough.  It'll be freed by
         * AfterTriggerFreeQuery().  However, the passed-in tupdesc might have
         * a different lifespan, so we'd better make a copy of that.
         */
        oldcxt = MemoryContextSwitchTo(CurTransactionContext);
        tupdesc = CreateTupleDescCopy(tupdesc);
        (*table).storeslot = MakeSingleTupleTableSlot(tupdesc, &raw const TTSOpsVirtual);
        MemoryContextSwitchTo(oldcxt);
    }

    (*table).storeslot
}

/*
 * MakeTransitionCaptureState
 *
 * Make a TransitionCaptureState object for the given TriggerDesc, target
 * relation, and operation type.  The TCS object holds all the state needed
 * to decide whether to capture tuples in transition tables.
 *
 * If there are no triggers in 'trigdesc' that request relevant transition
 * tables, then return NULL.
 *
 * The resulting object can be passed to the ExecAR* functions.  When
 * dealing with child tables, the caller can set tcs_original_insert_tuple
 * to avoid having to reconstruct the original tuple in the root table's
 * format.
 *
 * Note that we copy the flags from a parent table into this struct (rather
 * than subsequently using the relation's TriggerDesc directly) so that we can
 * use it to control collection of transition tuples from child tables.
 *
 * Per SQL spec, all operations of the same kind (INSERT/UPDATE/DELETE)
 * on the same table during one query should share one transition table.
 * Therefore, the Tuplestores are owned by an AfterTriggersTableData struct
 * looked up using the table OID + CmdType, and are merely referenced by
 * the TransitionCaptureState objects we hand out to callers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MakeTransitionCaptureState(
    trigdesc: *mut TriggerDesc,
    relid: Oid,
    cmdType: CmdType,
) -> *mut TransitionCaptureState {
    pg_func!(MakeTransitionCaptureState);
    let state: *mut TransitionCaptureState;
    let need_old_upd: bool;
    let need_new_upd: bool;
    let need_old_del: bool;
    let need_new_ins: bool;
    let ins_table: *mut AfterTriggersTableData;
    let upd_table: *mut AfterTriggersTableData;
    let del_table: *mut AfterTriggersTableData;
    let oldcxt: MemoryContext;
    let saveResourceOwner: ResourceOwner;

    if trigdesc.is_null() {
        return null_mut();
    }

    /* Detect which table(s) we need. */
    match cmdType {
        CMD_INSERT => {
            need_new_upd = false;
            need_old_del = need_new_upd;
            need_old_upd = need_old_del;
            need_new_ins = (*trigdesc).trig_insert_new_table;
        }
        CMD_UPDATE => {
            need_old_upd = (*trigdesc).trig_update_old_table;
            need_new_upd = (*trigdesc).trig_update_new_table;
            need_new_ins = false;
            need_old_del = need_new_ins;
        }
        CMD_DELETE => {
            need_old_del = (*trigdesc).trig_delete_old_table;
            need_new_ins = false;
            need_new_upd = need_new_ins;
            need_old_upd = need_new_upd;
        }
        CMD_MERGE => {
            need_old_upd = (*trigdesc).trig_update_old_table;
            need_new_upd = (*trigdesc).trig_update_new_table;
            need_old_del = (*trigdesc).trig_delete_old_table;
            need_new_ins = (*trigdesc).trig_insert_new_table;
        }
        _ => {
            elog!(ERROR, "unexpected CmdType: %d", cmdType as c_int);
            /* keep compiler quiet: the C's assignments after elog are unreachable */
        }
    }
    if !need_old_upd && !need_new_upd && !need_new_ins && !need_old_del {
        return null_mut();
    }

    /* Check state, like AfterTriggerSaveEvent. */
    if afterTriggers.query_depth < 0 {
        elog!(
            ERROR,
            "MakeTransitionCaptureState() called outside of query"
        );
    }

    /* Be sure we have enough space to record events at this query depth. */
    if afterTriggers.query_depth >= afterTriggers.maxquerydepth {
        AfterTriggerEnlargeQueryState();
    }

    /*
     * Find or create AfterTriggersTableData struct(s) to hold the
     * tuplestore(s).  If there's a matching struct but it's marked closed,
     * ignore it; we need a newer one.
     *
     * Note: MERGE must use the same AfterTriggersTableData structs as INSERT,
     * UPDATE, and DELETE, so that any MERGE'd tuples are added to the same
     * tuplestores as tuples from any INSERT, UPDATE, or DELETE commands
     * running in the same top-level command (e.g., in a writable CTE).
     *
     * Note: the AfterTriggersTableData list, as well as the tuplestores, are
     * allocated in the current (sub)transaction's CurTransactionContext, and
     * the tuplestores are managed by the (sub)transaction's resource owner.
     * This is sufficient lifespan because we do not allow triggers using
     * transition tables to be deferrable; they will be fired during
     * AfterTriggerEndQuery, after which it's okay to delete the data.
     */
    if need_new_ins {
        ins_table = GetAfterTriggersTableData(relid, CMD_INSERT);
    } else {
        ins_table = null_mut();
    }

    if need_old_upd || need_new_upd {
        upd_table = GetAfterTriggersTableData(relid, CMD_UPDATE);
    } else {
        upd_table = null_mut();
    }

    if need_old_del {
        del_table = GetAfterTriggersTableData(relid, CMD_DELETE);
    } else {
        del_table = null_mut();
    }

    /* Now create required tuplestore(s), if we don't have them already. */
    oldcxt = MemoryContextSwitchTo(CurTransactionContext);
    saveResourceOwner = CurrentResourceOwner;
    CurrentResourceOwner = CurTransactionResourceOwner;

    if need_old_upd && (*upd_table).old_tuplestore.is_null() {
        (*upd_table).old_tuplestore = tuplestore_begin_heap(false, false, work_mem);
    }
    if need_new_upd && (*upd_table).new_tuplestore.is_null() {
        (*upd_table).new_tuplestore = tuplestore_begin_heap(false, false, work_mem);
    }
    if need_old_del && (*del_table).old_tuplestore.is_null() {
        (*del_table).old_tuplestore = tuplestore_begin_heap(false, false, work_mem);
    }
    if need_new_ins && (*ins_table).new_tuplestore.is_null() {
        (*ins_table).new_tuplestore = tuplestore_begin_heap(false, false, work_mem);
    }

    CurrentResourceOwner = saveResourceOwner;
    MemoryContextSwitchTo(oldcxt);

    /* Now build the TransitionCaptureState struct, in caller's context */
    state = palloc0_object::<TransitionCaptureState>();
    (*state).tcs_delete_old_table = need_old_del;
    (*state).tcs_update_old_table = need_old_upd;
    (*state).tcs_update_new_table = need_new_upd;
    (*state).tcs_insert_new_table = need_new_ins;
    /* the fields point to the header's opaque AfterTriggersTableData */
    (*state).tcs_insert_private = ins_table as *mut pg_sys::AfterTriggersTableData;
    (*state).tcs_update_private = upd_table as *mut pg_sys::AfterTriggersTableData;
    (*state).tcs_delete_private = del_table as *mut pg_sys::AfterTriggersTableData;

    state
}

/* ----------
 * AfterTriggerBeginXact()
 *
 *	Called at transaction start (either BEGIN or implicit for single
 *	statement outside of transaction block).
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AfterTriggerBeginXact() {
    /*
     * Initialize after-trigger state structure to empty
     */
    afterTriggers.firing_counter = 1 as CommandId; /* mustn't be 0 */
    afterTriggers.query_depth = -1;

    /*
     * Verify that there is no leftover state remaining.  If these assertions
     * trip, it means that AfterTriggerEndXact wasn't called or didn't clean
     * up properly.
     */
    Assert!(afterTriggers.state.is_null());
    Assert!(afterTriggers.query_stack.is_null());
    Assert!(afterTriggers.maxquerydepth == 0);
    Assert!(afterTriggers.event_cxt.is_null());
    Assert!(afterTriggers.events.head.is_null());
    Assert!(afterTriggers.trans_stack.is_null());
    Assert!(afterTriggers.maxtransdepth == 0);
}

/* ----------
 * AfterTriggerBeginQuery()
 *
 *	Called just before we start processing a single query within a
 *	transaction (or subtransaction).  Most of the real work gets deferred
 *	until somebody actually tries to queue a trigger event.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AfterTriggerBeginQuery() {
    /* Increase the query stack depth */
    afterTriggers.query_depth = afterTriggers.query_depth.wrapping_add(1);
}

/* ----------
 * AfterTriggerEndQuery()
 *
 *	Called after one query has been completely processed. At this time
 *	we invoke all AFTER IMMEDIATE trigger events queued by the query, and
 *	transfer deferred trigger events to the global deferred-trigger list.
 *
 *	Note that this must be called BEFORE closing down the executor
 *	with ExecutorEnd, because we make use of the EState's info about
 *	target relations.  Normally it is called from ExecutorFinish.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AfterTriggerEndQuery(estate: *mut EState) {
    let mut qs: *mut AfterTriggersQueryData;

    /* Must be inside a query, too */
    Assert!(afterTriggers.query_depth >= 0);

    /*
     * If we never even got as far as initializing the event stack, there
     * certainly won't be any events, so exit quickly.
     */
    if afterTriggers.query_depth >= afterTriggers.maxquerydepth {
        afterTriggers.query_depth = afterTriggers.query_depth.wrapping_sub(1);
        return;
    }

    /*
     * Process all immediate-mode triggers queued by the query, and move the
     * deferred ones to the main list of deferred events.
     *
     * Notice that we decide which ones will be fired, and put the deferred
     * ones on the main list, before anything is actually fired.  This ensures
     * reasonably sane behavior if a trigger function does SET CONSTRAINTS ...
     * IMMEDIATE: all events we have decided to defer will be available for it
     * to fire.
     *
     * We loop in case a trigger queues more events at the same query level.
     * Ordinary trigger functions, including all PL/pgSQL trigger functions,
     * will instead fire any triggers in a dedicated query level.  Foreign key
     * enforcement triggers do add to the current query level, thanks to their
     * passing fire_triggers = false to SPI_execute_snapshot().  Other
     * C-language triggers might do likewise.
     *
     * If we find no firable events, we don't have to increment
     * firing_counter.
     */
    qs = afterTriggers
        .query_stack
        .offset(afterTriggers.query_depth as isize);

    loop {
        if afterTriggerMarkEvents(&raw mut (*qs).events, &raw mut afterTriggers.events, true) {
            /* firing_counter++ on a uint32 */
            let firing_id: CommandId = afterTriggers.firing_counter;
            afterTriggers.firing_counter = afterTriggers.firing_counter.wrapping_add(1);
            let oldtail: *mut AfterTriggerEventChunk = (*qs).events.tail;

            if afterTriggerInvokeEvents(&raw mut (*qs).events, firing_id, estate, false) {
                break; /* all fired */
            }

            /*
             * Firing a trigger could result in query_stack being repalloc'd,
             * so we must recalculate qs after each afterTriggerInvokeEvents
             * call.  Furthermore, it's unsafe to pass delete_ok = true here,
             * because that could cause afterTriggerInvokeEvents to try to
             * access qs->events after the stack has been repalloc'd.
             */
            qs = afterTriggers
                .query_stack
                .offset(afterTriggers.query_depth as isize);

            /*
             * We'll need to scan the events list again.  To reduce the cost
             * of doing so, get rid of completely-fired chunks.  We know that
             * all events were marked IN_PROGRESS or DONE at the conclusion of
             * afterTriggerMarkEvents, so any still-interesting events must
             * have been added after that, and so must be in the chunk that
             * was then the tail chunk, or in later chunks.  So, zap all
             * chunks before oldtail.  This is approximately the same set of
             * events we would have gotten rid of by passing delete_ok = true.
             */
            Assert!(!oldtail.is_null());
            /* the callee changes (*qs).events.head: clippy cannot see that */
            #[allow(clippy::while_immutable_condition)]
            while (*qs).events.head != oldtail {
                afterTriggerDeleteHeadEventChunk(qs);
            }
        } else {
            break;
        }
    }

    /* Release query-level-local storage, including tuplestores if any */
    AfterTriggerFreeQuery(
        afterTriggers
            .query_stack
            .offset(afterTriggers.query_depth as isize),
    );

    afterTriggers.query_depth = afterTriggers.query_depth.wrapping_sub(1);
}

/*
 * AfterTriggerFreeQuery
 *	Release subsidiary storage for a trigger query level.
 *	This includes closing down tuplestores.
 *	Note: it's important for this to be safe if interrupted by an error
 *	and then called again for the same query level.
 */
unsafe fn AfterTriggerFreeQuery(qs: *mut AfterTriggersQueryData) {
    let mut ts: *mut Tuplestorestate;
    let tables: *mut List;
    let mut lc: *mut ListCell;

    /* Drop the trigger events */
    afterTriggerFreeEventList(&raw mut (*qs).events);

    /* Drop FDW tuplestore if any */
    ts = (*qs).fdw_tuplestore;
    (*qs).fdw_tuplestore = null_mut();
    if !ts.is_null() {
        tuplestore_end(ts);
    }

    /* Release per-table subsidiary storage */
    tables = (*qs).tables;
    foreach!(lc, tables, {
        let table: *mut AfterTriggersTableData = *lfirst(lc) as *mut AfterTriggersTableData;

        ts = (*table).old_tuplestore;
        (*table).old_tuplestore = null_mut();
        if !ts.is_null() {
            tuplestore_end(ts);
        }
        ts = (*table).new_tuplestore;
        (*table).new_tuplestore = null_mut();
        if !ts.is_null() {
            tuplestore_end(ts);
        }
        if !(*table).storeslot.is_null() {
            let slot: *mut TupleTableSlot = (*table).storeslot;

            (*table).storeslot = null_mut();
            ExecDropSingleTupleTableSlot(slot);
        }
    });

    /*
     * Now free the AfterTriggersTableData structs and list cells.  Reset list
     * pointer first; if list_free_deep somehow gets an error, better to leak
     * that storage than have an infinite loop.
     */
    (*qs).tables = NIL;
    list_free_deep(tables);
}

/* ----------
 * AfterTriggerFireDeferred()
 *
 *	Called just before the current transaction is committed. At this
 *	time we invoke all pending DEFERRED triggers.
 *
 *	It is possible for other modules to queue additional deferred triggers
 *	during pre-commit processing; therefore xact.c may have to call this
 *	multiple times.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AfterTriggerFireDeferred() {
    let events: *mut AfterTriggerEventList;
    let mut snap_pushed: bool = false;

    /* Must not be inside a query */
    Assert!(afterTriggers.query_depth == -1);

    /*
     * If there are any triggers to fire, make sure we have set a snapshot for
     * them to use.  (Since PortalRunUtility doesn't set a snap for COMMIT, we
     * can't assume ActiveSnapshot is valid on entry.)
     */
    events = &raw mut afterTriggers.events;
    if !(*events).head.is_null() {
        PushActiveSnapshot(GetTransactionSnapshot());
        snap_pushed = true;
    }

    /*
     * Run all the remaining triggers.  Loop until they are all gone, in case
     * some trigger queues more for us to do.
     */
    while afterTriggerMarkEvents(events, null_mut(), false) {
        /* firing_counter++ on a uint32 */
        let firing_id: CommandId = afterTriggers.firing_counter;
        afterTriggers.firing_counter = afterTriggers.firing_counter.wrapping_add(1);

        if afterTriggerInvokeEvents(events, firing_id, null_mut(), true) {
            break; /* all fired */
        }
    }

    /*
     * We don't bother freeing the event list, since it will go away anyway
     * (and more efficiently than via pfree) in AfterTriggerEndXact.
     */

    if snap_pushed {
        PopActiveSnapshot();
    }
}

/* ----------
 * AfterTriggerEndXact()
 *
 *	The current transaction is finishing.
 *
 *	Any unfired triggers are canceled so we simply throw
 *	away anything we know.
 *
 *	Note: it is possible for this to be called repeatedly in case of
 *	error during transaction abort; therefore, do not complain if
 *	already closed down.
 * ----------
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* isCommit is unused in the C too */
pub unsafe extern "C" fn AfterTriggerEndXact(isCommit: bool) {
    /*
     * Forget the pending-events list.
     *
     * Since all the info is in TopTransactionContext or children thereof, we
     * don't really need to do anything to reclaim memory.  However, the
     * pending-events list could be large, and so it's useful to discard it as
     * soon as possible --- especially if we are aborting because we ran out
     * of memory for the list!
     */
    if !afterTriggers.event_cxt.is_null() {
        MemoryContextDelete(afterTriggers.event_cxt);
        afterTriggers.event_cxt = null_mut();
        afterTriggers.events.head = null_mut();
        afterTriggers.events.tail = null_mut();
        afterTriggers.events.tailfree = null_mut();
    }

    /*
     * Forget any subtransaction state as well.  Since this can't be very
     * large, we let the eventual reset of TopTransactionContext free the
     * memory instead of doing it here.
     */
    afterTriggers.trans_stack = null_mut();
    afterTriggers.maxtransdepth = 0;

    /*
     * Forget the query stack and constraint-related state information.  As
     * with the subtransaction state information, we don't bother freeing the
     * memory here.
     */
    afterTriggers.query_stack = null_mut();
    afterTriggers.maxquerydepth = 0;
    afterTriggers.state = null_mut();

    /* No more afterTriggers manipulation until next transaction starts. */
    afterTriggers.query_depth = -1;
}

/*
 * AfterTriggerBeginSubXact()
 *
 *	Start a subtransaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AfterTriggerBeginSubXact() {
    let my_level: c_int = GetCurrentTransactionNestLevel();

    /*
     * Allocate more space in the trans_stack if needed.  (Note: because the
     * minimum nest level of a subtransaction is 2, we waste the first couple
     * entries of the array; not worth the notational effort to avoid it.)
     */
    while my_level >= afterTriggers.maxtransdepth {
        if afterTriggers.maxtransdepth == 0 {
            /* Arbitrarily initialize for max of 8 subtransaction levels */
            afterTriggers.trans_stack = MemoryContextAlloc(
                TopTransactionContext,
                8 * size_of::<AfterTriggersTransData>(),
            ) as *mut AfterTriggersTransData;
            afterTriggers.maxtransdepth = 8;
        } else {
            /* repalloc will keep the stack in the same context */
            let new_alloc: c_int = afterTriggers.maxtransdepth.wrapping_mul(2);

            afterTriggers.trans_stack = repalloc(
                afterTriggers.trans_stack as *mut c_void,
                (new_alloc as Size).wrapping_mul(size_of::<AfterTriggersTransData>()),
            ) as *mut AfterTriggersTransData;
            afterTriggers.maxtransdepth = new_alloc;
        }
    }

    /*
     * Push the current information into the stack.  The SET CONSTRAINTS state
     * is not saved until/unless changed.  Likewise, we don't make a
     * per-subtransaction event context until needed.
     */
    (*afterTriggers.trans_stack.offset(my_level as isize)).state = null_mut();
    (*afterTriggers.trans_stack.offset(my_level as isize)).events = afterTriggers.events;
    (*afterTriggers.trans_stack.offset(my_level as isize)).query_depth = afterTriggers.query_depth;
    (*afterTriggers.trans_stack.offset(my_level as isize)).firing_counter =
        afterTriggers.firing_counter;
}

/*
 * AfterTriggerEndSubXact()
 *
 *	The current subtransaction is ending.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AfterTriggerEndSubXact(isCommit: bool) {
    let my_level: c_int = GetCurrentTransactionNestLevel();
    let state: SetConstraintState;
    let mut event: AfterTriggerEvent;
    let mut chunk: *mut AfterTriggerEventChunk;
    let subxact_firing_id: CommandId;

    /*
     * Pop the prior state if needed.
     */
    if isCommit {
        Assert!(my_level < afterTriggers.maxtransdepth);
        /* If we saved a prior state, we don't need it anymore */
        state = (*afterTriggers.trans_stack.offset(my_level as isize)).state;
        if !state.is_null() {
            pfree(state as *mut c_void);
        }
        /* this avoids double pfree if error later: */
        (*afterTriggers.trans_stack.offset(my_level as isize)).state = null_mut();
        Assert!(
            afterTriggers.query_depth
                == (*afterTriggers.trans_stack.offset(my_level as isize)).query_depth
        );
    } else {
        /*
         * Aborting.  It is possible subxact start failed before calling
         * AfterTriggerBeginSubXact, in which case we mustn't risk touching
         * trans_stack levels that aren't there.
         */
        if my_level >= afterTriggers.maxtransdepth {
            return;
        }

        /*
         * Release query-level storage for queries being aborted, and restore
         * query_depth to its pre-subxact value.  This assumes that a
         * subtransaction will not add events to query levels started in a
         * earlier transaction state.
         */
        while afterTriggers.query_depth
            > (*afterTriggers.trans_stack.offset(my_level as isize)).query_depth
        {
            if afterTriggers.query_depth < afterTriggers.maxquerydepth {
                AfterTriggerFreeQuery(
                    afterTriggers
                        .query_stack
                        .offset(afterTriggers.query_depth as isize),
                );
            }
            afterTriggers.query_depth = afterTriggers.query_depth.wrapping_sub(1);
        }
        Assert!(
            afterTriggers.query_depth
                == (*afterTriggers.trans_stack.offset(my_level as isize)).query_depth
        );

        /*
         * Restore the global deferred-event list to its former length,
         * discarding any events queued by the subxact.
         */
        afterTriggerRestoreEventList(
            &raw mut afterTriggers.events,
            &raw const (*afterTriggers.trans_stack.offset(my_level as isize)).events,
        );

        /*
         * Restore the trigger state.  If the saved state is NULL, then this
         * subxact didn't save it, so it doesn't need restoring.
         */
        state = (*afterTriggers.trans_stack.offset(my_level as isize)).state;
        if !state.is_null() {
            pfree(afterTriggers.state as *mut c_void);
            afterTriggers.state = state;
        }
        /* this avoids double pfree if error later: */
        (*afterTriggers.trans_stack.offset(my_level as isize)).state = null_mut();

        /*
         * Scan for any remaining deferred events that were marked DONE or IN
         * PROGRESS by this subxact or a child, and un-mark them. We can
         * recognize such events because they have a firing ID greater than or
         * equal to the firing_counter value we saved at subtransaction start.
         * (This essentially assumes that the current subxact includes all
         * subxacts started after it.)
         */
        subxact_firing_id = (*afterTriggers.trans_stack.offset(my_level as isize)).firing_counter;
        for_each_event_chunk!(event, chunk, afterTriggers.events, {
            let evtshared: AfterTriggerShared = GetTriggerSharedData(event);

            if ((*event).ate_flags & (AFTER_TRIGGER_DONE | AFTER_TRIGGER_IN_PROGRESS)) != 0 {
                if (*evtshared).ats_firing_id >= subxact_firing_id {
                    (*event).ate_flags &= !(AFTER_TRIGGER_DONE | AFTER_TRIGGER_IN_PROGRESS);
                }
            }
        });
    }
}

/*
 * Get the transition table for the given event and depending on whether we are
 * processing the old or the new tuple.
 */
unsafe fn GetAfterTriggersTransitionTable(
    event: c_int,
    oldslot: *mut TupleTableSlot,
    newslot: *mut TupleTableSlot,
    transition_capture: *mut TransitionCaptureState,
) -> *mut Tuplestorestate {
    let mut tuplestore: *mut Tuplestorestate = null_mut();
    let delete_old_table: bool = (*transition_capture).tcs_delete_old_table;
    let update_old_table: bool = (*transition_capture).tcs_update_old_table;
    let update_new_table: bool = (*transition_capture).tcs_update_new_table;
    let insert_new_table: bool = (*transition_capture).tcs_insert_new_table;

    /*
     * For INSERT events NEW should be non-NULL, for DELETE events OLD should
     * be non-NULL, whereas for UPDATE events normally both OLD and NEW are
     * non-NULL.  But for UPDATE events fired for capturing transition tuples
     * during UPDATE partition-key row movement, OLD is NULL when the event is
     * for a row being inserted, whereas NEW is NULL when the event is for a
     * row being deleted.
     */
    Assert!(!(event == TRIGGER_EVENT_DELETE && delete_old_table && TupIsNull(oldslot)));
    Assert!(!(event == TRIGGER_EVENT_INSERT && insert_new_table && TupIsNull(newslot)));

    /*
     * The tcs_*_private fields point to the header's opaque
     * AfterTriggersTableData; this file's struct is what they really are.
     */
    if !TupIsNull(oldslot) {
        Assert!(TupIsNull(newslot));
        if event == TRIGGER_EVENT_DELETE && delete_old_table {
            tuplestore = (*((*transition_capture).tcs_delete_private
                as *mut AfterTriggersTableData))
                .old_tuplestore;
        } else if event == TRIGGER_EVENT_UPDATE && update_old_table {
            tuplestore = (*((*transition_capture).tcs_update_private
                as *mut AfterTriggersTableData))
                .old_tuplestore;
        }
    } else if !TupIsNull(newslot) {
        Assert!(TupIsNull(oldslot));
        if event == TRIGGER_EVENT_INSERT && insert_new_table {
            tuplestore = (*((*transition_capture).tcs_insert_private
                as *mut AfterTriggersTableData))
                .new_tuplestore;
        } else if event == TRIGGER_EVENT_UPDATE && update_new_table {
            tuplestore = (*((*transition_capture).tcs_update_private
                as *mut AfterTriggersTableData))
                .new_tuplestore;
        }
    }

    tuplestore
}

/*
 * Add the given heap tuple to the given tuplestore, applying the conversion
 * map if necessary.
 *
 * If original_insert_tuple is given, we can add that tuple without conversion.
 */
#[allow(unused_variables)] /* estate is unused in the C too */
unsafe fn TransitionTableAddTuple(
    estate: *mut EState,
    event: c_int,
    transition_capture: *mut TransitionCaptureState,
    relinfo: *mut ResultRelInfo,
    slot: *mut TupleTableSlot,
    original_insert_tuple: *mut TupleTableSlot,
    tuplestore: *mut Tuplestorestate,
) {
    pg_func!(TransitionTableAddTuple);
    let map: *mut TupleConversionMap;

    /*
     * Nothing needs to be done if we don't have a tuplestore.
     */
    if tuplestore.is_null() {
        return;
    }

    if !original_insert_tuple.is_null() {
        tuplestore_puttupleslot(tuplestore, original_insert_tuple);
    } else {
        /* else if ((map = ExecGetChildToRootMap(relinfo)) != NULL) */
        map = ExecGetChildToRootMap(relinfo);
        if !map.is_null() {
            let table: *mut AfterTriggersTableData;
            let storeslot: *mut TupleTableSlot;

            /* the tcs_*_private fields point to this file's struct */
            match event {
                TRIGGER_EVENT_INSERT => {
                    table = (*transition_capture).tcs_insert_private as *mut AfterTriggersTableData;
                }
                TRIGGER_EVENT_UPDATE => {
                    table = (*transition_capture).tcs_update_private as *mut AfterTriggersTableData;
                }
                TRIGGER_EVENT_DELETE => {
                    table = (*transition_capture).tcs_delete_private as *mut AfterTriggersTableData;
                }
                _ => {
                    elog!(ERROR, "invalid after-trigger event code: %d", event);
                    /* table = NULL; keep compiler quiet (unreachable after elog) */
                }
            }

            storeslot = GetAfterTriggersStoreSlot(table, (*map).outdesc);
            execute_attr_map_slot((*map).attrMap, slot, storeslot);
            tuplestore_puttupleslot(tuplestore, storeslot);
        } else {
            tuplestore_puttupleslot(tuplestore, slot);
        }
    }
}

/* ----------
 * AfterTriggerEnlargeQueryState()
 *
 *	Prepare the necessary state so that we can record AFTER trigger events
 *	queued by a query.  It is allowed to have nested queries within a
 *	(sub)transaction, so we need to have separate state for each query
 *	nesting level.
 * ----------
 */
unsafe fn AfterTriggerEnlargeQueryState() {
    let mut init_depth: c_int = afterTriggers.maxquerydepth;

    Assert!(afterTriggers.query_depth >= afterTriggers.maxquerydepth);

    if afterTriggers.maxquerydepth == 0 {
        let new_alloc: c_int = Max(afterTriggers.query_depth.wrapping_add(1), 8);

        afterTriggers.query_stack = MemoryContextAlloc(
            TopTransactionContext,
            (new_alloc as Size).wrapping_mul(size_of::<AfterTriggersQueryData>()),
        ) as *mut AfterTriggersQueryData;
        afterTriggers.maxquerydepth = new_alloc;
    } else {
        /* repalloc will keep the stack in the same context */
        let old_alloc: c_int = afterTriggers.maxquerydepth;
        let new_alloc: c_int = Max(
            afterTriggers.query_depth.wrapping_add(1),
            old_alloc.wrapping_mul(2),
        );

        afterTriggers.query_stack = repalloc(
            afterTriggers.query_stack as *mut c_void,
            (new_alloc as Size).wrapping_mul(size_of::<AfterTriggersQueryData>()),
        ) as *mut AfterTriggersQueryData;
        afterTriggers.maxquerydepth = new_alloc;
    }

    /* Initialize new array entries to empty */
    while init_depth < afterTriggers.maxquerydepth {
        let qs: *mut AfterTriggersQueryData = afterTriggers.query_stack.offset(init_depth as isize);

        (*qs).events.head = null_mut();
        (*qs).events.tail = null_mut();
        (*qs).events.tailfree = null_mut();
        (*qs).fdw_tuplestore = null_mut();
        (*qs).tables = NIL;

        init_depth += 1;
    }
}

/*
 * Create an empty SetConstraintState with room for numalloc trigstates
 */
unsafe fn SetConstraintStateCreate(mut numalloc: c_int) -> SetConstraintState {
    let state: SetConstraintState;

    /* Behave sanely with numalloc == 0 */
    if numalloc <= 0 {
        numalloc = 1;
    }

    /*
     * We assume that zeroing will correctly initialize the state values.
     */
    state = MemoryContextAllocZero(
        TopTransactionContext,
        offset_of!(SetConstraintStateData, trigstates)
            .wrapping_add((numalloc as Size).wrapping_mul(size_of::<SetConstraintTriggerData>())),
    ) as SetConstraintState;

    (*state).numalloc = numalloc;

    state
}

/*
 * Copy a SetConstraintState
 */
unsafe fn SetConstraintStateCopy(origstate: SetConstraintState) -> SetConstraintState {
    let state: SetConstraintState;

    state = SetConstraintStateCreate((*origstate).numstates);

    (*state).all_isset = (*origstate).all_isset;
    (*state).all_isdeferred = (*origstate).all_isdeferred;
    (*state).numstates = (*origstate).numstates;
    memcpy(
        (&raw mut (*state).trigstates) as *mut c_void,
        (&raw const (*origstate).trigstates) as *const c_void,
        ((*origstate).numstates as Size).wrapping_mul(size_of::<SetConstraintTriggerData>()) as _,
    );

    state
}

/*
 * Add a per-trigger item to a SetConstraintState.  Returns possibly-changed
 * pointer to the state object (it will change if we have to repalloc).
 */
unsafe fn SetConstraintStateAddItem(
    mut state: SetConstraintState,
    tgoid: Oid,
    tgisdeferred: bool,
) -> SetConstraintState {
    if (*state).numstates >= (*state).numalloc {
        let mut newalloc: c_int = (*state).numalloc.wrapping_mul(2);

        newalloc = Max(newalloc, 8); /* in case original has size 0 */
        state = repalloc(
            state as *mut c_void,
            offset_of!(SetConstraintStateData, trigstates).wrapping_add(
                (newalloc as Size).wrapping_mul(size_of::<SetConstraintTriggerData>()),
            ),
        ) as SetConstraintState;
        (*state).numalloc = newalloc;
        Assert!((*state).numstates < (*state).numalloc);
    }

    (*(&raw mut (*state).trigstates)
        .cast::<SetConstraintTriggerData>()
        .offset((*state).numstates as isize))
    .sct_tgoid = tgoid;
    (*(&raw mut (*state).trigstates)
        .cast::<SetConstraintTriggerData>()
        .offset((*state).numstates as isize))
    .sct_tgisdeferred = tgisdeferred;
    (*state).numstates = (*state).numstates.wrapping_add(1);

    state
}

/* ----------
 * AfterTriggerSetState()
 *
 *	Execute the SET CONSTRAINTS ... utility command.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AfterTriggerSetState(stmt: *mut ConstraintsSetStmt) {
    pg_func!(AfterTriggerSetState);
    let my_level: c_int = GetCurrentTransactionNestLevel();

    /* If we haven't already done so, initialize our state. */
    if afterTriggers.state.is_null() {
        afterTriggers.state = SetConstraintStateCreate(8);
    }

    /*
     * If in a subtransaction, and we didn't save the current state already,
     * save it so it can be restored if the subtransaction aborts.
     */
    if my_level > 1
        && (*afterTriggers.trans_stack.offset(my_level as isize))
            .state
            .is_null()
    {
        (*afterTriggers.trans_stack.offset(my_level as isize)).state =
            SetConstraintStateCopy(afterTriggers.state);
    }

    /*
     * Handle SET CONSTRAINTS ALL ...
     */
    if (*stmt).constraints == NIL {
        /*
         * Forget any previous SET CONSTRAINTS commands in this transaction.
         */
        (*afterTriggers.state).numstates = 0;

        /*
         * Set the per-transaction ALL state to known.
         */
        (*afterTriggers.state).all_isset = true;
        (*afterTriggers.state).all_isdeferred = (*stmt).deferred;
    } else {
        let conrel: Relation;
        let tgrel: Relation;
        let mut conoidlist: *mut List = NIL;
        let mut tgoidlist: *mut List = NIL;
        let mut lc: *mut ListCell;

        /*
         * Handle SET CONSTRAINTS constraint-name [, ...]
         *
         * First, identify all the named constraints and make a list of their
         * OIDs.  Since, unlike the SQL spec, we allow multiple constraints of
         * the same name within a schema, the specifications are not
         * necessarily unique.  Our strategy is to target all matching
         * constraints within the first search-path schema that has any
         * matches, but disregard matches in schemas beyond the first match.
         * (This is a bit odd but it's the historical behavior.)
         *
         * A constraint in a partitioned table may have corresponding
         * constraints in the partitions.  Grab those too.
         */
        conrel = table_open(ConstraintRelationId as Oid, AccessShareLock as LOCKMODE);

        foreach!(lc, (*stmt).constraints, {
            let constraint: *mut RangeVar = *lfirst(lc) as *mut RangeVar;
            let mut found: bool;
            let namespacelist: *mut List;
            let mut nslc: *mut ListCell;

            if !(*constraint).catalogname.is_null() {
                if strcmp((*constraint).catalogname, get_database_name(MyDatabaseId)) != 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "cross-database references are not implemented: \"%s.%s.%s\"",
                            (*constraint).catalogname,
                            (*constraint).schemaname,
                            (*constraint).relname
                        )
                    );
                }
            }

            /*
             * If we're given the schema name with the constraint, look only
             * in that schema.  If given a bare constraint name, use the
             * search path to find the first matching constraint.
             */
            if !(*constraint).schemaname.is_null() {
                let namespaceId: Oid = LookupExplicitNamespace((*constraint).schemaname, false);

                namespacelist = list_make1_oid(namespaceId);
            } else {
                namespacelist = fetch_search_path(true);
            }

            found = false;
            foreach!(nslc, namespacelist, {
                let namespaceId: Oid = lfirst_oid(nslc);
                let conscan: SysScanDesc;
                let mut skey = MaybeUninit::<[ScanKeyData; 2]>::uninit();
                let mut tup: HeapTuple;

                ScanKeyInit(
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                    Anum_pg_constraint_conname as AttrNumber,
                    BTEqualStrategyNumber as StrategyNumber,
                    F_NAMEEQ as RegProcedure,
                    CStringGetDatum((*constraint).relname),
                );
                ScanKeyInit(
                    skey.as_mut_ptr().cast::<ScanKeyData>().add(1),
                    Anum_pg_constraint_connamespace as AttrNumber,
                    BTEqualStrategyNumber as StrategyNumber,
                    F_OIDEQ as RegProcedure,
                    ObjectIdGetDatum(namespaceId),
                );

                conscan = systable_beginscan(
                    conrel,
                    ConstraintNameNspIndexId as Oid,
                    true,
                    null_mut(),
                    2,
                    skey.as_mut_ptr().cast::<ScanKeyData>(),
                );

                loop {
                    tup = systable_getnext(conscan);
                    if !HeapTupleIsValid(tup) {
                        break;
                    }
                    let con: Form_pg_constraint = GETSTRUCT(tup) as Form_pg_constraint;

                    if (*con).condeferrable {
                        conoidlist = lappend_oid(conoidlist, (*con).oid);
                    } else if (*stmt).deferred {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_WRONG_OBJECT_TYPE),
                            errmsg!("constraint \"%s\" is not deferrable", (*constraint).relname)
                        );
                    }
                    found = true;
                }

                systable_endscan(conscan);

                /*
                 * Once we've found a matching constraint we do not search
                 * later parts of the search path.
                 */
                if found {
                    break;
                }
            });

            list_free(namespacelist);

            /*
             * Not found ?
             */
            if !found {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!("constraint \"%s\" does not exist", (*constraint).relname)
                );
            }
        });

        /*
         * Scan for any possible descendants of the constraints.  We append
         * whatever we find to the same list that we're scanning; this has the
         * effect that we create new scans for those, too, so if there are
         * further descendents, we'll also catch them.
         */
        foreach!(lc, conoidlist, {
            let parent: Oid = lfirst_oid(lc);
            let mut key = MaybeUninit::<ScanKeyData>::uninit();
            let scan: SysScanDesc;
            let mut tuple: HeapTuple;

            ScanKeyInit(
                key.as_mut_ptr(),
                Anum_pg_constraint_conparentid as AttrNumber,
                BTEqualStrategyNumber as StrategyNumber,
                F_OIDEQ as RegProcedure,
                ObjectIdGetDatum(parent),
            );

            scan = systable_beginscan(
                conrel,
                ConstraintParentIndexId as Oid,
                true,
                null_mut(),
                1,
                key.as_mut_ptr(),
            );

            loop {
                tuple = systable_getnext(scan);
                if !HeapTupleIsValid(tuple) {
                    break;
                }
                let con: Form_pg_constraint = GETSTRUCT(tuple) as Form_pg_constraint;

                conoidlist = lappend_oid(conoidlist, (*con).oid);
            }

            systable_endscan(scan);
        });

        table_close(conrel, AccessShareLock as LOCKMODE);

        /*
         * Now, locate the trigger(s) implementing each of these constraints,
         * and make a list of their OIDs.
         */
        tgrel = table_open(TriggerRelationId as Oid, AccessShareLock as LOCKMODE);

        foreach!(lc, conoidlist, {
            let conoid: Oid = lfirst_oid(lc);
            let mut skey = MaybeUninit::<ScanKeyData>::uninit();
            let tgscan: SysScanDesc;
            let mut htup: HeapTuple;

            ScanKeyInit(
                skey.as_mut_ptr(),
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
                skey.as_mut_ptr(),
            );

            loop {
                htup = systable_getnext(tgscan);
                if !HeapTupleIsValid(htup) {
                    break;
                }
                let pg_trigger: Form_pg_trigger = GETSTRUCT(htup) as Form_pg_trigger;

                /*
                 * Silently skip triggers that are marked as non-deferrable in
                 * pg_trigger.  This is not an error condition, since a
                 * deferrable RI constraint may have some non-deferrable
                 * actions.
                 */
                if (*pg_trigger).tgdeferrable {
                    tgoidlist = lappend_oid(tgoidlist, (*pg_trigger).oid);
                }
            }

            systable_endscan(tgscan);
        });

        table_close(tgrel, AccessShareLock as LOCKMODE);

        /*
         * Now we can set the trigger states of individual triggers for this
         * xact.
         */
        foreach!(lc, tgoidlist, {
            let tgoid: Oid = lfirst_oid(lc);
            let state: SetConstraintState = afterTriggers.state;
            let mut found: bool = false;
            let mut i: c_int;

            i = 0;
            while i < (*state).numstates {
                let trigstate: *mut SetConstraintTriggerData = (&raw mut (*state).trigstates)
                    .cast::<SetConstraintTriggerData>()
                    .offset(i as isize);

                if (*trigstate).sct_tgoid == tgoid {
                    (*trigstate).sct_tgisdeferred = (*stmt).deferred;
                    found = true;
                    break;
                }
                i += 1;
            }
            if !found {
                afterTriggers.state = SetConstraintStateAddItem(state, tgoid, (*stmt).deferred);
            }
        });
    }

    /*
     * SQL99 requires that when a constraint is set to IMMEDIATE, any deferred
     * checks against that constraint must be made when the SET CONSTRAINTS
     * command is executed -- i.e. the effects of the SET CONSTRAINTS command
     * apply retroactively.  We've updated the constraints state, so scan the
     * list of previously deferred events to fire any that have now become
     * immediate.
     *
     * Obviously, if this was SET ... DEFERRED then it can't have converted
     * any unfired events to immediate, so we need do nothing in that case.
     */
    if !(*stmt).deferred {
        let events: *mut AfterTriggerEventList = &raw mut afterTriggers.events;
        let mut snapshot_set: bool = false;

        while afterTriggerMarkEvents(events, null_mut(), true) {
            /* firing_counter++ on a uint32 */
            let firing_id: CommandId = afterTriggers.firing_counter;
            afterTriggers.firing_counter = afterTriggers.firing_counter.wrapping_add(1);

            /*
             * Make sure a snapshot has been established in case trigger
             * functions need one.  Note that we avoid setting a snapshot if
             * we don't find at least one trigger that has to be fired now.
             * This is so that BEGIN; SET CONSTRAINTS ...; SET TRANSACTION
             * ISOLATION LEVEL SERIALIZABLE; ... works properly.  (If we are
             * at the start of a transaction it's not possible for any trigger
             * events to be queued yet.)
             */
            if !snapshot_set {
                PushActiveSnapshot(GetTransactionSnapshot());
                snapshot_set = true;
            }

            /*
             * We can delete fired events if we are at top transaction level,
             * but we'd better not if inside a subtransaction, since the
             * subtransaction could later get rolled back.
             */
            if afterTriggerInvokeEvents(events, firing_id, null_mut(), !IsSubTransaction()) {
                break; /* all fired */
            }
        }

        if snapshot_set {
            PopActiveSnapshot();
        }
    }
}

/* ----------
 * AfterTriggerPendingOnRel()
 *		Test to see if there are any pending after-trigger events for rel.
 *
 * This is used by TRUNCATE, CLUSTER, ALTER TABLE, etc to detect whether
 * it is unsafe to perform major surgery on a relation.  Note that only
 * local pending events are examined.  We assume that having exclusive lock
 * on a rel guarantees there are no unserviced events in other backends ---
 * but having a lock does not prevent there being such events in our own.
 *
 * In some scenarios it'd be reasonable to remove pending events (more
 * specifically, mark them DONE by the current subxact) but without a lot
 * of knowledge of the trigger semantics we can't do this in general.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AfterTriggerPendingOnRel(relid: Oid) -> bool {
    let mut event: AfterTriggerEvent;
    let mut chunk: *mut AfterTriggerEventChunk;
    let mut depth: c_int;

    /* Scan queued events */
    for_each_event_chunk!(event, chunk, afterTriggers.events, {
        let evtshared: AfterTriggerShared = GetTriggerSharedData(event);

        /*
         * We can ignore completed events.  (Even if a DONE flag is rolled
         * back by subxact abort, it's OK because the effects of the TRUNCATE
         * or whatever must get rolled back too.)
         */
        if ((*event).ate_flags & AFTER_TRIGGER_DONE) != 0 {
            continue;
        }

        if (*evtshared).ats_relid == relid {
            return true;
        }
    });

    /*
     * Also scan events queued by incomplete queries.  This could only matter
     * if TRUNCATE/etc is executed by a function or trigger within an updating
     * query on the same relation, which is pretty perverse, but let's check.
     */
    depth = 0;
    while depth <= afterTriggers.query_depth && depth < afterTriggers.maxquerydepth {
        for_each_event_chunk!(
            event,
            chunk,
            (*afterTriggers.query_stack.offset(depth as isize)).events,
            {
                let evtshared: AfterTriggerShared = GetTriggerSharedData(event);

                if ((*event).ate_flags & AFTER_TRIGGER_DONE) != 0 {
                    continue;
                }

                if (*evtshared).ats_relid == relid {
                    return true;
                }
            }
        );
        depth += 1;
    }

    false
}

/* ----------
 * AfterTriggerSaveEvent()
 *
 *	Called by ExecA[RS]...Triggers() to queue up the triggers that should
 *	be fired for an event.
 *
 *	NOTE: this is called whenever there are any triggers associated with
 *	the event (even if they are disabled).  This function decides which
 *	triggers actually need to be queued.  It is also called after each row,
 *	even if there are no triggers for that event, if there are any AFTER
 *	STATEMENT triggers for the statement which use transition tables, so that
 *	the transition tuplestores can be built.  Furthermore, if the transition
 *	capture is happening for UPDATEd rows being moved to another partition due
 *	to the partition-key being changed, then this function is called once when
 *	the row is deleted (to capture OLD row), and once when the row is inserted
 *	into another partition (to capture NEW row).  This is done separately because
 *	DELETE and INSERT happen on different tables.
 *
 *	Transition tuplestores are built now, rather than when events are pulled
 *	off of the queue because AFTER ROW triggers are allowed to select from the
 *	transition tables for the statement.
 *
 *	This contains special support to queue the update events for the case where
 *	a partitioned table undergoing a cross-partition update may have foreign
 *	keys pointing into it.  Normally, a partitioned table's row triggers are
 *	not fired because the leaf partition(s) which are modified as a result of
 *	the operation on the partitioned table contain the same triggers which are
 *	fired instead. But that general scheme can cause problematic behavior with
 *	foreign key triggers during cross-partition updates, which are implemented
 *	as DELETE on the source partition followed by INSERT into the destination
 *	partition.  Specifically, firing DELETE triggers would lead to the wrong
 *	foreign key action to be enforced considering that the original command is
 *	UPDATE; in this case, this function is called with relinfo as the
 *	partitioned table, and src_partinfo and dst_partinfo referring to the
 *	source and target leaf partitions, respectively.
 *
 *	is_crosspart_update is true either when a DELETE event is fired on the
 *	source partition (which is to be ignored) or an UPDATE event is fired on
 *	the root partitioned table.
 * ----------
 */
#[allow(clippy::too_many_arguments)]
unsafe fn AfterTriggerSaveEvent(
    estate: *mut EState,
    relinfo: *mut ResultRelInfo,
    src_partinfo: *mut ResultRelInfo,
    dst_partinfo: *mut ResultRelInfo,
    event: c_int,
    row_trigger: bool,
    mut oldslot: *mut TupleTableSlot,
    mut newslot: *mut TupleTableSlot,
    recheckIndexes: *mut List,
    modifiedCols: *mut Bitmapset,
    transition_capture: *mut TransitionCaptureState,
    is_crosspart_update: bool,
) {
    pg_func!(AfterTriggerSaveEvent);
    let rel: Relation = (*relinfo).ri_RelationDesc;
    let trigdesc: *mut TriggerDesc = (*relinfo).ri_TrigDesc;
    /*
     * uninitialized in the C; the fields an event's flags say it has are all
     * set before it is copied, and only those are copied
     */
    let mut new_event: AfterTriggerEventData = zeroed();
    /* uninitialized in the C; every field is set before it is used */
    let mut new_shared: AfterTriggerSharedData = zeroed();
    let relkind: c_char = (*(*rel).rd_rel).relkind;
    let tgtype_event: c_int;
    let tgtype_level: c_int;
    let mut i: c_int;
    let mut fdw_tuplestore: *mut Tuplestorestate = null_mut();

    /*
     * Check state.  We use a normal test not Assert because it is possible to
     * reach here in the wrong state given misconfigured RI triggers, in
     * particular deferring a cascade action trigger.
     */
    if afterTriggers.query_depth < 0 {
        elog!(ERROR, "AfterTriggerSaveEvent() called outside of query");
    }

    /* Be sure we have enough space to record events at this query depth. */
    if afterTriggers.query_depth >= afterTriggers.maxquerydepth {
        AfterTriggerEnlargeQueryState();
    }

    /*
     * If the directly named relation has any triggers with transition tables,
     * then we need to capture transition tuples.
     */
    if row_trigger && !transition_capture.is_null() {
        let original_insert_tuple: *mut TupleTableSlot =
            (*transition_capture).tcs_original_insert_tuple;

        /*
         * Capture the old tuple in the appropriate transition table based on
         * the event.
         */
        if !TupIsNull(oldslot) {
            let old_tuplestore: *mut Tuplestorestate;

            old_tuplestore =
                GetAfterTriggersTransitionTable(event, oldslot, null_mut(), transition_capture);
            TransitionTableAddTuple(
                estate,
                event,
                transition_capture,
                relinfo,
                oldslot,
                null_mut(),
                old_tuplestore,
            );
        }

        /*
         * Capture the new tuple in the appropriate transition table based on
         * the event.
         */
        if !TupIsNull(newslot) {
            let new_tuplestore: *mut Tuplestorestate;

            new_tuplestore =
                GetAfterTriggersTransitionTable(event, null_mut(), newslot, transition_capture);
            TransitionTableAddTuple(
                estate,
                event,
                transition_capture,
                relinfo,
                newslot,
                original_insert_tuple,
                new_tuplestore,
            );
        }

        /*
         * If transition tables are the only reason we're here, return. As
         * mentioned above, we can also be here during update tuple routing in
         * presence of transition tables, in which case this function is
         * called separately for OLD and NEW, so we expect exactly one of them
         * to be NULL.
         */
        if trigdesc.is_null()
            || (event == TRIGGER_EVENT_DELETE && !(*trigdesc).trig_delete_after_row)
            || (event == TRIGGER_EVENT_INSERT && !(*trigdesc).trig_insert_after_row)
            || (event == TRIGGER_EVENT_UPDATE && !(*trigdesc).trig_update_after_row)
            || (event == TRIGGER_EVENT_UPDATE && (TupIsNull(oldslot) ^ TupIsNull(newslot)))
        {
            return;
        }
    }

    /*
     * We normally don't see partitioned tables here for row level triggers
     * except in the special case of a cross-partition update.  In that case,
     * nodeModifyTable.c:ExecCrossPartitionUpdateForeignKey() calls here to
     * queue an update event on the root target partitioned table, also
     * passing the source and destination partitions and their tuples.
     */
    Assert!(
        !row_trigger
            || (*(*rel).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char
            || (is_crosspart_update
                && TRIGGER_FIRED_BY_UPDATE(event as TriggerEvent)
                && !src_partinfo.is_null()
                && !dst_partinfo.is_null())
    );

    /*
     * Validate the event code and collect the associated tuple CTIDs.
     *
     * The event code will be used both as a bitmask and an array offset, so
     * validation is important to make sure we don't walk off the edge of our
     * arrays.
     *
     * Also, if we're considering statement-level triggers, check whether we
     * already queued a set of them for this event, and cancel the prior set
     * if so.  This preserves the behavior that statement-level triggers fire
     * just once per statement and fire after row-level triggers.
     */
    match event {
        TRIGGER_EVENT_INSERT => {
            tgtype_event = TRIGGER_TYPE_INSERT;
            if row_trigger {
                Assert!(oldslot.is_null());
                Assert!(!newslot.is_null());
                ItemPointerCopy(&raw const (*newslot).tts_tid, &raw mut new_event.ate_ctid1);
                ItemPointerSetInvalid(&raw mut new_event.ate_ctid2);
            } else {
                Assert!(oldslot.is_null());
                Assert!(newslot.is_null());
                ItemPointerSetInvalid(&raw mut new_event.ate_ctid1);
                ItemPointerSetInvalid(&raw mut new_event.ate_ctid2);
                cancel_prior_stmt_triggers(RelationGetRelid(rel), CMD_INSERT, event);
            }
        }
        TRIGGER_EVENT_DELETE => {
            tgtype_event = TRIGGER_TYPE_DELETE;
            if row_trigger {
                Assert!(!oldslot.is_null());
                Assert!(newslot.is_null());
                ItemPointerCopy(&raw const (*oldslot).tts_tid, &raw mut new_event.ate_ctid1);
                ItemPointerSetInvalid(&raw mut new_event.ate_ctid2);
            } else {
                Assert!(oldslot.is_null());
                Assert!(newslot.is_null());
                ItemPointerSetInvalid(&raw mut new_event.ate_ctid1);
                ItemPointerSetInvalid(&raw mut new_event.ate_ctid2);
                cancel_prior_stmt_triggers(RelationGetRelid(rel), CMD_DELETE, event);
            }
        }
        TRIGGER_EVENT_UPDATE => {
            tgtype_event = TRIGGER_TYPE_UPDATE;
            if row_trigger {
                Assert!(!oldslot.is_null());
                Assert!(!newslot.is_null());
                ItemPointerCopy(&raw const (*oldslot).tts_tid, &raw mut new_event.ate_ctid1);
                ItemPointerCopy(&raw const (*newslot).tts_tid, &raw mut new_event.ate_ctid2);

                /*
                 * Also remember the OIDs of partitions to fetch these tuples
                 * out of later in AfterTriggerExecute().
                 */
                if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
                    Assert!(!src_partinfo.is_null() && !dst_partinfo.is_null());
                    new_event.ate_src_part = RelationGetRelid((*src_partinfo).ri_RelationDesc);
                    new_event.ate_dst_part = RelationGetRelid((*dst_partinfo).ri_RelationDesc);
                }
            } else {
                Assert!(oldslot.is_null());
                Assert!(newslot.is_null());
                ItemPointerSetInvalid(&raw mut new_event.ate_ctid1);
                ItemPointerSetInvalid(&raw mut new_event.ate_ctid2);
                cancel_prior_stmt_triggers(RelationGetRelid(rel), CMD_UPDATE, event);
            }
        }
        TRIGGER_EVENT_TRUNCATE => {
            tgtype_event = TRIGGER_TYPE_TRUNCATE;
            Assert!(oldslot.is_null());
            Assert!(newslot.is_null());
            ItemPointerSetInvalid(&raw mut new_event.ate_ctid1);
            ItemPointerSetInvalid(&raw mut new_event.ate_ctid2);
        }
        _ => {
            elog!(ERROR, "invalid after-trigger event code: %d", event);
            /* tgtype_event = 0; keep compiler quiet (unreachable after elog) */
        }
    }

    /* Determine flags */
    if !(relkind == RELKIND_FOREIGN_TABLE as c_char && row_trigger) {
        if row_trigger && event == TRIGGER_EVENT_UPDATE {
            if relkind == RELKIND_PARTITIONED_TABLE as c_char {
                new_event.ate_flags = AFTER_TRIGGER_CP_UPDATE;
            } else {
                new_event.ate_flags = AFTER_TRIGGER_2CTID;
            }
        } else {
            new_event.ate_flags = AFTER_TRIGGER_1CTID;
        }
    }

    /* else, we'll initialize ate_flags for each trigger */

    tgtype_level = if row_trigger {
        TRIGGER_TYPE_ROW
    } else {
        TRIGGER_TYPE_STATEMENT
    };

    /*
     * Must convert/copy the source and destination partition tuples into the
     * root partitioned table's format/slot, because the processing in the
     * loop below expects both oldslot and newslot tuples to be in that form.
     */
    if row_trigger && (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        let mut rootslot: *mut TupleTableSlot;
        let mut map: *mut TupleConversionMap;

        rootslot = ExecGetTriggerOldSlot(estate, relinfo);
        map = ExecGetChildToRootMap(src_partinfo);
        if !map.is_null() {
            oldslot = execute_attr_map_slot((*map).attrMap, oldslot, rootslot);
        } else {
            oldslot = ExecCopySlot(rootslot, oldslot);
        }

        rootslot = ExecGetTriggerNewSlot(estate, relinfo);
        map = ExecGetChildToRootMap(dst_partinfo);
        if !map.is_null() {
            newslot = execute_attr_map_slot((*map).attrMap, newslot, rootslot);
        } else {
            newslot = ExecCopySlot(rootslot, newslot);
        }
    }

    i = 0;
    while i < (*trigdesc).numtriggers {
        let trigger: *mut Trigger = (*trigdesc).triggers.offset(i as isize);

        if !TRIGGER_TYPE_MATCHES(
            (*trigger).tgtype as c_int,
            tgtype_level,
            TRIGGER_TYPE_AFTER,
            tgtype_event,
        ) {
            i += 1;
            continue;
        }
        /* TriggerEnabled takes a TriggerEvent: the C's int-to-uint32 conversion */
        if !TriggerEnabled(
            estate,
            relinfo,
            trigger,
            event as TriggerEvent,
            modifiedCols,
            oldslot,
            newslot,
        ) {
            i += 1;
            continue;
        }

        if relkind == RELKIND_FOREIGN_TABLE as c_char && row_trigger {
            if fdw_tuplestore.is_null() {
                fdw_tuplestore = GetCurrentFDWTuplestore();
                new_event.ate_flags = AFTER_TRIGGER_FDW_FETCH;
            } else {
                /* subsequent event for the same tuple */
                new_event.ate_flags = AFTER_TRIGGER_FDW_REUSE;
            }
        }

        /*
         * If the trigger is a foreign key enforcement trigger, there are
         * certain cases where we can skip queueing the event because we can
         * tell by inspection that the FK constraint will still pass. There
         * are also some cases during cross-partition updates of a partitioned
         * table where queuing the event can be skipped.
         */
        if TRIGGER_FIRED_BY_UPDATE(event as TriggerEvent)
            || TRIGGER_FIRED_BY_DELETE(event as TriggerEvent)
        {
            match RI_FKey_trigger_type((*trigger).tgfoid) {
                RI_TRIGGER_PK => {
                    /*
                     * For cross-partitioned updates of partitioned PK table,
                     * skip the event fired by the component delete on the
                     * source leaf partition unless the constraint originates
                     * in the partition itself (!tgisclone), because the
                     * update event that will be fired on the root
                     * (partitioned) target table will be used to perform the
                     * necessary foreign key enforcement action.
                     */
                    if is_crosspart_update
                        && TRIGGER_FIRED_BY_DELETE(event as TriggerEvent)
                        && (*trigger).tgisclone
                    {
                        i += 1;
                        continue;
                    }

                    /* Update or delete on trigger's PK table */
                    if !RI_FKey_pk_upd_check_required(trigger, rel, oldslot, newslot) {
                        /* skip queuing this event */
                        i += 1;
                        continue;
                    }
                }

                RI_TRIGGER_FK => {
                    /*
                     * Update on trigger's FK table.  We can skip the update
                     * event fired on a partitioned table during a
                     * cross-partition of that table, because the insert event
                     * that is fired on the destination leaf partition would
                     * suffice to perform the necessary foreign key check.
                     * Moreover, RI_FKey_fk_upd_check_required() expects to be
                     * passed a tuple that contains system attributes, most of
                     * which are not present in the virtual slot belonging to
                     * a partitioned table.
                     */
                    if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char
                        || !RI_FKey_fk_upd_check_required(trigger, rel, oldslot, newslot)
                    {
                        /* skip queuing this event */
                        i += 1;
                        continue;
                    }
                }

                RI_TRIGGER_NONE => {
                    /*
                     * Not an FK trigger.  No need to queue the update event
                     * fired during a cross-partitioned update of a
                     * partitioned table, because the same row trigger must be
                     * present in the leaf partition(s) that are affected as
                     * part of this update and the events fired on them are
                     * queued instead.
                     */
                    if row_trigger
                        && (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char
                    {
                        i += 1;
                        continue;
                    }
                }

                /* the C's switch has no default */
                _ => {}
            }
        }

        /*
         * If the trigger is a deferred unique constraint check trigger, only
         * queue it if the unique constraint was potentially violated, which
         * we know from index insertion time.
         */
        if (*trigger).tgfoid == F_UNIQUE_KEY_RECHECK as Oid {
            if !list_member_oid(recheckIndexes, (*trigger).tgconstrindid) {
                i += 1;
                continue; /* Uniqueness definitely not violated */
            }
        }

        /*
         * Fill in event structure and add it to the current query's queue.
         * Note we set ats_table to NULL whenever this trigger doesn't use
         * transition tables, to improve sharability of the shared event data.
         */
        /* computed in int, stored into the uint32 TriggerEvent */
        new_shared.ats_event = ((event & TRIGGER_EVENT_OPMASK)
            | (if row_trigger { TRIGGER_EVENT_ROW } else { 0 })
            | (if (*trigger).tgdeferrable {
                AFTER_TRIGGER_DEFERRABLE
            } else {
                0
            })
            | (if (*trigger).tginitdeferred {
                AFTER_TRIGGER_INITDEFERRED
            } else {
                0
            })) as TriggerEvent;
        new_shared.ats_tgoid = (*trigger).tgoid;
        new_shared.ats_relid = RelationGetRelid(rel);
        new_shared.ats_rolid = GetUserId();
        new_shared.ats_firing_id = 0;
        if (!(*trigger).tgoldtable.is_null() || !(*trigger).tgnewtable.is_null())
            && !transition_capture.is_null()
        {
            /* the tcs_*_private fields point to this file's struct */
            match event {
                TRIGGER_EVENT_INSERT => {
                    new_shared.ats_table =
                        (*transition_capture).tcs_insert_private as *mut AfterTriggersTableData;
                }
                TRIGGER_EVENT_UPDATE => {
                    new_shared.ats_table =
                        (*transition_capture).tcs_update_private as *mut AfterTriggersTableData;
                }
                TRIGGER_EVENT_DELETE => {
                    new_shared.ats_table =
                        (*transition_capture).tcs_delete_private as *mut AfterTriggersTableData;
                }
                _ => {
                    /* Must be TRUNCATE, see switch above */
                    new_shared.ats_table = null_mut();
                }
            }
        } else {
            new_shared.ats_table = null_mut();
        }
        new_shared.ats_modifiedcols = modifiedCols;

        afterTriggerAddEvent(
            &raw mut (*afterTriggers
                .query_stack
                .offset(afterTriggers.query_depth as isize))
            .events,
            &raw mut new_event,
            &raw mut new_shared,
        );
        i += 1;
    }

    /*
     * Finally, spool any foreign tuple(s).  The tuplestore squashes them to
     * minimal tuples, so this loses any system columns.  The executor lost
     * those columns before us, for an unrelated reason, so this is fine.
     */
    if !fdw_tuplestore.is_null() {
        if !oldslot.is_null() {
            tuplestore_puttupleslot(fdw_tuplestore, oldslot);
        }
        if !newslot.is_null() {
            tuplestore_puttupleslot(fdw_tuplestore, newslot);
        }
    }
}

/*
 * Detect whether we already queued BEFORE STATEMENT triggers for the given
 * relation + operation, and set the flag so the next call will report "true".
 */
unsafe fn before_stmt_triggers_fired(relid: Oid, cmdType: CmdType) -> bool {
    pg_func!(before_stmt_triggers_fired);
    let result: bool;
    let table: *mut AfterTriggersTableData;

    /* Check state, like AfterTriggerSaveEvent. */
    if afterTriggers.query_depth < 0 {
        elog!(
            ERROR,
            "before_stmt_triggers_fired() called outside of query"
        );
    }

    /* Be sure we have enough space to record events at this query depth. */
    if afterTriggers.query_depth >= afterTriggers.maxquerydepth {
        AfterTriggerEnlargeQueryState();
    }

    /*
     * We keep this state in the AfterTriggersTableData that also holds
     * transition tables for the relation + operation.  In this way, if we are
     * forced to make a new set of transition tables because more tuples get
     * entered after we've already fired triggers, we will allow a new set of
     * statement triggers to get queued.
     */
    table = GetAfterTriggersTableData(relid, cmdType);
    result = (*table).before_trig_done;
    (*table).before_trig_done = true;
    result
}

/*
 * If we previously queued a set of AFTER STATEMENT triggers for the given
 * relation + operation, and they've not been fired yet, cancel them.  The
 * caller will queue a fresh set that's after any row-level triggers that may
 * have been queued by the current sub-statement, preserving (as much as
 * possible) the property that AFTER ROW triggers fire before AFTER STATEMENT
 * triggers, and that the latter only fire once.  This deals with the
 * situation where several FK enforcement triggers sequentially queue triggers
 * for the same table into the same trigger query level.  We can't fully
 * prevent odd behavior though: if there are AFTER ROW triggers taking
 * transition tables, we don't want to change the transition tables once the
 * first such trigger has seen them.  In such a case, any additional events
 * will result in creating new transition tables and allowing new firings of
 * statement triggers.
 *
 * This also saves the current event list location so that a later invocation
 * of this function can cheaply find the triggers we're about to queue and
 * cancel them.
 */
unsafe fn cancel_prior_stmt_triggers(relid: Oid, cmdType: CmdType, tgevent: c_int) {
    let table: *mut AfterTriggersTableData;
    let qs: *mut AfterTriggersQueryData = afterTriggers
        .query_stack
        .offset(afterTriggers.query_depth as isize);

    /*
     * We keep this state in the AfterTriggersTableData that also holds
     * transition tables for the relation + operation.  In this way, if we are
     * forced to make a new set of transition tables because more tuples get
     * entered after we've already fired triggers, we will allow a new set of
     * statement triggers to get queued without canceling the old ones.
     */
    table = GetAfterTriggersTableData(relid, cmdType);

    /* `goto done` is `break 'done` */
    'done: {
        if (*table).after_trig_done {
            /*
             * We want to start scanning from the tail location that existed just
             * before we inserted any statement triggers.  But the events list
             * might've been entirely empty then, in which case scan from the
             * current head.
             */
            let mut event: AfterTriggerEvent;
            let mut chunk: *mut AfterTriggerEventChunk;

            if !(*table).after_trig_events.tail.is_null() {
                chunk = (*table).after_trig_events.tail;
                event = (*table).after_trig_events.tailfree as AfterTriggerEvent;
            } else {
                chunk = (*qs).events.head;
                event = null_mut();
            }

            for_each_chunk_from!(chunk, {
                if event.is_null() {
                    event = CHUNK_DATA_START(chunk) as AfterTriggerEvent;
                }
                for_each_event_from!(event, chunk, {
                    let evtshared: AfterTriggerShared = GetTriggerSharedData(event);

                    /*
                     * Exit loop when we reach events that aren't AS triggers for
                     * the target relation.
                     */
                    if (*evtshared).ats_relid != relid {
                        break 'done;
                    }
                    if ((*evtshared).ats_event & TRIGGER_EVENT_OPMASK as TriggerEvent)
                        != tgevent as TriggerEvent
                    {
                        break 'done;
                    }
                    if !TRIGGER_FIRED_FOR_STATEMENT((*evtshared).ats_event) {
                        break 'done;
                    }
                    if !TRIGGER_FIRED_AFTER((*evtshared).ats_event) {
                        break 'done;
                    }
                    /* OK, mark it DONE */
                    (*event).ate_flags &= !AFTER_TRIGGER_IN_PROGRESS;
                    (*event).ate_flags |= AFTER_TRIGGER_DONE;
                });
                /* signal we must reinitialize event ptr for next chunk */
                event = null_mut();
            });
        }
    }
    /* done: */

    /* In any case, save current insertion point for next time */
    (*table).after_trig_done = true;
    (*table).after_trig_events = (*qs).events;
}

/*
 * GUC assign_hook for session_replication_role
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* extra is unused in the C too */
pub unsafe extern "C" fn assign_session_replication_role(newval: c_int, extra: *mut c_void) {
    /*
     * Must flush the plan cache when changing replication role; but don't
     * flush unnecessarily.
     */
    if SessionReplicationRole != newval {
        ResetPlanCache();
    }
}

/*
 * SQL function pg_trigger_depth()
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* fcinfo is unused in the C too */
pub unsafe extern "C" fn pg_trigger_depth(fcinfo: FunctionCallInfo) -> Datum {
    Int32GetDatum(MyTriggerDepth)
}

/*
 * Check whether a trigger modified a virtual generated column and replace the
 * value with null if so.
 *
 * We need to check this so that we don't end up storing a non-null value in a
 * virtual generated column.
 *
 * We don't need to check for stored generated columns, since those will be
 * overwritten later anyway.
 */
unsafe fn check_modified_virtual_generated(tupdesc: TupleDesc, mut tuple: HeapTuple) -> HeapTuple {
    if !(!(*tupdesc).constr.is_null() && (*(*tupdesc).constr).has_generated_virtual) {
        return tuple;
    }

    let mut i: c_int = 0;
    while i < (*tupdesc).natts {
        if (*TupleDescAttr(tupdesc, i)).attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char {
            /* i + 1: a column number, at most natts */
            if !heap_attisnull(tuple, i + 1, tupdesc) {
                let replCol: c_int = i + 1;
                let replValue: Datum = 0;
                let replIsnull: bool = true;

                tuple = heap_modify_tuple_by_cols(
                    tuple,
                    tupdesc,
                    1,
                    &raw const replCol,
                    &raw const replValue,
                    &raw const replIsnull,
                );
            }
        }
        i += 1;
    }

    tuple
}
