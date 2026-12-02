/*-------------------------------------------------------------------------
 *
 * parse_relation.rs
 *	  parser support routines dealing with relations
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/parser/parse_relation.rs
 *
 * Ported from parse_relation.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val};
use core::ptr::{null, null_mut};

use pg_sys::libc::{strcmp, strlen};
use pg_sys::*;

pg_check_decl!(refnameNamespaceItem(_, _, _, _, _));
pg_check_decl!(scanNameSpaceForCTE(_, _, _));
pg_check_decl!(scanNameSpaceForENR(_, _));
pg_check_decl!(checkNameSpaceConflicts(_, _, _));
pg_check_decl!(GetNSItemByRangeTablePosn(_, _, _));
pg_check_decl!(GetNSItemByVar(_, _));
pg_check_decl!(GetRTEByRangeTablePosn(_, _, _));
pg_check_decl!(GetCTEForRTE(_, _, _));
pg_check_decl!(scanNSItemForColumn(_, _, _, _, _));
pg_check_decl!(colNameToVar(_, _, _, _));
pg_check_decl!(markNullableIfNeeded(_, _));
pg_check_decl!(markVarForSelectPriv(_, _));
pg_check_decl!(parserOpenTable(_, _, _));
pg_check_decl!(addRangeTableEntry(_, _, _, _, _));
pg_check_decl!(addRangeTableEntryForRelation(_, _, _, _, _, _));
pg_check_decl!(addRangeTableEntryForSubquery(_, _, _, _, _));
pg_check_decl!(addRangeTableEntryForFunction(_, _, _, _, _, _, _));
pg_check_decl!(addRangeTableEntryForTableFunc(_, _, _, _, _));
pg_check_decl!(addRangeTableEntryForValues(_, _, _, _, _, _, _, _));
pg_check_decl!(addRangeTableEntryForJoin(_, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(addRangeTableEntryForCTE(_, _, _, _, _));
pg_check_decl!(addRangeTableEntryForENR(_, _, _));
pg_check_decl!(addRangeTableEntryForGroup(_, _));
pg_check_decl!(isLockedRefname(_, _));
pg_check_decl!(addNSItemToQuery(_, _, _, _, _));
pg_check_decl!(expandRTE(_, _, _, _, _, _, _, _));
pg_check_decl!(expandNSItemVars(_, _, _, _, _));
pg_check_decl!(expandNSItemAttrs(_, _, _, _, _));
pg_check_decl!(get_rte_attribute_name(_, _));
pg_check_decl!(get_rte_attribute_is_dropped(_, _));
pg_check_decl!(get_tle_by_resno(_, _));
pg_check_decl!(get_parse_rowmark(_, _));
pg_check_decl!(attnameAttNum(_, _, _));
pg_check_decl!(attnumAttName(_, _));
pg_check_decl!(attnumTypeId(_, _));
pg_check_decl!(attnumCollationId(_, _));
pg_check_decl!(errorMissingRTE(_, _));
pg_check_decl!(errorMissingColumn(_, _, _, _));
pg_check_decl!(addRTEPermissionInfo(_, _));
pg_check_decl!(getRTEPermissionInfo(_, _));

/*
 * Support for fuzzily matching columns.
 *
 * This is for building diagnostic messages, where multiple or non-exact
 * matching attributes are of interest.
 *
 * "distance" is the current best fuzzy-match distance if rfirst isn't NULL,
 * otherwise it is the maximum acceptable distance plus 1.
 *
 * rfirst/first record the closest non-exact match so far, and distance
 * is its distance from the target name.  If we have found a second non-exact
 * match of exactly the same distance, rsecond/second record that.  (If
 * we find three of the same distance, we conclude that "distance" is not
 * a tight enough bound for a useful hint and clear rfirst/rsecond again.
 * Only if we later find something closer will we re-populate rfirst.)
 *
 * rexact1/exact1 record the location of the first exactly-matching column,
 * if any.  If we find multiple exact matches then rexact2/exact2 record
 * another one (we don't especially care which).  Currently, these get
 * populated independently of the fuzzy-match fields.
 */
#[repr(C)]
struct FuzzyAttrMatchState {
    distance: c_int,             /* Current or limit distance */
    rfirst: *mut RangeTblEntry,  /* RTE of closest non-exact match, or NULL */
    first: AttrNumber,           /* Col index in rfirst */
    rsecond: *mut RangeTblEntry, /* RTE of another non-exact match w/same dist */
    second: AttrNumber,          /* Col index in rsecond */
    rexact1: *mut RangeTblEntry, /* RTE of first exact match, or NULL */
    exact1: AttrNumber,          /* Col index in rexact1 */
    rexact2: *mut RangeTblEntry, /* RTE of second exact match, or NULL */
    exact2: AttrNumber,          /* Col index in rexact2 */
}

/* Layout of the C's struct (sizeof/offsetof, compiled on arm64 macOS) */
const _: () = {
    assert!(size_of::<FuzzyAttrMatchState>() == 72);
    assert!(offset_of!(FuzzyAttrMatchState, distance) == 0);
    assert!(offset_of!(FuzzyAttrMatchState, rfirst) == 8);
    assert!(offset_of!(FuzzyAttrMatchState, first) == 16);
    assert!(offset_of!(FuzzyAttrMatchState, rsecond) == 24);
    assert!(offset_of!(FuzzyAttrMatchState, second) == 32);
    assert!(offset_of!(FuzzyAttrMatchState, rexact1) == 40);
    assert!(offset_of!(FuzzyAttrMatchState, exact1) == 48);
    assert!(offset_of!(FuzzyAttrMatchState, rexact2) == 56);
    assert!(offset_of!(FuzzyAttrMatchState, exact2) == 64);
};

/* #define MAX_FUZZY_DISTANCE				3 */
const MAX_FUZZY_DISTANCE: c_int = 3;

/*
 * refnameNamespaceItem
 *	  Given a possibly-qualified refname, look to see if it matches any visible
 *	  namespace item.  If so, return a pointer to the nsitem; else return NULL.
 *
 *	  Optionally get nsitem's nesting depth (0 = current) into *sublevels_up.
 *	  If sublevels_up is NULL, only consider items at the current nesting
 *	  level.
 *
 * An unqualified refname (schemaname == NULL) can match any item with matching
 * alias, or matching unqualified relname in the case of alias-less relation
 * items.  It is possible that such a refname matches multiple items in the
 * nearest nesting level that has a match; if so, we report an error via
 * ereport().
 *
 * A qualified refname (schemaname != NULL) can only match a relation item
 * that (a) has no alias and (b) is for the same relation identified by
 * schemaname.refname.  In this case we convert schemaname.refname to a
 * relation OID and search by relid, rather than by alias name.  This is
 * peculiar, but it's what SQL says to do.  While processing a query's
 * RETURNING list, there may be additional namespace items for OLD and NEW,
 * with the same relation OID as the target namespace item.  These are
 * ignored in the search, since they don't match by schemaname.refname.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn refnameNamespaceItem(
    mut pstate: *mut ParseState,
    schemaname: *const c_char,
    refname: *const c_char,
    location: c_int,
    sublevels_up: *mut c_int,
) -> *mut ParseNamespaceItem {
    let mut relId: Oid = InvalidOid;

    if !sublevels_up.is_null() {
        *sublevels_up = 0;
    }

    if !schemaname.is_null() {
        let namespaceId: Oid;

        /*
         * We can use LookupNamespaceNoError() here because we are only
         * interested in finding existing RTEs.  Checking USAGE permission on
         * the schema is unnecessary since it would have already been checked
         * when the RTE was made.  Furthermore, we want to report "RTE not
         * found", not "no permissions for schema", if the name happens to
         * match a schema name the user hasn't got access to.
         */
        namespaceId = LookupNamespaceNoError(schemaname);
        if !OidIsValid(namespaceId) {
            return null_mut();
        }
        relId = get_relname_relid(refname, namespaceId);
        if !OidIsValid(relId) {
            return null_mut();
        }
    }

    while !pstate.is_null() {
        let result: *mut ParseNamespaceItem;

        if OidIsValid(relId) {
            result = scanNameSpaceForRelid(pstate, relId, location);
        } else {
            result = scanNameSpaceForRefname(pstate, refname, location);
        }

        if !result.is_null() {
            return result;
        }

        if !sublevels_up.is_null() {
            *sublevels_up += 1;
        } else {
            break;
        }

        pstate = (*pstate).parentParseState;
    }
    null_mut()
}

/*
 * Search the query's table namespace for an item matching the
 * given unqualified refname.  Return the nsitem if a unique match, or NULL
 * if no match.  Raise error if multiple matches.
 *
 * Note: it might seem that we shouldn't have to worry about the possibility
 * of multiple matches; after all, the SQL standard disallows duplicate table
 * aliases within a given SELECT level.  Historically, however, Postgres has
 * been laxer than that.  For example, we allow
 *		SELECT ... FROM tab1 x CROSS JOIN (tab2 x CROSS JOIN tab3 y) z
 * on the grounds that the aliased join (z) hides the aliases within it,
 * therefore there is no conflict between the two RTEs named "x".  However,
 * if tab3 is a LATERAL subquery, then from within the subquery both "x"es
 * are visible.  Rather than rejecting queries that used to work, we allow
 * this situation, and complain only if there's actually an ambiguous
 * reference to "x".
 */
unsafe fn scanNameSpaceForRefname(
    pstate: *mut ParseState,
    refname: *const c_char,
    location: c_int,
) -> *mut ParseNamespaceItem {
    pg_func!(scanNameSpaceForRefname);
    let mut result: *mut ParseNamespaceItem = null_mut();
    let mut l: *mut ListCell;

    foreach!(l, (*pstate).p_namespace, {
        let nsitem: *mut ParseNamespaceItem = *lfirst(l) as *mut ParseNamespaceItem;

        /* Ignore columns-only items */
        if !(*nsitem).p_rel_visible {
            continue;
        }
        /* If not inside LATERAL, ignore lateral-only items */
        if (*nsitem).p_lateral_only && !(*pstate).p_lateral_active {
            continue;
        }

        if strcmp((*(*nsitem).p_names).aliasname, refname) == 0 {
            if !result.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_AMBIGUOUS_ALIAS),
                    errmsg!("table reference \"%s\" is ambiguous", refname),
                    parser_errposition(pstate, location)
                );
            }
            check_lateral_ref_ok(pstate, nsitem, location);
            result = nsitem;
        }
    });
    result
}

/*
 * Search the query's table namespace for a relation item matching the
 * given relation OID.  Return the nsitem if a unique match, or NULL
 * if no match.  Raise error if multiple matches.
 *
 * See the comments for refnameNamespaceItem to understand why this
 * acts the way it does.
 */
unsafe fn scanNameSpaceForRelid(
    pstate: *mut ParseState,
    relid: Oid,
    location: c_int,
) -> *mut ParseNamespaceItem {
    pg_func!(scanNameSpaceForRelid);
    let mut result: *mut ParseNamespaceItem = null_mut();
    let mut l: *mut ListCell;

    foreach!(l, (*pstate).p_namespace, {
        let nsitem: *mut ParseNamespaceItem = *lfirst(l) as *mut ParseNamespaceItem;
        let rte: *mut RangeTblEntry = (*nsitem).p_rte;

        /* Ignore columns-only items */
        if !(*nsitem).p_rel_visible {
            continue;
        }
        /* If not inside LATERAL, ignore lateral-only items */
        if (*nsitem).p_lateral_only && !(*pstate).p_lateral_active {
            continue;
        }
        /* Ignore OLD/NEW namespace items that can appear in RETURNING */
        if (*nsitem).p_returning_type != VAR_RETURNING_DEFAULT {
            continue;
        }

        /* yes, the test for alias == NULL should be there... */
        if (*rte).rtekind == RTE_RELATION && (*rte).relid == relid && (*rte).alias.is_null() {
            if !result.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_AMBIGUOUS_ALIAS),
                    errmsg!("table reference %u is ambiguous", relid),
                    parser_errposition(pstate, location)
                );
            }
            check_lateral_ref_ok(pstate, nsitem, location);
            result = nsitem;
        }
    });
    result
}

/*
 * Search the query's CTE namespace for a CTE matching the given unqualified
 * refname.  Return the CTE (and its levelsup count) if a match, or NULL
 * if no match.  We need not worry about multiple matches, since parse_cte.c
 * rejects WITH lists containing duplicate CTE names.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scanNameSpaceForCTE(
    mut pstate: *mut ParseState,
    refname: *const c_char,
    ctelevelsup: *mut Index,
) -> *mut CommonTableExpr {
    let mut levelsup: Index;

    levelsup = 0;
    while !pstate.is_null() {
        let mut lc: *mut ListCell;

        foreach!(lc, (*pstate).p_ctenamespace, {
            let cte: *mut CommonTableExpr = *lfirst(lc) as *mut CommonTableExpr;

            if strcmp((*cte).ctename, refname) == 0 {
                *ctelevelsup = levelsup;
                return cte;
            }
        });
        pstate = (*pstate).parentParseState;
        levelsup += 1;
    }
    null_mut()
}

/*
 * Search for a possible "future CTE", that is one that is not yet in scope
 * according to the WITH scoping rules.  This has nothing to do with valid
 * SQL semantics, but it's important for error reporting purposes.
 */
unsafe fn isFutureCTE(mut pstate: *mut ParseState, refname: *const c_char) -> bool {
    while !pstate.is_null() {
        let mut lc: *mut ListCell;

        foreach!(lc, (*pstate).p_future_ctes, {
            let cte: *mut CommonTableExpr = *lfirst(lc) as *mut CommonTableExpr;

            if strcmp((*cte).ctename, refname) == 0 {
                return true;
            }
        });
        pstate = (*pstate).parentParseState;
    }
    false
}

/*
 * Search the query's ephemeral named relation namespace for a relation
 * matching the given unqualified refname.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scanNameSpaceForENR(
    pstate: *mut ParseState,
    refname: *const c_char,
) -> bool {
    name_matches_visible_ENR(pstate, refname)
}

/*
 * searchRangeTableForRel
 *	  See if any RangeTblEntry could possibly match the RangeVar.
 *	  If so, return a pointer to the RangeTblEntry; else return NULL.
 *
 * This is different from refnameNamespaceItem in that it considers every
 * entry in the ParseState's rangetable(s), not only those that are currently
 * visible in the p_namespace list(s).  This behavior is invalid per the SQL
 * spec, and it may give ambiguous results (there might be multiple equally
 * valid matches, but only one will be returned).  This must be used ONLY
 * as a heuristic in giving suitable error messages.  See errorMissingRTE.
 *
 * Notice that we consider both matches on actual relation (or CTE) name
 * and matches on alias.
 */
unsafe fn searchRangeTableForRel(
    mut pstate: *mut ParseState,
    relation: *mut RangeVar,
) -> *mut RangeTblEntry {
    let refname: *const c_char = (*relation).relname;
    let mut relId: Oid = InvalidOid;
    let mut cte: *mut CommonTableExpr = null_mut();
    let mut isenr: bool = false;
    let mut ctelevelsup: Index = 0;
    let mut levelsup: Index;

    /*
     * If it's an unqualified name, check for possible CTE matches. A CTE
     * hides any real relation matches.  If no CTE, look for a matching
     * relation.
     *
     * NB: It's not critical that RangeVarGetRelid return the correct answer
     * here in the face of concurrent DDL.  If it doesn't, the worst case
     * scenario is a less-clear error message.  Also, the tables involved in
     * the query are already locked, which reduces the number of cases in
     * which surprising behavior can occur.  So we do the name lookup
     * unlocked.
     */
    if (*relation).schemaname.is_null() {
        cte = scanNameSpaceForCTE(pstate, refname, &raw mut ctelevelsup);
        if cte.is_null() {
            isenr = scanNameSpaceForENR(pstate, refname);
        }
    }

    if cte.is_null() && !isenr {
        relId = RangeVarGetRelid(relation, NoLock, true);
    }

    /* Now look for RTEs matching either the relation/CTE/ENR or the alias */
    levelsup = 0;
    while !pstate.is_null() {
        let mut l: *mut ListCell;

        foreach!(l, (*pstate).p_rtable, {
            let rte: *mut RangeTblEntry = *lfirst(l) as *mut RangeTblEntry;

            if (*rte).rtekind == RTE_RELATION && OidIsValid(relId) && (*rte).relid == relId {
                return rte;
            }
            if (*rte).rtekind == RTE_CTE
                && !cte.is_null()
                && (*rte).ctelevelsup.wrapping_add(levelsup) == ctelevelsup
                && strcmp((*rte).ctename, refname) == 0
            {
                return rte;
            }
            if (*rte).rtekind == RTE_NAMEDTUPLESTORE
                && isenr
                && strcmp((*rte).enrname, refname) == 0
            {
                return rte;
            }
            if strcmp((*(*rte).eref).aliasname, refname) == 0 {
                return rte;
            }
        });
        pstate = (*pstate).parentParseState;
        levelsup += 1;
    }
    null_mut()
}

/*
 * Check for relation-name conflicts between two namespace lists.
 * Raise an error if any is found.
 *
 * Note: we assume that each given argument does not contain conflicts
 * itself; we just want to know if the two can be merged together.
 *
 * Per SQL, two alias-less plain relation RTEs do not conflict even if
 * they have the same eref->aliasname (ie, same relation name), if they
 * are for different relation OIDs (implying they are in different schemas).
 *
 * We ignore the lateral-only flags in the namespace items: the lists must
 * not conflict, even when all items are considered visible.  However,
 * columns-only items should be ignored.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* pstate is unused, as in the C */
pub unsafe extern "C" fn checkNameSpaceConflicts(
    pstate: *mut ParseState,
    namespace1: *mut List,
    namespace2: *mut List,
) {
    pg_func!(checkNameSpaceConflicts);
    let mut l1: *mut ListCell;

    foreach!(l1, namespace1, {
        let nsitem1: *mut ParseNamespaceItem = *lfirst(l1) as *mut ParseNamespaceItem;
        let rte1: *mut RangeTblEntry = (*nsitem1).p_rte;
        let aliasname1: *const c_char = (*(*nsitem1).p_names).aliasname;
        let mut l2: *mut ListCell;

        if !(*nsitem1).p_rel_visible {
            continue;
        }

        foreach!(l2, namespace2, {
            let nsitem2: *mut ParseNamespaceItem = *lfirst(l2) as *mut ParseNamespaceItem;
            let rte2: *mut RangeTblEntry = (*nsitem2).p_rte;
            let aliasname2: *const c_char = (*(*nsitem2).p_names).aliasname;

            if !(*nsitem2).p_rel_visible {
                continue;
            }
            if strcmp(aliasname2, aliasname1) != 0 {
                continue; /* definitely no conflict */
            }
            if (*rte1).rtekind == RTE_RELATION
                && (*rte1).alias.is_null()
                && (*rte2).rtekind == RTE_RELATION
                && (*rte2).alias.is_null()
                && (*rte1).relid != (*rte2).relid
            {
                continue; /* no conflict per SQL rule */
            }
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_ALIAS),
                errmsg!("table name \"%s\" specified more than once", aliasname1)
            );
        });
    });
}

/*
 * Complain if a namespace item is currently disallowed as a LATERAL reference.
 * This enforces both SQL:2008's rather odd idea of what to do with a LATERAL
 * reference to the wrong side of an outer join, and our own prohibition on
 * referencing the target table of an UPDATE or DELETE as a lateral reference
 * in a FROM/USING clause.
 *
 * Note: the pstate should be the same query level the nsitem was found in.
 *
 * Convenience subroutine to avoid multiple copies of a rather ugly ereport.
 */
unsafe fn check_lateral_ref_ok(
    pstate: *mut ParseState,
    nsitem: *mut ParseNamespaceItem,
    location: c_int,
) {
    pg_func!(check_lateral_ref_ok);
    if (*nsitem).p_lateral_only && !(*nsitem).p_lateral_ok {
        /* SQL:2008 demands this be an error, not an invisible item */
        let rte: *mut RangeTblEntry = (*nsitem).p_rte;
        let refname: *mut c_char = (*(*nsitem).p_names).aliasname;

        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!(
                "invalid reference to FROM-clause entry for table \"%s\"",
                refname
            ),
            if !(*pstate).p_target_nsitem.is_null() && rte == (*(*pstate).p_target_nsitem).p_rte {
                errhint!(
                    "There is an entry for table \"%s\", but it cannot be referenced from this part of the query.",
                    refname
                )
            } else {
                errdetail!("The combining JOIN type must be INNER or LEFT for a LATERAL reference.")
            },
            parser_errposition(pstate, location)
        );
    }
}

/*
 * Given an RT index and nesting depth, find the corresponding
 * ParseNamespaceItem (there must be one).
 *
 * NB: Callers starting from a Var should consider using GetNSItemByVar()
 * instead, to find the namespace item with matching varreturningtype.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetNSItemByRangeTablePosn(
    mut pstate: *mut ParseState,
    varno: c_int,
    mut sublevels_up: c_int,
) -> *mut ParseNamespaceItem {
    pg_func!(GetNSItemByRangeTablePosn);
    let mut lc: *mut ListCell;

    /* while (sublevels_up-- > 0); sublevels_up is not read after the loop */
    while sublevels_up > 0 {
        sublevels_up -= 1;
        pstate = (*pstate).parentParseState;
        Assert!(!pstate.is_null());
    }
    foreach!(lc, (*pstate).p_namespace, {
        let nsitem: *mut ParseNamespaceItem = *lfirst(lc) as *mut ParseNamespaceItem;

        if (*nsitem).p_rtindex == varno {
            return nsitem;
        }
    });
    elog!(ERROR, "nsitem not found (internal error)");
    /* return NULL; keep compiler quiet */
}

/*
 * Given a Var, find the corresponding ParseNamespaceItem (there must be one).
 *
 * Like GetNSItemByRangeTablePosn(), but uses the Var's varreturningtype in
 * addition to its varno and varlevelsup to find the namespace item.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetNSItemByVar(
    mut pstate: *mut ParseState,
    var: *mut Var,
) -> *mut ParseNamespaceItem {
    pg_func!(GetNSItemByVar);
    let mut sublevels_up: c_int = (*var).varlevelsup as c_int;
    let mut lc: *mut ListCell;

    /* while (sublevels_up-- > 0); sublevels_up is not read after the loop */
    while sublevels_up > 0 {
        sublevels_up -= 1;
        pstate = (*pstate).parentParseState;
        Assert!(!pstate.is_null());
    }
    foreach!(lc, (*pstate).p_namespace, {
        let nsitem: *mut ParseNamespaceItem = *lfirst(lc) as *mut ParseNamespaceItem;

        if (*nsitem).p_rtindex == (*var).varno
            && (*nsitem).p_returning_type == (*var).varreturningtype
        {
            return nsitem;
        }
    });
    elog!(ERROR, "nsitem not found (internal error)");
    /* return NULL; keep compiler quiet */
}

/*
 * Given an RT index and nesting depth, find the corresponding RTE.
 * (Note that the RTE need not be in the query's namespace.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetRTEByRangeTablePosn(
    mut pstate: *mut ParseState,
    varno: c_int,
    mut sublevels_up: c_int,
) -> *mut RangeTblEntry {
    /* while (sublevels_up-- > 0); sublevels_up is not read after the loop */
    while sublevels_up > 0 {
        sublevels_up -= 1;
        pstate = (*pstate).parentParseState;
        Assert!(!pstate.is_null());
    }
    Assert!(varno > 0 && varno <= list_length((*pstate).p_rtable));
    rt_fetch(varno, (*pstate).p_rtable)
}

/*
 * Fetch the CTE for a CTE-reference RTE.
 *
 * rtelevelsup is the number of query levels above the given pstate that the
 * RTE came from.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetCTEForRTE(
    mut pstate: *mut ParseState,
    rte: *mut RangeTblEntry,
    rtelevelsup: c_int,
) -> *mut CommonTableExpr {
    pg_func!(GetCTEForRTE);
    let mut levelsup: Index;
    let mut lc: *mut ListCell;

    Assert!((*rte).rtekind == RTE_CTE);
    levelsup = (*rte).ctelevelsup.wrapping_add(rtelevelsup as Index);
    /* while (levelsup-- > 0); levelsup is not read after the loop */
    while levelsup > 0 {
        levelsup -= 1;
        pstate = (*pstate).parentParseState;
        if pstate.is_null() {
            /* shouldn't happen */
            elog!(ERROR, "bad levelsup for CTE \"%s\"", (*rte).ctename);
        }
    }
    foreach!(lc, (*pstate).p_ctenamespace, {
        let cte: *mut CommonTableExpr = *lfirst(lc) as *mut CommonTableExpr;

        if strcmp((*cte).ctename, (*rte).ctename) == 0 {
            return cte;
        }
    });
    /* shouldn't happen */
    elog!(ERROR, "could not find CTE \"%s\"", (*rte).ctename);
    /* return NULL; keep compiler quiet */
}

/*
 * updateFuzzyAttrMatchState
 *	  Using Levenshtein distance, consider if column is best fuzzy match.
 */
unsafe fn updateFuzzyAttrMatchState(
    fuzzy_rte_penalty: c_int,
    fuzzystate: *mut FuzzyAttrMatchState,
    rte: *mut RangeTblEntry,
    actual: *const c_char,
    match_: *const c_char,
    attnum: c_int,
) {
    let mut columndistance: c_int;
    let matchlen: c_int;

    /* Bail before computing the Levenshtein distance if there's no hope. */
    if fuzzy_rte_penalty > (*fuzzystate).distance {
        return;
    }

    /*
     * Outright reject dropped columns, which can appear here with apparent
     * empty actual names, per remarks within scanRTEForColumn().
     */
    if *actual.offset(0) == b'\0' as c_char {
        return;
    }

    /* Use Levenshtein to compute match distance. */
    matchlen = strlen(match_) as c_int;
    columndistance = varstr_levenshtein_less_equal(
        actual,
        strlen(actual) as c_int,
        match_,
        matchlen,
        1,
        1,
        1,
        (*fuzzystate).distance + 1 - fuzzy_rte_penalty,
        true,
    );

    /*
     * If more than half the characters are different, don't treat it as a
     * match, to avoid making ridiculous suggestions.
     */
    if columndistance > matchlen / 2 {
        return;
    }

    /*
     * From this point on, we can ignore the distinction between the RTE-name
     * distance and the column-name distance.
     */
    columndistance += fuzzy_rte_penalty;

    /*
     * If the new distance is less than or equal to that of the best match
     * found so far, update fuzzystate.
     */
    if columndistance < (*fuzzystate).distance {
        /* Store new lowest observed distance as first/only match */
        (*fuzzystate).distance = columndistance;
        (*fuzzystate).rfirst = rte;
        (*fuzzystate).first = attnum as AttrNumber;
        (*fuzzystate).rsecond = null_mut();
    } else if columndistance == (*fuzzystate).distance {
        /* If we already have a match of this distance, update state */
        if !(*fuzzystate).rsecond.is_null() {
            /*
             * Too many matches at same distance.  Clearly, this value of
             * distance is too low a bar, so drop these entries while keeping
             * the current distance value, so that only smaller distances will
             * be considered interesting.  Only if we find something of lower
             * distance will we re-populate rfirst (via the stanza above).
             */
            (*fuzzystate).rfirst = null_mut();
            (*fuzzystate).rsecond = null_mut();
        } else if !(*fuzzystate).rfirst.is_null() {
            /* Record as provisional second match */
            (*fuzzystate).rsecond = rte;
            (*fuzzystate).second = attnum as AttrNumber;
        } else {
            /*
             * Do nothing.  When rfirst is NULL, distance is more than what we
             * want to consider acceptable, so we should ignore this match.
             */
        }
    }
}

/*
 * scanNSItemForColumn
 *	  Search the column names of a single namespace item for the given name.
 *	  If found, return an appropriate Var node, else return NULL.
 *	  If the name proves ambiguous within this nsitem, raise error.
 *
 * Side effect: if we find a match, mark the corresponding RTE as requiring
 * read access for the column.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scanNSItemForColumn(
    pstate: *mut ParseState,
    nsitem: *mut ParseNamespaceItem,
    sublevels_up: c_int,
    colname: *const c_char,
    location: c_int,
) -> *mut Node {
    pg_func!(scanNSItemForColumn);
    let rte: *mut RangeTblEntry = (*nsitem).p_rte;
    let attnum: c_int;
    let var: *mut Var;

    /*
     * Scan the nsitem's column names (or aliases) for a match.  Complain if
     * multiple matches.
     */
    attnum = scanRTEForColumn(
        pstate,
        rte,
        (*nsitem).p_names,
        colname,
        location,
        0,
        null_mut(),
    );

    if attnum == InvalidAttrNumber {
        return null_mut(); /* Return NULL if no match */
    }

    /* In constraint check, no system column is allowed except tableOid */
    if (*pstate).p_expr_kind == EXPR_KIND_CHECK_CONSTRAINT
        && attnum < InvalidAttrNumber
        && attnum != TableOidAttributeNumber
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!(
                "system column \"%s\" reference in check constraint is invalid",
                colname
            ),
            parser_errposition(pstate, location)
        );
    }

    /*
     * In generated column, no system column is allowed except tableOid.
     * (Required for stored generated, but we also do it for virtual generated
     * for now for consistency.)
     */
    if (*pstate).p_expr_kind == EXPR_KIND_GENERATED_COLUMN
        && attnum < InvalidAttrNumber
        && attnum != TableOidAttributeNumber
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!(
                "cannot use system column \"%s\" in column generation expression",
                colname
            ),
            parser_errposition(pstate, location)
        );
    }

    /*
     * In a MERGE WHEN condition, no system column is allowed except tableOid
     */
    if (*pstate).p_expr_kind == EXPR_KIND_MERGE_WHEN
        && attnum < InvalidAttrNumber
        && attnum != TableOidAttributeNumber
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!(
                "cannot use system column \"%s\" in MERGE WHEN condition",
                colname
            ),
            parser_errposition(pstate, location)
        );
    }

    /* Found a valid match, so build a Var */
    if attnum > InvalidAttrNumber {
        /* Get attribute data from the ParseNamespaceColumn array */
        let nscol: *mut ParseNamespaceColumn = (*nsitem).p_nscolumns.offset((attnum - 1) as isize);

        /* Complain if dropped column.  See notes in scanRTEForColumn. */
        if (*nscol).p_varno == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column \"%s\" of relation \"%s\" does not exist",
                    colname,
                    (*(*nsitem).p_names).aliasname
                )
            );
        }

        var = makeVar(
            (*nscol).p_varno as c_int,
            (*nscol).p_varattno,
            (*nscol).p_vartype,
            (*nscol).p_vartypmod,
            (*nscol).p_varcollid,
            sublevels_up as Index,
        );
        /* makeVar doesn't offer parameters for these, so set them by hand: */
        (*var).varnosyn = (*nscol).p_varnosyn;
        (*var).varattnosyn = (*nscol).p_varattnosyn;
    } else {
        /* System column, so use predetermined type data */
        let sysatt: *const FormData_pg_attribute;

        sysatt = SystemAttributeDefinition(attnum as AttrNumber);
        var = makeVar(
            (*nsitem).p_rtindex,
            attnum as AttrNumber,
            (*sysatt).atttypid,
            (*sysatt).atttypmod,
            (*sysatt).attcollation,
            sublevels_up as Index,
        );
    }
    (*var).location = location;

    /* Mark Var for RETURNING OLD/NEW, as necessary */
    (*var).varreturningtype = (*nsitem).p_returning_type;

    /* Mark Var if it's nulled by any outer joins */
    markNullableIfNeeded(pstate, var);

    /* Require read access to the column */
    markVarForSelectPriv(pstate, var);

    var as *mut Node
}

/*
 * scanRTEForColumn
 *	  Search the column names of a single RTE for the given name.
 *	  If found, return the attnum (possibly negative, for a system column);
 *	  else return InvalidAttrNumber.
 *	  If the name proves ambiguous within this RTE, raise error.
 *
 * Actually, we only search the names listed in "eref".  This can be either
 * rte->eref, in which case we are indeed searching all the column names,
 * or for a join it can be rte->join_using_alias, in which case we are only
 * considering the common column names (which are the first N columns of the
 * join, so everything works).
 *
 * pstate and location are passed only for error-reporting purposes.
 *
 * Side effect: if fuzzystate is non-NULL, check non-system columns
 * for an approximate match and update fuzzystate accordingly.
 *
 * Note: this is factored out of scanNSItemForColumn because error message
 * creation may want to check RTEs that are not in the namespace.  To support
 * that usage, minimize the number of validity checks performed here.  It's
 * okay to complain about ambiguous-name cases, though, since if we are
 * working to complain about an invalid name, we've already eliminated that.
 */
unsafe fn scanRTEForColumn(
    pstate: *mut ParseState,
    rte: *mut RangeTblEntry,
    eref: *mut Alias,
    colname: *const c_char,
    location: c_int,
    fuzzy_rte_penalty: c_int,
    fuzzystate: *mut FuzzyAttrMatchState,
) -> c_int {
    pg_func!(scanRTEForColumn);
    let mut result: c_int = InvalidAttrNumber;
    let mut attnum: c_int = 0;
    let mut c: *mut ListCell;

    /*
     * Scan the user column names (or aliases) for a match. Complain if
     * multiple matches.
     *
     * Note: eref->colnames may include entries for dropped columns, but those
     * will be empty strings that cannot match any legal SQL identifier, so we
     * don't bother to test for that case here.
     *
     * Should this somehow go wrong and we try to access a dropped column,
     * we'll still catch it by virtue of the check in scanNSItemForColumn().
     * Callers interested in finding match with shortest distance need to
     * defend against this directly, though.
     */
    foreach!(c, (*eref).colnames, {
        let attcolname: *const c_char = strVal(*lfirst(c));

        attnum += 1;
        if strcmp(attcolname, colname) == 0 {
            if result != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_AMBIGUOUS_COLUMN),
                    errmsg!("column reference \"%s\" is ambiguous", colname),
                    parser_errposition(pstate, location)
                );
            }
            result = attnum;
        }

        /* Update fuzzy match state, if provided. */
        if !fuzzystate.is_null() {
            updateFuzzyAttrMatchState(
                fuzzy_rte_penalty,
                fuzzystate,
                rte,
                attcolname,
                colname,
                attnum,
            );
        }
    });

    /*
     * If we have a unique match, return it.  Note that this allows a user
     * alias to override a system column name (such as OID) without error.
     */
    if result != 0 {
        return result;
    }

    /*
     * If the RTE represents a real relation, consider system column names.
     * Composites are only used for pseudo-relations like ON CONFLICT's
     * excluded.
     */
    if (*rte).rtekind == RTE_RELATION && (*rte).relkind != RELKIND_COMPOSITE_TYPE as c_char {
        /* quick check to see if name could be a system column */
        attnum = specialAttNum(colname);
        if attnum != InvalidAttrNumber {
            /* now check to see if column actually is defined */
            if SearchSysCacheExists2(
                ATTNUM,
                ObjectIdGetDatum((*rte).relid),
                Int16GetDatum(attnum as int16),
            ) {
                result = attnum;
            }
        }
    }

    result
}

/*
 * colNameToVar
 *	  Search for an unqualified column name.
 *	  If found, return the appropriate Var node (or expression).
 *	  If not found, return NULL.  If the name proves ambiguous, raise error.
 *	  If localonly is true, only names in the innermost query are considered.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn colNameToVar(
    mut pstate: *mut ParseState,
    colname: *const c_char,
    localonly: bool,
    location: c_int,
) -> *mut Node {
    pg_func!(colNameToVar);
    let mut result: *mut Node = null_mut();
    let mut sublevels_up: c_int = 0;
    let orig_pstate: *mut ParseState = pstate;

    while !pstate.is_null() {
        let mut l: *mut ListCell;

        foreach!(l, (*pstate).p_namespace, {
            let nsitem: *mut ParseNamespaceItem = *lfirst(l) as *mut ParseNamespaceItem;
            let newresult: *mut Node;

            /* Ignore table-only items */
            if !(*nsitem).p_cols_visible {
                continue;
            }
            /* If not inside LATERAL, ignore lateral-only items */
            if (*nsitem).p_lateral_only && !(*pstate).p_lateral_active {
                continue;
            }

            /* use orig_pstate here for consistency with other callers */
            newresult = scanNSItemForColumn(orig_pstate, nsitem, sublevels_up, colname, location);

            if !newresult.is_null() {
                if !result.is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_AMBIGUOUS_COLUMN),
                        errmsg!("column reference \"%s\" is ambiguous", colname),
                        parser_errposition(pstate, location)
                    );
                }
                check_lateral_ref_ok(pstate, nsitem, location);
                result = newresult;
            }
        });

        if !result.is_null() || localonly {
            break; /* found, or don't want to look at parent */
        }

        pstate = (*pstate).parentParseState;
        sublevels_up += 1;
    }

    result
}

/*
 * searchRangeTableForCol
 *	  See if any RangeTblEntry could possibly provide the given column name (or
 *	  find the best match available).  Returns state with relevant details.
 *
 * This is different from colNameToVar in that it considers every entry in
 * the ParseState's rangetable(s), not only those that are currently visible
 * in the p_namespace list(s).  This behavior is invalid per the SQL spec,
 * and it may give ambiguous results (since there might be multiple equally
 * valid matches).  This must be used ONLY as a heuristic in giving suitable
 * error messages.  See errorMissingColumn.
 *
 * This function is also different in that it will consider approximate
 * matches -- if the user entered an alias/column pair that is only slightly
 * different from a valid pair, we may be able to infer what they meant to
 * type and provide a reasonable hint.  We return a FuzzyAttrMatchState
 * struct providing information about both exact and approximate matches.
 */
unsafe fn searchRangeTableForCol(
    mut pstate: *mut ParseState,
    alias: *const c_char,
    colname: *const c_char,
    location: c_int,
) -> *mut FuzzyAttrMatchState {
    let orig_pstate: *mut ParseState = pstate;
    let fuzzystate: *mut FuzzyAttrMatchState = palloc_object::<FuzzyAttrMatchState>();

    (*fuzzystate).distance = MAX_FUZZY_DISTANCE + 1;
    (*fuzzystate).rfirst = null_mut();
    (*fuzzystate).rsecond = null_mut();
    (*fuzzystate).rexact1 = null_mut();
    (*fuzzystate).rexact2 = null_mut();

    while !pstate.is_null() {
        let mut l: *mut ListCell;

        foreach!(l, (*pstate).p_rtable, {
            let rte: *mut RangeTblEntry = *lfirst(l) as *mut RangeTblEntry;
            let mut fuzzy_rte_penalty: c_int = 0;
            let attnum: c_int;

            /*
             * Typically, it is not useful to look for matches within join
             * RTEs; they effectively duplicate other RTEs for our purposes,
             * and if a match is chosen from a join RTE, an unhelpful alias is
             * displayed in the final diagnostic message.
             */
            if (*rte).rtekind == RTE_JOIN {
                continue;
            }

            /*
             * If the user didn't specify an alias, then matches against one
             * RTE are as good as another.  But if the user did specify an
             * alias, then we want at least a fuzzy - and preferably an exact
             * - match for the range table entry.
             */
            if !alias.is_null() {
                fuzzy_rte_penalty = varstr_levenshtein_less_equal(
                    alias,
                    strlen(alias) as c_int,
                    (*(*rte).eref).aliasname,
                    strlen((*(*rte).eref).aliasname) as c_int,
                    1,
                    1,
                    1,
                    MAX_FUZZY_DISTANCE + 1,
                    true,
                );
            }

            /*
             * Scan for a matching column, and update fuzzystate.  Non-exact
             * matches are dealt with inside scanRTEForColumn, but exact
             * matches are handled here.  (There won't be more than one exact
             * match in the same RTE, else we'd have thrown error earlier.)
             */
            attnum = scanRTEForColumn(
                orig_pstate,
                rte,
                (*rte).eref,
                colname,
                location,
                fuzzy_rte_penalty,
                fuzzystate,
            );
            if attnum != InvalidAttrNumber && fuzzy_rte_penalty == 0 {
                if (*fuzzystate).rexact1.is_null() {
                    (*fuzzystate).rexact1 = rte;
                    (*fuzzystate).exact1 = attnum as AttrNumber;
                } else {
                    /* Needn't worry about overwriting previous rexact2 */
                    (*fuzzystate).rexact2 = rte;
                    (*fuzzystate).exact2 = attnum as AttrNumber;
                }
            }
        });

        pstate = (*pstate).parentParseState;
    }

    fuzzystate
}

/*
 * markNullableIfNeeded
 *		If the RTE referenced by the Var is nullable by outer join(s)
 *		at this point in the query, set var->varnullingrels to show that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn markNullableIfNeeded(mut pstate: *mut ParseState, var: *mut Var) {
    let rtindex: c_int = (*var).varno;
    let relids: *mut Bitmapset;

    /* Find the appropriate pstate */
    let mut lv: c_int = 0;
    while (lv as Index) < (*var).varlevelsup {
        pstate = (*pstate).parentParseState;
        lv += 1;
    }

    /* Find currently-relevant join relids for the Var's rel */
    if rtindex > 0 && rtindex <= list_length((*pstate).p_nullingrels) {
        relids = list_nth((*pstate).p_nullingrels, rtindex - 1) as *mut Bitmapset;
    } else {
        relids = null_mut();
    }

    /*
     * Merge with any already-declared nulling rels.  (Typically there won't
     * be any, but let's get it right if there are.)
     */
    if !relids.is_null() {
        (*var).varnullingrels = bms_union((*var).varnullingrels, relids);
    }
}

/*
 * markRTEForSelectPriv
 *	   Mark the specified column of the RTE with index rtindex
 *	   as requiring SELECT privilege
 *
 * col == InvalidAttrNumber means a "whole row" reference
 */
unsafe fn markRTEForSelectPriv(pstate: *mut ParseState, rtindex: c_int, col: AttrNumber) {
    pg_func!(markRTEForSelectPriv);
    let rte: *mut RangeTblEntry = rt_fetch(rtindex, (*pstate).p_rtable);

    if (*rte).rtekind == RTE_RELATION {
        let perminfo: *mut RTEPermissionInfo;

        /* Make sure the rel as a whole is marked for SELECT access */
        perminfo = getRTEPermissionInfo((*pstate).p_rteperminfos, rte);
        (*perminfo).requiredPerms |= ACL_SELECT as AclMode;
        /* Must offset the attnum to fit in a bitmapset */
        (*perminfo).selectedCols = bms_add_member(
            (*perminfo).selectedCols,
            col as c_int - FirstLowInvalidHeapAttributeNumber,
        );
    } else if (*rte).rtekind == RTE_JOIN {
        if col as c_int == InvalidAttrNumber {
            /*
             * A whole-row reference to a join has to be treated as whole-row
             * references to the two inputs.
             */
            let j: *mut JoinExpr;

            if rtindex > 0 && rtindex <= list_length((*pstate).p_joinexprs) {
                j = list_nth_node::<JoinExpr>(T_JoinExpr, (*pstate).p_joinexprs, rtindex - 1);
            } else {
                j = null_mut();
            }
            if j.is_null() {
                elog!(ERROR, "could not find JoinExpr for whole-row reference");
            }

            /* Note: we can't see FromExpr here */
            if IsA((*j).larg, T_RangeTblRef) {
                let varno: c_int = (*((*j).larg as *mut RangeTblRef)).rtindex;

                markRTEForSelectPriv(pstate, varno, InvalidAttrNumber as AttrNumber);
            } else if IsA((*j).larg, T_JoinExpr) {
                let varno: c_int = (*((*j).larg as *mut JoinExpr)).rtindex;

                markRTEForSelectPriv(pstate, varno, InvalidAttrNumber as AttrNumber);
            } else {
                elog!(
                    ERROR,
                    "unrecognized node type: %d",
                    nodeTag((*j).larg) as c_int
                );
            }
            if IsA((*j).rarg, T_RangeTblRef) {
                let varno: c_int = (*((*j).rarg as *mut RangeTblRef)).rtindex;

                markRTEForSelectPriv(pstate, varno, InvalidAttrNumber as AttrNumber);
            } else if IsA((*j).rarg, T_JoinExpr) {
                let varno: c_int = (*((*j).rarg as *mut JoinExpr)).rtindex;

                markRTEForSelectPriv(pstate, varno, InvalidAttrNumber as AttrNumber);
            } else {
                elog!(
                    ERROR,
                    "unrecognized node type: %d",
                    nodeTag((*j).rarg) as c_int
                );
            }
        } else {
            /*
             * Join alias Vars for ordinary columns must refer to merged JOIN
             * USING columns.  We don't need to do anything here, because the
             * join input columns will also be referenced in the join's qual
             * clause, and will get marked for select privilege there.
             */
        }
    }
    /* other RTE types don't require privilege marking */
}

/*
 * markVarForSelectPriv
 *	   Mark the RTE referenced by the Var as requiring SELECT privilege
 *	   for the Var's column (the Var could be a whole-row Var, too)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn markVarForSelectPriv(mut pstate: *mut ParseState, var: *mut Var) {
    let mut lv: Index;

    Assert!(IsA(var, T_Var));
    /* Find the appropriate pstate if it's an uplevel Var */
    lv = 0;
    while lv < (*var).varlevelsup {
        pstate = (*pstate).parentParseState;
        lv += 1;
    }
    markRTEForSelectPriv(pstate, (*var).varno, (*var).varattno);
}

/*
 * buildRelationAliases
 *		Construct the eref column name list for a relation RTE.
 *		This code is also used for function RTEs.
 *
 * tupdesc: the physical column information
 * alias: the user-supplied alias, or NULL if none
 * eref: the eref Alias to store column names in
 *
 * eref->colnames is filled in.  Also, alias->colnames is rebuilt to insert
 * empty strings for any dropped columns, so that it will be one-to-one with
 * physical column numbers.
 *
 * It is an error for there to be more aliases present than required.
 */
unsafe fn buildRelationAliases(tupdesc: TupleDesc, alias: *mut Alias, eref: *mut Alias) {
    pg_func!(buildRelationAliases);
    let maxattrs: c_int = (*tupdesc).natts;
    let aliaslist: *mut List;
    let mut aliaslc: *mut ListCell;
    let numaliases: c_int;
    let mut varattno: c_int;
    let mut numdropped: c_int = 0;

    Assert!((*eref).colnames == NIL);

    if !alias.is_null() {
        aliaslist = (*alias).colnames;
        aliaslc = list_head(aliaslist);
        numaliases = list_length(aliaslist);
        /* We'll rebuild the alias colname list */
        (*alias).colnames = NIL;
    } else {
        aliaslist = NIL;
        aliaslc = null_mut();
        numaliases = 0;
    }

    varattno = 0;
    while varattno < maxattrs {
        let attr: Form_pg_attribute = TupleDescAttr(tupdesc, varattno);
        let attrname: *mut String;

        if (*attr).attisdropped {
            /* Always insert an empty string for a dropped column */
            attrname = makeString(pstrdup(c"".as_ptr()));
            if !aliaslc.is_null() {
                (*alias).colnames = lappend((*alias).colnames, attrname as *mut c_void);
            }
            numdropped += 1;
        } else if !aliaslc.is_null() {
            /* Use the next user-supplied alias */
            attrname = lfirst_node::<String>(T_String, aliaslc);
            aliaslc = lnext(aliaslist, aliaslc);
            (*alias).colnames = lappend((*alias).colnames, attrname as *mut c_void);
        } else {
            attrname = makeString(pstrdup(NameStr(&raw const (*attr).attname)));
            /* we're done with the alias if any */
        }

        (*eref).colnames = lappend((*eref).colnames, attrname as *mut c_void);
        varattno += 1;
    }

    /* Too many user-supplied aliases? */
    if !aliaslc.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!(
                "table \"%s\" has %d columns available but %d columns specified",
                (*eref).aliasname,
                maxattrs - numdropped,
                numaliases
            )
        );
    }
}

/*
 * chooseScalarFunctionAlias
 *		Select the column alias for a function in a function RTE,
 *		when the function returns a scalar type (not composite or RECORD).
 *
 * funcexpr: transformed expression tree for the function call
 * funcname: function name (as determined by FigureColname)
 * alias: the user-supplied alias for the RTE, or NULL if none
 * nfuncs: the number of functions appearing in the function RTE
 *
 * Note that the name we choose might be overridden later, if the user-given
 * alias includes column alias names.  That's of no concern here.
 */
unsafe fn chooseScalarFunctionAlias(
    funcexpr: *mut Node,
    funcname: *mut c_char,
    alias: *mut Alias,
    nfuncs: c_int,
) -> *mut c_char {
    let pname: *mut c_char;

    /*
     * If the expression is a simple function call, and the function has a
     * single OUT parameter that is named, use the parameter's name.
     */
    if !funcexpr.is_null() && IsA(funcexpr, T_FuncExpr) {
        pname = get_func_result_name((*(funcexpr as *mut FuncExpr)).funcid);
        if !pname.is_null() {
            return pname;
        }
    }

    /*
     * If there's just one function in the RTE, and the user gave an RTE alias
     * name, use that name.  (This makes FROM func() AS foo use "foo" as the
     * column name as well as the table alias.)
     */
    if nfuncs == 1 && !alias.is_null() {
        return (*alias).aliasname;
    }

    /*
     * Otherwise use the function name.
     */
    funcname
}

/*
 * buildNSItemFromTupleDesc
 *		Build a ParseNamespaceItem, given a tupdesc describing the columns.
 *
 * rte: the new RangeTblEntry for the rel
 * rtindex: its index in the rangetable list
 * perminfo: permission list entry for the rel
 * tupdesc: the physical column information
 */
unsafe fn buildNSItemFromTupleDesc(
    rte: *mut RangeTblEntry,
    rtindex: Index,
    perminfo: *mut RTEPermissionInfo,
    tupdesc: TupleDesc,
) -> *mut ParseNamespaceItem {
    let nsitem: *mut ParseNamespaceItem;
    let nscolumns: *mut ParseNamespaceColumn;
    let maxattrs: c_int = (*tupdesc).natts;
    let mut varattno: c_int;

    /* colnames must have the same number of entries as the nsitem */
    Assert!(maxattrs == list_length((*(*rte).eref).colnames));

    /* extract per-column data from the tupdesc */
    nscolumns = palloc0((maxattrs as Size).wrapping_mul(size_of::<ParseNamespaceColumn>()))
        as *mut ParseNamespaceColumn;

    varattno = 0;
    while varattno < maxattrs {
        let attr: Form_pg_attribute = TupleDescAttr(tupdesc, varattno);

        /* For a dropped column, just leave the entry as zeroes */
        if (*attr).attisdropped {
            varattno += 1;
            continue;
        }

        (*nscolumns.offset(varattno as isize)).p_varno = rtindex;
        (*nscolumns.offset(varattno as isize)).p_varattno = (varattno + 1) as AttrNumber;
        (*nscolumns.offset(varattno as isize)).p_vartype = (*attr).atttypid;
        (*nscolumns.offset(varattno as isize)).p_vartypmod = (*attr).atttypmod;
        (*nscolumns.offset(varattno as isize)).p_varcollid = (*attr).attcollation;
        (*nscolumns.offset(varattno as isize)).p_varnosyn = rtindex;
        (*nscolumns.offset(varattno as isize)).p_varattnosyn = (varattno + 1) as AttrNumber;
        varattno += 1;
    }

    /* ... and build the nsitem */
    nsitem = palloc_object::<ParseNamespaceItem>();
    (*nsitem).p_names = (*rte).eref;
    (*nsitem).p_rte = rte;
    (*nsitem).p_rtindex = rtindex as c_int;
    (*nsitem).p_perminfo = perminfo;
    (*nsitem).p_nscolumns = nscolumns;
    /* set default visibility flags; might get changed later */
    (*nsitem).p_rel_visible = true;
    (*nsitem).p_cols_visible = true;
    (*nsitem).p_lateral_only = false;
    (*nsitem).p_lateral_ok = true;
    (*nsitem).p_returning_type = VAR_RETURNING_DEFAULT;

    nsitem
}

/*
 * buildNSItemFromLists
 *		Build a ParseNamespaceItem, given column type information in lists.
 *
 * rte: the new RangeTblEntry for the rel
 * rtindex: its index in the rangetable list
 * coltypes: per-column datatype OIDs
 * coltypmods: per-column type modifiers
 * colcollation: per-column collation OIDs
 */
unsafe fn buildNSItemFromLists(
    rte: *mut RangeTblEntry,
    rtindex: Index,
    coltypes: *mut List,
    coltypmods: *mut List,
    colcollations: *mut List,
) -> *mut ParseNamespaceItem {
    let nsitem: *mut ParseNamespaceItem;
    let nscolumns: *mut ParseNamespaceColumn;
    let maxattrs: c_int = list_length(coltypes);
    let mut varattno: c_int;
    let mut lct: *mut ListCell;
    let mut lcm: *mut ListCell;
    let mut lcc: *mut ListCell;

    /* colnames must have the same number of entries as the nsitem */
    Assert!(maxattrs == list_length((*(*rte).eref).colnames));

    Assert!(maxattrs == list_length(coltypmods));
    Assert!(maxattrs == list_length(colcollations));

    /* extract per-column data from the lists */
    nscolumns = palloc0((maxattrs as Size).wrapping_mul(size_of::<ParseNamespaceColumn>()))
        as *mut ParseNamespaceColumn;

    varattno = 0;
    forthree!(lct, coltypes, lcm, coltypmods, lcc, colcollations, {
        (*nscolumns.offset(varattno as isize)).p_varno = rtindex;
        (*nscolumns.offset(varattno as isize)).p_varattno = (varattno + 1) as AttrNumber;
        (*nscolumns.offset(varattno as isize)).p_vartype = lfirst_oid(lct);
        (*nscolumns.offset(varattno as isize)).p_vartypmod = *lfirst_int(lcm);
        (*nscolumns.offset(varattno as isize)).p_varcollid = lfirst_oid(lcc);
        (*nscolumns.offset(varattno as isize)).p_varnosyn = rtindex;
        (*nscolumns.offset(varattno as isize)).p_varattnosyn = (varattno + 1) as AttrNumber;
        varattno += 1;
    });

    /* ... and build the nsitem */
    nsitem = palloc_object::<ParseNamespaceItem>();
    (*nsitem).p_names = (*rte).eref;
    (*nsitem).p_rte = rte;
    (*nsitem).p_rtindex = rtindex as c_int;
    (*nsitem).p_perminfo = null_mut();
    (*nsitem).p_nscolumns = nscolumns;
    /* set default visibility flags; might get changed later */
    (*nsitem).p_rel_visible = true;
    (*nsitem).p_cols_visible = true;
    (*nsitem).p_lateral_only = false;
    (*nsitem).p_lateral_ok = true;
    (*nsitem).p_returning_type = VAR_RETURNING_DEFAULT;

    nsitem
}

/*
 * Open a table during parse analysis
 *
 * This is essentially just the same as table_openrv(), except that it caters
 * to some parser-specific error reporting needs, notably that it arranges
 * to include the RangeVar's parse location in any resulting error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parserOpenTable(
    pstate: *mut ParseState,
    relation: *const RangeVar,
    lockmode: LOCKMODE,
) -> Relation {
    pg_func!(parserOpenTable);
    let rel: Relation;
    let mut pcbstate: MaybeUninit<ParseCallbackState> = MaybeUninit::uninit();

    setup_parser_errposition_callback(pcbstate.as_mut_ptr(), pstate, (*relation).location);
    rel = table_openrv_extended(relation, lockmode, true);
    if rel.is_null() {
        if !(*relation).schemaname.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_TABLE),
                errmsg!(
                    "relation \"%s.%s\" does not exist",
                    (*relation).schemaname,
                    (*relation).relname
                )
            );
        } else {
            /*
             * An unqualified name might have been meant as a reference to
             * some not-yet-in-scope CTE.  The bare "does not exist" message
             * has proven remarkably unhelpful for figuring out such problems,
             * so we take pains to offer a specific hint.
             */
            if isFutureCTE(pstate, (*relation).relname) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_TABLE),
                    errmsg!("relation \"%s\" does not exist", (*relation).relname),
                    errdetail!(
                        "There is a WITH item named \"%s\", but it cannot be referenced from this part of the query.",
                        (*relation).relname
                    ),
                    errhint!(
                        "Use WITH RECURSIVE, or re-order the WITH items to remove forward references."
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_TABLE),
                    errmsg!("relation \"%s\" does not exist", (*relation).relname)
                );
            }
        }
    }
    cancel_parser_errposition_callback(pcbstate.as_mut_ptr());
    rel
}

/*
 * Add an entry for a relation to the pstate's range table (p_rtable).
 * Then, construct and return a ParseNamespaceItem for the new RTE.
 *
 * We do not link the ParseNamespaceItem into the pstate here; it's the
 * caller's job to do that in the appropriate way.
 *
 * Note: formerly this checked for refname conflicts, but that's wrong.
 * Caller is responsible for checking for conflicts in the appropriate scope.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn addRangeTableEntry(
    pstate: *mut ParseState,
    relation: *mut RangeVar,
    alias: *mut Alias,
    inh: bool,
    inFromCl: bool,
) -> *mut ParseNamespaceItem {
    let rte: *mut RangeTblEntry = makeNode::<RangeTblEntry>(T_RangeTblEntry);
    let perminfo: *mut RTEPermissionInfo;
    let refname: *mut c_char = if !alias.is_null() {
        (*alias).aliasname
    } else {
        (*relation).relname
    };
    let lockmode: LOCKMODE;
    let rel: Relation;
    let nsitem: *mut ParseNamespaceItem;

    Assert!(!pstate.is_null());

    (*rte).rtekind = RTE_RELATION;
    (*rte).alias = alias;

    /*
     * Identify the type of lock we'll need on this relation.  It's not the
     * query's target table (that case is handled elsewhere), so we need
     * either RowShareLock if it's locked by FOR UPDATE/SHARE, or plain
     * AccessShareLock otherwise.
     */
    lockmode = if isLockedRefname(pstate, refname) {
        RowShareLock
    } else {
        AccessShareLock
    };

    /*
     * Get the rel's OID.  This access also ensures that we have an up-to-date
     * relcache entry for the rel.  Since this is typically the first access
     * to a rel in a statement, we must open the rel with the proper lockmode.
     */
    rel = parserOpenTable(pstate, relation, lockmode);
    (*rte).relid = RelationGetRelid(rel);
    (*rte).inh = inh;
    (*rte).relkind = (*(*rel).rd_rel).relkind;
    (*rte).rellockmode = lockmode;

    /*
     * Build the list of effective column names using user-supplied aliases
     * and/or actual column names.
     */
    (*rte).eref = makeAlias(refname, NIL);
    buildRelationAliases((*rel).rd_att, alias, (*rte).eref);

    /*
     * Set flags and initialize access permissions.
     *
     * The initial default on access checks is always check-for-READ-access,
     * which is the right thing for all except target tables.
     */
    (*rte).lateral = false;
    (*rte).inFromCl = inFromCl;

    perminfo = addRTEPermissionInfo(&raw mut (*pstate).p_rteperminfos, rte);
    (*perminfo).requiredPerms = ACL_SELECT as AclMode;

    /*
     * Add completed RTE to pstate's range table list, so that we know its
     * index.  But we don't add it to the join list --- caller must do that if
     * appropriate.
     */
    (*pstate).p_rtable = lappend((*pstate).p_rtable, rte as *mut c_void);

    /*
     * Build a ParseNamespaceItem, but don't add it to the pstate's namespace
     * list --- caller must do that if appropriate.
     */
    nsitem = buildNSItemFromTupleDesc(
        rte,
        list_length((*pstate).p_rtable) as Index,
        perminfo,
        (*rel).rd_att,
    );

    /*
     * Drop the rel refcount, but keep the access lock till end of transaction
     * so that the table can't be deleted or have its schema modified
     * underneath us.
     */
    table_close(rel, NoLock);

    nsitem
}

/*
 * Add an entry for a relation to the pstate's range table (p_rtable).
 * Then, construct and return a ParseNamespaceItem for the new RTE.
 *
 * This is just like addRangeTableEntry() except that it makes an RTE
 * given an already-open relation instead of a RangeVar reference.
 *
 * lockmode is the lock type required for query execution; it must be one
 * of AccessShareLock, RowShareLock, or RowExclusiveLock depending on the
 * RTE's role within the query.  The caller must hold that lock mode
 * or a stronger one.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn addRangeTableEntryForRelation(
    pstate: *mut ParseState,
    rel: Relation,
    lockmode: LOCKMODE,
    alias: *mut Alias,
    inh: bool,
    inFromCl: bool,
) -> *mut ParseNamespaceItem {
    let rte: *mut RangeTblEntry = makeNode::<RangeTblEntry>(T_RangeTblEntry);
    let perminfo: *mut RTEPermissionInfo;
    let refname: *mut c_char = if !alias.is_null() {
        (*alias).aliasname
    } else {
        RelationGetRelationName(rel)
    };

    Assert!(!pstate.is_null());

    Assert!(
        lockmode == AccessShareLock || lockmode == RowShareLock || lockmode == RowExclusiveLock
    );
    Assert!(CheckRelationLockedByMe(rel, lockmode, true));

    (*rte).rtekind = RTE_RELATION;
    (*rte).alias = alias;
    (*rte).relid = RelationGetRelid(rel);
    (*rte).inh = inh;
    (*rte).relkind = (*(*rel).rd_rel).relkind;
    (*rte).rellockmode = lockmode;

    /*
     * Build the list of effective column names using user-supplied aliases
     * and/or actual column names.
     */
    (*rte).eref = makeAlias(refname, NIL);
    buildRelationAliases((*rel).rd_att, alias, (*rte).eref);

    /*
     * Set flags and initialize access permissions.
     *
     * The initial default on access checks is always check-for-READ-access,
     * which is the right thing for all except target tables.
     */
    (*rte).lateral = false;
    (*rte).inFromCl = inFromCl;

    perminfo = addRTEPermissionInfo(&raw mut (*pstate).p_rteperminfos, rte);
    (*perminfo).requiredPerms = ACL_SELECT as AclMode;

    /*
     * Add completed RTE to pstate's range table list, so that we know its
     * index.  But we don't add it to the join list --- caller must do that if
     * appropriate.
     */
    (*pstate).p_rtable = lappend((*pstate).p_rtable, rte as *mut c_void);

    /*
     * Build a ParseNamespaceItem, but don't add it to the pstate's namespace
     * list --- caller must do that if appropriate.
     */
    buildNSItemFromTupleDesc(
        rte,
        list_length((*pstate).p_rtable) as Index,
        perminfo,
        (*rel).rd_att,
    )
}

/*
 * Add an entry for a subquery to the pstate's range table (p_rtable).
 * Then, construct and return a ParseNamespaceItem for the new RTE.
 *
 * This is much like addRangeTableEntry() except that it makes a subquery RTE.
 *
 * If the subquery does not have an alias, the auto-generated relation name in
 * the returned ParseNamespaceItem will be marked as not visible, and so only
 * unqualified references to the subquery columns will be allowed, and the
 * relation name will not conflict with others in the pstate's namespace list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn addRangeTableEntryForSubquery(
    pstate: *mut ParseState,
    subquery: *mut Query,
    alias: *mut Alias,
    lateral: bool,
    inFromCl: bool,
) -> *mut ParseNamespaceItem {
    pg_func!(addRangeTableEntryForSubquery);
    let rte: *mut RangeTblEntry = makeNode::<RangeTblEntry>(T_RangeTblEntry);
    let eref: *mut Alias;
    let numaliases: c_int;
    let mut coltypes: *mut List;
    let mut coltypmods: *mut List;
    let mut colcollations: *mut List;
    let mut varattno: c_int;
    let mut tlistitem: *mut ListCell;
    let nsitem: *mut ParseNamespaceItem;

    Assert!(!pstate.is_null());

    (*rte).rtekind = RTE_SUBQUERY;
    (*rte).subquery = subquery;
    (*rte).alias = alias;

    eref = if !alias.is_null() {
        copyObject(alias)
    } else {
        makeAlias(c"unnamed_subquery".as_ptr(), NIL)
    };
    numaliases = list_length((*eref).colnames);

    /* fill in any unspecified alias columns, and extract column type info */
    /* coltypes = coltypmods = colcollations = NIL; */
    colcollations = NIL;
    coltypmods = colcollations;
    coltypes = coltypmods;
    varattno = 0;
    foreach!(tlistitem, (*subquery).targetList, {
        let te: *mut TargetEntry = *lfirst(tlistitem) as *mut TargetEntry;

        if (*te).resjunk {
            continue;
        }
        varattno += 1;
        Assert!(varattno == (*te).resno as c_int);
        if varattno > numaliases {
            let attrname: *mut c_char;

            attrname = pstrdup((*te).resname);
            (*eref).colnames = lappend((*eref).colnames, makeString(attrname) as *mut c_void);
        }
        coltypes = lappend_oid(coltypes, exprType((*te).expr as *mut Node));
        coltypmods = lappend_int(coltypmods, exprTypmod((*te).expr as *mut Node));
        colcollations = lappend_oid(colcollations, exprCollation((*te).expr as *mut Node));
    });
    if varattno < numaliases {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!(
                "table \"%s\" has %d columns available but %d columns specified",
                (*eref).aliasname,
                varattno,
                numaliases
            )
        );
    }

    (*rte).eref = eref;

    /*
     * Set flags.
     *
     * Subqueries are never checked for access rights, so no need to perform
     * addRTEPermissionInfo().
     */
    (*rte).lateral = lateral;
    (*rte).inFromCl = inFromCl;

    /*
     * Add completed RTE to pstate's range table list, so that we know its
     * index.  But we don't add it to the join list --- caller must do that if
     * appropriate.
     */
    (*pstate).p_rtable = lappend((*pstate).p_rtable, rte as *mut c_void);

    /*
     * Build a ParseNamespaceItem, but don't add it to the pstate's namespace
     * list --- caller must do that if appropriate.
     */
    nsitem = buildNSItemFromLists(
        rte,
        list_length((*pstate).p_rtable) as Index,
        coltypes,
        coltypmods,
        colcollations,
    );

    /*
     * Mark it visible as a relation name only if it had a user-written alias.
     */
    (*nsitem).p_rel_visible = !alias.is_null();

    nsitem
}

/*
 * Add an entry for a function (or functions) to the pstate's range table
 * (p_rtable).  Then, construct and return a ParseNamespaceItem for the new RTE.
 *
 * This is much like addRangeTableEntry() except that it makes a function RTE.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn addRangeTableEntryForFunction(
    pstate: *mut ParseState,
    funcnames: *mut List,
    funcexprs: *mut List,
    coldeflists: *mut List,
    rangefunc: *mut RangeFunction,
    lateral: bool,
    inFromCl: bool,
) -> *mut ParseNamespaceItem {
    pg_func!(addRangeTableEntryForFunction);
    let rte: *mut RangeTblEntry = makeNode::<RangeTblEntry>(T_RangeTblEntry);
    let alias: *mut Alias = (*rangefunc).alias;
    let eref: *mut Alias;
    let aliasname: *mut c_char;
    let nfuncs: c_int = list_length(funcexprs);
    let functupdescs: *mut TupleDesc;
    let mut tupdesc: TupleDesc = null_mut(); /* uninitialized in the C */
    let mut lc1: *mut ListCell;
    let mut lc2: *mut ListCell;
    let mut lc3: *mut ListCell;
    let mut i: c_int;
    let mut j: c_int;
    let mut funcno: c_int;
    let mut natts: c_int;
    let mut totalatts: c_int;

    Assert!(!pstate.is_null());

    (*rte).rtekind = RTE_FUNCTION;
    (*rte).relid = InvalidOid;
    (*rte).subquery = null_mut();
    (*rte).functions = NIL; /* we'll fill this list below */
    (*rte).funcordinality = (*rangefunc).ordinality;
    (*rte).alias = alias;

    /*
     * Choose the RTE alias name.  We default to using the first function's
     * name even when there's more than one; which is maybe arguable but beats
     * using something constant like "table".
     */
    if !alias.is_null() {
        aliasname = (*alias).aliasname;
    } else {
        aliasname = *linitial(funcnames) as *mut c_char;
    }

    eref = makeAlias(aliasname, NIL);
    (*rte).eref = eref;

    /* Process each function ... */
    functupdescs = palloc_array::<TupleDesc>(nfuncs as Size);

    totalatts = 0;
    funcno = 0;
    forthree!(lc1, funcexprs, lc2, funcnames, lc3, coldeflists, {
        let funcexpr: *mut Node = *lfirst(lc1) as *mut Node;
        let funcname: *mut c_char = *lfirst(lc2) as *mut c_char;
        let coldeflist: *mut List = *lfirst(lc3) as *mut List;
        let rtfunc: *mut RangeTblFunction = makeNode::<RangeTblFunction>(T_RangeTblFunction);
        let functypclass: TypeFuncClass;
        let mut funcrettype: Oid = InvalidOid; /* uninitialized in the C */

        /* Initialize RangeTblFunction node */
        (*rtfunc).funcexpr = funcexpr;
        (*rtfunc).funccolnames = NIL;
        (*rtfunc).funccoltypes = NIL;
        (*rtfunc).funccoltypmods = NIL;
        (*rtfunc).funccolcollations = NIL;
        (*rtfunc).funcparams = null_mut(); /* not set until planning */

        /*
         * Now determine if the function returns a simple or composite type.
         */
        functypclass = get_expr_result_type(funcexpr, &raw mut funcrettype, &raw mut tupdesc);

        /*
         * A coldeflist is required if the function returns RECORD and hasn't
         * got a predetermined record type, and is prohibited otherwise.  This
         * can be a bit confusing, so we expend some effort on delivering a
         * relevant error message.
         */
        if coldeflist != NIL {
            match functypclass {
                TYPEFUNC_RECORD => { /* ok */ }
                TYPEFUNC_COMPOSITE | TYPEFUNC_COMPOSITE_DOMAIN => {
                    /*
                     * If the function's raw result type is RECORD, we must
                     * have resolved it using its OUT parameters.  Otherwise,
                     * it must have a named composite type.
                     */
                    if exprType(funcexpr) == RECORDOID as Oid {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_SYNTAX_ERROR),
                            errmsg!(
                                "a column definition list is redundant for a function with OUT parameters"
                            ),
                            parser_errposition(pstate, exprLocation(coldeflist as *mut Node))
                        );
                    } else {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_SYNTAX_ERROR),
                            errmsg!(
                                "a column definition list is redundant for a function returning a named composite type"
                            ),
                            parser_errposition(pstate, exprLocation(coldeflist as *mut Node))
                        );
                    }
                }
                _ => {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!(
                            "a column definition list is only allowed for functions returning \"record\""
                        ),
                        parser_errposition(pstate, exprLocation(coldeflist as *mut Node))
                    );
                }
            }
        } else {
            if functypclass == TYPEFUNC_RECORD {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!(
                        "a column definition list is required for functions returning \"record\""
                    ),
                    parser_errposition(pstate, exprLocation(funcexpr))
                );
            }
        }

        if functypclass == TYPEFUNC_COMPOSITE || functypclass == TYPEFUNC_COMPOSITE_DOMAIN {
            /* Composite data type, e.g. a table's row type */
            Assert!(!tupdesc.is_null());
        } else if functypclass == TYPEFUNC_SCALAR {
            /* Base data type, i.e. scalar */
            tupdesc = CreateTemplateTupleDesc(1);
            TupleDescInitEntry(
                tupdesc,
                1 as AttrNumber,
                chooseScalarFunctionAlias(funcexpr, funcname, alias, nfuncs),
                funcrettype,
                exprTypmod(funcexpr),
                0,
            );
            TupleDescInitEntryCollation(tupdesc, 1 as AttrNumber, exprCollation(funcexpr));
            TupleDescFinalize(tupdesc);
        } else if functypclass == TYPEFUNC_RECORD {
            let mut col: *mut ListCell;

            /*
             * Use the column definition list to construct a tupdesc and fill
             * in the RangeTblFunction's lists.  Limit number of columns to
             * MaxHeapAttributeNumber, because CheckAttributeNamesTypes will.
             */
            if list_length(coldeflist) > MaxHeapAttributeNumber {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_TOO_MANY_COLUMNS),
                    errmsg!(
                        "column definition lists can have at most %d entries",
                        MaxHeapAttributeNumber
                    ),
                    parser_errposition(pstate, exprLocation(coldeflist as *mut Node))
                );
            }
            tupdesc = CreateTemplateTupleDesc(list_length(coldeflist));
            i = 1;
            foreach!(col, coldeflist, {
                let n: *mut ColumnDef = *lfirst(col) as *mut ColumnDef;
                let attrname: *mut c_char;
                let mut attrtype: Oid = InvalidOid; /* uninitialized in the C */
                let mut attrtypmod: int32 = 0; /* uninitialized in the C */
                let attrcollation: Oid;

                attrname = (*n).colname;
                if (*(*n).typeName).setof {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                        errmsg!("column \"%s\" cannot be declared SETOF", attrname),
                        parser_errposition(pstate, (*n).location)
                    );
                }
                typenameTypeIdAndMod(
                    pstate,
                    (*n).typeName,
                    &raw mut attrtype,
                    &raw mut attrtypmod,
                );
                attrcollation = GetColumnDefCollation(pstate, n, attrtype);
                TupleDescInitEntry(tupdesc, i as AttrNumber, attrname, attrtype, attrtypmod, 0);
                TupleDescInitEntryCollation(tupdesc, i as AttrNumber, attrcollation);
                (*rtfunc).funccolnames = lappend(
                    (*rtfunc).funccolnames,
                    makeString(pstrdup(attrname)) as *mut c_void,
                );
                (*rtfunc).funccoltypes = lappend_oid((*rtfunc).funccoltypes, attrtype);
                (*rtfunc).funccoltypmods = lappend_int((*rtfunc).funccoltypmods, attrtypmod);
                (*rtfunc).funccolcollations =
                    lappend_oid((*rtfunc).funccolcollations, attrcollation);

                i += 1;
            });
            TupleDescFinalize(tupdesc);

            /*
             * Ensure that the coldeflist defines a legal set of names (no
             * duplicates, but we needn't worry about system column names) and
             * datatypes.  Although we mostly can't allow pseudo-types, it
             * seems safe to allow RECORD and RECORD[], since values within
             * those type classes are self-identifying at runtime, and the
             * coldeflist doesn't represent anything that will be visible to
             * other sessions.
             */
            CheckAttributeNamesTypes(
                tupdesc,
                RELKIND_COMPOSITE_TYPE as c_char,
                CHKATYPE_ANYRECORD,
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "function \"%s\" in FROM has unsupported return type %s",
                    funcname,
                    format_type_be(funcrettype)
                ),
                parser_errposition(pstate, exprLocation(funcexpr))
            );
        }

        /* Finish off the RangeTblFunction and add it to the RTE's list */
        (*rtfunc).funccolcount = (*tupdesc).natts;
        (*rte).functions = lappend((*rte).functions, rtfunc as *mut c_void);

        /* Save the tupdesc for use below */
        *functupdescs.offset(funcno as isize) = tupdesc;
        totalatts = totalatts.wrapping_add((*tupdesc).natts);
        funcno += 1;
    });

    /*
     * If there's more than one function, or we want an ordinality column, we
     * have to produce a merged tupdesc.
     */
    if nfuncs > 1 || (*rangefunc).ordinality {
        if (*rangefunc).ordinality {
            totalatts = totalatts.wrapping_add(1);
        }

        /* Disallow more columns than will fit in a tuple */
        if totalatts > MaxTupleAttributeNumber {
            ereport!(
                ERROR,
                errcode(ERRCODE_TOO_MANY_COLUMNS),
                errmsg!(
                    "functions in FROM can return at most %d columns",
                    MaxTupleAttributeNumber
                ),
                parser_errposition(pstate, exprLocation(funcexprs as *mut Node))
            );
        }

        /* Merge the tuple descs of each function into a composite one */
        tupdesc = CreateTemplateTupleDesc(totalatts);
        natts = 0;
        i = 0;
        while i < nfuncs {
            j = 1;
            while j <= (**functupdescs.offset(i as isize)).natts {
                natts += 1;
                TupleDescCopyEntry(
                    tupdesc,
                    natts as AttrNumber,
                    *functupdescs.offset(i as isize),
                    j as AttrNumber,
                );
                j += 1;
            }
            i += 1;
        }

        /* Add the ordinality column if needed */
        if (*rangefunc).ordinality {
            natts += 1;
            TupleDescInitEntry(
                tupdesc,
                natts as AttrNumber,
                c"ordinality".as_ptr(),
                INT8OID as Oid,
                -1,
                0,
            );
            /* no need to set collation */
        }
        TupleDescFinalize(tupdesc);
        Assert!(natts == totalatts);
    } else {
        /* We can just use the single function's tupdesc as-is */
        tupdesc = *functupdescs.offset(0);
    }

    /* Use the tupdesc while assigning column aliases for the RTE */
    buildRelationAliases(tupdesc, alias, eref);

    /*
     * Set flags and access permissions.
     *
     * Functions are never checked for access rights (at least, not by
     * ExecCheckPermissions()), so no need to perform addRTEPermissionInfo().
     */
    (*rte).lateral = lateral;
    (*rte).inFromCl = inFromCl;

    /*
     * Add completed RTE to pstate's range table list, so that we know its
     * index.  But we don't add it to the join list --- caller must do that if
     * appropriate.
     */
    (*pstate).p_rtable = lappend((*pstate).p_rtable, rte as *mut c_void);

    /*
     * Build a ParseNamespaceItem, but don't add it to the pstate's namespace
     * list --- caller must do that if appropriate.
     */
    buildNSItemFromTupleDesc(
        rte,
        list_length((*pstate).p_rtable) as Index,
        null_mut(),
        tupdesc,
    )
}

/*
 * Add an entry for a table function to the pstate's range table (p_rtable).
 * Then, construct and return a ParseNamespaceItem for the new RTE.
 *
 * This is much like addRangeTableEntry() except that it makes a tablefunc RTE.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn addRangeTableEntryForTableFunc(
    pstate: *mut ParseState,
    tf: *mut TableFunc,
    alias: *mut Alias,
    lateral: bool,
    inFromCl: bool,
) -> *mut ParseNamespaceItem {
    pg_func!(addRangeTableEntryForTableFunc);
    let rte: *mut RangeTblEntry = makeNode::<RangeTblEntry>(T_RangeTblEntry);
    let refname: *mut c_char;
    let eref: *mut Alias;
    let numaliases: c_int;

    Assert!(!pstate.is_null());

    /* Disallow more columns than will fit in a tuple */
    if list_length((*tf).colnames) > MaxTupleAttributeNumber {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_COLUMNS),
            errmsg!(
                "functions in FROM can return at most %d columns",
                MaxTupleAttributeNumber
            ),
            parser_errposition(pstate, exprLocation(tf as *mut Node))
        );
    }
    Assert!(list_length((*tf).coltypes) == list_length((*tf).colnames));
    Assert!(list_length((*tf).coltypmods) == list_length((*tf).colnames));
    Assert!(list_length((*tf).colcollations) == list_length((*tf).colnames));

    (*rte).rtekind = RTE_TABLEFUNC;
    (*rte).relid = InvalidOid;
    (*rte).subquery = null_mut();
    (*rte).tablefunc = tf;
    (*rte).coltypes = (*tf).coltypes;
    (*rte).coltypmods = (*tf).coltypmods;
    (*rte).colcollations = (*tf).colcollations;
    (*rte).alias = alias;

    refname = if !alias.is_null() {
        (*alias).aliasname
    } else {
        pstrdup(if (*tf).functype == TFT_XMLTABLE {
            c"xmltable".as_ptr()
        } else {
            c"json_table".as_ptr()
        })
    };
    eref = if !alias.is_null() {
        copyObject(alias)
    } else {
        makeAlias(refname, NIL)
    };
    numaliases = list_length((*eref).colnames);

    /* fill in any unspecified alias columns */
    if numaliases < list_length((*tf).colnames) {
        (*eref).colnames =
            list_concat((*eref).colnames, list_copy_tail((*tf).colnames, numaliases));
    }

    if numaliases > list_length((*tf).colnames) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!(
                "%s function has %d columns available but %d columns specified",
                if (*tf).functype == TFT_XMLTABLE {
                    c"XMLTABLE".as_ptr()
                } else {
                    c"JSON_TABLE".as_ptr()
                },
                list_length((*tf).colnames),
                numaliases
            )
        );
    }

    (*rte).eref = eref;

    /*
     * Set flags and access permissions.
     *
     * Tablefuncs are never checked for access rights (at least, not by
     * ExecCheckPermissions()), so no need to perform addRTEPermissionInfo().
     */
    (*rte).lateral = lateral;
    (*rte).inFromCl = inFromCl;

    /*
     * Add completed RTE to pstate's range table list, so that we know its
     * index.  But we don't add it to the join list --- caller must do that if
     * appropriate.
     */
    (*pstate).p_rtable = lappend((*pstate).p_rtable, rte as *mut c_void);

    /*
     * Build a ParseNamespaceItem, but don't add it to the pstate's namespace
     * list --- caller must do that if appropriate.
     */
    buildNSItemFromLists(
        rte,
        list_length((*pstate).p_rtable) as Index,
        (*rte).coltypes,
        (*rte).coltypmods,
        (*rte).colcollations,
    )
}

/*
 * Add an entry for a VALUES list to the pstate's range table (p_rtable).
 * Then, construct and return a ParseNamespaceItem for the new RTE.
 *
 * This is much like addRangeTableEntry() except that it makes a values RTE.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn addRangeTableEntryForValues(
    pstate: *mut ParseState,
    exprs: *mut List,
    coltypes: *mut List,
    coltypmods: *mut List,
    colcollations: *mut List,
    alias: *mut Alias,
    lateral: bool,
    inFromCl: bool,
) -> *mut ParseNamespaceItem {
    pg_func!(addRangeTableEntryForValues);
    let rte: *mut RangeTblEntry = makeNode::<RangeTblEntry>(T_RangeTblEntry);
    let refname: *mut c_char = if !alias.is_null() {
        (*alias).aliasname
    } else {
        pstrdup(c"*VALUES*".as_ptr())
    };
    let eref: *mut Alias;
    let mut numaliases: c_int;
    let numcolumns: c_int;

    Assert!(!pstate.is_null());

    (*rte).rtekind = RTE_VALUES;
    (*rte).relid = InvalidOid;
    (*rte).subquery = null_mut();
    (*rte).values_lists = exprs;
    (*rte).coltypes = coltypes;
    (*rte).coltypmods = coltypmods;
    (*rte).colcollations = colcollations;
    (*rte).alias = alias;

    eref = if !alias.is_null() {
        copyObject(alias)
    } else {
        makeAlias(refname, NIL)
    };

    /* fill in any unspecified alias columns */
    numcolumns = list_length(*linitial(exprs) as *mut List);
    numaliases = list_length((*eref).colnames);
    while numaliases < numcolumns {
        let mut attrname: [c_char; 64] = [0; 64]; /* uninitialized in the C */

        numaliases += 1;
        snprintf!(
            attrname.as_mut_ptr(),
            size_of_val(&attrname) as _,
            "column%d",
            numaliases
        );
        (*eref).colnames = lappend(
            (*eref).colnames,
            makeString(pstrdup(attrname.as_ptr())) as *mut c_void,
        );
    }
    if numcolumns < numaliases {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!(
                "VALUES lists \"%s\" have %d columns available but %d columns specified",
                refname,
                numcolumns,
                numaliases
            )
        );
    }

    (*rte).eref = eref;

    /*
     * Set flags and access permissions.
     *
     * Subqueries are never checked for access rights, so no need to perform
     * addRTEPermissionInfo().
     */
    (*rte).lateral = lateral;
    (*rte).inFromCl = inFromCl;

    /*
     * Add completed RTE to pstate's range table list, so that we know its
     * index.  But we don't add it to the join list --- caller must do that if
     * appropriate.
     */
    (*pstate).p_rtable = lappend((*pstate).p_rtable, rte as *mut c_void);

    /*
     * Build a ParseNamespaceItem, but don't add it to the pstate's namespace
     * list --- caller must do that if appropriate.
     */
    buildNSItemFromLists(
        rte,
        list_length((*pstate).p_rtable) as Index,
        (*rte).coltypes,
        (*rte).coltypmods,
        (*rte).colcollations,
    )
}

/*
 * Add an entry for a join to the pstate's range table (p_rtable).
 * Then, construct and return a ParseNamespaceItem for the new RTE.
 *
 * This is much like addRangeTableEntry() except that it makes a join RTE.
 * Also, it's more convenient for the caller to construct the
 * ParseNamespaceColumn array, so we pass that in.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn addRangeTableEntryForJoin(
    pstate: *mut ParseState,
    colnames: *mut List,
    nscolumns: *mut ParseNamespaceColumn,
    jointype: JoinType,
    nummergedcols: c_int,
    aliasvars: *mut List,
    leftcols: *mut List,
    rightcols: *mut List,
    join_using_alias: *mut Alias,
    alias: *mut Alias,
    inFromCl: bool,
) -> *mut ParseNamespaceItem {
    pg_func!(addRangeTableEntryForJoin);
    let rte: *mut RangeTblEntry = makeNode::<RangeTblEntry>(T_RangeTblEntry);
    let eref: *mut Alias;
    let numaliases: c_int;
    let nsitem: *mut ParseNamespaceItem;

    Assert!(!pstate.is_null());

    /*
     * Fail if join has too many columns --- we must be able to reference any
     * of the columns with an AttrNumber.
     */
    if list_length(aliasvars) > MaxAttrNumber {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("joins can have at most %d columns", MaxAttrNumber)
        );
    }

    (*rte).rtekind = RTE_JOIN;
    (*rte).relid = InvalidOid;
    (*rte).subquery = null_mut();
    (*rte).jointype = jointype;
    (*rte).joinmergedcols = nummergedcols;
    (*rte).joinaliasvars = aliasvars;
    (*rte).joinleftcols = leftcols;
    (*rte).joinrightcols = rightcols;
    (*rte).join_using_alias = join_using_alias;
    (*rte).alias = alias;

    eref = if !alias.is_null() {
        copyObject(alias)
    } else {
        makeAlias(c"unnamed_join".as_ptr(), NIL)
    };
    numaliases = list_length((*eref).colnames);

    /* fill in any unspecified alias columns */
    if numaliases < list_length(colnames) {
        (*eref).colnames = list_concat((*eref).colnames, list_copy_tail(colnames, numaliases));
    }

    if numaliases > list_length(colnames) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!(
                "join expression \"%s\" has %d columns available but %d columns specified",
                (*eref).aliasname,
                list_length(colnames),
                numaliases
            )
        );
    }

    (*rte).eref = eref;

    /*
     * Set flags and access permissions.
     *
     * Joins are never checked for access rights, so no need to perform
     * addRTEPermissionInfo().
     */
    (*rte).lateral = false;
    (*rte).inFromCl = inFromCl;

    /*
     * Add completed RTE to pstate's range table list, so that we know its
     * index.  But we don't add it to the join list --- caller must do that if
     * appropriate.
     */
    (*pstate).p_rtable = lappend((*pstate).p_rtable, rte as *mut c_void);

    /*
     * Build a ParseNamespaceItem, but don't add it to the pstate's namespace
     * list --- caller must do that if appropriate.
     */
    nsitem = palloc_object::<ParseNamespaceItem>();
    (*nsitem).p_names = (*rte).eref;
    (*nsitem).p_rte = rte;
    (*nsitem).p_perminfo = null_mut();
    (*nsitem).p_rtindex = list_length((*pstate).p_rtable);
    (*nsitem).p_nscolumns = nscolumns;
    /* set default visibility flags; might get changed later */
    (*nsitem).p_rel_visible = true;
    (*nsitem).p_cols_visible = true;
    (*nsitem).p_lateral_only = false;
    (*nsitem).p_lateral_ok = true;
    (*nsitem).p_returning_type = VAR_RETURNING_DEFAULT;

    nsitem
}

/*
 * Add an entry for a CTE reference to the pstate's range table (p_rtable).
 * Then, construct and return a ParseNamespaceItem for the new RTE.
 *
 * This is much like addRangeTableEntry() except that it makes a CTE RTE.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn addRangeTableEntryForCTE(
    pstate: *mut ParseState,
    cte: *mut CommonTableExpr,
    levelsup: Index,
    rv: *mut RangeVar,
    inFromCl: bool,
) -> *mut ParseNamespaceItem {
    pg_func!(addRangeTableEntryForCTE);
    let rte: *mut RangeTblEntry = makeNode::<RangeTblEntry>(T_RangeTblEntry);
    let alias: *mut Alias = (*rv).alias;
    let refname: *mut c_char = if !alias.is_null() {
        (*alias).aliasname
    } else {
        (*cte).ctename
    };
    let eref: *mut Alias;
    let numaliases: c_int;
    let mut varattno: c_int;
    let mut lc: *mut ListCell;
    let mut n_dontexpand_columns: c_int = 0;
    let psi: *mut ParseNamespaceItem;

    Assert!(!pstate.is_null());

    (*rte).rtekind = RTE_CTE;
    (*rte).ctename = (*cte).ctename;
    (*rte).ctelevelsup = levelsup;

    /* Self-reference if and only if CTE's parse analysis isn't completed */
    (*rte).self_reference = !IsA((*cte).ctequery, T_Query);
    Assert!((*cte).cterecursive || !(*rte).self_reference);
    /* Bump the CTE's refcount if this isn't a self-reference */
    if !(*rte).self_reference {
        (*cte).cterefcount = (*cte).cterefcount.wrapping_add(1);
    }

    /*
     * We throw error if the CTE is INSERT/UPDATE/DELETE/MERGE without
     * RETURNING.  This won't get checked in case of a self-reference, but
     * that's OK because data-modifying CTEs aren't allowed to be recursive
     * anyhow.
     */
    if IsA((*cte).ctequery, T_Query) {
        let ctequery: *mut Query = (*cte).ctequery as *mut Query;

        if (*ctequery).commandType != CMD_SELECT && (*ctequery).returningList == NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "WITH query \"%s\" does not have a RETURNING clause",
                    (*cte).ctename
                ),
                parser_errposition(pstate, (*rv).location)
            );
        }
    }

    (*rte).coltypes = list_copy((*cte).ctecoltypes);
    (*rte).coltypmods = list_copy((*cte).ctecoltypmods);
    (*rte).colcollations = list_copy((*cte).ctecolcollations);

    (*rte).alias = alias;
    if !alias.is_null() {
        eref = copyObject(alias);
    } else {
        eref = makeAlias(refname, NIL);
    }
    numaliases = list_length((*eref).colnames);

    /* fill in any unspecified alias columns */
    varattno = 0;
    foreach!(lc, (*cte).ctecolnames, {
        varattno += 1;
        if varattno > numaliases {
            (*eref).colnames = lappend((*eref).colnames, *lfirst(lc));
        }
    });
    if varattno < numaliases {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!(
                "table \"%s\" has %d columns available but %d columns specified",
                refname,
                varattno,
                numaliases
            )
        );
    }

    (*rte).eref = eref;

    if !(*cte).search_clause.is_null() {
        (*(*rte).eref).colnames = lappend(
            (*(*rte).eref).colnames,
            makeString((*(*cte).search_clause).search_seq_column) as *mut c_void,
        );
        if (*(*cte).search_clause).search_breadth_first {
            (*rte).coltypes = lappend_oid((*rte).coltypes, RECORDOID as Oid);
        } else {
            (*rte).coltypes = lappend_oid((*rte).coltypes, RECORDARRAYOID as Oid);
        }
        (*rte).coltypmods = lappend_int((*rte).coltypmods, -1);
        (*rte).colcollations = lappend_oid((*rte).colcollations, InvalidOid);

        n_dontexpand_columns += 1;
    }

    if !(*cte).cycle_clause.is_null() {
        (*(*rte).eref).colnames = lappend(
            (*(*rte).eref).colnames,
            makeString((*(*cte).cycle_clause).cycle_mark_column) as *mut c_void,
        );
        (*rte).coltypes = lappend_oid((*rte).coltypes, (*(*cte).cycle_clause).cycle_mark_type);
        (*rte).coltypmods =
            lappend_int((*rte).coltypmods, (*(*cte).cycle_clause).cycle_mark_typmod);
        (*rte).colcollations = lappend_oid(
            (*rte).colcollations,
            (*(*cte).cycle_clause).cycle_mark_collation,
        );

        (*(*rte).eref).colnames = lappend(
            (*(*rte).eref).colnames,
            makeString((*(*cte).cycle_clause).cycle_path_column) as *mut c_void,
        );
        (*rte).coltypes = lappend_oid((*rte).coltypes, RECORDARRAYOID as Oid);
        (*rte).coltypmods = lappend_int((*rte).coltypmods, -1);
        (*rte).colcollations = lappend_oid((*rte).colcollations, InvalidOid);

        n_dontexpand_columns += 2;
    }

    /*
     * Set flags and access permissions.
     *
     * Subqueries are never checked for access rights, so no need to perform
     * addRTEPermissionInfo().
     */
    (*rte).lateral = false;
    (*rte).inFromCl = inFromCl;

    /*
     * Add completed RTE to pstate's range table list, so that we know its
     * index.  But we don't add it to the join list --- caller must do that if
     * appropriate.
     */
    (*pstate).p_rtable = lappend((*pstate).p_rtable, rte as *mut c_void);

    /*
     * Build a ParseNamespaceItem, but don't add it to the pstate's namespace
     * list --- caller must do that if appropriate.
     */
    psi = buildNSItemFromLists(
        rte,
        list_length((*pstate).p_rtable) as Index,
        (*rte).coltypes,
        (*rte).coltypmods,
        (*rte).colcollations,
    );

    /*
     * The columns added by search and cycle clauses are not included in star
     * expansion in queries contained in the CTE.
     */
    if (*rte).ctelevelsup > 0 {
        let mut i: c_int = 0;
        while i < n_dontexpand_columns {
            (*(*psi)
                .p_nscolumns
                .offset((list_length((*(*psi).p_names).colnames) - 1 - i) as isize))
            .p_dontexpand = true;
            i += 1;
        }
    }

    psi
}

/*
 * Add an entry for an ephemeral named relation reference to the pstate's
 * range table (p_rtable).
 * Then, construct and return a ParseNamespaceItem for the new RTE.
 *
 * It is expected that the RangeVar, which up until now is only known to be an
 * ephemeral named relation, will (in conjunction with the QueryEnvironment in
 * the ParseState), create a RangeTblEntry for a specific *kind* of ephemeral
 * named relation, based on enrtype.
 *
 * This is much like addRangeTableEntry() except that it makes an RTE for an
 * ephemeral named relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn addRangeTableEntryForENR(
    pstate: *mut ParseState,
    rv: *mut RangeVar,
    inFromCl: bool,
) -> *mut ParseNamespaceItem {
    pg_func!(addRangeTableEntryForENR);
    let rte: *mut RangeTblEntry = makeNode::<RangeTblEntry>(T_RangeTblEntry);
    let alias: *mut Alias = (*rv).alias;
    let refname: *mut c_char = if !alias.is_null() {
        (*alias).aliasname
    } else {
        (*rv).relname
    };
    let enrmd: EphemeralNamedRelationMetadata;
    let tupdesc: TupleDesc;
    let mut attno: c_int;

    Assert!(!pstate.is_null());
    enrmd = get_visible_ENR(pstate, (*rv).relname);
    Assert!(!enrmd.is_null());

    match (*enrmd).enrtype {
        ENR_NAMED_TUPLESTORE => {
            (*rte).rtekind = RTE_NAMEDTUPLESTORE;
        }

        _ => {
            elog!(ERROR, "unexpected enrtype: %d", (*enrmd).enrtype as c_int);
            /* return NULL; for fussy compilers */
        }
    }

    /*
     * Record dependency on a relation.  This allows plans to be invalidated
     * if they access transition tables linked to a table that is altered.
     */
    (*rte).relid = (*enrmd).reliddesc;

    /*
     * Build the list of effective column names using user-supplied aliases
     * and/or actual column names.
     */
    tupdesc = ENRMetadataGetTupDesc(enrmd);
    (*rte).eref = makeAlias(refname, NIL);
    buildRelationAliases(tupdesc, alias, (*rte).eref);

    /* Record additional data for ENR, including column type info */
    (*rte).enrname = (*enrmd).name;
    (*rte).enrtuples = (*enrmd).enrtuples;
    (*rte).coltypes = NIL;
    (*rte).coltypmods = NIL;
    (*rte).colcollations = NIL;
    attno = 1;
    while attno <= (*tupdesc).natts {
        let att: Form_pg_attribute = TupleDescAttr(tupdesc, attno - 1);

        if (*att).attisdropped {
            /* Record zeroes for a dropped column */
            (*rte).coltypes = lappend_oid((*rte).coltypes, InvalidOid);
            (*rte).coltypmods = lappend_int((*rte).coltypmods, 0);
            (*rte).colcollations = lappend_oid((*rte).colcollations, InvalidOid);
        } else {
            /* Let's just make sure we can tell this isn't dropped */
            if (*att).atttypid == InvalidOid {
                elog!(
                    ERROR,
                    "atttypid is invalid for non-dropped column in \"%s\"",
                    (*rv).relname
                );
            }
            (*rte).coltypes = lappend_oid((*rte).coltypes, (*att).atttypid);
            (*rte).coltypmods = lappend_int((*rte).coltypmods, (*att).atttypmod);
            (*rte).colcollations = lappend_oid((*rte).colcollations, (*att).attcollation);
        }
        attno += 1;
    }

    /*
     * Set flags and access permissions.
     *
     * ENRs are never checked for access rights, so no need to perform
     * addRTEPermissionInfo().
     */
    (*rte).lateral = false;
    (*rte).inFromCl = inFromCl;

    /*
     * Add completed RTE to pstate's range table list, so that we know its
     * index.  But we don't add it to the join list --- caller must do that if
     * appropriate.
     */
    (*pstate).p_rtable = lappend((*pstate).p_rtable, rte as *mut c_void);

    /*
     * Build a ParseNamespaceItem, but don't add it to the pstate's namespace
     * list --- caller must do that if appropriate.
     */
    buildNSItemFromTupleDesc(
        rte,
        list_length((*pstate).p_rtable) as Index,
        null_mut(),
        tupdesc,
    )
}

/*
 * Add an entry for grouping step to the pstate's range table (p_rtable).
 * Then, construct and return a ParseNamespaceItem for the new RTE.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn addRangeTableEntryForGroup(
    pstate: *mut ParseState,
    groupClauses: *mut List,
) -> *mut ParseNamespaceItem {
    let rte: *mut RangeTblEntry = makeNode::<RangeTblEntry>(T_RangeTblEntry);
    let eref: *mut Alias;
    let mut groupexprs: *mut List;
    let mut coltypes: *mut List;
    let mut coltypmods: *mut List;
    let mut colcollations: *mut List;
    let mut lc: *mut ListCell;
    let nsitem: *mut ParseNamespaceItem;

    Assert!(!pstate.is_null());

    (*rte).rtekind = RTE_GROUP;
    (*rte).alias = null_mut();

    eref = makeAlias(c"*GROUP*".as_ptr(), NIL);

    /* fill in any unspecified alias columns, and extract column type info */
    groupexprs = NIL;
    /* coltypes = coltypmods = colcollations = NIL; */
    colcollations = NIL;
    coltypmods = colcollations;
    coltypes = coltypmods;
    foreach!(lc, groupClauses, {
        let te: *mut TargetEntry = *lfirst(lc) as *mut TargetEntry;
        let colname: *mut c_char = if !(*te).resname.is_null() {
            pstrdup((*te).resname)
        } else {
            c"?column?".as_ptr().cast_mut()
        };

        (*eref).colnames = lappend((*eref).colnames, makeString(colname) as *mut c_void);

        groupexprs = lappend(groupexprs, copyObject((*te).expr) as *mut c_void);

        coltypes = lappend_oid(coltypes, exprType((*te).expr as *mut Node));
        coltypmods = lappend_int(coltypmods, exprTypmod((*te).expr as *mut Node));
        colcollations = lappend_oid(colcollations, exprCollation((*te).expr as *mut Node));
    });

    (*rte).eref = eref;
    (*rte).groupexprs = groupexprs;

    /*
     * Set flags.
     *
     * The grouping step is never checked for access rights, so no need to
     * perform addRTEPermissionInfo().
     */
    (*rte).lateral = false;
    (*rte).inFromCl = false;

    /*
     * Add completed RTE to pstate's range table list, so that we know its
     * index.  But we don't add it to the join list --- caller must do that if
     * appropriate.
     */
    (*pstate).p_rtable = lappend((*pstate).p_rtable, rte as *mut c_void);

    /*
     * Build a ParseNamespaceItem, but don't add it to the pstate's namespace
     * list --- caller must do that if appropriate.
     */
    nsitem = buildNSItemFromLists(
        rte,
        list_length((*pstate).p_rtable) as Index,
        coltypes,
        coltypmods,
        colcollations,
    );

    nsitem
}

/*
 * Has the specified refname been selected FOR UPDATE/FOR SHARE?
 *
 * This is used when we have not yet done transformLockingClause, but need
 * to know the correct lock to take during initial opening of relations.
 *
 * Note that refname may be NULL (for a subquery without an alias), in which
 * case the relation can't be locked by name, but it might still be locked if
 * a locking clause requests that all tables be locked.
 *
 * Note: we pay no attention to whether it's FOR UPDATE vs FOR SHARE,
 * since the table-level lock is the same either way.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn isLockedRefname(pstate: *mut ParseState, refname: *const c_char) -> bool {
    let mut l: *mut ListCell;

    /*
     * If we are in a subquery specified as locked FOR UPDATE/SHARE from
     * parent level, then act as though there's a generic FOR UPDATE here.
     */
    if (*pstate).p_locked_from_parent {
        return true;
    }

    foreach!(l, (*pstate).p_locking_clause, {
        let lc: *mut LockingClause = *lfirst(l) as *mut LockingClause;

        if (*lc).lockedRels == NIL {
            /* all tables used in query */
            return true;
        } else if !refname.is_null() {
            /* just the named tables */
            let mut l2: *mut ListCell;

            foreach!(l2, (*lc).lockedRels, {
                let thisrel: *mut RangeVar = *lfirst(l2) as *mut RangeVar;

                if strcmp(refname, (*thisrel).relname) == 0 {
                    return true;
                }
            });
        }
    });
    false
}

/*
 * Add the given nsitem/RTE as a top-level entry in the pstate's join list
 * and/or namespace list.  (We assume caller has checked for any
 * namespace conflicts.)  The nsitem is always marked as unconditionally
 * visible, that is, not LATERAL-only.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn addNSItemToQuery(
    pstate: *mut ParseState,
    nsitem: *mut ParseNamespaceItem,
    addToJoinList: bool,
    addToRelNameSpace: bool,
    addToVarNameSpace: bool,
) {
    if addToJoinList {
        let rtr: *mut RangeTblRef = makeNode::<RangeTblRef>(T_RangeTblRef);

        (*rtr).rtindex = (*nsitem).p_rtindex;
        (*pstate).p_joinlist = lappend((*pstate).p_joinlist, rtr as *mut c_void);
    }
    if addToRelNameSpace || addToVarNameSpace {
        /* Set the new nsitem's visibility flags correctly */
        (*nsitem).p_rel_visible = addToRelNameSpace;
        (*nsitem).p_cols_visible = addToVarNameSpace;
        (*nsitem).p_lateral_only = false;
        (*nsitem).p_lateral_ok = true;
        (*pstate).p_namespace = lappend((*pstate).p_namespace, nsitem as *mut c_void);
    }
}

/*
 * expandRTE -- expand the columns of a rangetable entry
 *
 * This creates lists of an RTE's column names (aliases if provided, else
 * real names) and Vars for each column.  Only user columns are considered.
 * If include_dropped is false then dropped columns are omitted from the
 * results.  If include_dropped is true then empty strings and NULL constants
 * (not Vars!) are returned for dropped columns.
 *
 * rtindex, sublevels_up, returning_type, and location are the varno,
 * varlevelsup, varreturningtype, and location values to use in the created
 * Vars.  Ordinarily rtindex should match the actual position of the RTE in
 * its rangetable.
 *
 * The output lists go into *colnames and *colvars.
 * If only one of the two kinds of output list is needed, pass NULL for the
 * output pointer for the unwanted one.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expandRTE(
    rte: *mut RangeTblEntry,
    rtindex: c_int,
    sublevels_up: c_int,
    returning_type: VarReturningType,
    location: c_int,
    include_dropped: bool,
    colnames: *mut *mut List,
    colvars: *mut *mut List,
) {
    pg_func!(expandRTE);
    let mut varattno: c_int;

    if !colnames.is_null() {
        *colnames = NIL;
    }
    if !colvars.is_null() {
        *colvars = NIL;
    }

    match (*rte).rtekind {
        RTE_RELATION => {
            /* Ordinary relation RTE */
            expandRelation(
                (*rte).relid,
                (*rte).eref,
                rtindex,
                sublevels_up,
                returning_type,
                location,
                include_dropped,
                colnames,
                colvars,
            );
        }
        RTE_SUBQUERY => {
            /* Subquery RTE */
            let mut aliasp_item: *mut ListCell = list_head((*(*rte).eref).colnames);
            let mut tlistitem: *mut ListCell;

            varattno = 0;
            foreach!(tlistitem, (*(*rte).subquery).targetList, {
                let te: *mut TargetEntry = *lfirst(tlistitem) as *mut TargetEntry;

                if (*te).resjunk {
                    continue;
                }
                varattno += 1;
                Assert!(varattno == (*te).resno as c_int);

                /*
                 * Formerly it was possible for the subquery tlist to have
                 * more non-junk entries than the colnames list does (if
                 * this RTE has been expanded from a view that has more
                 * columns than it did when the current query was parsed).
                 * Now that ApplyRetrieveRule cleans up such cases, we
                 * shouldn't see that anymore, but let's just check.
                 */
                if aliasp_item.is_null() {
                    elog!(
                        ERROR,
                        "too few column names for subquery %s",
                        (*(*rte).eref).aliasname
                    );
                }

                if !colnames.is_null() {
                    let label: *mut c_char = strVal(*lfirst(aliasp_item));

                    *colnames = lappend(*colnames, makeString(pstrdup(label)) as *mut c_void);
                }

                if !colvars.is_null() {
                    let varnode: *mut Var;

                    varnode = makeVar(
                        rtindex,
                        varattno as AttrNumber,
                        exprType((*te).expr as *mut Node),
                        exprTypmod((*te).expr as *mut Node),
                        exprCollation((*te).expr as *mut Node),
                        sublevels_up as Index,
                    );
                    (*varnode).varreturningtype = returning_type;
                    (*varnode).location = location;

                    *colvars = lappend(*colvars, varnode as *mut c_void);
                }

                aliasp_item = lnext((*(*rte).eref).colnames, aliasp_item);
            });
        }
        RTE_FUNCTION => {
            /* Function RTE */
            let mut atts_done: c_int = 0;
            let mut lc: *mut ListCell;

            foreach!(lc, (*rte).functions, {
                let rtfunc: *mut RangeTblFunction = *lfirst(lc) as *mut RangeTblFunction;
                let functypclass: TypeFuncClass;
                let mut funcrettype: Oid = InvalidOid;
                let mut tupdesc: TupleDesc = null_mut();

                /* If it has a coldeflist, it returns RECORD */
                if (*rtfunc).funccolnames != NIL {
                    functypclass = TYPEFUNC_RECORD;
                } else {
                    functypclass = get_expr_result_type(
                        (*rtfunc).funcexpr,
                        &raw mut funcrettype,
                        &raw mut tupdesc,
                    );
                }

                if functypclass == TYPEFUNC_COMPOSITE || functypclass == TYPEFUNC_COMPOSITE_DOMAIN {
                    /* Composite data type, e.g. a table's row type */
                    Assert!(!tupdesc.is_null());
                    expandTupleDesc(
                        tupdesc,
                        (*rte).eref,
                        (*rtfunc).funccolcount,
                        atts_done,
                        rtindex,
                        sublevels_up,
                        returning_type,
                        location,
                        include_dropped,
                        colnames,
                        colvars,
                    );
                } else if functypclass == TYPEFUNC_SCALAR {
                    /* Base data type, i.e. scalar */
                    if !colnames.is_null() {
                        *colnames =
                            lappend(*colnames, list_nth((*(*rte).eref).colnames, atts_done));
                    }

                    if !colvars.is_null() {
                        let varnode: *mut Var;

                        varnode = makeVar(
                            rtindex,
                            (atts_done + 1) as AttrNumber,
                            funcrettype,
                            exprTypmod((*rtfunc).funcexpr),
                            exprCollation((*rtfunc).funcexpr),
                            sublevels_up as Index,
                        );
                        (*varnode).varreturningtype = returning_type;
                        (*varnode).location = location;

                        *colvars = lappend(*colvars, varnode as *mut c_void);
                    }
                } else if functypclass == TYPEFUNC_RECORD {
                    if !colnames.is_null() {
                        let mut namelist: *mut List;

                        /* extract appropriate subset of column list */
                        namelist = list_copy_tail((*(*rte).eref).colnames, atts_done);
                        namelist = list_truncate(namelist, (*rtfunc).funccolcount);
                        *colnames = list_concat(*colnames, namelist);
                    }

                    if !colvars.is_null() {
                        let mut l1: *mut ListCell;
                        let mut l2: *mut ListCell;
                        let mut l3: *mut ListCell;
                        let mut attnum: c_int = atts_done;

                        forthree!(
                            l1,
                            (*rtfunc).funccoltypes,
                            l2,
                            (*rtfunc).funccoltypmods,
                            l3,
                            (*rtfunc).funccolcollations,
                            {
                                let attrtype: Oid = lfirst_oid(l1);
                                let attrtypmod: int32 = *lfirst_int(l2);
                                let attrcollation: Oid = lfirst_oid(l3);
                                let varnode: *mut Var;

                                attnum += 1;
                                varnode = makeVar(
                                    rtindex,
                                    attnum as AttrNumber,
                                    attrtype,
                                    attrtypmod,
                                    attrcollation,
                                    sublevels_up as Index,
                                );
                                (*varnode).varreturningtype = returning_type;
                                (*varnode).location = location;
                                *colvars = lappend(*colvars, varnode as *mut c_void);
                            }
                        );
                    }
                } else {
                    /* addRangeTableEntryForFunction should've caught this */
                    elog!(ERROR, "function in FROM has unsupported return type");
                }
                atts_done += (*rtfunc).funccolcount;
            });

            /* Append the ordinality column if any */
            if (*rte).funcordinality {
                if !colnames.is_null() {
                    *colnames = lappend(*colnames, *llast((*(*rte).eref).colnames));
                }

                if !colvars.is_null() {
                    let varnode: *mut Var = makeVar(
                        rtindex,
                        (atts_done + 1) as AttrNumber,
                        INT8OID as Oid,
                        -1,
                        InvalidOid,
                        sublevels_up as Index,
                    );

                    (*varnode).varreturningtype = returning_type;
                    *colvars = lappend(*colvars, varnode as *mut c_void);
                }
            }
        }
        RTE_JOIN => {
            /* Join RTE */
            let mut colname: *mut ListCell;
            let mut aliasvar: *mut ListCell;

            Assert!(list_length((*(*rte).eref).colnames) == list_length((*rte).joinaliasvars));

            varattno = 0;
            forboth!(
                colname,
                (*(*rte).eref).colnames,
                aliasvar,
                (*rte).joinaliasvars,
                {
                    let avar: *mut Node = *lfirst(aliasvar) as *mut Node;

                    varattno += 1;

                    /*
                     * During ordinary parsing, there will never be any
                     * deleted columns in the join.  While this function is
                     * also used by the rewriter and planner, they do not
                     * currently call it on any JOIN RTEs.  Therefore, this
                     * next bit is dead code, but it seems prudent to handle
                     * the case correctly anyway.
                     */
                    if avar.is_null() {
                        if include_dropped {
                            if !colnames.is_null() {
                                *colnames = lappend(
                                    *colnames,
                                    makeString(pstrdup(c"".as_ptr())) as *mut c_void,
                                );
                            }
                            if !colvars.is_null() {
                                /*
                                 * Can't use join's column type here (it might
                                 * be dropped!); but it doesn't really matter
                                 * what type the Const claims to be.
                                 */
                                *colvars = lappend(
                                    *colvars,
                                    makeNullConst(INT4OID as Oid, -1, InvalidOid) as *mut c_void,
                                );
                            }
                        }
                        continue;
                    }

                    if !colnames.is_null() {
                        let label: *mut c_char = strVal(*lfirst(colname));

                        *colnames = lappend(*colnames, makeString(pstrdup(label)) as *mut c_void);
                    }

                    if !colvars.is_null() {
                        let varnode: *mut Var;

                        /*
                         * If the joinaliasvars entry is a simple Var, just
                         * copy it (with adjustment of varlevelsup and
                         * location); otherwise it is a JOIN USING column and
                         * we must generate a join alias Var.  This matches
                         * the results that expansion of "join.*" by
                         * expandNSItemVars would have produced, if we had
                         * access to the ParseNamespaceItem for the join.
                         */
                        if IsA(avar, T_Var) {
                            varnode = copyObject(avar as *mut Var);
                            (*varnode).varlevelsup = sublevels_up as Index;
                        } else {
                            varnode = makeVar(
                                rtindex,
                                varattno as AttrNumber,
                                exprType(avar),
                                exprTypmod(avar),
                                exprCollation(avar),
                                sublevels_up as Index,
                            );
                        }
                        (*varnode).varreturningtype = returning_type;
                        (*varnode).location = location;

                        *colvars = lappend(*colvars, varnode as *mut c_void);
                    }
                }
            );
        }
        RTE_TABLEFUNC | RTE_VALUES | RTE_CTE | RTE_NAMEDTUPLESTORE => {
            /* Tablefunc, Values, CTE, or ENR RTE */
            let mut aliasp_item: *mut ListCell = list_head((*(*rte).eref).colnames);
            let mut lct: *mut ListCell;
            let mut lcm: *mut ListCell;
            let mut lcc: *mut ListCell;

            varattno = 0;
            forthree!(
                lct,
                (*rte).coltypes,
                lcm,
                (*rte).coltypmods,
                lcc,
                (*rte).colcollations,
                {
                    let coltype: Oid = lfirst_oid(lct);
                    let coltypmod: int32 = *lfirst_int(lcm);
                    let colcoll: Oid = lfirst_oid(lcc);

                    varattno += 1;

                    if !colnames.is_null() {
                        /* Assume there is one alias per output column */
                        if OidIsValid(coltype) {
                            let label: *mut c_char = strVal(*lfirst(aliasp_item));

                            *colnames =
                                lappend(*colnames, makeString(pstrdup(label)) as *mut c_void);
                        } else if include_dropped {
                            *colnames = lappend(
                                *colnames,
                                makeString(pstrdup(c"".as_ptr())) as *mut c_void,
                            );
                        }

                        aliasp_item = lnext((*(*rte).eref).colnames, aliasp_item);
                    }

                    if !colvars.is_null() {
                        if OidIsValid(coltype) {
                            let varnode: *mut Var;

                            varnode = makeVar(
                                rtindex,
                                varattno as AttrNumber,
                                coltype,
                                coltypmod,
                                colcoll,
                                sublevels_up as Index,
                            );
                            (*varnode).varreturningtype = returning_type;
                            (*varnode).location = location;

                            *colvars = lappend(*colvars, varnode as *mut c_void);
                        } else if include_dropped {
                            /*
                             * It doesn't really matter what type the Const
                             * claims to be.
                             */
                            *colvars = lappend(
                                *colvars,
                                makeNullConst(INT4OID as Oid, -1, InvalidOid) as *mut c_void,
                            );
                        }
                    }
                }
            );
        }
        RTE_RESULT | RTE_GROUP => { /* These expose no columns, so nothing to do */ }
        _ => {
            elog!(ERROR, "unrecognized RTE kind: %d", (*rte).rtekind as c_int);
        }
    }
}

/*
 * expandRelation -- expandRTE subroutine
 */
#[allow(clippy::too_many_arguments)]
unsafe fn expandRelation(
    relid: Oid,
    eref: *mut Alias,
    rtindex: c_int,
    sublevels_up: c_int,
    returning_type: VarReturningType,
    location: c_int,
    include_dropped: bool,
    colnames: *mut *mut List,
    colvars: *mut *mut List,
) {
    let rel: Relation;

    /* Get the tupledesc and turn it over to expandTupleDesc */
    rel = relation_open(relid, AccessShareLock);
    expandTupleDesc(
        (*rel).rd_att,
        eref,
        (*(*rel).rd_att).natts,
        0,
        rtindex,
        sublevels_up,
        returning_type,
        location,
        include_dropped,
        colnames,
        colvars,
    );
    relation_close(rel, AccessShareLock);
}

/*
 * expandTupleDesc -- expandRTE subroutine
 *
 * Generate names and/or Vars for the first "count" attributes of the tupdesc,
 * and append them to colnames/colvars.  "offset" is added to the varattno
 * that each Var would otherwise have, and we also skip the first "offset"
 * entries in eref->colnames.  (These provisions allow use of this code for
 * an individual composite-returning function in an RTE_FUNCTION RTE.)
 */
#[allow(clippy::too_many_arguments)]
unsafe fn expandTupleDesc(
    tupdesc: TupleDesc,
    eref: *mut Alias,
    count: c_int,
    offset: c_int,
    rtindex: c_int,
    sublevels_up: c_int,
    returning_type: VarReturningType,
    location: c_int,
    include_dropped: bool,
    colnames: *mut *mut List,
    colvars: *mut *mut List,
) {
    let mut aliascell: *mut ListCell;
    let mut varattno: c_int;

    aliascell = if offset < list_length((*eref).colnames) {
        list_nth_cell((*eref).colnames, offset)
    } else {
        null_mut()
    };

    Assert!(count <= (*tupdesc).natts);
    varattno = 0;
    while varattno < count {
        let attr: Form_pg_attribute = TupleDescAttr(tupdesc, varattno);

        if (*attr).attisdropped {
            if include_dropped {
                if !colnames.is_null() {
                    *colnames =
                        lappend(*colnames, makeString(pstrdup(c"".as_ptr())) as *mut c_void);
                }
                if !colvars.is_null() {
                    /*
                     * can't use atttypid here, but it doesn't really matter
                     * what type the Const claims to be.
                     */
                    *colvars = lappend(
                        *colvars,
                        makeNullConst(INT4OID as Oid, -1, InvalidOid) as *mut c_void,
                    );
                }
            }
            if !aliascell.is_null() {
                aliascell = lnext((*eref).colnames, aliascell);
            }
            varattno += 1;
            continue;
        }

        if !colnames.is_null() {
            let label: *mut c_char;

            if !aliascell.is_null() {
                label = strVal(*lfirst(aliascell));
                aliascell = lnext((*eref).colnames, aliascell);
            } else {
                /* If we run out of aliases, use the underlying name */
                label = NameStr(&raw const (*attr).attname);
            }
            *colnames = lappend(*colnames, makeString(pstrdup(label)) as *mut c_void);
        }

        if !colvars.is_null() {
            let varnode: *mut Var;

            varnode = makeVar(
                rtindex,
                (varattno + offset + 1) as AttrNumber,
                (*attr).atttypid,
                (*attr).atttypmod,
                (*attr).attcollation,
                sublevels_up as Index,
            );
            (*varnode).varreturningtype = returning_type;
            (*varnode).location = location;

            *colvars = lappend(*colvars, varnode as *mut c_void);
        }
        varattno += 1;
    }
}

/*
 * expandNSItemVars
 *	  Produce a list of Vars, and optionally a list of column names,
 *	  for the non-dropped columns of the nsitem.
 *
 * The emitted Vars are marked with the given sublevels_up and location.
 *
 * If colnames isn't NULL, a list of String items for the columns is stored
 * there; note that it's just a subset of the RTE's eref list, and hence
 * the list elements mustn't be modified.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expandNSItemVars(
    pstate: *mut ParseState,
    nsitem: *mut ParseNamespaceItem,
    sublevels_up: c_int,
    location: c_int,
    colnames: *mut *mut List,
) -> *mut List {
    let mut result: *mut List = NIL;
    let mut colindex: c_int;
    let mut lc: *mut ListCell;

    if !colnames.is_null() {
        *colnames = NIL;
    }
    colindex = 0;
    foreach!(lc, (*(*nsitem).p_names).colnames, {
        let colnameval: *mut String = *lfirst(lc) as *mut String;
        let colname: *const c_char = strVal(colnameval);
        let nscol: *mut ParseNamespaceColumn = (*nsitem).p_nscolumns.offset(colindex as isize);

        if (*nscol).p_dontexpand {
            /* skip */
        } else if *colname.offset(0) != b'\0' as c_char {
            let var: *mut Var;

            Assert!((*nscol).p_varno > 0);
            var = makeVar(
                (*nscol).p_varno as c_int,
                (*nscol).p_varattno,
                (*nscol).p_vartype,
                (*nscol).p_vartypmod,
                (*nscol).p_varcollid,
                sublevels_up as Index,
            );
            /* makeVar doesn't offer parameters for these, so set by hand: */
            (*var).varreturningtype = (*nscol).p_varreturningtype;
            (*var).varnosyn = (*nscol).p_varnosyn;
            (*var).varattnosyn = (*nscol).p_varattnosyn;
            (*var).location = location;

            /* ... and update varnullingrels */
            markNullableIfNeeded(pstate, var);

            result = lappend(result, var as *mut c_void);
            if !colnames.is_null() {
                *colnames = lappend(*colnames, colnameval as *mut c_void);
            }
        } else {
            /* dropped column, ignore */
            Assert!((*nscol).p_varno == 0);
        }
        colindex += 1;
    });
    result
}

/*
 * expandNSItemAttrs -
 *	  Workhorse for "*" expansion: produce a list of targetentries
 *	  for the attributes of the nsitem
 *
 * pstate->p_next_resno determines the resnos assigned to the TLEs.
 * The referenced columns are marked as requiring SELECT access, if
 * caller requests that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expandNSItemAttrs(
    pstate: *mut ParseState,
    nsitem: *mut ParseNamespaceItem,
    sublevels_up: c_int,
    require_col_privs: bool,
    location: c_int,
) -> *mut List {
    let rte: *mut RangeTblEntry = (*nsitem).p_rte;
    let perminfo: *mut RTEPermissionInfo = (*nsitem).p_perminfo;
    let mut names: *mut List = NIL; /* uninitialized in the C */
    let vars: *mut List;
    let mut name: *mut ListCell;
    let mut var: *mut ListCell;
    let mut te_list: *mut List = NIL;

    vars = expandNSItemVars(pstate, nsitem, sublevels_up, location, &raw mut names);

    /*
     * Require read access to the table.  This is normally redundant with the
     * markVarForSelectPriv calls below, but not if the table has zero
     * columns.  We need not do anything if the nsitem is for a join: its
     * component tables will have been marked ACL_SELECT when they were added
     * to the rangetable.  (This step changes things only for the target
     * relation of UPDATE/DELETE, which cannot be under a join.)
     */
    if (*rte).rtekind == RTE_RELATION {
        Assert!(!perminfo.is_null());
        (*perminfo).requiredPerms |= ACL_SELECT as AclMode;
    }

    forboth!(name, names, var, vars, {
        let label: *mut c_char = strVal(*lfirst(name));
        let varnode: *mut Var = *lfirst(var) as *mut Var;
        let te: *mut TargetEntry;
        /* pstate->p_next_resno++ */
        let resno: c_int = (*pstate).p_next_resno;

        (*pstate).p_next_resno += 1;
        te = makeTargetEntry(varnode as *mut Expr, resno as AttrNumber, label, false);
        te_list = lappend(te_list, te as *mut c_void);

        if require_col_privs {
            /* Require read access to each column */
            markVarForSelectPriv(pstate, varnode);
        }
    });

    Assert!(name.is_null() && var.is_null()); /* lists not the same length? */

    te_list
}

/*
 * get_rte_attribute_name
 *		Get an attribute name from a RangeTblEntry
 *
 * This is unlike get_attname() because we use aliases if available.
 * In particular, it will work on an RTE for a subselect or join, whereas
 * get_attname() only works on real relations.
 *
 * "*" is returned if the given attnum is InvalidAttrNumber --- this case
 * occurs when a Var represents a whole tuple of a relation.
 *
 * It is caller's responsibility to not call this on a dropped attribute.
 * (You will get some answer for such cases, but it might not be sensible.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_rte_attribute_name(
    rte: *mut RangeTblEntry,
    attnum: AttrNumber,
) -> *mut c_char {
    pg_func!(get_rte_attribute_name);
    if attnum as c_int == InvalidAttrNumber {
        return c"*".as_ptr().cast_mut();
    }

    /*
     * If there is a user-written column alias, use it.
     */
    if !(*rte).alias.is_null()
        && attnum > 0
        && attnum as c_int <= list_length((*(*rte).alias).colnames)
    {
        return strVal(list_nth((*(*rte).alias).colnames, attnum as c_int - 1));
    }

    /*
     * If the RTE is a relation, go to the system catalogs not the
     * eref->colnames list.  This is a little slower but it will give the
     * right answer if the column has been renamed since the eref list was
     * built (which can easily happen for rules).
     */
    if (*rte).rtekind == RTE_RELATION {
        return get_attname((*rte).relid, attnum, false);
    }

    /*
     * Otherwise use the column name from eref.  There should always be one.
     */
    if attnum > 0 && attnum as c_int <= list_length((*(*rte).eref).colnames) {
        return strVal(list_nth((*(*rte).eref).colnames, attnum as c_int - 1));
    }

    /* else caller gave us a bogus attnum */
    elog!(
        ERROR,
        "invalid attnum %d for rangetable entry %s",
        attnum as c_int,
        (*(*rte).eref).aliasname
    );
    /* return NULL; keep compiler quiet */
}

/*
 * get_rte_attribute_is_dropped
 *		Check whether attempted attribute ref is to a dropped column
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_rte_attribute_is_dropped(
    rte: *mut RangeTblEntry,
    attnum: AttrNumber,
) -> bool {
    pg_func!(get_rte_attribute_is_dropped);
    let result: bool;

    match (*rte).rtekind {
        RTE_RELATION => {
            /*
             * Plain relation RTE --- get the attribute's catalog entry
             */
            let tp: HeapTuple;
            let att_tup: Form_pg_attribute;

            tp = SearchSysCache2(
                ATTNUM,
                ObjectIdGetDatum((*rte).relid),
                Int16GetDatum(attnum),
            );
            if !HeapTupleIsValid(tp) {
                /* shouldn't happen */
                elog!(
                    ERROR,
                    "cache lookup failed for attribute %d of relation %u",
                    attnum as c_int,
                    (*rte).relid
                );
            }
            att_tup = GETSTRUCT(tp) as Form_pg_attribute;
            result = (*att_tup).attisdropped;
            ReleaseSysCache(tp);
        }
        RTE_SUBQUERY | RTE_TABLEFUNC | RTE_VALUES | RTE_CTE | RTE_GROUP => {
            /*
             * Subselect, Table Functions, Values, CTE, GROUP RTEs never have
             * dropped columns
             */
            result = false;
        }
        RTE_NAMEDTUPLESTORE => {
            /* Check dropped-ness by testing for valid coltype */
            if attnum <= 0 || attnum as c_int > list_length((*rte).coltypes) {
                elog!(ERROR, "invalid varattno %d", attnum as c_int);
            }
            result = !OidIsValid(list_nth_oid((*rte).coltypes, attnum as c_int - 1));
        }
        RTE_JOIN => {
            /*
             * A join RTE would not have dropped columns when constructed,
             * but one in a stored rule might contain columns that were
             * dropped from the underlying tables, if said columns are
             * nowhere explicitly referenced in the rule.  This will be
             * signaled to us by a null pointer in the joinaliasvars list.
             */
            let aliasvar: *mut Var;

            if attnum <= 0 || attnum as c_int > list_length((*rte).joinaliasvars) {
                elog!(ERROR, "invalid varattno %d", attnum as c_int);
            }
            aliasvar = list_nth((*rte).joinaliasvars, attnum as c_int - 1) as *mut Var;

            result = aliasvar.is_null();
        }
        RTE_FUNCTION => {
            /* Function RTE */
            let mut lc: *mut ListCell;
            let mut atts_done: c_int = 0;

            /*
             * Dropped attributes are only possible with functions that
             * return named composite types.  In such a case we have to
             * look up the result type to see if it currently has this
             * column dropped.  So first, loop over the funcs until we
             * find the one that covers the requested column.
             */
            foreach!(lc, (*rte).functions, {
                let rtfunc: *mut RangeTblFunction = *lfirst(lc) as *mut RangeTblFunction;

                if attnum as c_int > atts_done
                    && attnum as c_int <= atts_done + (*rtfunc).funccolcount
                {
                    let tupdesc: TupleDesc;

                    /* If it has a coldeflist, it returns RECORD */
                    if (*rtfunc).funccolnames != NIL {
                        return false; /* can't have any dropped columns */
                    }

                    tupdesc = get_expr_result_tupdesc((*rtfunc).funcexpr, true);
                    if !tupdesc.is_null() {
                        /* Composite data type, e.g. a table's row type */
                        let att: *mut CompactAttribute;

                        Assert!(!tupdesc.is_null());
                        Assert!(attnum as c_int - atts_done <= (*tupdesc).natts);
                        att = TupleDescCompactAttr(tupdesc, attnum as c_int - atts_done - 1);
                        return CompactAttribute::attisdropped_raw(att);
                    }
                    /* Otherwise, it can't have any dropped columns */
                    return false;
                }
                atts_done += (*rtfunc).funccolcount;
            });

            /* If we get here, must be looking for the ordinality column */
            if (*rte).funcordinality && attnum as c_int == atts_done + 1 {
                return false;
            }

            /* this probably can't happen ... */
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column %d of relation \"%s\" does not exist",
                    attnum as c_int,
                    (*(*rte).eref).aliasname
                )
            );
            /* result = false; keep compiler quiet */
        }
        RTE_RESULT => {
            /* this probably can't happen ... */
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column %d of relation \"%s\" does not exist",
                    attnum as c_int,
                    (*(*rte).eref).aliasname
                )
            );
            /* result = false; keep compiler quiet */
        }
        _ => {
            elog!(ERROR, "unrecognized RTE kind: %d", (*rte).rtekind as c_int);
            /* result = false; keep compiler quiet */
        }
    }

    result
}

/*
 * Given a targetlist and a resno, return the matching TargetEntry
 *
 * Returns NULL if resno is not present in list.
 *
 * Note: we need to search, rather than just indexing with list_nth(),
 * because not all tlists are sorted by resno.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_tle_by_resno(tlist: *mut List, resno: AttrNumber) -> *mut TargetEntry {
    let mut l: *mut ListCell;

    foreach!(l, tlist, {
        let tle: *mut TargetEntry = *lfirst(l) as *mut TargetEntry;

        if (*tle).resno == resno {
            return tle;
        }
    });
    null_mut()
}

/*
 * Given a Query and rangetable index, return relation's RowMarkClause if any
 *
 * Returns NULL if relation is not selected FOR UPDATE/SHARE
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_parse_rowmark(qry: *mut Query, rtindex: Index) -> *mut RowMarkClause {
    let mut l: *mut ListCell;

    foreach!(l, (*qry).rowMarks, {
        let rc: *mut RowMarkClause = *lfirst(l) as *mut RowMarkClause;

        if (*rc).rti == rtindex {
            return rc;
        }
    });
    null_mut()
}

/*
 *	given relation and att name, return attnum of variable
 *
 *	Returns InvalidAttrNumber if the attr doesn't exist (or is dropped).
 *
 *	This should only be used if the relation is already
 *	table_open()'ed.  Use the cache version get_attnum()
 *	for access to non-opened relations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn attnameAttNum(
    rd: Relation,
    attname: *const c_char,
    sysColOK: bool,
) -> c_int {
    let mut i: c_int;

    i = 0;
    while i < RelationGetNumberOfAttributes(rd) as c_int {
        let att: Form_pg_attribute = TupleDescAttr((*rd).rd_att, i);

        if namestrcmp(&raw mut (*att).attname, attname) == 0 && !(*att).attisdropped {
            return i + 1;
        }
        i += 1;
    }

    if sysColOK {
        i = specialAttNum(attname);
        if i != InvalidAttrNumber {
            return i;
        }
    }

    /* on failure */
    InvalidAttrNumber
}

/*
 * specialAttNum()
 *
 * Check attribute name to see if it is "special", e.g. "xmin".
 * - thomas 2000-02-07
 *
 * Note: this only discovers whether the name could be a system attribute.
 * Caller needs to ensure that it really is an attribute of the rel.
 */
unsafe fn specialAttNum(attname: *const c_char) -> c_int {
    let sysatt: *const FormData_pg_attribute;

    sysatt = SystemAttributeByName(attname);
    if !sysatt.is_null() {
        return (*sysatt).attnum as c_int;
    }
    InvalidAttrNumber
}

/*
 * given attribute id, return name of that attribute
 *
 *	This should only be used if the relation is already
 *	table_open()'ed.  Use the cache version get_atttype()
 *	for access to non-opened relations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn attnumAttName(rd: Relation, attid: c_int) -> *const NameData {
    pg_func!(attnumAttName);
    if attid <= 0 {
        let sysatt: *const FormData_pg_attribute;

        sysatt = SystemAttributeDefinition(attid as AttrNumber);
        return &raw const (*sysatt).attname;
    }
    if attid > (*(*rd).rd_att).natts {
        elog!(ERROR, "invalid attribute number %d", attid);
    }
    &raw const (*TupleDescAttr((*rd).rd_att, attid - 1)).attname
}

/*
 * given attribute id, return type of that attribute
 *
 *	This should only be used if the relation is already
 *	table_open()'ed.  Use the cache version get_atttype()
 *	for access to non-opened relations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn attnumTypeId(rd: Relation, attid: c_int) -> Oid {
    pg_func!(attnumTypeId);
    if attid <= 0 {
        let sysatt: *const FormData_pg_attribute;

        sysatt = SystemAttributeDefinition(attid as AttrNumber);
        return (*sysatt).atttypid;
    }
    if attid > (*(*rd).rd_att).natts {
        elog!(ERROR, "invalid attribute number %d", attid);
    }
    (*TupleDescAttr((*rd).rd_att, attid - 1)).atttypid
}

/*
 * given attribute id, return collation of that attribute
 *
 *	This should only be used if the relation is already table_open()'ed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn attnumCollationId(rd: Relation, attid: c_int) -> Oid {
    pg_func!(attnumCollationId);
    if attid <= 0 {
        /* All system attributes are of noncollatable types. */
        return InvalidOid;
    }
    if attid > (*(*rd).rd_att).natts {
        elog!(ERROR, "invalid attribute number %d", attid);
    }
    (*TupleDescAttr((*rd).rd_att, attid - 1)).attcollation
}

/*
 * Generate a suitable error about a missing RTE.
 *
 * Since this is a very common type of error, we work rather hard to
 * produce a helpful message.
 *
 * pg_noreturn in the header; the bindings declare it returning void, so the
 * definition does too, and never returns.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errorMissingRTE(pstate: *mut ParseState, relation: *mut RangeVar) {
    pg_func!(errorMissingRTE);
    let rte: *mut RangeTblEntry;
    let mut badAlias: *const c_char = null();

    /*
     * Check to see if there are any potential matches in the query's
     * rangetable.  (Note: cases involving a bad schema name in the RangeVar
     * will throw error immediately here.  That seems OK.)
     */
    rte = searchRangeTableForRel(pstate, relation);

    /*
     * If we found a match that has an alias and the alias is visible in the
     * namespace, then the problem is probably use of the relation's real name
     * instead of its alias, ie "SELECT foo.* FROM foo f". This mistake is
     * common enough to justify a specific hint.
     *
     * If we found a match that doesn't meet those criteria, assume the
     * problem is illegal use of a relation outside its scope, as in the
     * MySQL-ism "SELECT ... FROM a, b LEFT JOIN c ON (a.x = c.y)".
     */
    if !rte.is_null()
        && !(*rte).alias.is_null()
        && strcmp((*(*rte).eref).aliasname, (*relation).relname) != 0
    {
        let nsitem: *mut ParseNamespaceItem;
        let mut sublevels_up: c_int = 0; /* uninitialized in the C */

        nsitem = refnameNamespaceItem(
            pstate,
            null(),
            (*(*rte).eref).aliasname,
            (*relation).location,
            &raw mut sublevels_up,
        );
        if !nsitem.is_null() && (*nsitem).p_rte == rte {
            badAlias = (*(*rte).eref).aliasname;
        }
    }

    /* If it looks like the user forgot to use an alias, hint about that */
    if !badAlias.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_TABLE),
            errmsg!(
                "invalid reference to FROM-clause entry for table \"%s\"",
                (*relation).relname
            ),
            errhint!(
                "Perhaps you meant to reference the table alias \"%s\".",
                badAlias
            ),
            parser_errposition(pstate, (*relation).location)
        );
    }
    /* Hint about case where we found an (inaccessible) exact match */
    else if !rte.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_TABLE),
            errmsg!(
                "invalid reference to FROM-clause entry for table \"%s\"",
                (*relation).relname
            ),
            errdetail!(
                "There is an entry for table \"%s\", but it cannot be referenced from this part of the query.",
                (*(*rte).eref).aliasname
            ),
            if rte_visible_if_lateral(pstate, rte) {
                errhint!("To reference that table, you must mark this subquery with LATERAL.")
            } else {
                0
            },
            parser_errposition(pstate, (*relation).location)
        );
    }
    /* Else, we have nothing to offer but the bald statement of error */
    else {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_TABLE),
            errmsg!(
                "missing FROM-clause entry for table \"%s\"",
                (*relation).relname
            ),
            parser_errposition(pstate, (*relation).location)
        );
    }
}

/*
 * Generate a suitable error about a missing column.
 *
 * Since this is a very common type of error, we work rather hard to
 * produce a helpful message.
 *
 * pg_noreturn in the header; the bindings declare it returning void, so the
 * definition does too, and never returns.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errorMissingColumn(
    pstate: *mut ParseState,
    relname: *const c_char,
    colname: *const c_char,
    location: c_int,
) {
    pg_func!(errorMissingColumn);
    let state: *mut FuzzyAttrMatchState;

    /*
     * Search the entire rtable looking for possible matches.  If we find one,
     * emit a hint about it.
     */
    state = searchRangeTableForCol(pstate, relname, colname, location);

    /*
     * If there are exact match(es), they must be inaccessible for some
     * reason.
     */
    if !(*state).rexact1.is_null() {
        /*
         * We don't try too hard when there's multiple inaccessible exact
         * matches, but at least be sure that we don't misleadingly suggest
         * that there's only one.
         */
        if !(*state).rexact2.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                if !relname.is_null() {
                    errmsg!("column %s.%s does not exist", relname, colname)
                } else {
                    errmsg!("column \"%s\" does not exist", colname)
                },
                errdetail!(
                    "There are columns named \"%s\", but they are in tables that cannot be referenced from this part of the query.",
                    colname
                ),
                if relname.is_null() {
                    errhint!("Try using a table-qualified name.")
                } else {
                    0
                },
                parser_errposition(pstate, location)
            );
        }
        /* Single exact match, so try to determine why it's inaccessible. */
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            if !relname.is_null() {
                errmsg!("column %s.%s does not exist", relname, colname)
            } else {
                errmsg!("column \"%s\" does not exist", colname)
            },
            errdetail!(
                "There is a column named \"%s\" in table \"%s\", but it cannot be referenced from this part of the query.",
                colname,
                (*(*(*state).rexact1).eref).aliasname
            ),
            if rte_visible_if_lateral(pstate, (*state).rexact1) {
                errhint!("To reference that column, you must mark this subquery with LATERAL.")
            } else if relname.is_null() && rte_visible_if_qualified(pstate, (*state).rexact1) {
                errhint!("To reference that column, you must use a table-qualified name.")
            } else {
                0
            },
            parser_errposition(pstate, location)
        );
    }

    if (*state).rsecond.is_null() {
        /* If we found no match at all, we have little to report */
        if (*state).rfirst.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                if !relname.is_null() {
                    errmsg!("column %s.%s does not exist", relname, colname)
                } else {
                    errmsg!("column \"%s\" does not exist", colname)
                },
                parser_errposition(pstate, location)
            );
        }
        /* Handle case where we have a single alternative spelling to offer */
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            if !relname.is_null() {
                errmsg!("column %s.%s does not exist", relname, colname)
            } else {
                errmsg!("column \"%s\" does not exist", colname)
            },
            errhint!(
                "Perhaps you meant to reference the column \"%s.%s\".",
                (*(*(*state).rfirst).eref).aliasname,
                strVal(list_nth(
                    (*(*(*state).rfirst).eref).colnames,
                    (*state).first as c_int - 1
                ))
            ),
            parser_errposition(pstate, location)
        );
    } else {
        /* Handle case where there are two equally useful column hints */
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            if !relname.is_null() {
                errmsg!("column %s.%s does not exist", relname, colname)
            } else {
                errmsg!("column \"%s\" does not exist", colname)
            },
            errhint!(
                "Perhaps you meant to reference the column \"%s.%s\" or the column \"%s.%s\".",
                (*(*(*state).rfirst).eref).aliasname,
                strVal(list_nth(
                    (*(*(*state).rfirst).eref).colnames,
                    (*state).first as c_int - 1
                )),
                (*(*(*state).rsecond).eref).aliasname,
                strVal(list_nth(
                    (*(*(*state).rsecond).eref).colnames,
                    (*state).second as c_int - 1
                ))
            ),
            parser_errposition(pstate, location)
        );
    }
}

/*
 * Find ParseNamespaceItem for RTE, if it's visible at all.
 * We assume an RTE couldn't appear more than once in the namespace lists.
 */
unsafe fn findNSItemForRTE(
    mut pstate: *mut ParseState,
    rte: *mut RangeTblEntry,
) -> *mut ParseNamespaceItem {
    while !pstate.is_null() {
        let mut l: *mut ListCell;

        foreach!(l, (*pstate).p_namespace, {
            let nsitem: *mut ParseNamespaceItem = *lfirst(l) as *mut ParseNamespaceItem;

            if (*nsitem).p_rte == rte {
                return nsitem;
            }
        });
        pstate = (*pstate).parentParseState;
    }
    null_mut()
}

/*
 * Would this RTE be visible, if only the user had written LATERAL?
 *
 * This is a helper for deciding whether to issue a HINT about LATERAL.
 * As such, it doesn't need to be 100% accurate; the HINT could be useful
 * even if it's not quite right.  Hence, we don't delve into fine points
 * about whether a found nsitem has the appropriate one of p_rel_visible or
 * p_cols_visible set.
 */
unsafe fn rte_visible_if_lateral(pstate: *mut ParseState, rte: *mut RangeTblEntry) -> bool {
    let nsitem: *mut ParseNamespaceItem;

    /* If LATERAL *is* active, we're clearly barking up the wrong tree */
    if (*pstate).p_lateral_active {
        return false;
    }
    nsitem = findNSItemForRTE(pstate, rte);
    if !nsitem.is_null() {
        /* Found it, report whether it's LATERAL-only */
        return (*nsitem).p_lateral_only && (*nsitem).p_lateral_ok;
    }
    false
}

/*
 * Would columns in this RTE be visible if qualified?
 */
unsafe fn rte_visible_if_qualified(pstate: *mut ParseState, rte: *mut RangeTblEntry) -> bool {
    let nsitem: *mut ParseNamespaceItem = findNSItemForRTE(pstate, rte);

    if !nsitem.is_null() {
        /* Found it, report whether it's relation-only */
        return (*nsitem).p_rel_visible && !(*nsitem).p_cols_visible;
    }
    false
}

/*
 * addRTEPermissionInfo
 *		Creates RTEPermissionInfo for a given RTE and adds it into the
 *		provided list.
 *
 * Returns the RTEPermissionInfo and sets rte->perminfoindex.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn addRTEPermissionInfo(
    rteperminfos: *mut *mut List,
    rte: *mut RangeTblEntry,
) -> *mut RTEPermissionInfo {
    let perminfo: *mut RTEPermissionInfo;

    Assert!(OidIsValid((*rte).relid));
    Assert!((*rte).perminfoindex == 0);

    /* Nope, so make one and add to the list. */
    perminfo = makeNode::<RTEPermissionInfo>(T_RTEPermissionInfo);
    (*perminfo).relid = (*rte).relid;
    (*perminfo).inh = (*rte).inh;
    /* Other information is set by fetching the node as and where needed. */

    *rteperminfos = lappend(*rteperminfos, perminfo as *mut c_void);

    /* Note its index (1-based!) */
    (*rte).perminfoindex = list_length(*rteperminfos) as Index;

    perminfo
}

/*
 * getRTEPermissionInfo
 *		Find RTEPermissionInfo for a given relation in the provided list.
 *
 * This is a simple list_nth() operation, though it's good to have the
 * function for the various sanity checks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getRTEPermissionInfo(
    rteperminfos: *mut List,
    rte: *mut RangeTblEntry,
) -> *mut RTEPermissionInfo {
    pg_func!(getRTEPermissionInfo);
    let perminfo: *mut RTEPermissionInfo;

    if (*rte).perminfoindex == 0 || (*rte).perminfoindex > list_length(rteperminfos) as Index {
        elog!(
            ERROR,
            "invalid perminfoindex %u in RTE with relid %u",
            (*rte).perminfoindex,
            (*rte).relid
        );
    }
    perminfo = list_nth_node::<RTEPermissionInfo>(
        T_RTEPermissionInfo,
        rteperminfos,
        (*rte).perminfoindex.wrapping_sub(1) as c_int,
    );
    if (*perminfo).relid != (*rte).relid {
        elog!(
            ERROR,
            "permission info at index %u (with relid=%u) does not match provided RTE (with relid=%u)",
            (*rte).perminfoindex,
            (*perminfo).relid,
            (*rte).relid
        );
    }

    perminfo
}
