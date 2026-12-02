/*-------------------------------------------------------------------------
 *
 * joininfo.rs
 *	  joininfo list manipulation routines
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/optimizer/util/joininfo.rs
 *
 * Ported from joininfo.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};

use pg_sys::*;

pg_check_decl!(have_relevant_joinclause(_, _, _));
pg_check_decl!(add_join_clause_to_rels(_, _, _));

/*
 * have_relevant_joinclause
 *		Detect whether there is a joinclause that involves
 *		the two given relations.
 *
 * Note: the joinclause does not have to be evaluable with only these two
 * relations.  This is intentional.  For example consider
 *		SELECT * FROM a, b, c WHERE a.x = (b.y + c.z)
 * If a is much larger than the other tables, it may be worthwhile to
 * cross-join b and c and then use an inner indexscan on a.x.  Therefore
 * we should consider this joinclause as reason to join b to c, even though
 * it can't be applied at that join step.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn have_relevant_joinclause(
    root: *mut PlannerInfo,
    rel1: *mut RelOptInfo,
    rel2: *mut RelOptInfo,
) -> bool {
    let mut result: bool = false;
    let joininfo: *mut List;
    let other_relids: Relids;
    let mut l: *mut ListCell;

    /*
     * We could scan either relation's joininfo list; may as well use the
     * shorter one.
     */
    if list_length((*rel1).joininfo) <= list_length((*rel2).joininfo) {
        joininfo = (*rel1).joininfo;
        other_relids = (*rel2).relids;
    } else {
        joininfo = (*rel2).joininfo;
        other_relids = (*rel1).relids;
    }

    foreach!(l, joininfo, {
        let rinfo: *mut RestrictInfo = *lfirst(l) as *mut RestrictInfo;

        if bms_overlap(other_relids, (*rinfo).required_relids) {
            result = true;
            break;
        }
    });

    /*
     * We also need to check the EquivalenceClass data structure, which might
     * contain relationships not emitted into the joininfo lists.
     */
    if !result && (*rel1).has_eclass_joins && (*rel2).has_eclass_joins {
        result = have_relevant_eclass_joinclause(root, rel1, rel2);
    }

    result
}

/*
 * add_join_clause_to_rels
 *	  Add 'restrictinfo' to the joininfo list of each relation it requires.
 *
 * Note that the same copy of the restrictinfo node is linked to by all the
 * lists it is in.  This allows us to exploit caching of information about
 * the restriction clause (but we must be careful that the information does
 * not depend on context).
 *
 * 'restrictinfo' describes the join clause
 * 'join_relids' is the set of relations participating in the join clause
 *				 (some of these could be outer joins)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_join_clause_to_rels(
    root: *mut PlannerInfo,
    mut restrictinfo: *mut RestrictInfo,
    join_relids: Relids,
) {
    let mut cur_relid: c_int;

    /* Don't add the clause if it is always true */
    if restriction_is_always_true(root, restrictinfo) {
        return;
    }

    /*
     * Substitute the origin qual with constant-FALSE if it is provably always
     * false.
     *
     * Note that we need to keep the same rinfo_serial, since it is in
     * practice the same condition.  We also need to reset the
     * last_rinfo_serial counter, which is essential to ensure that the
     * RestrictInfos for the "same" qual condition get identical serial
     * numbers (see deconstruct_distribute_oj_quals).
     */
    if restriction_is_always_false(root, restrictinfo) {
        let save_rinfo_serial: c_int = (*restrictinfo).rinfo_serial;
        let save_last_rinfo_serial: c_int = (*root).last_rinfo_serial;

        restrictinfo = make_restrictinfo(
            root,
            makeBoolConst(false, false) as *mut Expr,
            (*restrictinfo).is_pushed_down,
            (*restrictinfo).has_clone,
            (*restrictinfo).is_clone,
            (*restrictinfo).pseudoconstant,
            0, /* security_level */
            (*restrictinfo).required_relids,
            (*restrictinfo).incompatible_relids,
            (*restrictinfo).outer_relids,
        );
        (*restrictinfo).rinfo_serial = save_rinfo_serial;
        (*root).last_rinfo_serial = save_last_rinfo_serial;
    }

    cur_relid = -1;
    loop {
        cur_relid = bms_next_member(join_relids, cur_relid);
        if cur_relid < 0 {
            break;
        }
        let rel: *mut RelOptInfo = find_base_rel_ignore_join(root, cur_relid);

        /* We only need to add the clause to baserels */
        if rel.is_null() {
            continue;
        }
        (*rel).joininfo = lappend((*rel).joininfo, restrictinfo as *mut c_void);
    }
}
