/*-------------------------------------------------------------------------
 *
 * tsquery_rewrite.rs
 *	  Utilities for reconstructing tsquery
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/tsquery_rewrite.rs
 *
 * Ported from tsquery_rewrite.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(findsubquery(_, _, _, _));
pg_check_decl!(tsquery_rewrite_query(_));
pg_check_decl!(tsquery_rewrite(_));

/*
 * If "node" is equal to "ex", return a copy of "subs" instead.
 * If "ex" matches a subset of node's children, return a modified version
 * of "node" in which those children are replaced with a copy of "subs".
 * Otherwise return "node" unmodified.
 *
 * The QTN_NOCHANGE bit is set in successfully modified nodes, so that
 * we won't uselessly recurse into them.
 * Also, set *isfind true if we make a replacement.
 */
unsafe fn findeq(
    mut node: *mut QTNode,
    ex: *mut QTNode,
    mut subs: *mut QTNode,
    isfind: *mut bool,
) -> *mut QTNode {
    /* Can't match unless signature matches and node type matches. */
    if ((*node).sign & (*ex).sign) != (*ex).sign
        || (*(*node).valnode).type_ != (*(*ex).valnode).type_
    {
        return node;
    }

    /* Ignore nodes marked NOCHANGE, too. */
    /* QTN_NOCHANGE is an int, converted to the uint32 of flags */
    if ((*node).flags & QTN_NOCHANGE as uint32) != 0 {
        return node;
    }

    if (*(*node).valnode).type_ as c_int == QI_OPR {
        /* Must be same operator. */
        if (*(*node).valnode).qoperator.oper != (*(*ex).valnode).qoperator.oper {
            return node;
        }

        if (*node).nchild == (*ex).nchild {
            /*
             * Simple case: when same number of children, match if equal.
             * (This is reliable when the children were sorted earlier.)
             */
            if QTNEq(node, ex) {
                /* Match; delete node and return a copy of subs instead. */
                QTNFree(node);
                if !subs.is_null() {
                    node = QTNCopy(subs);
                    (*node).flags |= QTN_NOCHANGE as uint32;
                } else {
                    node = null_mut();
                }
                *isfind = true;
            }
        } else if (*node).nchild > (*ex).nchild && (*ex).nchild > 0 {
            /*
             * AND and OR are commutative/associative, so we should check if a
             * subset of the children match.  For example, if node is A|B|C,
             * and ex is B|C, we have a match after we notionally convert node
             * to A|(B|C).  This does not work for NOT or PHRASE nodes, but we
             * can't get here for those node types because they have a fixed
             * number of children.
             *
             * Because we expect that the children are sorted, it suffices to
             * make one pass through the two lists to find the matches.
             */
            let matched: *mut bool;
            let mut nmatched: c_int;
            let mut i: c_int;
            let mut j: c_int;

            /* Assert that the subset rule is OK */
            Assert!(
                (*(*node).valnode).qoperator.oper as c_int == OP_AND
                    || (*(*node).valnode).qoperator.oper as c_int == OP_OR
            );

            /* matched[] will record which children of node matched */
            /* nchild is an int32, converted to size_t by the multiplication */
            matched =
                palloc0(((*node).nchild as usize).wrapping_mul(size_of::<bool>())) as *mut bool;
            nmatched = 0;
            /* i = j = 0; */
            j = 0;
            i = j;
            while i < (*node).nchild && j < (*ex).nchild {
                let cmp: c_int = QTNodeCompare(
                    *(*node).child.offset(i as isize),
                    *(*ex).child.offset(j as isize),
                );

                if cmp == 0 {
                    /* match! */
                    *matched.offset(i as isize) = true;
                    nmatched += 1;
                    i += 1;
                    j += 1;
                } else if cmp < 0 {
                    /* node->child[i] has no match, ignore it */
                    i += 1;
                } else {
                    /* ex->child[j] has no match; we can give up immediately */
                    break;
                }
            }

            if nmatched == (*ex).nchild {
                /* collapse out the matched children of node */
                j = 0;
                i = 0;
                while i < (*node).nchild {
                    if *matched.offset(i as isize) {
                        QTNFree(*(*node).child.offset(i as isize));
                    } else {
                        /* node->child[j++] = node->child[i]; */
                        *(*node).child.offset(j as isize) = *(*node).child.offset(i as isize);
                        j += 1;
                    }
                    i += 1;
                }

                /* and instead insert a copy of subs */
                if !subs.is_null() {
                    subs = QTNCopy(subs);
                    (*subs).flags |= QTN_NOCHANGE as uint32;
                    /* node->child[j++] = subs; */
                    *(*node).child.offset(j as isize) = subs;
                    j += 1;
                }

                (*node).nchild = j;

                /*
                 * At this point we might have a node with zero or one child,
                 * which should be simplified.  But we leave it to our caller
                 * (dofindsubquery) to take care of that.
                 */

                /*
                 * Re-sort the node to put new child in the right place.  This
                 * is a bit bogus, because it won't matter for findsubquery's
                 * remaining processing, and it's insufficient to prepare the
                 * tree for another search (we would need to re-flatten as
                 * well, and we don't want to do that because we'd lose the
                 * QTN_NOCHANGE marking on the new child).  But it's needed to
                 * keep the results the same as the regression tests expect.
                 */
                QTNSort(node);

                *isfind = true;
            }

            pfree(matched as *mut c_void);
        }
    } else {
        Assert!((*(*node).valnode).type_ as c_int == QI_VAL);

        if (*(*node).valnode).qoperand.valcrc != (*(*ex).valnode).qoperand.valcrc {
            return node;
        } else if QTNEq(node, ex) {
            QTNFree(node);
            if !subs.is_null() {
                node = QTNCopy(subs);
                (*node).flags |= QTN_NOCHANGE as uint32;
            } else {
                node = null_mut();
            }
            *isfind = true;
        }
    }

    node
}

/*
 * Recursive guts of findsubquery(): attempt to replace "ex" with "subs"
 * at the root node, and if we failed to do so, recursively match against
 * child nodes.
 *
 * Delete any void subtrees resulting from the replacement.
 * In the following example '5' is replaced by empty operand:
 *
 *	  AND		->	  6
 *	 /	 \
 *	5	 OR
 *		/  \
 *	   6	5
 */
unsafe fn dofindsubquery(
    mut root: *mut QTNode,
    ex: *mut QTNode,
    subs: *mut QTNode,
    isfind: *mut bool,
) -> *mut QTNode {
    /* since this function recurses, it could be driven to stack overflow. */
    check_stack_depth();

    /* also, since it's a bit expensive, let's check for query cancel. */
    CHECK_FOR_INTERRUPTS();

    /* match at the node itself */
    root = findeq(root, ex, subs, isfind);

    /* unless we matched here, consider matches at child nodes */
    if !root.is_null()
        && ((*root).flags & QTN_NOCHANGE as uint32) == 0
        && (*(*root).valnode).type_ as c_int == QI_OPR
    {
        let mut i: c_int;
        let mut j: c_int = 0;

        /*
         * Any subtrees that are replaced by NULL must be dropped from the
         * tree.
         */
        i = 0;
        while i < (*root).nchild {
            *(*root).child.offset(j as isize) =
                dofindsubquery(*(*root).child.offset(i as isize), ex, subs, isfind);
            if !(*(*root).child.offset(j as isize)).is_null() {
                j += 1;
            }
            i += 1;
        }

        (*root).nchild = j;

        /*
         * If we have just zero or one remaining child node, simplify out this
         * operator node.
         */
        if (*root).nchild == 0 {
            QTNFree(root);
            root = null_mut();
        } else if (*root).nchild == 1 && (*(*root).valnode).qoperator.oper as c_int != OP_NOT {
            let nroot: *mut QTNode = *(*root).child.add(0);

            pfree(root as *mut c_void);
            root = nroot;
        }
    }

    root
}

/*
 * Substitute "subs" for "ex" throughout the QTNode tree at root.
 *
 * If isfind isn't NULL, set *isfind to show whether we made any substitution.
 *
 * Both "root" and "ex" must have been through QTNTernary and QTNSort
 * to ensure reliable matching.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn findsubquery(
    mut root: *mut QTNode,
    ex: *mut QTNode,
    subs: *mut QTNode,
    isfind: *mut bool,
) -> *mut QTNode {
    let mut DidFind: bool = false;

    root = dofindsubquery(root, ex, subs, &raw mut DidFind);

    if !isfind.is_null() {
        *isfind = DidFind;
    }

    root
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsquery_rewrite_query(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(tsquery_rewrite_query);
    let query: TSQuery = PG_GETARG_TSQUERY_COPY(fcinfo, 0);
    let in_: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let mut rewritten: TSQuery = query;
    let outercontext: MemoryContext = CurrentMemoryContext;
    let mut oldcontext: MemoryContext;
    let mut tree: *mut QTNode;
    let buf: *mut c_char;
    let plan: SPIPlanPtr;
    let portal: Portal;
    /* uninitialized in the C; set by each SPI_getbinval() before it is read */
    let mut isnull: bool = false;

    if (*query).size == 0 {
        PG_FREE_IF_COPY(fcinfo, in_, 1);
        return PointerGetDatum(rewritten);
    }

    tree = QT2QTN(GETQUERY(query), GETOPERAND(query));
    QTNTernary(tree);
    QTNSort(tree);

    buf = text_to_cstring(in_);

    SPI_connect();

    plan = SPI_prepare(buf, 0, null_mut());
    if plan.is_null() {
        elog!(ERROR, "SPI_prepare(\"%s\") failed", buf);
    }

    portal = SPI_cursor_open(null_mut(), plan, null_mut(), null_mut(), true);
    if portal.is_null() {
        elog!(ERROR, "SPI_cursor_open(\"%s\") failed", buf);
    }

    SPI_cursor_fetch(portal, true, 100);

    /* TSQUERYOID is an int, converted to Oid by the comparison */
    if SPI_tuptable.is_null()
        || (*(*SPI_tuptable).tupdesc).natts != 2
        || SPI_gettypeid((*SPI_tuptable).tupdesc, 1) != TSQUERYOID as Oid
        || SPI_gettypeid((*SPI_tuptable).tupdesc, 2) != TSQUERYOID as Oid
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("ts_rewrite query must return two tsquery columns")
        );
    }

    while SPI_processed > 0 && !tree.is_null() {
        let mut i: uint64;

        i = 0;
        while i < SPI_processed && !tree.is_null() {
            let qdata: Datum = SPI_getbinval(
                *(*SPI_tuptable).vals.add(i as usize),
                (*SPI_tuptable).tupdesc,
                1,
                &raw mut isnull,
            );
            let sdata: Datum;

            if isnull {
                i += 1;
                continue;
            }

            sdata = SPI_getbinval(
                *(*SPI_tuptable).vals.add(i as usize),
                (*SPI_tuptable).tupdesc,
                2,
                &raw mut isnull,
            );

            if !isnull {
                let qtex: TSQuery = DatumGetTSQuery(qdata);
                let qtsubs: TSQuery = DatumGetTSQuery(sdata);
                let qex: *mut QTNode;
                let mut qsubs: *mut QTNode = null_mut();

                if (*qtex).size == 0 {
                    if qtex != DatumGetPointer(qdata) as TSQuery {
                        pfree(qtex as *mut c_void);
                    }
                    if qtsubs != DatumGetPointer(sdata) as TSQuery {
                        pfree(qtsubs as *mut c_void);
                    }
                    i += 1;
                    continue;
                }

                qex = QT2QTN(GETQUERY(qtex), GETOPERAND(qtex));

                QTNTernary(qex);
                QTNSort(qex);

                if (*qtsubs).size != 0 {
                    qsubs = QT2QTN(GETQUERY(qtsubs), GETOPERAND(qtsubs));
                }

                oldcontext = MemoryContextSwitchTo(outercontext);
                tree = findsubquery(tree, qex, qsubs, null_mut());
                MemoryContextSwitchTo(oldcontext);

                QTNFree(qex);
                if qtex != DatumGetPointer(qdata) as TSQuery {
                    pfree(qtex as *mut c_void);
                }
                QTNFree(qsubs);
                if qtsubs != DatumGetPointer(sdata) as TSQuery {
                    pfree(qtsubs as *mut c_void);
                }

                if !tree.is_null() {
                    /* ready the tree for another pass */
                    /* QTN_NOCHANGE is an int, converted to the uint32 parameter */
                    QTNClearFlags(tree, QTN_NOCHANGE as uint32);
                    QTNTernary(tree);
                    QTNSort(tree);
                }
            }
            i += 1;
        }

        SPI_freetuptable(SPI_tuptable);
        SPI_cursor_fetch(portal, true, 100);
    }

    SPI_freetuptable(SPI_tuptable);
    SPI_cursor_close(portal);
    SPI_freeplan(plan);
    SPI_finish();

    if !tree.is_null() {
        QTNBinary(tree);
        rewritten = QTN2QT(tree);
        QTNFree(tree);
        PG_FREE_IF_COPY(fcinfo, query, 0);
    } else {
        SET_VARSIZE(rewritten, HDRSIZETQ);
        (*rewritten).size = 0;
    }

    pfree(buf as *mut c_void);
    PG_FREE_IF_COPY(fcinfo, in_, 1);
    PointerGetDatum(rewritten)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsquery_rewrite(fcinfo: FunctionCallInfo) -> Datum {
    let query: TSQuery = PG_GETARG_TSQUERY_COPY(fcinfo, 0);
    let ex: TSQuery = PG_GETARG_TSQUERY(fcinfo, 1);
    let subst: TSQuery = PG_GETARG_TSQUERY(fcinfo, 2);
    let mut rewritten: TSQuery = query;
    let mut tree: *mut QTNode;
    let qex: *mut QTNode;
    let mut subs: *mut QTNode = null_mut();

    if (*query).size == 0 || (*ex).size == 0 {
        PG_FREE_IF_COPY(fcinfo, ex, 1);
        PG_FREE_IF_COPY(fcinfo, subst, 2);
        return PointerGetDatum(rewritten);
    }

    tree = QT2QTN(GETQUERY(query), GETOPERAND(query));
    QTNTernary(tree);
    QTNSort(tree);

    qex = QT2QTN(GETQUERY(ex), GETOPERAND(ex));
    QTNTernary(qex);
    QTNSort(qex);

    if (*subst).size != 0 {
        subs = QT2QTN(GETQUERY(subst), GETOPERAND(subst));
    }

    tree = findsubquery(tree, qex, subs, null_mut());

    QTNFree(qex);
    QTNFree(subs);

    if tree.is_null() {
        SET_VARSIZE(rewritten, HDRSIZETQ);
        (*rewritten).size = 0;
        PG_FREE_IF_COPY(fcinfo, ex, 1);
        PG_FREE_IF_COPY(fcinfo, subst, 2);
        return PointerGetDatum(rewritten);
    } else {
        QTNBinary(tree);
        rewritten = QTN2QT(tree);
        QTNFree(tree);
    }

    PG_FREE_IF_COPY(fcinfo, query, 0);
    PG_FREE_IF_COPY(fcinfo, ex, 1);
    PG_FREE_IF_COPY(fcinfo, subst, 2);
    PointerGetDatum(rewritten)
}
