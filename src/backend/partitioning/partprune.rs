/*-------------------------------------------------------------------------
 *
 * partprune.rs
 *		Support for partition pruning during query planning and execution
 *
 * This module implements partition pruning using the information contained in
 * a table's partition descriptor, query clauses, and run-time parameters.
 *
 * During planning, clauses that can be matched to the table's partition key
 * are turned into a set of "pruning steps", which are then executed to
 * identify a set of partitions (as indexes in the RelOptInfo->part_rels
 * array) that satisfy the constraints in the step.  Partitions not in the set
 * are said to have been pruned.
 *
 * A base pruning step may involve expressions whose values are only known
 * during execution, such as Params, in which case pruning cannot occur
 * entirely during planning.  In that case, such steps are included alongside
 * the plan, so that they can be used by the executor for further pruning.
 *
 * There are two kinds of pruning steps.  A "base" pruning step represents
 * tests on partition key column(s), typically comparisons to expressions.
 * A "combine" pruning step represents a Boolean connector (AND/OR), and
 * combines the outputs of some previous steps using the appropriate
 * combination method.
 *
 * See gen_partprune_steps_internal() for more details on step generation.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *		  src/backend/partitioning/partprune.rs
 *
 * Ported from partprune.c.
 *
 * Port notes.
 *
 * The partitioning strategy is a `char` in PartitionSchemeData and in
 * PartitionPruneContext, and the C switches on it after promotion to int,
 * with the PartitionStrategy enumerators as labels.  The port converts the
 * char to PartitionStrategy (unsigned int) to match on the enumerators: a
 * negative char then becomes a large value instead of a negative one, and
 * matches no label either way.  Equality tests are written in int, as the
 * C computes them.
 *
 * Strategy numbers are StrategyNumber (uint16) in the steps and int in
 * PartClauseInfo; the C switches on them after promotion to int, and the
 * port matches on `as c_int` with the bare int constants as labels.
 *
 * A case that sets `inclusive` (or `*notclause`) and falls through to the
 * next is one arm with an or-pattern, which tests the label itself before
 * running the shared code.
 *
 * Where the C has a statement after elog(ERROR) to keep the compiler quiet,
 * or a `return NULL` after a switch in which every case returns or raises,
 * the port leaves it out (it would be unreachable code), with a comment.
 *
 * Local arrays and palloc'd arrays indexed by a value that the function
 * itself does not bound (a key number, a strategy number from the catalog,
 * a step id, a bound offset) are indexed through raw pointers.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(make_partition_pruneinfo(_, _, _, _));
pg_check_decl!(prune_append_rel_partitions(_));
pg_check_decl!(get_matching_partitions(_, _));

/*
 * Information about a clause matched with a partition key.
 */
#[repr(C)]
struct PartClauseInfo {
    keyno: c_int,    /* Partition key number (0 to partnatts - 1) */
    opno: Oid,       /* operator used to compare partkey to expr */
    op_is_ne: bool,  /* is clause's original operator <> ? */
    expr: *mut Expr, /* expr the partition key is compared to */
    cmpfn: Oid,      /* Oid of function to compare 'expr' to the
                      * partition key */
    op_strategy: c_int, /* btree strategy identifying the operator */
}

/*
 * PartClauseMatchStatus
 *		Describes the result of match_clause_to_partition_key()
 */
type PartClauseMatchStatus = c_uint;
const PARTCLAUSE_NOMATCH: PartClauseMatchStatus = 0;
const PARTCLAUSE_MATCH_CLAUSE: PartClauseMatchStatus = 1;
const PARTCLAUSE_MATCH_NULLNESS: PartClauseMatchStatus = 2;
const PARTCLAUSE_MATCH_STEPS: PartClauseMatchStatus = 3;
const PARTCLAUSE_MATCH_CONTRADICT: PartClauseMatchStatus = 4;
const PARTCLAUSE_UNSUPPORTED: PartClauseMatchStatus = 5;

/*
 * PartClauseTarget
 *		Identifies which qual clauses we can use for generating pruning steps
 */
type PartClauseTarget = c_uint;
const PARTTARGET_PLANNER: PartClauseTarget = 0; /* want to prune during planning */
const PARTTARGET_INITIAL: PartClauseTarget = 1; /* want to prune during executor startup */
const PARTTARGET_EXEC: PartClauseTarget = 2; /* want to prune during each plan node scan */

/*
 * GeneratePruningStepsContext
 *		Information about the current state of generation of "pruning steps"
 *		for a given set of clauses
 *
 * gen_partprune_steps() initializes and returns an instance of this struct.
 *
 * Note that has_mutable_op, has_mutable_arg, and has_exec_param are set if
 * we found any potentially-useful-for-pruning clause having those properties,
 * whether or not we actually used the clause in the steps list.  This
 * definition allows us to skip the PARTTARGET_EXEC pass in some cases.
 */
#[repr(C)]
struct GeneratePruningStepsContext {
    /* Copies of input arguments for gen_partprune_steps: */
    rel: *mut RelOptInfo,     /* the partitioned relation */
    target: PartClauseTarget, /* use-case we're generating steps for */
    /* Result data: */
    steps: *mut List,     /* list of PartitionPruneSteps */
    has_mutable_op: bool, /* clauses include any stable operators */
    has_mutable_arg: bool, /* clauses include any mutable comparison
                           * values, *other than* exec params */
    has_exec_param: bool, /* clauses include any PARAM_EXEC params */
    contradictory: bool,  /* clauses were proven self-contradictory */
    /* Working state: */
    next_step_id: c_int,
}

/* The result of performing one PartitionPruneStep */
#[repr(C)]
struct PruneStepResult {
    /*
     * The offsets of bounds (in a table's boundinfo) whose partition is
     * selected by the pruning step.
     */
    bound_offsets: *mut Bitmapset,

    scan_default: bool, /* Scan the default partition? */
    scan_null: bool,    /* Scan the partition for NULL values? */
}

/* sizes and offsets of the private structs, as the C compiler lays them out */
const _: () = {
    assert!(size_of::<PartClauseInfo>() == 32);
    assert!(offset_of!(PartClauseInfo, keyno) == 0);
    assert!(offset_of!(PartClauseInfo, opno) == 4);
    assert!(offset_of!(PartClauseInfo, op_is_ne) == 8);
    assert!(offset_of!(PartClauseInfo, expr) == 16);
    assert!(offset_of!(PartClauseInfo, cmpfn) == 24);
    assert!(offset_of!(PartClauseInfo, op_strategy) == 28);
    assert!(size_of::<PartClauseTarget>() == 4);
    assert!(size_of::<GeneratePruningStepsContext>() == 32);
    assert!(offset_of!(GeneratePruningStepsContext, rel) == 0);
    assert!(offset_of!(GeneratePruningStepsContext, target) == 8);
    assert!(offset_of!(GeneratePruningStepsContext, steps) == 16);
    assert!(offset_of!(GeneratePruningStepsContext, has_mutable_op) == 24);
    assert!(offset_of!(GeneratePruningStepsContext, has_mutable_arg) == 25);
    assert!(offset_of!(GeneratePruningStepsContext, has_exec_param) == 26);
    assert!(offset_of!(GeneratePruningStepsContext, contradictory) == 27);
    assert!(offset_of!(GeneratePruningStepsContext, next_step_id) == 28);
    assert!(size_of::<PruneStepResult>() == 16);
    assert!(offset_of!(PruneStepResult, bound_offsets) == 0);
    assert!(offset_of!(PruneStepResult, scan_default) == 8);
    assert!(offset_of!(PruneStepResult, scan_null) == 9);
};

/*
 * make_partition_pruneinfo
 *		Checks if the given set of quals can be used to build pruning steps
 *		that the executor can use to prune away unneeded partitions.  If
 *		suitable quals are found then a PartitionPruneInfo is built and tagged
 *		onto the PlannerInfo's partPruneInfos list.
 *
 * The return value is the 0-based index of the item added to the
 * partPruneInfos list or -1 if nothing was added.
 *
 * 'parentrel' is the RelOptInfo for an appendrel, and 'subpaths' is the list
 * of scan paths for its child rels.
 * 'prunequal' is a list of potential pruning quals (i.e., restriction
 * clauses that are applicable to the appendrel).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_partition_pruneinfo(
    root: *mut PlannerInfo,
    parentrel: *mut RelOptInfo,
    subpaths: *mut List,
    prunequal: *mut List,
) -> c_int {
    let pruneinfo: *mut PartitionPruneInfo;
    let mut allmatchedsubplans: *mut Bitmapset = null_mut();
    let mut allpartrelids: *mut List;
    let mut prunerelinfos: *mut List;
    let relid_subplan_map: *mut c_int;
    let mut lc: *mut ListCell;
    let mut i: c_int;

    /*
     * Scan the subpaths to see which ones are scans of partition child
     * relations, and identify their parent partitioned rels.  (Note: we must
     * restrict the parent partitioned rels to be parentrel or children of
     * parentrel, otherwise we couldn't translate prunequal to match.)
     *
     * Also construct a temporary array to map from partition-child-relation
     * relid to the index in 'subpaths' of the scan plan for that partition.
     * (Use of "subplan" rather than "subpath" is a bit of a misnomer, but
     * we'll let it stand.)  For convenience, we use 1-based indexes here, so
     * that zero can represent an un-filled array entry.
     */
    allpartrelids = NIL;
    relid_subplan_map = palloc0_array::<c_int>((*root).simple_rel_array_size as Size);

    i = 1;
    foreach!(lc, subpaths, {
        let path: *mut Path = *lfirst(lc) as *mut Path;
        let pathrel: *mut RelOptInfo = (*path).parent;

        /* We don't consider partitioned joins here */
        if (*pathrel).reloptkind == RELOPT_OTHER_MEMBER_REL {
            let mut prel: *mut RelOptInfo = pathrel;
            let mut partrelids: *mut Bitmapset = null_mut();

            /*
             * Traverse up to the pathrel's topmost partitioned parent,
             * collecting parent relids as we go; but stop if we reach
             * parentrel.  (Normally, a pathrel's topmost partitioned parent
             * is either parentrel or a UNION ALL appendrel child of
             * parentrel.  But when handling partitionwise joins of
             * multi-level partitioning trees, we can see an append path whose
             * parentrel is an intermediate partitioned table.)
             */
            loop {
                let appinfo: *mut AppendRelInfo;

                Assert!((*prel).relid < (*root).simple_rel_array_size as Index);
                appinfo = *(*root).append_rel_array.add((*prel).relid as usize);
                prel = find_base_rel(root, (*appinfo).parent_relid as c_int);
                if !IS_PARTITIONED_REL(prel) {
                    break; /* reached a non-partitioned parent */
                }
                /* accept this level as an interesting parent */
                partrelids = bms_add_member(partrelids, (*prel).relid as c_int);
                if prel == parentrel {
                    break; /* don't traverse above parentrel */
                }
                if !((*prel).reloptkind == RELOPT_OTHER_MEMBER_REL) {
                    break;
                }
            }

            if !partrelids.is_null() {
                /*
                 * Found some relevant parent partitions, which may or may not
                 * overlap with partition trees we already found.  Add new
                 * information to the allpartrelids list.
                 */
                allpartrelids = add_part_relids(allpartrelids, partrelids);
                /* Also record the subplan in relid_subplan_map[] */
                /* No duplicates please */
                Assert!(*relid_subplan_map.add((*pathrel).relid as usize) == 0);
                *relid_subplan_map.add((*pathrel).relid as usize) = i;
            }
        }
        i += 1;
    });

    /*
     * We now build a PartitionedRelPruneInfo for each topmost partitioned rel
     * (omitting any that turn out not to have useful pruning quals).
     */
    prunerelinfos = NIL;
    foreach!(lc, allpartrelids, {
        let partrelids: *mut Bitmapset = *lfirst(lc) as *mut Bitmapset;
        let pinfolist: *mut List;
        let mut matchedsubplans: *mut Bitmapset = null_mut();

        pinfolist = make_partitionedrel_pruneinfo(
            root,
            parentrel,
            prunequal,
            partrelids,
            relid_subplan_map,
            &raw mut matchedsubplans,
        );

        /* When pruning is possible, record the matched subplans */
        if pinfolist != NIL {
            prunerelinfos = lappend(prunerelinfos, pinfolist as *mut c_void);
            allmatchedsubplans = bms_join(matchedsubplans, allmatchedsubplans);
        }
    });

    pfree(relid_subplan_map as *mut c_void);

    /*
     * If none of the partition hierarchies had any useful run-time pruning
     * quals, then we can just not bother with run-time pruning.
     */
    if prunerelinfos == NIL {
        return -1;
    }

    /* Else build the result data structure */
    pruneinfo = makeNode::<PartitionPruneInfo>(T_PartitionPruneInfo);
    (*pruneinfo).relids = bms_copy((*parentrel).relids);
    (*pruneinfo).prune_infos = prunerelinfos;

    /*
     * Some subplans may not belong to any of the identified partitioned rels.
     * This can happen for UNION ALL queries which include a non-partitioned
     * table, or when some of the hierarchies aren't run-time prunable.  Build
     * a bitmapset of the indexes of all such subplans, so that the executor
     * can identify which subplans should never be pruned.
     */
    if bms_num_members(allmatchedsubplans) < list_length(subpaths) {
        let mut other_subplans: *mut Bitmapset;

        /* Create the complement of allmatchedsubplans */
        other_subplans = bms_add_range(null_mut(), 0, list_length(subpaths) - 1);
        other_subplans = bms_del_members(other_subplans, allmatchedsubplans);

        (*pruneinfo).other_subplans = other_subplans;
    } else {
        (*pruneinfo).other_subplans = null_mut();
    }

    (*root).partPruneInfos = lappend((*root).partPruneInfos, pruneinfo as *mut c_void);

    list_length((*root).partPruneInfos) - 1
}

/*
 * add_part_relids
 *		Add new info to a list of Bitmapsets of partitioned relids.
 *
 * Within 'allpartrelids', there is one Bitmapset for each topmost parent
 * partitioned rel.  Each Bitmapset contains the RT indexes of the topmost
 * parent as well as its relevant non-leaf child partitions.  Since (by
 * construction of the rangetable list) parent partitions must have lower
 * RT indexes than their children, we can distinguish the topmost parent
 * as being the lowest set bit in the Bitmapset.
 *
 * 'partrelids' contains the RT indexes of a parent partitioned rel, and
 * possibly some non-leaf children, that are newly identified as parents of
 * some subpath rel passed to make_partition_pruneinfo().  These are added
 * to an appropriate member of 'allpartrelids'.
 *
 * Note that the list contains only RT indexes of partitioned tables that
 * are parents of some scan-level relation appearing in the 'subpaths' that
 * make_partition_pruneinfo() is dealing with.  Also, "topmost" parents are
 * not allowed to be higher than the 'parentrel' associated with the append
 * path.  In this way, we avoid expending cycles on partitioned rels that
 * can't contribute useful pruning information for the problem at hand.
 * (It is possible for 'parentrel' to be a child partitioned table, and it
 * is also possible for scan-level relations to be child partitioned tables
 * rather than leaf partitions.  Hence we must construct this relation set
 * with reference to the particular append path we're dealing with, rather
 * than looking at the full partitioning structure represented in the
 * RelOptInfos.)
 */
unsafe fn add_part_relids(allpartrelids: *mut List, partrelids: *mut Bitmapset) -> *mut List {
    let targetpart: Index;
    let mut lc: *mut ListCell;

    /* We can easily get the lowest set bit this way: */
    targetpart = bms_next_member(partrelids, -1) as Index;
    Assert!(targetpart > 0);

    /* Look for a matching topmost parent */
    foreach!(lc, allpartrelids, {
        let mut currpartrelids: *mut Bitmapset = *lfirst(lc) as *mut Bitmapset;
        let currtarget: Index = bms_next_member(currpartrelids, -1) as Index;

        if targetpart == currtarget {
            /* Found a match, so add any new RT indexes to this hierarchy */
            currpartrelids = bms_add_members(currpartrelids, partrelids);
            *lfirst(lc) = currpartrelids as *mut c_void;
            return allpartrelids;
        }
    });
    /* No match, so add the new partition hierarchy to the list */
    lappend(allpartrelids, partrelids as *mut c_void)
}

/*
 * make_partitionedrel_pruneinfo
 *		Build a List of PartitionedRelPruneInfos, one for each interesting
 *		partitioned rel in a partitioning hierarchy.  These can be used in the
 *		executor to allow additional partition pruning to take place.
 *
 * parentrel: rel associated with the appendpath being considered
 * prunequal: potential pruning quals, represented for parentrel
 * partrelids: Set of RT indexes identifying relevant partitioned tables
 *   within a single partitioning hierarchy
 * relid_subplan_map[]: maps child relation relids to subplan indexes
 * matchedsubplans: on success, receives the set of subplan indexes which
 *   were matched to this partition hierarchy
 *
 * If we cannot find any useful run-time pruning steps, return NIL.
 * However, on success, each rel identified in partrelids will have
 * an element in the result list, even if some of them are useless.
 */
unsafe fn make_partitionedrel_pruneinfo(
    root: *mut PlannerInfo,
    parentrel: *mut RelOptInfo,
    mut prunequal: *mut List,
    partrelids: *mut Bitmapset,
    relid_subplan_map: *mut c_int,
    matchedsubplans: *mut *mut Bitmapset,
) -> *mut List {
    let mut targetpart: *mut RelOptInfo = null_mut();
    let mut pinfolist: *mut List = NIL;
    let mut doruntimeprune: bool = false;
    let relid_subpart_map: *mut c_int;
    let mut subplansfound: *mut Bitmapset = null_mut();
    let mut lc: *mut ListCell;
    let mut rti: c_int;
    let mut i: c_int;

    /*
     * Examine each partitioned rel, constructing a temporary array to map
     * from planner relids to index of the partitioned rel, and building a
     * PartitionedRelPruneInfo for each partitioned rel.
     *
     * In this phase we discover whether runtime pruning is needed at all; if
     * not, we can avoid doing further work.
     */
    relid_subpart_map = palloc0_array::<c_int>((*root).simple_rel_array_size as Size);

    i = 1;
    rti = -1;
    loop {
        rti = bms_next_member(partrelids, rti);
        if !(rti > 0) {
            break;
        }
        let subpart: *mut RelOptInfo = find_base_rel(root, rti);
        let pinfo: *mut PartitionedRelPruneInfo;
        let partprunequal: *mut List;
        let initial_pruning_steps: *mut List;
        let mut exec_pruning_steps: *mut List;
        let execparamids: *mut Bitmapset;
        let mut context = MaybeUninit::<GeneratePruningStepsContext>::uninit();

        /*
         * Fill the mapping array.
         *
         * relid_subpart_map maps relid of a non-leaf partition to the index
         * in the returned PartitionedRelPruneInfo list of the info for that
         * partition.  We use 1-based indexes here, so that zero can represent
         * an un-filled array entry.
         */
        Assert!(rti < (*root).simple_rel_array_size);
        *relid_subpart_map.add(rti as usize) = i;
        i += 1;

        /*
         * Translate pruning qual, if necessary, for this partition.
         *
         * The first item in the list is the target partitioned relation.
         */
        if targetpart.is_null() {
            targetpart = subpart;

            /*
             * The prunequal is presented to us as a qual for 'parentrel'.
             * Frequently this rel is the same as targetpart, so we can skip
             * an adjust_appendrel_attrs step.  But it might not be, and then
             * we have to translate.  We update the prunequal parameter here,
             * because in later iterations of the loop for child partitions,
             * we want to translate from parent to child variables.
             */
            if !bms_equal((*parentrel).relids, (*subpart).relids) {
                let mut nappinfos: c_int = 0;
                let appinfos: *mut *mut AppendRelInfo =
                    find_appinfos_by_relids(root, (*subpart).relids, &raw mut nappinfos);

                prunequal =
                    adjust_appendrel_attrs(root, prunequal as *mut Node, nappinfos, appinfos)
                        as *mut List;

                pfree(appinfos as *mut c_void);
            }

            partprunequal = prunequal;
        } else {
            /*
             * For sub-partitioned tables the columns may not be in the same
             * order as the parent, so we must translate the prunequal to make
             * it compatible with this relation.
             */
            partprunequal = adjust_appendrel_attrs_multilevel(
                root,
                prunequal as *mut Node,
                subpart,
                targetpart,
            ) as *mut List;
        }

        /*
         * Convert pruning qual to pruning steps.  We may need to do this
         * twice, once to obtain executor startup pruning steps, and once for
         * executor per-scan pruning steps.  This first pass creates startup
         * pruning steps and detects whether there's any possibly-useful quals
         * that would require per-scan pruning.
         */
        gen_partprune_steps(
            subpart,
            partprunequal,
            PARTTARGET_INITIAL,
            context.as_mut_ptr(),
        );

        if (*context.as_ptr()).contradictory {
            /*
             * This shouldn't happen as the planner should have detected this
             * earlier. However, we do use additional quals from parameterized
             * paths here. These do only compare Params to the partition key,
             * so this shouldn't cause the discovery of any new qual
             * contradictions that were not previously discovered as the Param
             * values are unknown during planning.  Anyway, we'd better do
             * something sane here, so let's just disable run-time pruning.
             */
            return NIL;
        }

        /*
         * If no mutable operators or expressions appear in usable pruning
         * clauses, then there's no point in running startup pruning, because
         * plan-time pruning should have pruned everything prunable.
         */
        if (*context.as_ptr()).has_mutable_op || (*context.as_ptr()).has_mutable_arg {
            initial_pruning_steps = (*context.as_ptr()).steps;
        } else {
            initial_pruning_steps = NIL;
        }

        /*
         * If no exec Params appear in potentially-usable pruning clauses,
         * then there's no point in even thinking about per-scan pruning.
         */
        if (*context.as_ptr()).has_exec_param {
            /* ... OK, we'd better think about it */
            gen_partprune_steps(
                subpart,
                partprunequal,
                PARTTARGET_EXEC,
                context.as_mut_ptr(),
            );

            if (*context.as_ptr()).contradictory {
                /* As above, skip run-time pruning if anything fishy happens */
                return NIL;
            }

            exec_pruning_steps = (*context.as_ptr()).steps;

            /*
             * Detect which exec Params actually got used; the fact that some
             * were in available clauses doesn't mean we actually used them.
             * Skip per-scan pruning if there are none.
             */
            execparamids = get_partkey_exec_paramids(exec_pruning_steps);

            if bms_is_empty(execparamids) {
                exec_pruning_steps = NIL;
            }
        } else {
            /* No exec Params anywhere, so forget about scan-time pruning */
            exec_pruning_steps = NIL;
            execparamids = null_mut();
        }

        if !initial_pruning_steps.is_null() || !exec_pruning_steps.is_null() {
            doruntimeprune = true;
        }

        /* Begin constructing the PartitionedRelPruneInfo for this rel */
        pinfo = makeNode::<PartitionedRelPruneInfo>(T_PartitionedRelPruneInfo);
        (*pinfo).rtindex = rti as Index;
        (*pinfo).initial_pruning_steps = initial_pruning_steps;
        (*pinfo).exec_pruning_steps = exec_pruning_steps;
        (*pinfo).execparamids = execparamids;
        /* Remaining fields will be filled in the next loop */

        pinfolist = lappend(pinfolist, pinfo as *mut c_void);
    }

    if !doruntimeprune {
        /* No run-time pruning required. */
        pfree(relid_subpart_map as *mut c_void);
        return NIL;
    }

    /*
     * Run-time pruning will be required, so initialize other information.
     * That includes two maps -- one needed to convert partition indexes of
     * leaf partitions to the indexes of their subplans in the subplan list,
     * another needed to convert partition indexes of sub-partitioned
     * partitions to the indexes of their PartitionedRelPruneInfo in the
     * PartitionedRelPruneInfo list.
     */
    foreach!(lc, pinfolist, {
        let pinfo: *mut PartitionedRelPruneInfo = *lfirst(lc) as *mut PartitionedRelPruneInfo;
        let subpart: *mut RelOptInfo = find_base_rel(root, (*pinfo).rtindex as c_int);
        let mut present_parts: *mut Bitmapset;
        let nparts: c_int = (*subpart).nparts;
        let subplan_map: *mut c_int;
        let subpart_map: *mut c_int;
        let relid_map: *mut Oid;
        let leafpart_rti_map: *mut c_int;

        /*
         * Construct the subplan and subpart maps for this partitioning level.
         * Here we convert to zero-based indexes, with -1 for empty entries.
         * Also construct a Bitmapset of all partitions that are present (that
         * is, not pruned already).
         */
        subplan_map = palloc((nparts as Size).wrapping_mul(size_of::<c_int>())) as *mut c_int;
        memset(
            subplan_map as *mut c_void,
            -1,
            (nparts as Size).wrapping_mul(size_of::<c_int>()),
        );
        subpart_map = palloc((nparts as Size).wrapping_mul(size_of::<c_int>())) as *mut c_int;
        memset(
            subpart_map as *mut c_void,
            -1,
            (nparts as Size).wrapping_mul(size_of::<c_int>()),
        );
        relid_map = palloc0((nparts as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
        leafpart_rti_map = palloc0((nparts as Size).wrapping_mul(size_of::<c_int>())) as *mut c_int;
        present_parts = null_mut();

        i = -1;
        loop {
            i = bms_next_member((*subpart).live_parts, i);
            if !(i >= 0) {
                break;
            }
            let partrel: *mut RelOptInfo = *(*subpart).part_rels.add(i as usize);
            let subplanidx: c_int;
            let subpartidx: c_int;

            Assert!(!partrel.is_null());

            subplanidx = (*relid_subplan_map.add((*partrel).relid as usize)).wrapping_sub(1);
            *subplan_map.add(i as usize) = subplanidx;
            subpartidx = (*relid_subpart_map.add((*partrel).relid as usize)).wrapping_sub(1);
            *subpart_map.add(i as usize) = subpartidx;
            *relid_map.add(i as usize) = (*planner_rt_fetch((*partrel).relid, root)).relid;

            /*
             * Track the RT indexes of "leaf" partitions so they can be
             * included in the PlannerGlobal.prunableRelids set, indicating
             * relations that may be pruned during executor startup.
             *
             * Only leaf partitions with a valid subplan that are prunable
             * using initial pruning are added to prunableRelids. So
             * partitions without a subplan due to constraint exclusion will
             * remain in PlannedStmt.unprunableRelids.
             */
            if subplanidx >= 0 {
                present_parts = bms_add_member(present_parts, i);

                /*
                 * Non-leaf partitions may appear here when they use an
                 * unflattened Append or MergeAppend. These should not be
                 * included in prunableRelids.
                 */
                if (*partrel).nparts == -1 {
                    *leafpart_rti_map.add(i as usize) = (*partrel).relid as c_int;
                }

                /* Record finding this subplan  */
                subplansfound = bms_add_member(subplansfound, subplanidx);
            } else if subpartidx >= 0 {
                present_parts = bms_add_member(present_parts, i);
            }
        }

        /*
         * Ensure there were no stray PartitionedRelPruneInfo generated for
         * partitioned tables that we have no sub-paths or
         * sub-PartitionedRelPruneInfo for.
         */
        Assert!(!bms_is_empty(present_parts));

        /* Record the maps and other information. */
        (*pinfo).present_parts = present_parts;
        (*pinfo).nparts = nparts;
        (*pinfo).subplan_map = subplan_map;
        (*pinfo).subpart_map = subpart_map;
        (*pinfo).relid_map = relid_map;
        (*pinfo).leafpart_rti_map = leafpart_rti_map;
    });

    pfree(relid_subpart_map as *mut c_void);

    *matchedsubplans = subplansfound;

    pinfolist
}

/*
 * gen_partprune_steps
 *		Process 'clauses' (typically a rel's baserestrictinfo list of clauses)
 *		and create a list of "partition pruning steps".
 *
 * 'target' tells whether to generate pruning steps for planning (use
 * immutable clauses only), or for executor startup (use any allowable
 * clause except ones containing PARAM_EXEC Params), or for executor
 * per-scan pruning (use any allowable clause).
 *
 * 'context' is an output argument that receives the steps list as well as
 * some subsidiary flags; see the GeneratePruningStepsContext typedef.
 */
unsafe fn gen_partprune_steps(
    rel: *mut RelOptInfo,
    mut clauses: *mut List,
    target: PartClauseTarget,
    context: *mut GeneratePruningStepsContext,
) {
    /* Initialize all output values to zero/false/NULL */
    memset(
        context as *mut c_void,
        0,
        size_of::<GeneratePruningStepsContext>(),
    );
    (*context).rel = rel;
    (*context).target = target;

    /*
     * If this partitioned table is in turn a partition, and it shares any
     * partition keys with its parent, then it's possible that the hierarchy
     * allows the parent a narrower range of values than some of its
     * partitions (particularly the default one).  This is normally not
     * useful, but it can be to prune the default partition.
     */
    if partition_bound_has_default((*rel).boundinfo) && !(*rel).partition_qual.is_null() {
        /* Make a copy to avoid modifying the passed-in List */
        clauses = list_concat_copy(clauses, (*rel).partition_qual);
    }

    /* Down into the rabbit-hole. */
    let _ = gen_partprune_steps_internal(context, clauses);
}

/*
 * prune_append_rel_partitions
 *		Process rel's baserestrictinfo and make use of quals which can be
 *		evaluated during query planning in order to determine the minimum set
 *		of partitions which must be scanned to satisfy these quals.  Returns
 *		the matching partitions in the form of a Bitmapset containing the
 *		partitions' indexes in the rel's part_rels array.
 *
 * Callers must ensure that 'rel' is a partitioned table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn prune_append_rel_partitions(rel: *mut RelOptInfo) -> *mut Bitmapset {
    let clauses: *mut List = (*rel).baserestrictinfo;
    let pruning_steps: *mut List;
    let mut gcontext = MaybeUninit::<GeneratePruningStepsContext>::uninit();
    let mut context = MaybeUninit::<PartitionPruneContext>::uninit();

    Assert!(!(*rel).part_scheme.is_null());

    /* If there are no partitions, return the empty set */
    if (*rel).nparts == 0 {
        return null_mut();
    }

    /*
     * If pruning is disabled or if there are no clauses to prune with, return
     * all partitions.
     */
    if !enable_partition_pruning || clauses == NIL {
        return bms_add_range(null_mut(), 0, (*rel).nparts - 1);
    }

    /*
     * Process clauses to extract pruning steps that are usable at plan time.
     * If the clauses are found to be contradictory, we can return the empty
     * set.
     */
    gen_partprune_steps(rel, clauses, PARTTARGET_PLANNER, gcontext.as_mut_ptr());
    if (*gcontext.as_ptr()).contradictory {
        return null_mut();
    }
    pruning_steps = (*gcontext.as_ptr()).steps;

    /* If there's nothing usable, return all partitions */
    if pruning_steps == NIL {
        return bms_add_range(null_mut(), 0, (*rel).nparts - 1);
    }

    /* Set up PartitionPruneContext */
    (*context.as_mut_ptr()).strategy = (*(*rel).part_scheme).strategy;
    (*context.as_mut_ptr()).partnatts = (*(*rel).part_scheme).partnatts as c_int;
    (*context.as_mut_ptr()).nparts = (*rel).nparts;
    (*context.as_mut_ptr()).boundinfo = (*rel).boundinfo;
    (*context.as_mut_ptr()).partcollation = (*(*rel).part_scheme).partcollation;
    (*context.as_mut_ptr()).partsupfunc = (*(*rel).part_scheme).partsupfunc;
    (*context.as_mut_ptr()).stepcmpfuncs = palloc0_array::<FmgrInfo>(
        (*context.as_mut_ptr())
            .partnatts
            .wrapping_mul(list_length(pruning_steps)) as Size,
    );
    (*context.as_mut_ptr()).ppccontext = CurrentMemoryContext;

    /* These are not valid when being called from the planner */
    (*context.as_mut_ptr()).planstate = null_mut();
    (*context.as_mut_ptr()).exprcontext = null_mut();
    (*context.as_mut_ptr()).exprstates = null_mut();

    /* Actual pruning happens here. */
    get_matching_partitions(context.as_mut_ptr(), pruning_steps)
}

/*
 * get_matching_partitions
 *		Determine partitions that survive partition pruning
 *
 * Note: context->exprcontext must be valid when the pruning_steps were
 * generated with a target other than PARTTARGET_PLANNER.
 *
 * Returns a Bitmapset of the RelOptInfo->part_rels indexes of the surviving
 * partitions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_matching_partitions(
    context: *mut PartitionPruneContext,
    pruning_steps: *mut List,
) -> *mut Bitmapset {
    pg_func!(get_matching_partitions);

    let mut result: *mut Bitmapset;
    let num_steps: c_int = list_length(pruning_steps);
    let mut i: c_int;
    let results: *mut *mut PruneStepResult;
    let final_result: *mut PruneStepResult;
    let mut lc: *mut ListCell;
    let mut scan_default: bool;

    /* If there are no pruning steps then all partitions match. */
    if num_steps == 0 {
        Assert!((*context).nparts > 0);
        return bms_add_range(null_mut(), 0, (*context).nparts - 1);
    }

    /*
     * Allocate space for individual pruning steps to store its result.  Each
     * slot will hold a PruneStepResult after performing a given pruning step.
     * Later steps may use the result of one or more earlier steps.  The
     * result of applying all pruning steps is the value contained in the slot
     * of the last pruning step.
     */
    results = palloc0((num_steps as Size).wrapping_mul(size_of::<*mut PruneStepResult>()))
        as *mut *mut PruneStepResult;
    foreach!(lc, pruning_steps, {
        let step: *mut PartitionPruneStep = *lfirst(lc) as *mut PartitionPruneStep;

        match nodeTag(step) {
            T_PartitionPruneStepOp => {
                *results.offset((*step).step_id as isize) =
                    perform_pruning_base_step(context, step as *mut PartitionPruneStepOp);
            }

            T_PartitionPruneStepCombine => {
                *results.offset((*step).step_id as isize) = perform_pruning_combine_step(
                    context,
                    step as *mut PartitionPruneStepCombine,
                    results,
                );
            }

            _ => {
                elog!(
                    ERROR,
                    "invalid pruning step type: %d",
                    nodeTag(step) as c_int
                );
            }
        }
    });

    /*
     * At this point we know the offsets of all the datums whose corresponding
     * partitions need to be in the result, including special null-accepting
     * and default partitions.  Collect the actual partition indexes now.
     */
    final_result = *results.offset((num_steps - 1) as isize);
    Assert!(!final_result.is_null());
    i = -1;
    result = null_mut();
    scan_default = (*final_result).scan_default;
    loop {
        i = bms_next_member((*final_result).bound_offsets, i);
        if !(i >= 0) {
            break;
        }
        let partindex: c_int;

        Assert!(i < (*(*context).boundinfo).nindexes);
        partindex = *(*(*context).boundinfo).indexes.offset(i as isize);

        if partindex < 0 {
            /*
             * In range partitioning cases, if a partition index is -1 it
             * means that the bound at the offset is the upper bound for a
             * range not covered by any partition (other than a possible
             * default partition).  In hash partitioning, the same means no
             * partition has been defined for the corresponding remainder
             * value.
             *
             * In either case, the value is still part of the queried range of
             * values, so mark to scan the default partition if one exists.
             */
            scan_default |= partition_bound_has_default((*context).boundinfo);
            continue;
        }

        result = bms_add_member(result, partindex);
    }

    /* Add the null and/or default partition if needed and present. */
    if (*final_result).scan_null {
        Assert!((*context).strategy as c_int == PARTITION_STRATEGY_LIST as c_int);
        Assert!(partition_bound_accepts_nulls((*context).boundinfo));
        result = bms_add_member(result, (*(*context).boundinfo).null_index);
    }
    if scan_default {
        Assert!(
            (*context).strategy as c_int == PARTITION_STRATEGY_LIST as c_int
                || (*context).strategy as c_int == PARTITION_STRATEGY_RANGE as c_int
        );
        Assert!(partition_bound_has_default((*context).boundinfo));
        result = bms_add_member(result, (*(*context).boundinfo).default_index);
    }

    result
}

/*
 * gen_partprune_steps_internal
 *		Processes 'clauses' to generate a List of partition pruning steps.  We
 *		return NIL when no steps were generated.
 *
 * These partition pruning steps come in 2 forms; operator steps and combine
 * steps.
 *
 * Operator steps (PartitionPruneStepOp) contain details of clauses that we
 * determined that we can use for partition pruning.  These contain details of
 * the expression which is being compared to the partition key and the
 * comparison function.
 *
 * Combine steps (PartitionPruneStepCombine) instruct the partition pruning
 * code how it should produce a single set of partitions from multiple input
 * operator and other combine steps.  A PARTPRUNE_COMBINE_INTERSECT type
 * combine step will merge its input steps to produce a result which only
 * contains the partitions which are present in all of the input operator
 * steps.  A PARTPRUNE_COMBINE_UNION combine step will produce a result that
 * has all of the partitions from each of the input operator steps.
 *
 * For BoolExpr clauses, each argument is processed recursively. Steps
 * generated from processing an OR BoolExpr will be combined using
 * PARTPRUNE_COMBINE_UNION.  AND BoolExprs get combined using
 * PARTPRUNE_COMBINE_INTERSECT.
 *
 * Otherwise, the list of clauses we receive we assume to be mutually ANDed.
 * We generate all of the pruning steps we can based on these clauses and then
 * at the end, if we have more than 1 step, we combine each step with a
 * PARTPRUNE_COMBINE_INTERSECT combine step.  Single steps are returned as-is.
 *
 * If we find clauses that are mutually contradictory, or contradictory with
 * the partitioning constraint, or a pseudoconstant clause that contains
 * false, we set context->contradictory to true and return NIL (that is, no
 * pruning steps).  Caller should consider all partitions as pruned in that
 * case.
 */
unsafe fn gen_partprune_steps_internal(
    context: *mut GeneratePruningStepsContext,
    clauses: *mut List,
) -> *mut List {
    let part_scheme: PartitionScheme = (*(*context).rel).part_scheme;
    let mut keyclauses: [*mut List; PARTITION_MAX_KEYS as usize];
    let mut nullkeys: *mut Bitmapset = null_mut();
    let mut notnullkeys: *mut Bitmapset = null_mut();
    let mut generate_opsteps: bool = false;
    let mut result: *mut List = NIL;
    let mut lc: *mut ListCell;

    /*
     * If this partitioned relation has a default partition and is itself a
     * partition (as evidenced by partition_qual being not NIL), we first
     * check if the clauses contradict the partition constraint.  If they do,
     * there's no need to generate any steps as it'd already be proven that no
     * partitions need to be scanned.
     *
     * This is a measure of last resort only to be used because the default
     * partition cannot be pruned using the steps generated from clauses that
     * contradict the parent's partition constraint; regular pruning, which is
     * cheaper, is sufficient when no default partition exists.
     */
    if partition_bound_has_default((*(*context).rel).boundinfo)
        && predicate_refuted_by((*(*context).rel).partition_qual, clauses, false)
    {
        (*context).contradictory = true;
        return NIL;
    }

    /* memset(keyclauses, 0, sizeof(keyclauses)) */
    keyclauses = [NIL; PARTITION_MAX_KEYS as usize];
    let keyclauses: *mut *mut List = keyclauses.as_mut_ptr();
    foreach!(lc, clauses, {
        let mut clause: *mut Expr = *lfirst(lc) as *mut Expr;
        let mut i: c_int;

        /* Look through RestrictInfo, if any */
        if IsA(clause, T_RestrictInfo) {
            clause = (*(clause as *mut RestrictInfo)).clause;
        }

        /* Constant-false-or-null is contradictory */
        if IsA(clause, T_Const)
            && ((*(clause as *mut Const)).constisnull
                || !DatumGetBool((*(clause as *mut Const)).constvalue))
        {
            (*context).contradictory = true;
            return NIL;
        }

        /* Get the BoolExpr's out of the way. */
        if IsA(clause, T_BoolExpr) {
            /*
             * Generate steps for arguments.
             *
             * While steps generated for the arguments themselves will be
             * added to context->steps during recursion and will be evaluated
             * independently, collect their step IDs to be stored in the
             * combine step we'll be creating.
             */
            if is_orclause(clause) {
                let mut arg_stepids: *mut List = NIL;
                let mut all_args_contradictory: bool = true;
                let mut lc1: *mut ListCell;

                /*
                 * We can share the outer context area with the recursive
                 * call, but contradictory had better not be true yet.
                 */
                Assert!(!(*context).contradictory);

                /*
                 * Get pruning step for each arg.  If we get contradictory for
                 * all args, it means the OR expression is false as a whole.
                 */
                foreach!(lc1, (*(clause as *mut BoolExpr)).args, {
                    let arg: *mut Expr = *lfirst(lc1) as *mut Expr;
                    let arg_contradictory: bool;
                    let argsteps: *mut List;

                    argsteps = gen_partprune_steps_internal(context, list_make1(arg));
                    arg_contradictory = (*context).contradictory;
                    /* Keep context->contradictory clear till we're done */
                    (*context).contradictory = false;

                    if arg_contradictory {
                        /* Just ignore self-contradictory arguments. */
                        continue;
                    } else {
                        all_args_contradictory = false;
                    }

                    if argsteps != NIL {
                        /*
                         * gen_partprune_steps_internal() always adds a single
                         * combine step when it generates multiple steps, so
                         * here we can just pay attention to the last one in
                         * the list.  If it just generated one, then the last
                         * one in the list is still the one we want.
                         */
                        let last: *mut PartitionPruneStep =
                            *llast(argsteps) as *mut PartitionPruneStep;

                        arg_stepids = lappend_int(arg_stepids, (*last).step_id);
                    } else {
                        let orstep: *mut PartitionPruneStep;

                        /*
                         * The arg didn't contain a clause matching this
                         * partition key.  We cannot prune using such an arg.
                         * To indicate that to the pruning code, we must
                         * construct a dummy PartitionPruneStepCombine whose
                         * source_stepids is set to an empty List.
                         */
                        orstep = gen_prune_step_combine(context, NIL, PARTPRUNE_COMBINE_UNION);
                        arg_stepids = lappend_int(arg_stepids, (*orstep).step_id);
                    }
                });

                /* If all the OR arms are contradictory, we can stop */
                if all_args_contradictory {
                    (*context).contradictory = true;
                    return NIL;
                }

                if arg_stepids != NIL {
                    let step: *mut PartitionPruneStep;

                    step = gen_prune_step_combine(context, arg_stepids, PARTPRUNE_COMBINE_UNION);
                    result = lappend(result, step as *mut c_void);
                }
                continue;
            } else if is_andclause(clause) {
                let args: *mut List = (*(clause as *mut BoolExpr)).args;
                let argsteps: *mut List;

                /*
                 * args may itself contain clauses of arbitrary type, so just
                 * recurse and later combine the component partitions sets
                 * using a combine step.
                 */
                argsteps = gen_partprune_steps_internal(context, args);

                /* If any AND arm is contradictory, we can stop immediately */
                if (*context).contradictory {
                    return NIL;
                }

                /*
                 * gen_partprune_steps_internal() always adds a single combine
                 * step when it generates multiple steps, so here we can just
                 * pay attention to the last one in the list.  If it just
                 * generated one, then the last one in the list is still the
                 * one we want.
                 */
                if argsteps != NIL {
                    result = lappend(result, *llast(argsteps));
                }

                continue;
            }

            /*
             * Fall-through for a NOT clause, which if it's a Boolean clause,
             * will be handled in match_clause_to_partition_key(). We
             * currently don't perform any pruning for more complex NOT
             * clauses.
             */
        }

        /*
         * See if we can match this clause to any of the partition keys.
         */
        i = 0;
        while i < (*part_scheme).partnatts as c_int {
            let partkey: *mut Expr =
                *linitial(*(*(*context).rel).partexprs.offset(i as isize)) as *mut Expr;
            let mut clause_is_not_null: bool = false;
            let mut pc: *mut PartClauseInfo = null_mut();
            let mut clause_steps: *mut List = NIL;

            match match_clause_to_partition_key(
                context,
                clause,
                partkey,
                i,
                &raw mut clause_is_not_null,
                &raw mut pc,
                &raw mut clause_steps,
            ) {
                PARTCLAUSE_MATCH_CLAUSE => {
                    Assert!(!pc.is_null());

                    /*
                     * Since we only allow strict operators, check for any
                     * contradicting IS NULL.
                     */
                    if bms_is_member(i, nullkeys) {
                        (*context).contradictory = true;
                        return NIL;
                    }
                    generate_opsteps = true;
                    *keyclauses.offset(i as isize) =
                        lappend(*keyclauses.offset(i as isize), pc as *mut c_void);
                }

                PARTCLAUSE_MATCH_NULLNESS => {
                    if !clause_is_not_null {
                        /*
                         * check for conflicting IS NOT NULL as well as
                         * contradicting strict clauses
                         */
                        if bms_is_member(i, notnullkeys) || *keyclauses.offset(i as isize) != NIL {
                            (*context).contradictory = true;
                            return NIL;
                        }
                        nullkeys = bms_add_member(nullkeys, i);
                    } else {
                        /* check for conflicting IS NULL */
                        if bms_is_member(i, nullkeys) {
                            (*context).contradictory = true;
                            return NIL;
                        }
                        notnullkeys = bms_add_member(notnullkeys, i);
                    }
                }

                PARTCLAUSE_MATCH_STEPS => {
                    Assert!(clause_steps != NIL);
                    result = list_concat(result, clause_steps);
                }

                PARTCLAUSE_MATCH_CONTRADICT => {
                    /* We've nothing more to do if a contradiction was found. */
                    (*context).contradictory = true;
                    return NIL;
                }

                PARTCLAUSE_NOMATCH => {
                    /*
                     * Clause didn't match this key, but it might match the
                     * next one.
                     */
                    i += 1;
                    continue;
                }

                PARTCLAUSE_UNSUPPORTED => { /* This clause cannot be used for pruning. */ }

                /* the C's switch has no default: nothing, then break below */
                _ => {}
            }

            /* done; go check the next clause. */
            break;
        }
    });

    /*-----------
     * Now generate some (more) pruning steps.  We have three strategies:
     *
     * 1) Generate pruning steps based on IS NULL clauses:
     *   a) For list partitioning, null partition keys can only be found in
     *      the designated null-accepting partition, so if there are IS NULL
     *      clauses containing partition keys we should generate a pruning
     *      step that gets rid of all partitions but that one.  We can
     *      disregard any OpExpr we may have found.
     *   b) For range partitioning, only the default partition can contain
     *      NULL values, so the same rationale applies.
     *   c) For hash partitioning, we only apply this strategy if we have
     *      IS NULL clauses for all the keys.  Strategy 2 below will take
     *      care of the case where some keys have OpExprs and others have
     *      IS NULL clauses.
     *
     * 2) If not, generate steps based on OpExprs we have (if any).
     *
     * 3) If this doesn't work either, we may be able to generate steps to
     *    prune just the null-accepting partition (if one exists), if we have
     *    IS NOT NULL clauses for all partition keys.
     */
    if !bms_is_empty(nullkeys)
        && ((*part_scheme).strategy as c_int == PARTITION_STRATEGY_LIST as c_int
            || (*part_scheme).strategy as c_int == PARTITION_STRATEGY_RANGE as c_int
            || ((*part_scheme).strategy as c_int == PARTITION_STRATEGY_HASH as c_int
                && bms_num_members(nullkeys) == (*part_scheme).partnatts as c_int))
    {
        let step: *mut PartitionPruneStep;

        /* Strategy 1 */
        step = gen_prune_step_op(context, InvalidStrategy, false, NIL, NIL, nullkeys);
        result = lappend(result, step as *mut c_void);
    } else if generate_opsteps {
        let opsteps: *mut List;

        /* Strategy 2 */
        opsteps = gen_prune_steps_from_opexps(context, keyclauses, nullkeys);
        result = list_concat(result, opsteps);
    } else if bms_num_members(notnullkeys) == (*part_scheme).partnatts as c_int {
        let step: *mut PartitionPruneStep;

        /* Strategy 3 */
        step = gen_prune_step_op(context, InvalidStrategy, false, NIL, NIL, null_mut());
        result = lappend(result, step as *mut c_void);
    }

    /*
     * Finally, if there are multiple steps, since the 'clauses' are mutually
     * ANDed, add an INTERSECT step to combine the partition sets resulting
     * from them and append it to the result list.
     */
    if list_length(result) > 1 {
        let mut step_ids: *mut List = NIL;
        let final_: *mut PartitionPruneStep;

        foreach!(lc, result, {
            let step: *mut PartitionPruneStep = *lfirst(lc) as *mut PartitionPruneStep;

            step_ids = lappend_int(step_ids, (*step).step_id);
        });

        final_ = gen_prune_step_combine(context, step_ids, PARTPRUNE_COMBINE_INTERSECT);
        result = lappend(result, final_ as *mut c_void);
    }

    result
}

/*
 * gen_prune_step_op
 *		Generate a pruning step for a specific operator
 *
 * The step is assigned a unique step identifier and added to context's 'steps'
 * list.
 */
unsafe fn gen_prune_step_op(
    context: *mut GeneratePruningStepsContext,
    opstrategy: StrategyNumber,
    op_is_ne: bool,
    exprs: *mut List,
    cmpfns: *mut List,
    nullkeys: *mut Bitmapset,
) -> *mut PartitionPruneStep {
    let opstep: *mut PartitionPruneStepOp =
        makeNode::<PartitionPruneStepOp>(T_PartitionPruneStepOp);

    (*opstep).step.step_id = (*context).next_step_id;
    (*context).next_step_id += 1;

    /*
     * For clauses that contain an <> operator, set opstrategy to
     * InvalidStrategy to signal get_matching_list_bounds to do the right
     * thing.
     */
    (*opstep).opstrategy = if op_is_ne {
        InvalidStrategy
    } else {
        opstrategy
    };
    Assert!(list_length(exprs) == list_length(cmpfns));
    (*opstep).exprs = exprs;
    (*opstep).cmpfns = cmpfns;
    (*opstep).nullkeys = nullkeys;

    (*context).steps = lappend((*context).steps, opstep as *mut c_void);

    opstep as *mut PartitionPruneStep
}

/*
 * gen_prune_step_combine
 *		Generate a pruning step for a combination of several other steps
 *
 * The step is assigned a unique step identifier and added to context's
 * 'steps' list.
 */
unsafe fn gen_prune_step_combine(
    context: *mut GeneratePruningStepsContext,
    source_stepids: *mut List,
    combineOp: PartitionPruneCombineOp,
) -> *mut PartitionPruneStep {
    let cstep: *mut PartitionPruneStepCombine =
        makeNode::<PartitionPruneStepCombine>(T_PartitionPruneStepCombine);

    (*cstep).step.step_id = (*context).next_step_id;
    (*context).next_step_id += 1;
    (*cstep).combineOp = combineOp;
    (*cstep).source_stepids = source_stepids;

    (*context).steps = lappend((*context).steps, cstep as *mut c_void);

    cstep as *mut PartitionPruneStep
}

/*
 * gen_prune_steps_from_opexps
 *		Generate and return a list of PartitionPruneStepOp that are based on
 *		OpExpr and BooleanTest clauses that have been matched to the partition
 *		key.
 *
 * 'keyclauses' is an array of List pointers, indexed by the partition key's
 * index.  Each List element in the array can contain clauses that match to
 * the corresponding partition key column.  Partition key columns without any
 * matched clauses will have an empty List.
 *
 * Some partitioning strategies allow pruning to still occur when we only have
 * clauses for a prefix of the partition key columns, for example, RANGE
 * partitioning.  Other strategies, such as HASH partitioning, require clauses
 * for all partition key columns.
 *
 * When we return multiple pruning steps here, it's up to the caller to add a
 * relevant "combine" step to combine the returned steps.  This is not done
 * here as callers may wish to include additional pruning steps before
 * combining them all.
 */
unsafe fn gen_prune_steps_from_opexps(
    context: *mut GeneratePruningStepsContext,
    keyclauses: *mut *mut List,
    nullkeys: *mut Bitmapset,
) -> *mut List {
    pg_func!(gen_prune_steps_from_opexps);

    let part_scheme: PartitionScheme = (*(*context).rel).part_scheme;
    let mut opsteps: *mut List = NIL;
    let mut btree_clauses: [*mut List; (BTMaxStrategyNumber + 1) as usize];
    let mut hash_clauses: [*mut List; (HTMaxStrategyNumber + 1) as usize];
    let mut i: c_int;
    let mut lc: *mut ListCell;

    /* memset(btree_clauses, 0, sizeof(btree_clauses)) */
    btree_clauses = [NIL; (BTMaxStrategyNumber + 1) as usize];
    /* memset(hash_clauses, 0, sizeof(hash_clauses)) */
    hash_clauses = [NIL; (HTMaxStrategyNumber + 1) as usize];
    let btree_clauses: *mut *mut List = btree_clauses.as_mut_ptr();
    let hash_clauses: *mut *mut List = hash_clauses.as_mut_ptr();
    i = 0;
    while i < (*part_scheme).partnatts as c_int {
        let clauselist: *mut List = *keyclauses.offset(i as isize);
        let mut consider_next_key: bool = true;

        /*
         * For range partitioning, if we have no clauses for the current key,
         * we can't consider any later keys either, so we can stop here.
         */
        if (*part_scheme).strategy as c_int == PARTITION_STRATEGY_RANGE as c_int
            && clauselist == NIL
        {
            break;
        }

        /*
         * For hash partitioning, if a column doesn't have the necessary
         * equality clause, there should be an IS NULL clause, otherwise
         * pruning is not possible.
         */
        if (*part_scheme).strategy as c_int == PARTITION_STRATEGY_HASH as c_int
            && clauselist == NIL
            && !bms_is_member(i, nullkeys)
        {
            return NIL;
        }

        foreach!(lc, clauselist, {
            let pc: *mut PartClauseInfo = *lfirst(lc) as *mut PartClauseInfo;
            let mut lefttype: Oid = InvalidOid;
            let mut righttype: Oid = InvalidOid;

            /* Look up the operator's btree/hash strategy number. */
            if (*pc).op_strategy == InvalidStrategy as c_int {
                get_op_opfamily_properties(
                    (*pc).opno,
                    *(*part_scheme).partopfamily.offset(i as isize),
                    false,
                    &raw mut (*pc).op_strategy,
                    &raw mut lefttype,
                    &raw mut righttype,
                );
            }

            match (*part_scheme).strategy as PartitionStrategy {
                PARTITION_STRATEGY_LIST | PARTITION_STRATEGY_RANGE => {
                    *btree_clauses.offset((*pc).op_strategy as isize) = lappend(
                        *btree_clauses.offset((*pc).op_strategy as isize),
                        pc as *mut c_void,
                    );

                    /*
                     * We can't consider subsequent partition keys if the
                     * clause for the current key contains a non-inclusive
                     * operator.
                     */
                    if (*pc).op_strategy == BTLessStrategyNumber
                        || (*pc).op_strategy == BTGreaterStrategyNumber
                    {
                        consider_next_key = false;
                    }
                }

                PARTITION_STRATEGY_HASH => {
                    if (*pc).op_strategy != HTEqualStrategyNumber {
                        elog!(ERROR, "invalid clause for hash partitioning");
                    }
                    *hash_clauses.offset((*pc).op_strategy as isize) = lappend(
                        *hash_clauses.offset((*pc).op_strategy as isize),
                        pc as *mut c_void,
                    );
                }

                _ => {
                    elog!(
                        ERROR,
                        "invalid partition strategy: %c",
                        (*part_scheme).strategy as c_int
                    );
                }
            }
        });

        /*
         * If we've decided that clauses for subsequent partition keys
         * wouldn't be useful for pruning, don't search any further.
         */
        if !consider_next_key {
            break;
        }
        i += 1;
    }

    /*
     * Now, we have divided clauses according to their operator strategies.
     * Check for each strategy if we can generate pruning step(s) by
     * collecting a list of expressions whose values will constitute a vector
     * that can be used as a lookup key by a partition bound searching
     * function.
     */
    match (*part_scheme).strategy as PartitionStrategy {
        PARTITION_STRATEGY_LIST | PARTITION_STRATEGY_RANGE => {
            let eq_clauses: *mut List = *btree_clauses.offset(BTEqualStrategyNumber as isize);
            let le_clauses: *mut List = *btree_clauses.offset(BTLessEqualStrategyNumber as isize);
            let ge_clauses: *mut List =
                *btree_clauses.offset(BTGreaterEqualStrategyNumber as isize);
            let mut strat: c_int;

            /*
             * For each clause under consideration for a given strategy,
             * we collect expressions from clauses for earlier keys, whose
             * operator strategy is inclusive, into a list called
             * 'prefix'. By appending the clause's own expression to the
             * 'prefix', we'll generate one step using the so generated
             * vector and assign the current strategy to it.  Actually,
             * 'prefix' might contain multiple clauses for the same key,
             * in which case, we must generate steps for various
             * combinations of expressions of different keys, which
             * get_steps_using_prefix takes care of for us.
             */
            strat = 1;
            while strat <= BTMaxStrategyNumber {
                foreach!(lc, *btree_clauses.offset(strat as isize), {
                    let pc: *mut PartClauseInfo = *lfirst(lc) as *mut PartClauseInfo;
                    let mut eq_start: *mut ListCell;
                    let mut le_start: *mut ListCell;
                    let mut ge_start: *mut ListCell;
                    let mut lc1: *mut ListCell;
                    let mut prefix: *mut List = NIL;
                    let pc_steps: *mut List;
                    let mut prefix_valid: bool = true;
                    let mut pk_has_clauses: bool;
                    let mut keyno: c_int;

                    /*
                     * If this is a clause for the first partition key,
                     * there are no preceding expressions; generate a
                     * pruning step without a prefix.
                     *
                     * Note that we pass NULL for step_nullkeys, because
                     * we don't search list/range partition bounds where
                     * some keys are NULL.
                     */
                    if (*pc).keyno == 0 {
                        Assert!((*pc).op_strategy == strat);
                        pc_steps = get_steps_using_prefix(
                            context,
                            strat as StrategyNumber,
                            (*pc).op_is_ne,
                            (*pc).expr,
                            (*pc).cmpfn,
                            null_mut(),
                            NIL,
                        );
                        opsteps = list_concat(opsteps, pc_steps);
                        continue;
                    }

                    eq_start = list_head(eq_clauses);
                    le_start = list_head(le_clauses);
                    ge_start = list_head(ge_clauses);

                    /*
                     * We arrange clauses into prefix in ascending order
                     * of their partition key numbers.
                     */
                    keyno = 0;
                    while keyno < (*pc).keyno {
                        pk_has_clauses = false;

                        /*
                         * Expressions from = clauses can always be in the
                         * prefix, provided they're from an earlier key.
                         */
                        for_each_cell!(lc1, eq_clauses, eq_start, {
                            let eqpc: *mut PartClauseInfo = *lfirst(lc1) as *mut PartClauseInfo;

                            if (*eqpc).keyno == keyno {
                                prefix = lappend(prefix, eqpc as *mut c_void);
                                pk_has_clauses = true;
                            } else {
                                Assert!((*eqpc).keyno > keyno);
                                break;
                            }
                        });
                        eq_start = lc1;

                        /*
                         * If we're generating steps for </<= strategy, we
                         * can add other <= clauses to the prefix,
                         * provided they're from an earlier key.
                         */
                        if strat == BTLessStrategyNumber || strat == BTLessEqualStrategyNumber {
                            for_each_cell!(lc1, le_clauses, le_start, {
                                let lepc: *mut PartClauseInfo = *lfirst(lc1) as *mut PartClauseInfo;

                                if (*lepc).keyno == keyno {
                                    prefix = lappend(prefix, lepc as *mut c_void);
                                    pk_has_clauses = true;
                                } else {
                                    Assert!((*lepc).keyno > keyno);
                                    break;
                                }
                            });
                            le_start = lc1;
                        }

                        /*
                         * If we're generating steps for >/>= strategy, we
                         * can add other >= clauses to the prefix,
                         * provided they're from an earlier key.
                         */
                        if strat == BTGreaterStrategyNumber || strat == BTGreaterEqualStrategyNumber
                        {
                            for_each_cell!(lc1, ge_clauses, ge_start, {
                                let gepc: *mut PartClauseInfo = *lfirst(lc1) as *mut PartClauseInfo;

                                if (*gepc).keyno == keyno {
                                    prefix = lappend(prefix, gepc as *mut c_void);
                                    pk_has_clauses = true;
                                } else {
                                    Assert!((*gepc).keyno > keyno);
                                    break;
                                }
                            });
                            ge_start = lc1;
                        }

                        /*
                         * If this key has no clauses, prefix is not valid
                         * anymore.
                         */
                        if !pk_has_clauses {
                            prefix_valid = false;
                            break;
                        }
                        keyno += 1;
                    }

                    /*
                     * If prefix_valid, generate PartitionPruneStepOps.
                     * Otherwise, we would not find clauses for a valid
                     * subset of the partition keys anymore for the
                     * strategy; give up on generating partition pruning
                     * steps further for the strategy.
                     *
                     * As mentioned above, if 'prefix' contains multiple
                     * expressions for the same key, the following will
                     * generate multiple steps, one for each combination
                     * of the expressions for different keys.
                     *
                     * Note that we pass NULL for step_nullkeys, because
                     * we don't search list/range partition bounds where
                     * some keys are NULL.
                     */
                    if prefix_valid {
                        Assert!((*pc).op_strategy == strat);
                        pc_steps = get_steps_using_prefix(
                            context,
                            strat as StrategyNumber,
                            (*pc).op_is_ne,
                            (*pc).expr,
                            (*pc).cmpfn,
                            null_mut(),
                            prefix,
                        );
                        opsteps = list_concat(opsteps, pc_steps);
                    } else {
                        break;
                    }
                });
                strat += 1;
            }
        }

        PARTITION_STRATEGY_HASH => {
            let eq_clauses: *mut List = *hash_clauses.offset(HTEqualStrategyNumber as isize);

            /* For hash partitioning, we have just the = strategy. */
            if eq_clauses != NIL {
                let mut pc: *mut PartClauseInfo;
                let mut pc_steps: *mut List;
                let mut prefix: *mut List = NIL;
                let last_keyno: c_int;
                let mut lc1: *mut ListCell;

                /*
                 * Locate the clause for the greatest column.  This may
                 * not belong to the last partition key, but it is the
                 * clause belonging to the last partition key we found a
                 * clause for above.
                 */
                pc = *llast(eq_clauses) as *mut PartClauseInfo;

                /*
                 * There might be multiple clauses which matched to that
                 * partition key; find the first such clause.  While at
                 * it, add all the clauses before that one to 'prefix'.
                 */
                last_keyno = (*pc).keyno;
                foreach!(lc, eq_clauses, {
                    pc = *lfirst(lc) as *mut PartClauseInfo;
                    if (*pc).keyno == last_keyno {
                        break;
                    }
                    prefix = lappend(prefix, pc as *mut c_void);
                });

                /*
                 * For each clause for the "last" column, after appending
                 * the clause's own expression to the 'prefix', we'll
                 * generate one step using the so generated vector and
                 * assign = as its strategy.  Actually, 'prefix' might
                 * contain multiple clauses for the same key, in which
                 * case, we must generate steps for various combinations
                 * of expressions of different keys, which
                 * get_steps_using_prefix will take care of for us.
                 */
                for_each_cell!(lc1, eq_clauses, lc, {
                    pc = *lfirst(lc1) as *mut PartClauseInfo;

                    /*
                     * Note that we pass nullkeys for step_nullkeys,
                     * because we need to tell hash partition bound search
                     * function which of the keys we found IS NULL clauses
                     * for.
                     */
                    Assert!((*pc).op_strategy == HTEqualStrategyNumber);
                    pc_steps = get_steps_using_prefix(
                        context,
                        HTEqualStrategyNumber as StrategyNumber,
                        false,
                        (*pc).expr,
                        (*pc).cmpfn,
                        nullkeys,
                        prefix,
                    );
                    opsteps = list_concat(opsteps, pc_steps);
                });
            }
        }

        _ => {
            elog!(
                ERROR,
                "invalid partition strategy: %c",
                (*part_scheme).strategy as c_int
            );
        }
    }

    opsteps
}

/*
 * If the partition key has a collation, then the clause must have the same
 * input collation.  If the partition key is non-collatable, we assume the
 * collation doesn't matter, because while collation wasn't considered when
 * performing partitioning, the clause still may have a collation assigned
 * due to the other input being of a collatable type.
 *
 * See also IndexCollMatchesExprColl.
 */
/*
 * #define PartCollMatchesExprColl(partcoll, exprcoll) \
 *	((partcoll) == InvalidOid || (partcoll) == (exprcoll))
 */
#[inline(always)]
fn PartCollMatchesExprColl(partcoll: Oid, exprcoll: Oid) -> bool {
    partcoll == InvalidOid || partcoll == exprcoll
}

/*
 * match_clause_to_partition_key
 *		Attempt to match the given 'clause' with the specified partition key.
 *
 * Return value is:
 * * PARTCLAUSE_NOMATCH if the clause doesn't match this partition key (but
 *   caller should keep trying, because it might match a subsequent key).
 *   Output arguments: none set.
 *
 * * PARTCLAUSE_MATCH_CLAUSE if there is a match.
 *   Output arguments: *pc is set to a PartClauseInfo constructed for the
 *   matched clause.
 *
 * * PARTCLAUSE_MATCH_NULLNESS if there is a match, and the matched clause was
 *   either a "a IS NULL" or "a IS NOT NULL" clause.
 *   Output arguments: *clause_is_not_null is set to false in the former case
 *   true otherwise.
 *
 * * PARTCLAUSE_MATCH_STEPS if there is a match.
 *   Output arguments: *clause_steps is set to the list of recursively
 *   generated steps for the clause.
 *
 * * PARTCLAUSE_MATCH_CONTRADICT if the clause is self-contradictory, ie
 *   it provably returns FALSE or NULL.
 *   Output arguments: none set.
 *
 * * PARTCLAUSE_UNSUPPORTED if the clause doesn't match this partition key
 *   and couldn't possibly match any other one either, due to its form or
 *   properties (such as containing a volatile function).
 *   Output arguments: none set.
 *
 * Note that when pulling up a subquery, the clause operands may get wrapped
 * in PlaceHolderVars to enforce separate identity or as a result of outer
 * joins.  We must strip such no-op PlaceHolderVars before comparing operands
 * to the partition key, otherwise the equal() checks will fail to recognize
 * valid matches.  This is safe because the clauses here are always
 * relation-scan-level expressions, where a PlaceHolderVar with empty
 * phnullingrels is effectively a no-op.  Stripping may also bring separate
 * RelabelType nodes into adjacency, so we must loop when peeling those.
 */
unsafe fn match_clause_to_partition_key(
    context: *mut GeneratePruningStepsContext,
    clause: *mut Expr,
    partkey: *const Expr,
    partkeyidx: c_int,
    clause_is_not_null: *mut bool,
    pc: *mut *mut PartClauseInfo,
    clause_steps: *mut *mut List,
) -> PartClauseMatchStatus {
    pg_func!(match_clause_to_partition_key);

    let boolmatchstatus: PartClauseMatchStatus;
    let part_scheme: PartitionScheme = (*(*context).rel).part_scheme;
    let partopfamily: Oid = *(*part_scheme).partopfamily.offset(partkeyidx as isize);
    let partcoll: Oid = *(*part_scheme).partcollation.offset(partkeyidx as isize);
    let mut expr: *mut Expr = null_mut();
    let mut notclause: bool = false;

    /*
     * Recognize specially shaped clauses that match a Boolean partition key.
     */
    boolmatchstatus = match_boolean_partition_clause(
        partopfamily,
        clause,
        partkey,
        &raw mut expr,
        &raw mut notclause,
    );

    if boolmatchstatus == PARTCLAUSE_MATCH_CLAUSE {
        let partclause: *mut PartClauseInfo;

        /*
         * For bool tests in the form of partkey IS NOT true and IS NOT false,
         * we invert these clauses.  Effectively, "partkey IS NOT true"
         * becomes "partkey IS false OR partkey IS NULL".  We do this by
         * building an OR BoolExpr and forming a clause just like that and
         * punt it off to gen_partprune_steps_internal() to generate pruning
         * steps.
         */
        if notclause {
            let new_clauses: *mut List;
            let or_clause: *mut List;
            let new_booltest: *mut BooleanTest = copyObject(clause) as *mut BooleanTest;
            let nulltest: *mut NullTest;

            /* We expect 'notclause' to only be set to true for BooleanTests */
            Assert!(IsA(clause, T_BooleanTest));

            /* reverse the bool test */
            if (*new_booltest).booltesttype == IS_NOT_TRUE {
                (*new_booltest).booltesttype = IS_FALSE;
            } else if (*new_booltest).booltesttype == IS_NOT_FALSE {
                (*new_booltest).booltesttype = IS_TRUE;
            } else {
                /*
                 * We only expect match_boolean_partition_clause to return
                 * PARTCLAUSE_MATCH_CLAUSE for IS_NOT_TRUE and IS_NOT_FALSE.
                 */
                Assert!(false);
            }

            nulltest = makeNode::<NullTest>(T_NullTest);
            (*nulltest).arg = copyObject(partkey);
            (*nulltest).nulltesttype = IS_NULL;
            (*nulltest).argisrow = false;
            (*nulltest).location = -1;

            new_clauses = list_make2(new_booltest, nulltest);
            or_clause = list_make1(makeBoolExpr(OR_EXPR, new_clauses, -1));

            /* Finally, generate steps */
            *clause_steps = gen_partprune_steps_internal(context, or_clause);

            if (*context).contradictory {
                return PARTCLAUSE_MATCH_CONTRADICT; /* shouldn't happen */
            } else if *clause_steps == NIL {
                return PARTCLAUSE_UNSUPPORTED; /* step generation failed */
            }
            return PARTCLAUSE_MATCH_STEPS;
        }

        partclause = palloc_object::<PartClauseInfo>();
        (*partclause).keyno = partkeyidx;
        /* Do pruning with the Boolean equality operator. */
        (*partclause).opno = BooleanEqualOperator as Oid;
        (*partclause).op_is_ne = false;
        (*partclause).expr = expr;
        /* We know that expr is of Boolean type. */
        (*partclause).cmpfn = (*(*part_scheme).partsupfunc.offset(partkeyidx as isize)).fn_oid;
        (*partclause).op_strategy = InvalidStrategy as c_int;

        *pc = partclause;

        return PARTCLAUSE_MATCH_CLAUSE;
    } else if boolmatchstatus == PARTCLAUSE_MATCH_NULLNESS {
        /*
         * Handle IS UNKNOWN and IS NOT UNKNOWN.  These just logically
         * translate to IS NULL and IS NOT NULL.
         */
        *clause_is_not_null = notclause;
        return PARTCLAUSE_MATCH_NULLNESS;
    } else if IsA(clause, T_OpExpr) && list_length((*(clause as *mut OpExpr)).args) == 2 {
        let opclause: *mut OpExpr = clause as *mut OpExpr;
        let mut leftop: *mut Expr;
        let mut rightop: *mut Expr;
        let mut opno: Oid;
        let mut op_lefttype: Oid = InvalidOid;
        let mut op_righttype: Oid = InvalidOid;
        let mut negator: Oid = InvalidOid;
        let cmpfn: Oid;
        let mut op_strategy: c_int = 0;
        let mut is_opne_listp: bool = false;
        let partclause: *mut PartClauseInfo;

        leftop = get_leftop(clause) as *mut Expr;
        leftop = strip_noop_phvs(leftop as *mut Node) as *mut Expr;
        while IsA(leftop, T_RelabelType) {
            leftop = (*(leftop as *mut RelabelType)).arg;
        }
        rightop = get_rightop(clause) as *mut Expr;
        rightop = strip_noop_phvs(rightop as *mut Node) as *mut Expr;
        while IsA(rightop, T_RelabelType) {
            rightop = (*(rightop as *mut RelabelType)).arg;
        }
        opno = (*opclause).opno;

        /* check if the clause matches this partition key */
        if equal(leftop as *const c_void, partkey as *const c_void) {
            expr = rightop;
        } else if equal(rightop as *const c_void, partkey as *const c_void) {
            /*
             * It's only useful if we can commute the operator to put the
             * partkey on the left.  If we can't, the clause can be deemed
             * UNSUPPORTED.  Even if its leftop matches some later partkey, we
             * now know it has Vars on the right, so it's no use.
             */
            opno = get_commutator(opno);
            if !OidIsValid(opno) {
                return PARTCLAUSE_UNSUPPORTED;
            }
            expr = leftop;
        } else {
            /* clause does not match this partition key, but perhaps next. */
            return PARTCLAUSE_NOMATCH;
        }

        /*
         * Partition key match also requires collation match.  There may be
         * multiple partkeys with the same expression but different
         * collations, so failure is NOMATCH.
         */
        if !PartCollMatchesExprColl(partcoll, (*opclause).inputcollid) {
            return PARTCLAUSE_NOMATCH;
        }

        /*
         * See if the operator is relevant to the partitioning opfamily.
         *
         * Normally we only care about operators that are listed as being part
         * of the partitioning operator family.  But there is one exception:
         * the not-equals operators are not listed in any operator family
         * whatsoever, but their negators (equality) are.  We can use one of
         * those if we find it, but only for list partitioning.
         *
         * Note: we report NOMATCH on failure if the negator isn't the
         * equality operator for the partkey's opfamily as other partkeys may
         * have the same expression but different opfamily.  That's unlikely,
         * but not much more so than duplicate expressions with different
         * collations.
         */
        if op_in_opfamily(opno, partopfamily) {
            get_op_opfamily_properties(
                opno,
                partopfamily,
                false,
                &raw mut op_strategy,
                &raw mut op_lefttype,
                &raw mut op_righttype,
            );
        } else {
            /* not supported for anything apart from LIST partitioned tables */
            if (*part_scheme).strategy as c_int != PARTITION_STRATEGY_LIST as c_int {
                return PARTCLAUSE_UNSUPPORTED;
            }

            /* See if the negator is equality */
            negator = get_negator(opno);
            if OidIsValid(negator) && op_in_opfamily(negator, partopfamily) {
                get_op_opfamily_properties(
                    negator,
                    partopfamily,
                    false,
                    &raw mut op_strategy,
                    &raw mut op_lefttype,
                    &raw mut op_righttype,
                );
                if op_strategy == BTEqualStrategyNumber {
                    is_opne_listp = true; /* bingo */
                }
            }

            /* Nope, it's not <> either. */
            if !is_opne_listp {
                return PARTCLAUSE_NOMATCH;
            }
        }

        /*
         * Only allow strict operators.  This will guarantee nulls are
         * filtered.  (This test is likely useless, since btree and hash
         * comparison operators are generally strict.)
         */
        if !op_strict(opno) {
            return PARTCLAUSE_UNSUPPORTED;
        }

        /*
         * OK, we have a match to the partition key and a suitable operator.
         * Examine the other argument to see if it's usable for pruning.
         *
         * In most of these cases, we can return UNSUPPORTED because the same
         * failure would occur no matter which partkey it's matched to.  (In
         * particular, now that we've successfully matched one side of the
         * opclause to a partkey, there is no chance that matching the other
         * side to another partkey will produce a usable result, since that'd
         * mean there are Vars on both sides.)
         *
         * Also, if we reject an argument for a target-dependent reason, set
         * appropriate fields of *context to report that.  We postpone these
         * tests until after matching the partkey and the operator, so as to
         * reduce the odds of setting the context fields for clauses that do
         * not end up contributing to pruning steps.
         *
         * First, check for non-Const argument.  (We assume that any immutable
         * subexpression will have been folded to a Const already.)
         */
        if !IsA(expr, T_Const) {
            let paramids: *mut Bitmapset;

            /*
             * When pruning in the planner, we only support pruning using
             * comparisons to constants.  We cannot prune on the basis of
             * anything that's not immutable.  (Note that has_mutable_arg and
             * has_exec_param do not get set for this target value.)
             */
            if (*context).target == PARTTARGET_PLANNER {
                return PARTCLAUSE_UNSUPPORTED;
            }

            /*
             * We can never prune using an expression that contains Vars.
             */
            if contain_var_clause(expr as *mut Node) {
                return PARTCLAUSE_UNSUPPORTED;
            }

            /*
             * And we must reject anything containing a volatile function.
             * Stable functions are OK though.
             */
            if contain_volatile_functions(expr as *mut Node) {
                return PARTCLAUSE_UNSUPPORTED;
            }

            /*
             * See if there are any exec Params.  If so, we can only use this
             * expression during per-scan pruning.  The same is true if it
             * contains a SubPlan, as evaluating that requires the parent
             * node's PlanState, which startup-time pruning hasn't got.  (A
             * SubPlan's testexpr normally contains exec Params, so we'd have
             * caught it above, but the testexpr can be folded to a Const.)
             */
            paramids = pull_exec_paramids(expr);
            if !bms_is_empty(paramids) {
                (*context).has_exec_param = true;
                if (*context).target != PARTTARGET_EXEC {
                    return PARTCLAUSE_UNSUPPORTED;
                }
            } else if contain_subplans(expr as *mut Node) {
                if (*context).target != PARTTARGET_EXEC {
                    return PARTCLAUSE_UNSUPPORTED;
                }
            } else {
                /* It's potentially usable, but mutable */
                (*context).has_mutable_arg = true;
            }
        }

        /*
         * Check whether the comparison operator itself is immutable.  (We
         * assume anything that's in a btree or hash opclass is at least
         * stable, but we need to check for immutability.)
         */
        if op_volatile(opno) != PROVOLATILE_IMMUTABLE as c_char {
            (*context).has_mutable_op = true;

            /*
             * When pruning in the planner, we cannot prune with mutable
             * operators.
             */
            if (*context).target == PARTTARGET_PLANNER {
                return PARTCLAUSE_UNSUPPORTED;
            }
        }

        /*
         * Now find the procedure to use, based on the types.  If the clause's
         * other argument is of the same type as the partitioning opclass's
         * declared input type, we can use the procedure cached in
         * PartitionKey.  If not, search for a cross-type one in the same
         * opfamily; if one doesn't exist, report no match.
         */
        if op_righttype == *(*part_scheme).partopcintype.offset(partkeyidx as isize) {
            cmpfn = (*(*part_scheme).partsupfunc.offset(partkeyidx as isize)).fn_oid;
        } else {
            match (*part_scheme).strategy as PartitionStrategy {
                /*
                 * For range and list partitioning, we need the ordering
                 * procedure with lefttype being the partition key's type,
                 * and righttype the clause's operator's right type.
                 */
                PARTITION_STRATEGY_LIST | PARTITION_STRATEGY_RANGE => {
                    cmpfn = get_opfamily_proc(
                        *(*part_scheme).partopfamily.offset(partkeyidx as isize),
                        *(*part_scheme).partopcintype.offset(partkeyidx as isize),
                        op_righttype,
                        BTORDER_PROC as int16,
                    );
                }

                /*
                 * For hash partitioning, we need the hashing procedure
                 * for the clause's type.
                 */
                PARTITION_STRATEGY_HASH => {
                    cmpfn = get_opfamily_proc(
                        *(*part_scheme).partopfamily.offset(partkeyidx as isize),
                        op_righttype,
                        op_righttype,
                        HASHEXTENDED_PROC as int16,
                    );
                }

                _ => {
                    elog!(
                        ERROR,
                        "invalid partition strategy: %c",
                        (*part_scheme).strategy as c_int
                    );
                    /* cmpfn = InvalidOid; keep compiler quiet (unreachable) */
                }
            }

            if !OidIsValid(cmpfn) {
                return PARTCLAUSE_NOMATCH;
            }
        }

        /*
         * Build the clause, passing the negator if applicable.
         */
        partclause = palloc_object::<PartClauseInfo>();
        (*partclause).keyno = partkeyidx;
        if is_opne_listp {
            Assert!(OidIsValid(negator));
            (*partclause).opno = negator;
            (*partclause).op_is_ne = true;
            (*partclause).op_strategy = InvalidStrategy as c_int;
        } else {
            (*partclause).opno = opno;
            (*partclause).op_is_ne = false;
            (*partclause).op_strategy = op_strategy;
        }
        (*partclause).expr = expr;
        (*partclause).cmpfn = cmpfn;

        *pc = partclause;

        return PARTCLAUSE_MATCH_CLAUSE;
    } else if IsA(clause, T_ScalarArrayOpExpr) {
        let saop: *mut ScalarArrayOpExpr = clause as *mut ScalarArrayOpExpr;
        let saop_op: Oid = (*saop).opno;
        let saop_coll: Oid = (*saop).inputcollid;
        let mut leftop: *mut Expr = *linitial((*saop).args) as *mut Expr;
        let rightop: *mut Expr = *lsecond((*saop).args) as *mut Expr;
        let mut elem_exprs: *mut List;
        let mut elem_clauses: *mut List;
        let mut lc1: *mut ListCell;

        leftop = strip_noop_phvs(leftop as *mut Node) as *mut Expr;
        while IsA(leftop, T_RelabelType) {
            leftop = (*(leftop as *mut RelabelType)).arg;
        }

        /* check if the LHS matches this partition key */
        if !equal(leftop as *const c_void, partkey as *const c_void)
            || !PartCollMatchesExprColl(partcoll, (*saop).inputcollid)
        {
            return PARTCLAUSE_NOMATCH;
        }

        /*
         * See if the operator is relevant to the partitioning opfamily.
         *
         * In case of NOT IN (..), we get a '<>', which we handle if list
         * partitioning is in use and we're able to confirm that it's negator
         * is a btree equality operator belonging to the partitioning operator
         * family.  As above, report NOMATCH for non-matching operator.
         */
        if !op_in_opfamily(saop_op, partopfamily) {
            let negator: Oid;

            if (*part_scheme).strategy as c_int != PARTITION_STRATEGY_LIST as c_int {
                return PARTCLAUSE_NOMATCH;
            }

            negator = get_negator(saop_op);
            if OidIsValid(negator) && op_in_opfamily(negator, partopfamily) {
                let mut strategy: c_int = 0;
                let mut lefttype: Oid = InvalidOid;
                let mut righttype: Oid = InvalidOid;

                get_op_opfamily_properties(
                    negator,
                    partopfamily,
                    false,
                    &raw mut strategy,
                    &raw mut lefttype,
                    &raw mut righttype,
                );
                if strategy != BTEqualStrategyNumber {
                    return PARTCLAUSE_NOMATCH;
                }
            } else {
                return PARTCLAUSE_NOMATCH; /* no useful negator */
            }
        }

        /*
         * Only allow strict operators.  This will guarantee nulls are
         * filtered.  (This test is likely useless, since btree and hash
         * comparison operators are generally strict.)
         */
        if !op_strict(saop_op) {
            return PARTCLAUSE_UNSUPPORTED;
        }

        /*
         * OK, we have a match to the partition key and a suitable operator.
         * Examine the array argument to see if it's usable for pruning.  This
         * is identical to the logic for a plain OpExpr.
         */
        if !IsA(rightop, T_Const) {
            let paramids: *mut Bitmapset;

            /*
             * When pruning in the planner, we only support pruning using
             * comparisons to constants.  We cannot prune on the basis of
             * anything that's not immutable.  (Note that has_mutable_arg and
             * has_exec_param do not get set for this target value.)
             */
            if (*context).target == PARTTARGET_PLANNER {
                return PARTCLAUSE_UNSUPPORTED;
            }

            /*
             * We can never prune using an expression that contains Vars.
             */
            if contain_var_clause(rightop as *mut Node) {
                return PARTCLAUSE_UNSUPPORTED;
            }

            /*
             * And we must reject anything containing a volatile function.
             * Stable functions are OK though.
             */
            if contain_volatile_functions(rightop as *mut Node) {
                return PARTCLAUSE_UNSUPPORTED;
            }

            /*
             * See if there are any exec Params.  If so, we can only use this
             * expression during per-scan pruning.
             */
            paramids = pull_exec_paramids(rightop);
            if !bms_is_empty(paramids) {
                (*context).has_exec_param = true;
                if (*context).target != PARTTARGET_EXEC {
                    return PARTCLAUSE_UNSUPPORTED;
                }
            } else {
                /* It's potentially usable, but mutable */
                (*context).has_mutable_arg = true;
            }
        }

        /*
         * Check whether the comparison operator itself is immutable.  (We
         * assume anything that's in a btree or hash opclass is at least
         * stable, but we need to check for immutability.)
         */
        if op_volatile(saop_op) != PROVOLATILE_IMMUTABLE as c_char {
            (*context).has_mutable_op = true;

            /*
             * When pruning in the planner, we cannot prune with mutable
             * operators.
             */
            if (*context).target == PARTTARGET_PLANNER {
                return PARTCLAUSE_UNSUPPORTED;
            }
        }

        /*
         * Examine the contents of the array argument.
         */
        elem_exprs = NIL;
        if IsA(rightop, T_Const) {
            /*
             * For a constant array, convert the elements to a list of Const
             * nodes, one for each array element (excepting nulls).
             */
            let arr: *mut Const = rightop as *mut Const;
            let arrval: *mut ArrayType;
            let mut elemlen: int16 = 0;
            let mut elembyval: bool = false;
            let mut elemalign: c_char = 0;
            let mut elem_values: *mut Datum = null_mut();
            let mut elem_nulls: *mut bool = null_mut();
            let mut num_elems: c_int = 0;
            let mut i: c_int;

            /* If the array itself is null, the saop returns null */
            if (*arr).constisnull {
                return PARTCLAUSE_MATCH_CONTRADICT;
            }

            arrval = DatumGetArrayTypeP((*arr).constvalue);
            get_typlenbyvalalign(
                ARR_ELEMTYPE(arrval),
                &raw mut elemlen,
                &raw mut elembyval,
                &raw mut elemalign,
            );
            deconstruct_array(
                arrval,
                ARR_ELEMTYPE(arrval),
                elemlen as c_int,
                elembyval,
                elemalign,
                &raw mut elem_values,
                &raw mut elem_nulls,
                &raw mut num_elems,
            );
            i = 0;
            while i < num_elems {
                let elem_expr: *mut Const;

                /*
                 * A null array element must lead to a null comparison result,
                 * since saop_op is known strict.  We can ignore it in the
                 * useOr case, but otherwise it implies self-contradiction.
                 */
                if *elem_nulls.offset(i as isize) {
                    if (*saop).useOr {
                        i += 1;
                        continue;
                    }
                    return PARTCLAUSE_MATCH_CONTRADICT;
                }

                elem_expr = makeConst(
                    ARR_ELEMTYPE(arrval),
                    -1,
                    (*arr).constcollid,
                    elemlen as c_int,
                    *elem_values.offset(i as isize),
                    false,
                    elembyval,
                );
                elem_exprs = lappend(elem_exprs, elem_expr as *mut c_void);
                i += 1;
            }
        } else if IsA(rightop, T_ArrayExpr) {
            let arrexpr: *mut ArrayExpr = castNode::<ArrayExpr, Expr>(T_ArrayExpr, rightop);

            /*
             * For a nested ArrayExpr, we don't know how to get the actual
             * scalar values out into a flat list, so we give up doing
             * anything with this ScalarArrayOpExpr.
             */
            if (*arrexpr).multidims {
                return PARTCLAUSE_UNSUPPORTED;
            }

            /*
             * Otherwise, we can just use the list of element values.
             */
            elem_exprs = (*arrexpr).elements;
        } else {
            /* Give up on any other clause types. */
            return PARTCLAUSE_UNSUPPORTED;
        }

        /*
         * Now generate a list of clauses, one for each array element, of the
         * form leftop saop_op elem_expr
         */
        elem_clauses = NIL;
        foreach!(lc1, elem_exprs, {
            let elem_clause: *mut Expr;

            elem_clause = make_opclause(
                saop_op,
                BOOLOID as Oid,
                false,
                leftop,
                *lfirst(lc1) as *mut Expr,
                InvalidOid,
                saop_coll,
            );
            elem_clauses = lappend(elem_clauses, elem_clause as *mut c_void);
        });

        /*
         * If we have an ANY clause and multiple elements, now turn the list
         * of clauses into an OR expression.
         */
        if (*saop).useOr && list_length(elem_clauses) > 1 {
            elem_clauses = list_make1(makeBoolExpr(OR_EXPR, elem_clauses, -1));
        }

        /* Finally, generate steps */
        *clause_steps = gen_partprune_steps_internal(context, elem_clauses);
        if (*context).contradictory {
            return PARTCLAUSE_MATCH_CONTRADICT;
        } else if *clause_steps == NIL {
            return PARTCLAUSE_UNSUPPORTED; /* step generation failed */
        }
        return PARTCLAUSE_MATCH_STEPS;
    } else if IsA(clause, T_NullTest) {
        let nulltest: *mut NullTest = clause as *mut NullTest;
        let mut arg: *mut Expr = (*nulltest).arg;

        arg = strip_noop_phvs(arg as *mut Node) as *mut Expr;
        while IsA(arg, T_RelabelType) {
            arg = (*(arg as *mut RelabelType)).arg;
        }

        /* Does arg match with this partition key column? */
        if !equal(arg as *const c_void, partkey as *const c_void) {
            return PARTCLAUSE_NOMATCH;
        }

        *clause_is_not_null = (*nulltest).nulltesttype == IS_NOT_NULL;

        return PARTCLAUSE_MATCH_NULLNESS;
    }

    /*
     * If we get here then the return value depends on the result of the
     * match_boolean_partition_clause call above.  If the call returned
     * PARTCLAUSE_UNSUPPORTED then we're either not dealing with a bool qual
     * or the bool qual is not suitable for pruning.  Since the qual didn't
     * match up to any of the other qual types supported here, then trying to
     * match it against any other partition key is a waste of time, so just
     * return PARTCLAUSE_UNSUPPORTED.  If the qual just couldn't be matched to
     * this partition key, then it may match another, so return
     * PARTCLAUSE_NOMATCH.  The only other value that
     * match_boolean_partition_clause can return is PARTCLAUSE_MATCH_CLAUSE,
     * and since that value was already dealt with above, then we can just
     * return boolmatchstatus.
     */
    boolmatchstatus
}

/*
 * get_steps_using_prefix
 *		Generate a list of PartitionPruneStepOps based on the given input.
 *
 * 'step_lastexpr' and 'step_lastcmpfn' are the Expr and comparison function
 * belonging to the final partition key that we have a clause for.  'prefix'
 * is a list of PartClauseInfos for partition key numbers prior to the given
 * 'step_lastexpr' and 'step_lastcmpfn'.  'prefix' may contain multiple
 * PartClauseInfos belonging to a single partition key.  We will generate a
 * PartitionPruneStepOp for each combination of the given PartClauseInfos
 * using, at most, one PartClauseInfo per partition key.
 *
 * For LIST and RANGE partitioned tables, callers must ensure that
 * step_nullkeys is NULL, and that prefix contains at least one clause for
 * each of the partition keys prior to the key that 'step_lastexpr' and
 * 'step_lastcmpfn' belong to.
 *
 * For HASH partitioned tables, callers must ensure that 'prefix' contains at
 * least one clause for each of the partition keys apart from the final key
 * (the expr and comparison function for the final key are in 'step_lastexpr'
 * and 'step_lastcmpfn').  A bit set in step_nullkeys can substitute clauses
 * in the 'prefix' list for any given key.  If a bit is set in 'step_nullkeys'
 * for a given key, then there must be no PartClauseInfo for that key in the
 * 'prefix' list.
 *
 * For each of the above cases, callers must ensure that PartClauseInfos in
 * 'prefix' are sorted in ascending order of keyno.
 */
unsafe fn get_steps_using_prefix(
    context: *mut GeneratePruningStepsContext,
    step_opstrategy: StrategyNumber,
    step_op_is_ne: bool,
    step_lastexpr: *mut Expr,
    step_lastcmpfn: Oid,
    step_nullkeys: *mut Bitmapset,
    prefix: *mut List,
) -> *mut List {
    /* step_nullkeys must be empty for RANGE and LIST partitioned tables */
    Assert!(
        step_nullkeys.is_null()
            || (*(*(*context).rel).part_scheme).strategy as c_int
                == PARTITION_STRATEGY_HASH as c_int
    );

    /*
     * No recursive processing is required when 'prefix' is an empty list.
     * This occurs when there is only 1 partition key column.
     */
    if prefix == NIL {
        let step: *mut PartitionPruneStep;

        step = gen_prune_step_op(
            context,
            step_opstrategy,
            step_op_is_ne,
            list_make1(step_lastexpr),
            list_make1_oid(step_lastcmpfn),
            step_nullkeys,
        );
        return list_make1(step);
    }

    /* Recurse to generate steps for every combination of clauses. */
    get_steps_using_prefix_recurse(
        context,
        step_opstrategy,
        step_op_is_ne,
        step_lastexpr,
        step_lastcmpfn,
        step_nullkeys,
        prefix,
        list_head(prefix),
        NIL,
        NIL,
    )
}

/*
 * get_steps_using_prefix_recurse
 *		Generate and return a list of PartitionPruneStepOps using the 'prefix'
 *		list of PartClauseInfos starting at the 'start' cell.
 *
 * When 'prefix' contains multiple PartClauseInfos for a single partition key
 * we create a PartitionPruneStepOp for each combination of duplicated
 * PartClauseInfos.  The returned list will contain a PartitionPruneStepOp
 * for each unique combination of input PartClauseInfos containing at most one
 * PartClauseInfo per partition key.
 *
 * 'prefix' is the input list of PartClauseInfos sorted by keyno.
 * 'start' marks the cell that searching the 'prefix' list should start from.
 * 'step_exprs' and 'step_cmpfns' each contains the expressions and cmpfns
 * we've generated so far from the clauses for the previous part keys.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn get_steps_using_prefix_recurse(
    context: *mut GeneratePruningStepsContext,
    step_opstrategy: StrategyNumber,
    step_op_is_ne: bool,
    step_lastexpr: *mut Expr,
    step_lastcmpfn: Oid,
    step_nullkeys: *mut Bitmapset,
    prefix: *mut List,
    start: *mut ListCell,
    step_exprs: *mut List,
    step_cmpfns: *mut List,
) -> *mut List {
    let mut result: *mut List = NIL;
    let mut lc: *mut ListCell;
    let cur_keyno: c_int;
    let final_keyno: c_int;

    /* Actually, recursion would be limited by PARTITION_MAX_KEYS. */
    check_stack_depth();

    CHECK_FOR_INTERRUPTS();

    Assert!(!start.is_null());
    cur_keyno = (*(*lfirst(start) as *mut PartClauseInfo)).keyno;
    final_keyno = (*(*llast(prefix) as *mut PartClauseInfo)).keyno;

    /* Check if we need to recurse. */
    if cur_keyno < final_keyno {
        let mut pc: *mut PartClauseInfo;
        let next_start: *mut ListCell;

        /*
         * Find the first PartClauseInfo belonging to the next partition key,
         * the next recursive call must start iteration of the prefix list
         * from that point.
         */
        for_each_cell!(lc, prefix, start, {
            pc = *lfirst(lc) as *mut PartClauseInfo;

            if (*pc).keyno > cur_keyno {
                break;
            }
        });

        /* record where to start iterating in the next recursive call */
        next_start = lc;

        /*
         * For each PartClauseInfo with keyno set to cur_keyno, add its expr
         * and cmpfn to step_exprs and step_cmpfns, respectively, and recurse
         * using 'next_start' as the starting point in the 'prefix' list.
         */
        for_each_cell!(lc, prefix, start, {
            let moresteps: *mut List;
            let mut step_exprs1: *mut List;
            let mut step_cmpfns1: *mut List;

            pc = *lfirst(lc) as *mut PartClauseInfo;
            if (*pc).keyno == cur_keyno {
                /* Leave the original step_exprs unmodified. */
                step_exprs1 = list_copy(step_exprs);
                step_exprs1 = lappend(step_exprs1, (*pc).expr as *mut c_void);

                /* Leave the original step_cmpfns unmodified. */
                step_cmpfns1 = list_copy(step_cmpfns);
                step_cmpfns1 = lappend_oid(step_cmpfns1, (*pc).cmpfn);
            } else {
                /* check the 'prefix' list is sorted correctly */
                Assert!((*pc).keyno > cur_keyno);
                break;
            }

            moresteps = get_steps_using_prefix_recurse(
                context,
                step_opstrategy,
                step_op_is_ne,
                step_lastexpr,
                step_lastcmpfn,
                step_nullkeys,
                prefix,
                next_start,
                step_exprs1,
                step_cmpfns1,
            );
            result = list_concat(result, moresteps);

            list_free(step_exprs1);
            list_free(step_cmpfns1);
        });
    } else {
        /*
         * End the current recursion cycle and start generating steps, one for
         * each clause with cur_keyno, which is all clauses from here onward
         * till the end of the list.  Note that for hash partitioning,
         * step_nullkeys is allowed to be non-empty, in which case step_exprs
         * would only contain expressions for the partition keys that are not
         * specified in step_nullkeys.
         */
        Assert!(list_length(step_exprs) == cur_keyno || !bms_is_empty(step_nullkeys));

        /*
         * Note also that for hash partitioning, each partition key should
         * have either equality clauses or an IS NULL clause, so if a
         * partition key doesn't have an expression, it would be specified in
         * step_nullkeys.
         */
        Assert!(
            (*(*(*context).rel).part_scheme).strategy as c_int != PARTITION_STRATEGY_HASH as c_int
                || list_length(step_exprs) + 2 + bms_num_members(step_nullkeys)
                    == (*(*(*context).rel).part_scheme).partnatts as c_int
        );
        for_each_cell!(lc, prefix, start, {
            let pc: *mut PartClauseInfo = *lfirst(lc) as *mut PartClauseInfo;
            let step: *mut PartitionPruneStep;
            let mut step_exprs1: *mut List;
            let mut step_cmpfns1: *mut List;

            Assert!((*pc).keyno == cur_keyno);

            /* Leave the original step_exprs unmodified. */
            step_exprs1 = list_copy(step_exprs);
            step_exprs1 = lappend(step_exprs1, (*pc).expr as *mut c_void);
            step_exprs1 = lappend(step_exprs1, step_lastexpr as *mut c_void);

            /* Leave the original step_cmpfns unmodified. */
            step_cmpfns1 = list_copy(step_cmpfns);
            step_cmpfns1 = lappend_oid(step_cmpfns1, (*pc).cmpfn);
            step_cmpfns1 = lappend_oid(step_cmpfns1, step_lastcmpfn);

            step = gen_prune_step_op(
                context,
                step_opstrategy,
                step_op_is_ne,
                step_exprs1,
                step_cmpfns1,
                step_nullkeys,
            );
            result = lappend(result, step as *mut c_void);
        });
    }

    result
}

/*
 * get_matching_hash_bounds
 *		Determine offset of the hash bound matching the specified values,
 *		considering that all the non-null values come from clauses containing
 *		a compatible hash equality operator and any keys that are null come
 *		from an IS NULL clause.
 *
 * Generally this function will return a single matching bound offset,
 * although if a partition has not been setup for a given modulus then we may
 * return no matches.  If the number of clauses found don't cover the entire
 * partition key, then we'll need to return all offsets.
 *
 * 'opstrategy' if non-zero must be HTEqualStrategyNumber.
 *
 * 'values' contains Datums indexed by the partition key to use for pruning.
 *
 * 'nvalues', the number of Datums in the 'values' array.
 *
 * 'partsupfunc' contains partition hashing functions that can produce correct
 * hash for the type of the values contained in 'values'.
 *
 * 'nullkeys' is the set of partition keys that are null.
 */
unsafe fn get_matching_hash_bounds(
    context: *mut PartitionPruneContext,
    opstrategy: StrategyNumber,
    values: *const Datum,
    nvalues: c_int,
    partsupfunc: *mut FmgrInfo,
    nullkeys: *mut Bitmapset,
) -> *mut PruneStepResult {
    let result: *mut PruneStepResult = palloc0_object::<PruneStepResult>();
    let boundinfo: PartitionBoundInfo = (*context).boundinfo;
    let partindices: *mut c_int = (*boundinfo).indexes;
    let partnatts: c_int = (*context).partnatts;
    let mut isnull: [bool; PARTITION_MAX_KEYS as usize] = [false; PARTITION_MAX_KEYS as usize]; /* uninitialized in the C */
    let mut i: c_int;
    let rowHash: uint64;
    let greatest_modulus: c_int;
    let partcollation: *mut Oid = (*context).partcollation;

    Assert!((*context).strategy as c_int == PARTITION_STRATEGY_HASH as c_int);

    /*
     * For hash partitioning we can only perform pruning based on equality
     * clauses to the partition key or IS NULL clauses.  We also can only
     * prune if we got values for all keys.
     */
    if nvalues + bms_num_members(nullkeys) == partnatts {
        /*
         * If there are any values, they must have come from clauses
         * containing an equality operator compatible with hash partitioning.
         */
        Assert!(opstrategy as c_int == HTEqualStrategyNumber || nvalues == 0);

        i = 0;
        while i < partnatts {
            *isnull.as_mut_ptr().offset(i as isize) = bms_is_member(i, nullkeys);
            i += 1;
        }

        rowHash = compute_partition_hash_value(
            partnatts,
            partsupfunc,
            partcollation,
            values,
            isnull.as_ptr(),
        );

        greatest_modulus = (*boundinfo).nindexes;
        /* greatest_modulus is the greatest modulus of the bounds, at least 1 */
        if *partindices.add((rowHash % greatest_modulus as uint64) as usize) >= 0 {
            (*result).bound_offsets =
                bms_make_singleton((rowHash % greatest_modulus as uint64) as c_int);
        }
    } else {
        /* Report all valid offsets into the boundinfo->indexes array. */
        (*result).bound_offsets = bms_add_range(null_mut(), 0, (*boundinfo).nindexes - 1);
    }

    /*
     * There is neither a special hash null partition or the default hash
     * partition.
     */
    (*result).scan_default = false;
    (*result).scan_null = (*result).scan_default;

    result
}

/*
 * get_matching_list_bounds
 *		Determine the offsets of list bounds matching the specified value,
 *		according to the semantics of the given operator strategy
 *
 * scan_default will be set in the returned struct, if the default partition
 * needs to be scanned, provided one exists at all.  scan_null will be set if
 * the special null-accepting partition needs to be scanned.
 *
 * 'opstrategy' if non-zero must be a btree strategy number.
 *
 * 'value' contains the value to use for pruning.
 *
 * 'nvalues', if non-zero, should be exactly 1, because of list partitioning.
 *
 * 'partsupfunc' contains the list partitioning comparison function to be used
 * to perform partition_list_bsearch
 *
 * 'nullkeys' is the set of partition keys that are null.
 */
unsafe fn get_matching_list_bounds(
    context: *mut PartitionPruneContext,
    opstrategy: StrategyNumber,
    value: Datum,
    nvalues: c_int,
    partsupfunc: *mut FmgrInfo,
    nullkeys: *mut Bitmapset,
) -> *mut PruneStepResult {
    pg_func!(get_matching_list_bounds);

    let result: *mut PruneStepResult = palloc0_object::<PruneStepResult>();
    let boundinfo: PartitionBoundInfo = (*context).boundinfo;
    let mut off: c_int;
    let mut minoff: c_int;
    let mut maxoff: c_int;
    let mut is_equal: bool = false;
    let mut inclusive: bool = false;
    let partcollation: *mut Oid = (*context).partcollation;

    Assert!((*context).strategy as c_int == PARTITION_STRATEGY_LIST as c_int);
    Assert!((*context).partnatts == 1);

    (*result).scan_default = false;
    (*result).scan_null = (*result).scan_default;

    if !bms_is_empty(nullkeys) {
        /*
         * Nulls may exist in only one partition - the partition whose
         * accepted set of values includes null or the default partition if
         * the former doesn't exist.
         */
        if partition_bound_accepts_nulls(boundinfo) {
            (*result).scan_null = true;
        } else {
            (*result).scan_default = partition_bound_has_default(boundinfo);
        }
        return result;
    }

    /*
     * If there are no datums to compare keys with, but there are partitions,
     * just return the default partition if one exists.
     */
    if (*boundinfo).ndatums == 0 {
        (*result).scan_default = partition_bound_has_default(boundinfo);
        return result;
    }

    minoff = 0;
    maxoff = (*boundinfo).ndatums - 1;

    /*
     * If there are no values to compare with the datums in boundinfo, it
     * means the caller asked for partitions for all non-null datums.  Add
     * indexes of *all* partitions, including the default if any.
     */
    if nvalues == 0 {
        Assert!((*boundinfo).ndatums > 0);
        (*result).bound_offsets = bms_add_range(null_mut(), 0, (*boundinfo).ndatums - 1);
        (*result).scan_default = partition_bound_has_default(boundinfo);
        return result;
    }

    /* Special case handling of values coming from a <> operator clause. */
    if opstrategy == InvalidStrategy {
        /*
         * First match to all bounds.  We'll remove any matching datums below.
         */
        Assert!((*boundinfo).ndatums > 0);
        (*result).bound_offsets = bms_add_range(null_mut(), 0, (*boundinfo).ndatums - 1);

        off = partition_list_bsearch(
            partsupfunc,
            partcollation,
            boundinfo,
            value,
            &raw mut is_equal,
        );
        if off >= 0 && is_equal {
            /* We have a match. Remove from the result. */
            Assert!(*(*boundinfo).indexes.offset(off as isize) >= 0);
            (*result).bound_offsets = bms_del_member((*result).bound_offsets, off);
        }

        /* Always include the default partition if any. */
        (*result).scan_default = partition_bound_has_default(boundinfo);

        return result;
    }

    /*
     * With range queries, always include the default list partition, because
     * list partitions divide the key space in a discontinuous manner, not all
     * values in the given range will have a partition assigned.  This may not
     * technically be true for some data types (e.g. integer types), however,
     * we currently lack any sort of infrastructure to provide us with proofs
     * that would allow us to do anything smarter here.
     */
    if opstrategy as c_int != BTEqualStrategyNumber {
        (*result).scan_default = partition_bound_has_default(boundinfo);
    }

    match opstrategy as c_int {
        BTEqualStrategyNumber => {
            off = partition_list_bsearch(
                partsupfunc,
                partcollation,
                boundinfo,
                value,
                &raw mut is_equal,
            );
            if off >= 0 && is_equal {
                Assert!(*(*boundinfo).indexes.offset(off as isize) >= 0);
                (*result).bound_offsets = bms_make_singleton(off);
            } else {
                (*result).scan_default = partition_bound_has_default(boundinfo);
            }
            return result;
        }

        /* BTGreaterEqualStrategyNumber sets inclusive and falls through */
        BTGreaterEqualStrategyNumber | BTGreaterStrategyNumber => {
            if opstrategy as c_int == BTGreaterEqualStrategyNumber {
                inclusive = true;
            }
            off = partition_list_bsearch(
                partsupfunc,
                partcollation,
                boundinfo,
                value,
                &raw mut is_equal,
            );
            if off >= 0 {
                /* We don't want the matched datum to be in the result. */
                if !is_equal || !inclusive {
                    off += 1;
                }
            } else {
                /*
                 * This case means all partition bounds are greater, which in
                 * turn means that all partitions satisfy this key.
                 */
                off = 0;
            }

            /*
             * off is greater than the numbers of datums we have partitions
             * for.  The only possible partition that could contain a match is
             * the default partition, but we must've set context->scan_default
             * above anyway if one exists.
             */
            if off > (*boundinfo).ndatums - 1 {
                return result;
            }

            minoff = off;
        }

        /* BTLessEqualStrategyNumber sets inclusive and falls through */
        BTLessEqualStrategyNumber | BTLessStrategyNumber => {
            if opstrategy as c_int == BTLessEqualStrategyNumber {
                inclusive = true;
            }
            off = partition_list_bsearch(
                partsupfunc,
                partcollation,
                boundinfo,
                value,
                &raw mut is_equal,
            );
            if off >= 0 && is_equal && !inclusive {
                off -= 1;
            }

            /*
             * off is smaller than the datums of all non-default partitions.
             * The only possible partition that could contain a match is the
             * default partition, but we must've set context->scan_default
             * above anyway if one exists.
             */
            if off < 0 {
                return result;
            }

            maxoff = off;
        }

        _ => {
            elog!(ERROR, "invalid strategy number %d", opstrategy as c_int);
        }
    }

    Assert!(minoff >= 0 && maxoff >= 0);
    (*result).bound_offsets = bms_add_range(null_mut(), minoff, maxoff);
    result
}

/*
 * get_matching_range_bounds
 *		Determine the offsets of range bounds matching the specified values,
 *		according to the semantics of the given operator strategy
 *
 * Each datum whose offset is in result is to be treated as the upper bound of
 * the partition that will contain the desired values.
 *
 * scan_default is set in the returned struct if a default partition exists
 * and we're absolutely certain that it needs to be scanned.  We do *not* set
 * it just because values match portions of the key space uncovered by
 * partitions other than default (space which we normally assume to belong to
 * the default partition): the final set of bounds obtained after combining
 * multiple pruning steps might exclude it, so we infer its inclusion
 * elsewhere.
 *
 * 'opstrategy' must be a btree strategy number.
 *
 * 'values' contains Datums indexed by the partition key to use for pruning.
 *
 * 'nvalues', number of Datums in 'values' array. Must be <= context->partnatts.
 *
 * 'partsupfunc' contains the range partitioning comparison functions to be
 * used to perform partition_range_datum_bsearch or partition_rbound_datum_cmp
 * using.
 *
 * 'nullkeys' is the set of partition keys that are null.
 */
unsafe fn get_matching_range_bounds(
    context: *mut PartitionPruneContext,
    opstrategy: StrategyNumber,
    values: *const Datum,
    nvalues: c_int,
    partsupfunc: *mut FmgrInfo,
    nullkeys: *mut Bitmapset,
) -> *mut PruneStepResult {
    pg_func!(get_matching_range_bounds);

    let result: *mut PruneStepResult = palloc0_object::<PruneStepResult>();
    let boundinfo: PartitionBoundInfo = (*context).boundinfo;
    let partcollation: *mut Oid = (*context).partcollation;
    let partnatts: c_int = (*context).partnatts;
    let partindices: *mut c_int = (*boundinfo).indexes;
    let mut off: c_int;
    let mut minoff: c_int;
    let mut maxoff: c_int;
    let mut is_equal: bool = false;
    let mut inclusive: bool = false;

    Assert!((*context).strategy as c_int == PARTITION_STRATEGY_RANGE as c_int);
    Assert!(nvalues <= partnatts);

    (*result).scan_default = false;
    (*result).scan_null = (*result).scan_default;

    /*
     * If there are no datums to compare keys with, or if we got an IS NULL
     * clause just return the default partition, if it exists.
     */
    if (*boundinfo).ndatums == 0 || !bms_is_empty(nullkeys) {
        (*result).scan_default = partition_bound_has_default(boundinfo);
        return result;
    }

    minoff = 0;
    maxoff = (*boundinfo).ndatums;

    /*
     * If there are no values to compare with the datums in boundinfo, it
     * means the caller asked for partitions for all non-null datums.  Add
     * indexes of *all* partitions, including the default partition if one
     * exists.
     */
    if nvalues == 0 {
        (*result).scan_default = partition_bound_has_default(boundinfo);
        Assert!(
            *partindices.offset(minoff as isize) >= -1
                && *partindices.offset(maxoff as isize) >= -1
        );
        (*result).bound_offsets = bms_add_range(null_mut(), minoff, maxoff);

        return result;
    }

    /*
     * If the query does not constrain all key columns, we'll need to scan the
     * default partition, if any.
     */
    if nvalues < partnatts {
        (*result).scan_default = partition_bound_has_default(boundinfo);
    }

    match opstrategy as c_int {
        BTEqualStrategyNumber => {
            /* Look for the smallest bound that is = lookup value. */
            off = partition_range_datum_bsearch(
                partsupfunc,
                partcollation,
                boundinfo,
                nvalues,
                values,
                &raw mut is_equal,
            );

            if off >= 0 && is_equal {
                if nvalues == partnatts {
                    /* There can only be zero or one matching partition. */
                    (*result).bound_offsets = bms_make_singleton(off + 1);
                    return result;
                } else {
                    let saved_off: c_int = off;

                    /*
                     * Since the lookup value contains only a prefix of keys,
                     * we must find other bounds that may also match the
                     * prefix.  partition_range_datum_bsearch() returns the
                     * offset of one of them, find others by checking adjacent
                     * bounds.
                     */

                    /*
                     * First find greatest bound that's smaller than the
                     * lookup value.
                     */
                    while off >= 1 {
                        let cmpval: int32;

                        cmpval = partition_rbound_datum_cmp(
                            partsupfunc,
                            partcollation,
                            *(*boundinfo).datums.offset((off - 1) as isize),
                            *(*boundinfo).kind.offset((off - 1) as isize),
                            values,
                            nvalues,
                        );
                        if cmpval != 0 {
                            break;
                        }
                        off -= 1;
                    }

                    Assert!(
                        0 == partition_rbound_datum_cmp(
                            partsupfunc,
                            partcollation,
                            *(*boundinfo).datums.offset(off as isize),
                            *(*boundinfo).kind.offset(off as isize),
                            values,
                            nvalues,
                        )
                    );

                    /*
                     * We can treat 'off' as the offset of the smallest bound
                     * to be included in the result, if we know it is the
                     * upper bound of the partition in which the lookup value
                     * could possibly exist.  One case it couldn't is if the
                     * bound, or precisely the matched portion of its prefix,
                     * is not inclusive.
                     */
                    if *(*(*boundinfo).kind.offset(off as isize)).offset(nvalues as isize)
                        == PARTITION_RANGE_DATUM_MINVALUE
                    {
                        off += 1;
                    }

                    minoff = off;

                    /*
                     * Now find smallest bound that's greater than the lookup
                     * value.
                     */
                    off = saved_off;
                    while off < (*boundinfo).ndatums - 1 {
                        let cmpval: int32;

                        cmpval = partition_rbound_datum_cmp(
                            partsupfunc,
                            partcollation,
                            *(*boundinfo).datums.offset((off + 1) as isize),
                            *(*boundinfo).kind.offset((off + 1) as isize),
                            values,
                            nvalues,
                        );
                        if cmpval != 0 {
                            break;
                        }
                        off += 1;
                    }

                    Assert!(
                        0 == partition_rbound_datum_cmp(
                            partsupfunc,
                            partcollation,
                            *(*boundinfo).datums.offset(off as isize),
                            *(*boundinfo).kind.offset(off as isize),
                            values,
                            nvalues,
                        )
                    );

                    /*
                     * off + 1, then would be the offset of the greatest bound
                     * to be included in the result.  The exception is the
                     * mirror image of the MINVALUE case above: if the matched
                     * bound is exactly (prefix, MAXVALUE), no row carrying
                     * this prefix can sort above it, so the key space beyond
                     * it need not be considered.
                     */
                    if *(*(*boundinfo).kind.offset(off as isize)).offset(nvalues as isize)
                        == PARTITION_RANGE_DATUM_MAXVALUE
                    {
                        maxoff = off;
                    } else {
                        maxoff = off + 1;
                    }
                }

                Assert!(minoff >= 0 && maxoff >= 0);
                (*result).bound_offsets = bms_add_range(null_mut(), minoff, maxoff);
            } else {
                /*
                 * The lookup value falls in the range between some bounds in
                 * boundinfo.  'off' would be the offset of the greatest bound
                 * that is <= lookup value, so add off + 1 to the result
                 * instead as the offset of the upper bound of the only
                 * partition that may contain the lookup value.  If 'off' is
                 * -1 indicating that all bounds are greater, then we simply
                 * end up adding the first bound's offset, that is, 0.
                 */
                (*result).bound_offsets = bms_make_singleton(off + 1);
            }

            return result;
        }

        /* BTGreaterEqualStrategyNumber sets inclusive and falls through */
        BTGreaterEqualStrategyNumber | BTGreaterStrategyNumber => {
            if opstrategy as c_int == BTGreaterEqualStrategyNumber {
                inclusive = true;
            }

            /*
             * Look for the smallest bound that is > or >= lookup value and
             * set minoff to its offset.
             */
            off = partition_range_datum_bsearch(
                partsupfunc,
                partcollation,
                boundinfo,
                nvalues,
                values,
                &raw mut is_equal,
            );
            if off < 0 {
                /*
                 * All bounds are greater than the lookup value, so include
                 * all of them in the result.
                 */
                minoff = 0;
            } else {
                if is_equal && nvalues < partnatts {
                    /*
                     * Since the lookup value contains only a prefix of keys,
                     * we must find other bounds that may also match the
                     * prefix.  partition_range_datum_bsearch() returns the
                     * offset of one of them, find others by checking adjacent
                     * bounds.
                     *
                     * Based on whether the lookup values are inclusive or
                     * not, we must either include the indexes of all such
                     * bounds in the result (that is, set minoff to the index
                     * of smallest such bound) or find the smallest one that's
                     * greater than the lookup values and set minoff to that.
                     */
                    loop {
                        let cmpval: int32;
                        let nextoff: c_int;

                        nextoff = if inclusive { off - 1 } else { off + 1 };

                        if nextoff < 0 || nextoff >= (*boundinfo).ndatums {
                            break;
                        }
                        cmpval = partition_rbound_datum_cmp(
                            partsupfunc,
                            partcollation,
                            *(*boundinfo).datums.offset(nextoff as isize),
                            *(*boundinfo).kind.offset(nextoff as isize),
                            values,
                            nvalues,
                        );
                        if cmpval != 0 {
                            break;
                        }

                        off = nextoff;
                    }

                    Assert!(
                        0 == partition_rbound_datum_cmp(
                            partsupfunc,
                            partcollation,
                            *(*boundinfo).datums.offset(off as isize),
                            *(*boundinfo).kind.offset(off as isize),
                            values,
                            nvalues,
                        )
                    );

                    minoff = if inclusive { off } else { off + 1 };
                } else {
                    /*
                     * lookup value falls in the range between some bounds in
                     * boundinfo.  off would be the offset of the greatest
                     * bound that is <= lookup value, so add off + 1 to the
                     * result instead as the offset of the upper bound of the
                     * smallest partition that may contain the lookup value.
                     */
                    minoff = off + 1;
                }
            }
        }

        /* BTLessEqualStrategyNumber sets inclusive and falls through */
        BTLessEqualStrategyNumber | BTLessStrategyNumber => {
            if opstrategy as c_int == BTLessEqualStrategyNumber {
                inclusive = true;
            }

            /*
             * Look for the greatest bound that is < or <= lookup value and
             * set maxoff to its offset.
             */
            off = partition_range_datum_bsearch(
                partsupfunc,
                partcollation,
                boundinfo,
                nvalues,
                values,
                &raw mut is_equal,
            );
            if off >= 0 {
                /*
                 * As above, check adjacent bounds to see if the bound is
                 * equal to the lookup value.
                 */
                if is_equal && nvalues < partnatts {
                    loop {
                        let cmpval: int32;
                        let nextoff: c_int;

                        nextoff = if inclusive { off + 1 } else { off - 1 };

                        if nextoff < 0 || nextoff >= (*boundinfo).ndatums {
                            break;
                        }

                        cmpval = partition_rbound_datum_cmp(
                            partsupfunc,
                            partcollation,
                            *(*boundinfo).datums.offset(nextoff as isize),
                            *(*boundinfo).kind.offset(nextoff as isize),
                            values,
                            nvalues,
                        );
                        if cmpval != 0 {
                            break;
                        }

                        off = nextoff;
                    }

                    Assert!(
                        0 == partition_rbound_datum_cmp(
                            partsupfunc,
                            partcollation,
                            *(*boundinfo).datums.offset(off as isize),
                            *(*boundinfo).kind.offset(off as isize),
                            values,
                            nvalues,
                        )
                    );

                    maxoff = if inclusive { off + 1 } else { off };
                }
                /*
                 * The lookup value falls in the range between some bounds in
                 * boundinfo.  'off' would be the offset of the greatest bound
                 * that is <= lookup value, so add off + 1 to the result
                 * instead as the offset of the upper bound of the greatest
                 * partition that may contain lookup value.  If the lookup
                 * value had exactly matched the bound, but it isn't
                 * inclusive, no need add the adjacent partition.
                 */
                else if !is_equal || inclusive {
                    maxoff = off + 1;
                } else {
                    maxoff = off;
                }
            } else {
                /*
                 * 'off' is -1 indicating that all bounds are greater, so just
                 * set the first bound's offset as maxoff.
                 */
                maxoff = off + 1;
            }
        }

        _ => {
            elog!(ERROR, "invalid strategy number %d", opstrategy as c_int);
        }
    }

    Assert!(minoff >= 0 && minoff <= (*boundinfo).ndatums);
    Assert!(maxoff >= 0 && maxoff <= (*boundinfo).ndatums);

    /*
     * Check for cases that we're scanning the DEFAULT partition when no rows
     * can exist there for the given value.  This can happen when the first or
     * final bound for partitions we're scanning have a MINVALUE or MAXVALUE
     * clause respectively.  We needn't scan the DEFAULT partition for values
     * beyond the bound since the MINVALUE / MAXVALUE bound handles up to
     * negative or positive infinity.  The BTEqualStrategyNumber code above
     * handled doing this for subsequent partition keys, so all that's left to
     * handle here is the same for the first partition key.  We needn't
     * perform this for all steps as the intersected results from the
     * recursive processing of pruning steps for leading keys means we only
     * scan the partitions common to all steps in the intersected set of
     * steps.
     */
    if nvalues == 1 {
        /*
         * Check if we're scanning the default and if a MINVALUE bound covers
         * the key space for the lower end.
         */
        if minoff < (*boundinfo).ndatums
            && *partindices.offset(minoff as isize) < 0
            && *(*(*boundinfo).kind.offset(minoff as isize)).offset(0)
                == PARTITION_RANGE_DATUM_MINVALUE
        {
            minoff += 1;
            Assert!(*(*boundinfo).indexes.offset(minoff as isize) >= 0);
        }

        /*
         * Likewise, do the same check for the upper range partition if the
         * prior bound is a MAXVALUE kind.
         */
        if maxoff >= 1
            && *partindices.offset(maxoff as isize) < 0
            && *(*(*boundinfo).kind.offset((maxoff - 1) as isize)).offset(0)
                == PARTITION_RANGE_DATUM_MAXVALUE
        {
            maxoff -= 1;
            Assert!(*(*boundinfo).indexes.offset(maxoff as isize) >= 0);
        }
    }
    Assert!(minoff >= 0 && maxoff >= 0);
    if minoff <= maxoff {
        (*result).bound_offsets = bms_add_range(null_mut(), minoff, maxoff);
    }

    result
}

/*
 * pull_exec_paramids
 *		Returns a Bitmapset containing the paramids of all Params with
 *		paramkind = PARAM_EXEC in 'expr'.
 */
unsafe fn pull_exec_paramids(expr: *mut Expr) -> *mut Bitmapset {
    let mut result: *mut Bitmapset = null_mut();

    let _ = pull_exec_paramids_walker(expr as *mut Node, &raw mut result);

    result
}

unsafe extern "C" fn pull_exec_paramids_walker(
    node: *mut Node,
    context: *mut *mut Bitmapset,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Param) {
        let param: *mut Param = node as *mut Param;

        if (*param).paramkind == PARAM_EXEC {
            *context = bms_add_member(*context, (*param).paramid);
        }
        return false;
    }
    expression_tree_walker(node, pull_exec_paramids_walker, context)
}

/*
 * get_partkey_exec_paramids
 *		Loop through given pruning steps and find out which exec Params
 *		are used.
 *
 * Returns a Bitmapset of Param IDs.
 */
unsafe fn get_partkey_exec_paramids(steps: *mut List) -> *mut Bitmapset {
    let mut execparamids: *mut Bitmapset = null_mut();
    let mut lc: *mut ListCell;

    foreach!(lc, steps, {
        let step: *mut PartitionPruneStepOp = *lfirst(lc) as *mut PartitionPruneStepOp;
        let mut lc2: *mut ListCell;

        if !IsA(step, T_PartitionPruneStepOp) {
            continue;
        }

        foreach!(lc2, (*step).exprs, {
            let expr: *mut Expr = *lfirst(lc2) as *mut Expr;

            /* We can be quick for plain Consts */
            if !IsA(expr, T_Const) {
                execparamids = bms_join(execparamids, pull_exec_paramids(expr));
            }
        });
    });

    execparamids
}

/*
 * perform_pruning_base_step
 *		Determines the indexes of datums that satisfy conditions specified in
 *		'opstep'.
 *
 * Result also contains whether special null-accepting and/or default
 * partition need to be scanned.
 */
unsafe fn perform_pruning_base_step(
    context: *mut PartitionPruneContext,
    opstep: *mut PartitionPruneStepOp,
) -> *mut PruneStepResult {
    pg_func!(perform_pruning_base_step);

    let mut lc1: *mut ListCell;
    let mut lc2: *mut ListCell;
    let mut keyno: c_int;
    let mut nvalues: c_int;
    let mut values: [Datum; PARTITION_MAX_KEYS as usize] = [0; PARTITION_MAX_KEYS as usize]; /* uninitialized in the C */
    let partsupfunc: *mut FmgrInfo;
    let mut stateidx: c_int;

    /*
     * There better be the same number of expressions and compare functions.
     */
    Assert!(list_length((*opstep).exprs) == list_length((*opstep).cmpfns));

    nvalues = 0;
    lc1 = list_head((*opstep).exprs);
    lc2 = list_head((*opstep).cmpfns);

    /*
     * Generate the partition lookup key that will be used by one of the
     * get_matching_*_bounds functions called below.
     */
    keyno = 0;
    while keyno < (*context).partnatts {
        /*
         * For hash partitioning, it is possible that values of some keys are
         * not provided in operator clauses, but instead the planner found
         * that they appeared in a IS NULL clause.
         */
        if bms_is_member(keyno, (*opstep).nullkeys) {
            keyno += 1;
            continue;
        }

        /*
         * For range partitioning, we must only perform pruning with values
         * for either all partition keys or a prefix thereof.
         */
        if keyno > nvalues && (*context).strategy as c_int == PARTITION_STRATEGY_RANGE as c_int {
            break;
        }

        if !lc1.is_null() {
            let expr: *mut Expr;
            let mut datum: Datum = 0;
            let mut isnull: bool = false;
            let cmpfn: Oid;

            expr = *lfirst(lc1) as *mut Expr;
            stateidx = PruneCxtStateIdx((*context).partnatts, (*opstep).step.step_id, keyno);
            partkey_datum_from_expr(context, expr, stateidx, &raw mut datum, &raw mut isnull);

            /*
             * Since we only allow strict operators in pruning steps, any
             * null-valued comparison value must cause the comparison to fail,
             * so that no partitions could match.
             */
            if isnull {
                let result: *mut PruneStepResult;

                result = palloc_object::<PruneStepResult>();
                (*result).bound_offsets = null_mut();
                (*result).scan_default = false;
                (*result).scan_null = false;

                return result;
            }

            /* Set up the stepcmpfuncs entry, unless we already did */
            cmpfn = lfirst_oid(lc2);
            Assert!(OidIsValid(cmpfn));
            if cmpfn != (*(*context).stepcmpfuncs.offset(stateidx as isize)).fn_oid {
                /*
                 * If the needed support function is the same one cached in
                 * the relation's partition key, copy the cached FmgrInfo.
                 * Otherwise (i.e., when we have a cross-type comparison), an
                 * actual lookup is required.
                 */
                if cmpfn == (*(*context).partsupfunc.offset(keyno as isize)).fn_oid {
                    fmgr_info_copy(
                        (*context).stepcmpfuncs.offset(stateidx as isize),
                        (*context).partsupfunc.offset(keyno as isize),
                        (*context).ppccontext,
                    );
                } else {
                    fmgr_info_cxt(
                        cmpfn,
                        (*context).stepcmpfuncs.offset(stateidx as isize),
                        (*context).ppccontext,
                    );
                }
            }

            *values.as_mut_ptr().offset(keyno as isize) = datum;
            nvalues += 1;

            lc1 = lnext((*opstep).exprs, lc1);
            lc2 = lnext((*opstep).cmpfns, lc2);
        }
        keyno += 1;
    }

    /*
     * Point partsupfunc to the entry for the 0th key of this step; the
     * additional support functions, if any, follow consecutively.
     */
    stateidx = PruneCxtStateIdx((*context).partnatts, (*opstep).step.step_id, 0);
    partsupfunc = (*context).stepcmpfuncs.offset(stateidx as isize);

    match (*context).strategy as PartitionStrategy {
        PARTITION_STRATEGY_HASH => get_matching_hash_bounds(
            context,
            (*opstep).opstrategy,
            values.as_ptr(),
            nvalues,
            partsupfunc,
            (*opstep).nullkeys,
        ),

        PARTITION_STRATEGY_LIST => get_matching_list_bounds(
            context,
            (*opstep).opstrategy,
            values[0],
            nvalues,
            partsupfunc.offset(0),
            (*opstep).nullkeys,
        ),

        PARTITION_STRATEGY_RANGE => get_matching_range_bounds(
            context,
            (*opstep).opstrategy,
            values.as_ptr(),
            nvalues,
            partsupfunc,
            (*opstep).nullkeys,
        ),

        _ => {
            elog!(
                ERROR,
                "unexpected partition strategy: %d",
                (*context).strategy as c_int
            );
        }
    }

    /* return NULL; (unreachable: every case above returns or raises) */
}

/*
 * perform_pruning_combine_step
 *		Determines the indexes of datums obtained by combining those given
 *		by the steps identified by cstep->source_stepids using the specified
 *		combination method
 *
 * Since cstep may refer to the result of earlier steps, we also receive
 * step_results here.
 */
unsafe fn perform_pruning_combine_step(
    context: *mut PartitionPruneContext,
    cstep: *mut PartitionPruneStepCombine,
    step_results: *mut *mut PruneStepResult,
) -> *mut PruneStepResult {
    pg_func!(perform_pruning_combine_step);

    let result: *mut PruneStepResult = palloc0_object::<PruneStepResult>();
    let mut firststep: bool;
    let mut lc1: *mut ListCell;

    /*
     * A combine step without any source steps is an indication to not perform
     * any partition pruning.  Return all datum indexes in that case.
     */
    if (*cstep).source_stepids == NIL {
        let boundinfo: PartitionBoundInfo = (*context).boundinfo;

        (*result).bound_offsets = bms_add_range(null_mut(), 0, (*boundinfo).nindexes - 1);
        (*result).scan_default = partition_bound_has_default(boundinfo);
        (*result).scan_null = partition_bound_accepts_nulls(boundinfo);
        return result;
    }

    match (*cstep).combineOp {
        PARTPRUNE_COMBINE_UNION => {
            foreach!(lc1, (*cstep).source_stepids, {
                let step_id: c_int = *lfirst_int(lc1);
                let step_result: *mut PruneStepResult;

                /*
                 * step_results[step_id] must contain a valid result, which is
                 * confirmed by the fact that cstep's step_id is greater than
                 * step_id and the fact that results of the individual steps
                 * are evaluated in sequence of their step_ids.
                 */
                if step_id >= (*cstep).step.step_id {
                    elog!(ERROR, "invalid pruning combine step argument");
                }
                step_result = *step_results.offset(step_id as isize);
                Assert!(!step_result.is_null());

                /* Record any additional datum indexes from this step */
                (*result).bound_offsets =
                    bms_add_members((*result).bound_offsets, (*step_result).bound_offsets);

                /* Update whether to scan null and default partitions. */
                if !(*result).scan_null {
                    (*result).scan_null = (*step_result).scan_null;
                }
                if !(*result).scan_default {
                    (*result).scan_default = (*step_result).scan_default;
                }
            });
        }

        PARTPRUNE_COMBINE_INTERSECT => {
            firststep = true;
            foreach!(lc1, (*cstep).source_stepids, {
                let step_id: c_int = *lfirst_int(lc1);
                let step_result: *mut PruneStepResult;

                if step_id >= (*cstep).step.step_id {
                    elog!(ERROR, "invalid pruning combine step argument");
                }
                step_result = *step_results.offset(step_id as isize);
                Assert!(!step_result.is_null());

                if firststep {
                    /* Copy step's result the first time. */
                    (*result).bound_offsets = bms_copy((*step_result).bound_offsets);
                    (*result).scan_null = (*step_result).scan_null;
                    (*result).scan_default = (*step_result).scan_default;
                    firststep = false;
                } else {
                    /* Record datum indexes common to both steps */
                    (*result).bound_offsets =
                        bms_int_members((*result).bound_offsets, (*step_result).bound_offsets);

                    /* Update whether to scan null and default partitions. */
                    if (*result).scan_null {
                        (*result).scan_null = (*step_result).scan_null;
                    }
                    if (*result).scan_default {
                        (*result).scan_default = (*step_result).scan_default;
                    }
                }
            });
        }

        /* the C's switch has no default */
        _ => {}
    }

    result
}

/*
 * match_boolean_partition_clause
 *
 * If we're able to match the clause to the partition key as specially-shaped
 * boolean clause, set *outconst to a Const containing a true, false or NULL
 * value, set *notclause according to if the clause was in the "not" form,
 * i.e. "IS NOT TRUE", "IS NOT FALSE" or "IS NOT UNKNOWN" and return
 * PARTCLAUSE_MATCH_CLAUSE for "IS [NOT] (TRUE|FALSE)" clauses and
 * PARTCLAUSE_MATCH_NULLNESS for "IS [NOT] UNKNOWN" clauses.  Otherwise,
 * return PARTCLAUSE_UNSUPPORTED if the clause cannot be used for partition
 * pruning, and PARTCLAUSE_NOMATCH for supported clauses that do not match this
 * 'partkey'.
 */
unsafe fn match_boolean_partition_clause(
    partopfamily: Oid,
    clause: *mut Expr,
    partkey: *const Expr,
    outconst: *mut *mut Expr,
    notclause: *mut bool,
) -> PartClauseMatchStatus {
    let mut leftop: *mut Expr;

    *outconst = null_mut();
    *notclause = false;

    /*
     * Partitioning currently can only use built-in AMs, so checking for
     * built-in boolean opfamilies is good enough.
     */
    if !IsBuiltinBooleanOpfamily(partopfamily) {
        return PARTCLAUSE_UNSUPPORTED;
    }

    if IsA(clause, T_BooleanTest) {
        let btest: *mut BooleanTest = clause as *mut BooleanTest;

        leftop = (*btest).arg;
        leftop = strip_noop_phvs(leftop as *mut Node) as *mut Expr;
        while IsA(leftop, T_RelabelType) {
            leftop = (*(leftop as *mut RelabelType)).arg;
        }

        if equal(leftop as *const c_void, partkey as *const c_void) {
            match (*btest).booltesttype {
                /* IS_NOT_TRUE sets *notclause and falls through */
                IS_NOT_TRUE | IS_TRUE => {
                    if (*btest).booltesttype == IS_NOT_TRUE {
                        *notclause = true;
                    }
                    *outconst = makeBoolConst(true, false) as *mut Expr;
                    return PARTCLAUSE_MATCH_CLAUSE;
                }
                /* IS_NOT_FALSE sets *notclause and falls through */
                IS_NOT_FALSE | IS_FALSE => {
                    if (*btest).booltesttype == IS_NOT_FALSE {
                        *notclause = true;
                    }
                    *outconst = makeBoolConst(false, false) as *mut Expr;
                    return PARTCLAUSE_MATCH_CLAUSE;
                }
                /* IS_NOT_UNKNOWN sets *notclause and falls through */
                IS_NOT_UNKNOWN | IS_UNKNOWN => {
                    if (*btest).booltesttype == IS_NOT_UNKNOWN {
                        *notclause = true;
                    }
                    return PARTCLAUSE_MATCH_NULLNESS;
                }
                _ => {
                    return PARTCLAUSE_UNSUPPORTED;
                }
            }
        }
        /* does not match partition key */
        return PARTCLAUSE_NOMATCH;
    } else {
        let is_not_clause: bool = is_notclause(clause);

        leftop = if is_not_clause {
            get_notclausearg(clause)
        } else {
            clause
        };

        leftop = strip_noop_phvs(leftop as *mut Node) as *mut Expr;
        while IsA(leftop, T_RelabelType) {
            leftop = (*(leftop as *mut RelabelType)).arg;
        }

        /* Compare to the partition key, and make up a clause ... */
        if equal(leftop as *const c_void, partkey as *const c_void) {
            *outconst = makeBoolConst(!is_not_clause, false) as *mut Expr;
        } else if equal(
            negate_clause(leftop as *mut Node) as *const c_void,
            partkey as *const c_void,
        ) {
            *outconst = makeBoolConst(is_not_clause, false) as *mut Expr;
        } else {
            return PARTCLAUSE_NOMATCH;
        }

        return PARTCLAUSE_MATCH_CLAUSE;
    }
}

/*
 * partkey_datum_from_expr
 *		Evaluate expression for potential partition pruning
 *
 * Evaluate 'expr'; set *value and *isnull to the resulting Datum and nullflag.
 *
 * If expr isn't a Const, its ExprState is in stateidx of the context
 * exprstate array.
 *
 * Note that the evaluated result may be in the per-tuple memory context of
 * context->exprcontext, and we may have leaked other memory there too.
 * This memory must be recovered by resetting that ExprContext after
 * we're done with the pruning operation (see execPartition.c).
 */
unsafe fn partkey_datum_from_expr(
    context: *mut PartitionPruneContext,
    expr: *mut Expr,
    stateidx: c_int,
    value: *mut Datum,
    isnull: *mut bool,
) {
    if IsA(expr, T_Const) {
        /* We can always determine the value of a constant */
        let con: *mut Const = expr as *mut Const;

        *value = (*con).constvalue;
        *isnull = (*con).constisnull;
    } else {
        let exprstate: *mut ExprState;
        let ectx: *mut ExprContext;

        /*
         * We should never see a non-Const in a step unless the caller has
         * passed a valid ExprContext.
         */
        Assert!(!(*context).exprcontext.is_null());

        exprstate = *(*context).exprstates.offset(stateidx as isize);
        ectx = (*context).exprcontext;
        *value = ExecEvalExprSwitchContext(exprstate, ectx, isnull);
    }
}
