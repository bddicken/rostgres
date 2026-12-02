/*-------------------------------------------------------------------------
 *
 * partcache.rs
 *		Support routines for manipulating partition information cached in
 *		relcache
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *		  src/backend/utils/cache/partcache.rs
 *
 * Ported from partcache.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(RelationGetPartitionKey(_));
pg_check_decl!(RelationGetPartitionQual(_));
pg_check_decl!(get_partition_qual_relid(_));

/*
 * RelationGetPartitionKey -- get partition key, if relation is partitioned
 *
 * Note: partition keys are not allowed to change after the partitioned rel
 * is created.  RelationClearRelation knows this and preserves rd_partkey
 * across relcache rebuilds, as long as the relation is open.  Therefore,
 * even though we hand back a direct pointer into the relcache entry, it's
 * safe for callers to continue to use that pointer as long as they hold
 * the relation open.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationGetPartitionKey(rel: Relation) -> PartitionKey {
    if (*(*rel).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char {
        return null_mut();
    }

    /* unlikely() */
    if (*rel).rd_partkey.is_null() {
        RelationBuildPartitionKey(rel);
    }

    (*rel).rd_partkey
}

/*
 * RelationBuildPartitionKey
 *		Build partition key data of relation, and attach to relcache
 *
 * Partitioning key data is a complex structure; to avoid complicated logic to
 * free individual elements whenever the relcache entry is flushed, we give it
 * its own memory context, a child of CacheMemoryContext, which can easily be
 * deleted on its own.  To avoid leaking memory in that context in case of an
 * error partway through this function, the context is initially created as a
 * child of CurTransactionContext and only re-parented to CacheMemoryContext
 * at the end, when no further errors are possible.  Also, we don't make this
 * context the current context except in very brief code sections, out of fear
 * that some of our callees allocate memory on their own which would be leaked
 * permanently.
 */
unsafe fn RelationBuildPartitionKey(relation: Relation) {
    pg_func!(RelationBuildPartitionKey);
    let form: Form_pg_partitioned_table;
    let tuple: HeapTuple;
    let mut isnull: bool = false;
    let mut i: c_int;
    let key: PartitionKey;
    let attrs: *mut AttrNumber;
    let opclass: *mut oidvector;
    let collation: *mut oidvector;
    let mut partexprs_item: *mut ListCell;
    let mut datum: Datum;
    let partkeycxt: MemoryContext;
    let mut oldcxt: MemoryContext;
    let procnum: int16;

    tuple = SearchSysCache1(PARTRELID, ObjectIdGetDatum(RelationGetRelid(relation)));

    if !HeapTupleIsValid(tuple) {
        elog!(
            ERROR,
            "cache lookup failed for partition key of relation %u",
            RelationGetRelid(relation)
        );
    }

    partkeycxt = AllocSetContextCreate(
        CurTransactionContext,
        c"partition key",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );
    MemoryContextCopyAndSetIdentifier(partkeycxt, RelationGetRelationName(relation));

    key = MemoryContextAllocZero(partkeycxt, size_of::<PartitionKeyData>()) as PartitionKey;

    /* Fixed-length attributes */
    form = GETSTRUCT(tuple) as Form_pg_partitioned_table;
    (*key).strategy = (*form).partstrat as PartitionStrategy;
    (*key).partnatts = (*form).partnatts;

    /* Validate partition strategy code */
    if (*key).strategy != PARTITION_STRATEGY_LIST
        && (*key).strategy != PARTITION_STRATEGY_RANGE
        && (*key).strategy != PARTITION_STRATEGY_HASH
    {
        elog!(
            ERROR,
            "invalid partition strategy \"%c\"",
            (*key).strategy as c_int
        );
    }

    /*
     * We can rely on the first variable-length attribute being mapped to the
     * relevant field of the catalog's C struct, because all previous
     * attributes are non-nullable and fixed-length.
     */
    attrs = (&raw mut (*form).partattrs.values).cast::<AttrNumber>();

    /* But use the hard way to retrieve further variable-length attributes */
    /* Operator class */
    datum = SysCacheGetAttrNotNull(
        PARTRELID,
        tuple,
        Anum_pg_partitioned_table_partclass as AttrNumber,
    );
    opclass = DatumGetPointer(datum) as *mut oidvector;

    /* Collation */
    datum = SysCacheGetAttrNotNull(
        PARTRELID,
        tuple,
        Anum_pg_partitioned_table_partcollation as AttrNumber,
    );
    collation = DatumGetPointer(datum) as *mut oidvector;

    /* Expressions */
    datum = SysCacheGetAttr(
        PARTRELID,
        tuple,
        Anum_pg_partitioned_table_partexprs as AttrNumber,
        &raw mut isnull,
    );
    if !isnull {
        let exprString: *mut c_char;
        let mut expr: *mut Node;

        exprString = TextDatumGetCString(datum);
        expr = stringToNode(exprString) as *mut Node;
        pfree(exprString as *mut c_void);

        /*
         * Run the expressions through const-simplification since the planner
         * will be comparing them to similarly-processed qual clause operands,
         * and may fail to detect valid matches without this step; fix
         * opfuncids while at it.  We don't need to bother with
         * canonicalize_qual() though, because partition expressions should be
         * in canonical form already (ie, no need for OR-merging or constant
         * elimination).
         */
        expr = eval_const_expressions(null_mut(), expr);
        fix_opfuncids(expr);

        oldcxt = MemoryContextSwitchTo(partkeycxt);
        (*key).partexprs = copyObject(expr) as *mut List;
        MemoryContextSwitchTo(oldcxt);
    }

    /* Allocate assorted arrays in the partkeycxt, which we'll fill below */
    oldcxt = MemoryContextSwitchTo(partkeycxt);
    (*key).partattrs = palloc0_array::<AttrNumber>((*key).partnatts as Size);
    (*key).partopfamily = palloc0_array::<Oid>((*key).partnatts as Size);
    (*key).partopcintype = palloc0_array::<Oid>((*key).partnatts as Size);
    (*key).partsupfunc = palloc0_array::<FmgrInfo>((*key).partnatts as Size);

    (*key).partcollation = palloc0_array::<Oid>((*key).partnatts as Size);
    (*key).parttypid = palloc0_array::<Oid>((*key).partnatts as Size);
    (*key).parttypmod = palloc0_array::<int32>((*key).partnatts as Size);
    (*key).parttyplen = palloc0_array::<int16>((*key).partnatts as Size);
    (*key).parttypbyval = palloc0_array::<bool>((*key).partnatts as Size);
    (*key).parttypalign = palloc0_array::<c_char>((*key).partnatts as Size);
    (*key).parttypcoll = palloc0_array::<Oid>((*key).partnatts as Size);
    MemoryContextSwitchTo(oldcxt);

    /* determine support function number to search for */
    procnum = if (*key).strategy == PARTITION_STRATEGY_HASH {
        HASHEXTENDED_PROC
    } else {
        BTORDER_PROC
    } as int16;

    /* Copy partattrs and fill other per-attribute info */
    memcpy(
        (*key).partattrs as *mut c_void,
        attrs as *const c_void,
        ((*key).partnatts as Size).wrapping_mul(size_of::<int16>()),
    );
    partexprs_item = list_head((*key).partexprs);
    i = 0;
    while i < (*key).partnatts as c_int {
        let attno: AttrNumber = *(*key).partattrs.add(i as usize);
        let opclasstup: HeapTuple;
        let opclassform: Form_pg_opclass;
        let funcid: Oid;

        /* Collect opfamily information */
        /* opclass->values[i], through the flexible array member */
        opclasstup = SearchSysCache1(
            CLAOID,
            ObjectIdGetDatum(*(&raw const (*opclass).values).cast::<Oid>().add(i as usize)),
        );
        if !HeapTupleIsValid(opclasstup) {
            elog!(
                ERROR,
                "cache lookup failed for opclass %u",
                *(&raw const (*opclass).values).cast::<Oid>().add(i as usize)
            );
        }

        opclassform = GETSTRUCT(opclasstup) as Form_pg_opclass;
        *(*key).partopfamily.add(i as usize) = (*opclassform).opcfamily;
        *(*key).partopcintype.add(i as usize) = (*opclassform).opcintype;

        /* Get a support function for the specified opfamily and datatypes */
        funcid = get_opfamily_proc(
            (*opclassform).opcfamily,
            (*opclassform).opcintype,
            (*opclassform).opcintype,
            procnum,
        );
        if !OidIsValid(funcid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "operator class \"%s\" of access method %s is missing support function %d for type %s",
                    NameStr(&raw const (*opclassform).opcname),
                    if (*key).strategy == PARTITION_STRATEGY_HASH {
                        c"hash".as_ptr()
                    } else {
                        c"btree".as_ptr()
                    },
                    procnum as c_int,
                    format_type_be((*opclassform).opcintype)
                )
            );
        }

        fmgr_info_cxt(funcid, (*key).partsupfunc.add(i as usize), partkeycxt);

        /* Collation */
        *(*key).partcollation.add(i as usize) = *(&raw const (*collation).values)
            .cast::<Oid>()
            .add(i as usize);

        /* Collect type information */
        if attno != 0 {
            let att: Form_pg_attribute = TupleDescAttr((*relation).rd_att, attno as c_int - 1);

            *(*key).parttypid.add(i as usize) = (*att).atttypid;
            *(*key).parttypmod.add(i as usize) = (*att).atttypmod;
            *(*key).parttypcoll.add(i as usize) = (*att).attcollation;
        } else {
            if partexprs_item.is_null() {
                elog!(ERROR, "wrong number of partition key expressions");
            }

            *(*key).parttypid.add(i as usize) = exprType(*lfirst(partexprs_item) as *const Node);
            *(*key).parttypmod.add(i as usize) = exprTypmod(*lfirst(partexprs_item) as *const Node);
            *(*key).parttypcoll.add(i as usize) =
                exprCollation(*lfirst(partexprs_item) as *const Node);

            partexprs_item = lnext((*key).partexprs, partexprs_item);
        }
        get_typlenbyvalalign(
            *(*key).parttypid.add(i as usize),
            (*key).parttyplen.add(i as usize),
            (*key).parttypbyval.add(i as usize),
            (*key).parttypalign.add(i as usize),
        );

        ReleaseSysCache(opclasstup);
        i += 1;
    }

    ReleaseSysCache(tuple);

    /* Assert that we're not leaking any old data during assignments below */
    Assert!((*relation).rd_partkeycxt.is_null());
    Assert!((*relation).rd_partkey.is_null());

    /*
     * Success --- reparent our context and make the relcache point to the
     * newly constructed key
     */
    MemoryContextSetParent(partkeycxt, CacheMemoryContext);
    (*relation).rd_partkeycxt = partkeycxt;
    (*relation).rd_partkey = key;
}

/*
 * RelationGetPartitionQual
 *
 * Returns a list of partition quals
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationGetPartitionQual(rel: Relation) -> *mut List {
    /* Quick exit */
    if !(*(*rel).rd_rel).relispartition {
        return NIL;
    }

    generate_partition_qual(rel)
}

/*
 * get_partition_qual_relid
 *
 * Returns an expression tree describing the passed-in relation's partition
 * constraint.
 *
 * If the relation is not found, or is not a partition, or there is no
 * partition constraint, return NULL.  We must guard against the first two
 * cases because this supports a SQL function that could be passed any OID.
 * The last case can happen even if relispartition is true, when a default
 * partition is the only partition.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_partition_qual_relid(relid: Oid) -> *mut Expr {
    let mut result: *mut Expr = null_mut();

    /* Do the work only if this relation exists and is a partition. */
    if get_rel_relispartition(relid) {
        let rel: Relation = relation_open(relid, AccessShareLock as LOCKMODE);
        let and_args: *mut List;

        and_args = generate_partition_qual(rel);

        /* Convert implicit-AND list format to boolean expression */
        if and_args == NIL {
            result = null_mut();
        } else if list_length(and_args) > 1 {
            result = makeBoolExpr(AND_EXPR, and_args, -1);
        } else {
            result = *linitial(and_args) as *mut Expr;
        }

        /* Keep the lock, to allow safe deparsing against the rel by caller. */
        relation_close(rel, NoLock as LOCKMODE);
    }

    result
}

/*
 * generate_partition_qual
 *
 * Generate partition predicate from rel's partition bound expression. The
 * function returns a NIL list if there is no predicate.
 *
 * We cache a copy of the result in the relcache entry, after constructing
 * it using the caller's context.  This approach avoids leaking any data
 * into long-lived cache contexts, especially if we fail partway through.
 */
unsafe fn generate_partition_qual(rel: Relation) -> *mut List {
    pg_func!(generate_partition_qual);
    let tuple: HeapTuple;
    let oldcxt: MemoryContext;
    let boundDatum: Datum;
    let mut isnull: bool = false;
    let mut my_qual: *mut List = NIL;
    let mut result: *mut List;
    let parentrelid: Oid;
    let parent: Relation;

    /* Guard against stack overflow due to overly deep partition tree */
    check_stack_depth();

    /* If we already cached the result, just return a copy */
    if (*rel).rd_partcheckvalid {
        return copyObject((*rel).rd_partcheck);
    }

    /*
     * Grab at least an AccessShareLock on the parent table.  Must do this
     * even if the partition has been partially detached, because transactions
     * concurrent with the detach might still be trying to use a partition
     * descriptor that includes it.
     */
    parentrelid = get_partition_parent(RelationGetRelid(rel), true);
    parent = relation_open(parentrelid, AccessShareLock as LOCKMODE);

    /* Get pg_class.relpartbound */
    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(RelationGetRelid(rel)));
    if !HeapTupleIsValid(tuple) {
        elog!(
            ERROR,
            "cache lookup failed for relation %u",
            RelationGetRelid(rel)
        );
    }

    boundDatum = SysCacheGetAttr(
        RELOID,
        tuple,
        Anum_pg_class_relpartbound as AttrNumber,
        &raw mut isnull,
    );
    if !isnull {
        let bound: *mut PartitionBoundSpec;

        bound = castNode::<PartitionBoundSpec, c_void>(
            T_PartitionBoundSpec,
            stringToNode(TextDatumGetCString(boundDatum)),
        );

        my_qual = get_qual_from_partbound(parent, bound);
    }

    ReleaseSysCache(tuple);

    /* Add the parent's quals to the list (if any) */
    if (*(*parent).rd_rel).relispartition {
        result = list_concat(generate_partition_qual(parent), my_qual);
    } else {
        result = my_qual;
    }

    /*
     * Change Vars to have partition's attnos instead of the parent's. We do
     * this after we concatenate the parent's quals, because we want every Var
     * in it to bear this relation's attnos. It's safe to assume varno = 1
     * here.
     */
    result = map_partition_varattnos(result, 1, rel, parent);

    /* Assert that we're not leaking any old data during assignments below */
    Assert!((*rel).rd_partcheckcxt.is_null());
    Assert!((*rel).rd_partcheck == NIL);

    /*
     * Save a copy in the relcache.  The order of these operations is fairly
     * critical to avoid memory leaks and ensure that we don't leave a corrupt
     * relcache entry if we fail partway through copyObject.
     *
     * If, as is definitely possible, the partcheck list is NIL, then we do
     * not need to make a context to hold it.
     */
    if result != NIL {
        (*rel).rd_partcheckcxt = AllocSetContextCreate(
            CacheMemoryContext,
            c"partition constraint",
            /* ALLOCSET_SMALL_SIZES */
            ALLOCSET_SMALL_MINSIZE as Size,
            ALLOCSET_SMALL_INITSIZE as Size,
            ALLOCSET_SMALL_MAXSIZE as Size,
        );
        MemoryContextCopyAndSetIdentifier((*rel).rd_partcheckcxt, RelationGetRelationName(rel));
        oldcxt = MemoryContextSwitchTo((*rel).rd_partcheckcxt);
        (*rel).rd_partcheck = copyObject(result);
        MemoryContextSwitchTo(oldcxt);
    } else {
        (*rel).rd_partcheck = NIL;
    }
    (*rel).rd_partcheckvalid = true;

    /* Keep the parent locked until commit */
    relation_close(parent, NoLock as LOCKMODE);

    /* Return the working copy to the caller */
    result
}
