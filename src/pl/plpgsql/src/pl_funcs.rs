/*-------------------------------------------------------------------------
 *
 * pl_funcs.c		- Misc functions for the PL/pgSQL
 *			  procedural language
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/pl/plpgsql/src/pl_funcs.c
 *
 * Ported from pl_funcs.c.
 *
 * Port notes.
 *
 * The two file-level statics, ns_top and dump_indent, are private statics.
 * The functions plpgsql.h declares keep their C names and are reached by
 * the module's remaining C (pl_comp.c, pl_exec.c, pl_gram.c); exports.txt
 * lists the two that plpgsql.h marks PGDLLEXPORT (plpgsql_ns_lookup,
 * plpgsql_stmt_typename) and hides the rest.
 *
 * printf() is port.h's pg_printf(), as in the C: the twin printf! checks
 * each format against its arguments.  fflush(stdout) is the C library's.
 *
 * The statement walker's callbacks are passed by address, so they are
 * `unsafe extern "C" fn`s with the C's own parameter types; the C's macro
 * plpgsql_statement_tree_walker(), which casts them to the walker's
 * callback types, is a private generic function doing the same cast
 * (port/RULES.md, section 3).
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{offset_of, transmute};
use core::ptr::null_mut;

use pg_sys::libc::{fflush, stdout, strcmp, strcpy, strlen};
use pg_sys::*;

use crate::plpgsql::*;
use crate::plpgsql::{TEXTDOMAIN, elog, pg_check_decl};

pg_check_decl!(plpgsql_ns_init());
pg_check_decl!(plpgsql_ns_push(_, _));
pg_check_decl!(plpgsql_ns_pop());
pg_check_decl!(plpgsql_ns_top());
pg_check_decl!(plpgsql_ns_additem(_, _, _));
pg_check_decl!(plpgsql_ns_lookup(_, _, _, _, _, _));
pg_check_decl!(plpgsql_ns_lookup_label(_, _));
pg_check_decl!(plpgsql_ns_find_nearest_loop(_));
pg_check_decl!(plpgsql_stmt_typename(_));
pg_check_decl!(plpgsql_getdiag_kindname(_));
pg_check_decl!(plpgsql_mark_local_assignment_targets(_));
pg_check_decl!(plpgsql_free_function_memory(_));
pg_check_decl!(plpgsql_delete_callback(_));
pg_check_decl!(plpgsql_dumptree(_));

/* ----------
 * Local variables for namespace handling
 *
 * The namespace structure actually forms a tree, of which only one linear
 * list or "chain" (from the youngest item to the root) is accessible from
 * any one plpgsql statement.  During initial parsing of a function, ns_top
 * points to the youngest item accessible from the block currently being
 * parsed.  We store the entire tree, however, since at runtime we will need
 * to access the chain that's relevant to any one statement.
 *
 * Block boundaries in the namespace chain are marked by PLPGSQL_NSTYPE_LABEL
 * items.
 * ----------
 */
static mut ns_top: *mut PLpgSQL_nsitem = null_mut();

/* ----------
 * plpgsql_ns_init			Initialize namespace processing for a new function
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_ns_init() {
    ns_top = null_mut();
}

/* ----------
 * plpgsql_ns_push			Create a new namespace level
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_ns_push(mut label: *const c_char, label_type: PLpgSQL_label_type) {
    if label.is_null() {
        label = c"".as_ptr();
    }
    plpgsql_ns_additem(PLPGSQL_NSTYPE_LABEL, label_type as c_int, label);
}

/* ----------
 * plpgsql_ns_pop			Pop entries back to (and including) the last label
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_ns_pop() {
    Assert!(!ns_top.is_null());
    while (*ns_top).itemtype != PLPGSQL_NSTYPE_LABEL {
        ns_top = (*ns_top).prev;
    }
    ns_top = (*ns_top).prev;
}

/* ----------
 * plpgsql_ns_top			Fetch the current namespace chain end
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_ns_top() -> *mut PLpgSQL_nsitem {
    return ns_top;
}

/* ----------
 * plpgsql_ns_additem		Add an item to the current namespace chain
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_ns_additem(
    itemtype: PLpgSQL_nsitem_type,
    itemno: c_int,
    name: *const c_char,
) {
    let nse: *mut PLpgSQL_nsitem;

    Assert!(!name.is_null());
    /* first item added must be a label */
    Assert!(!ns_top.is_null() || itemtype == PLPGSQL_NSTYPE_LABEL);

    nse = palloc(
        offset_of!(PLpgSQL_nsitem, name)
            .wrapping_add(strlen(name))
            .wrapping_add(1),
    ) as *mut PLpgSQL_nsitem;
    (*nse).itemtype = itemtype;
    (*nse).itemno = itemno;
    (*nse).prev = ns_top;
    strcpy((&raw mut (*nse).name).cast::<c_char>(), name);
    ns_top = nse;
}

/* ----------
 * plpgsql_ns_lookup		Lookup an identifier in the given namespace chain
 *
 * Note that this only searches for variables, not labels.
 *
 * If localmode is true, only the topmost block level is searched.
 *
 * name1 must be non-NULL.  Pass NULL for name2 and/or name3 if parsing a name
 * with fewer than three components.
 *
 * If names_used isn't NULL, *names_used receives the number of names
 * matched: 0 if no match, 1 if name1 matched an unqualified variable name,
 * 2 if name1 and name2 matched a block label + variable name.
 *
 * Note that name3 is never directly matched to anything.  However, if it
 * isn't NULL, we will disregard qualified matches to scalar variables.
 * Similarly, if name2 isn't NULL, we disregard unqualified matches to
 * scalar variables.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_ns_lookup(
    mut ns_cur: *mut PLpgSQL_nsitem,
    localmode: bool,
    name1: *const c_char,
    name2: *const c_char,
    name3: *const c_char,
    names_used: *mut c_int,
) -> *mut PLpgSQL_nsitem {
    /* Outer loop iterates once per block level in the namespace chain */
    while !ns_cur.is_null() {
        let mut nsitem: *mut PLpgSQL_nsitem;

        /* Check this level for unqualified match to variable name */
        nsitem = ns_cur;
        while (*nsitem).itemtype != PLPGSQL_NSTYPE_LABEL {
            if strcmp((&raw const (*nsitem).name).cast::<c_char>(), name1) == 0 {
                if name2.is_null() || (*nsitem).itemtype != PLPGSQL_NSTYPE_VAR {
                    if !names_used.is_null() {
                        *names_used = 1;
                    }
                    return nsitem;
                }
            }
            nsitem = (*nsitem).prev;
        }

        /* Check this level for qualified match to variable name */
        if !name2.is_null() && strcmp((&raw const (*nsitem).name).cast::<c_char>(), name1) == 0 {
            nsitem = ns_cur;
            while (*nsitem).itemtype != PLPGSQL_NSTYPE_LABEL {
                if strcmp((&raw const (*nsitem).name).cast::<c_char>(), name2) == 0 {
                    if name3.is_null() || (*nsitem).itemtype != PLPGSQL_NSTYPE_VAR {
                        if !names_used.is_null() {
                            *names_used = 2;
                        }
                        return nsitem;
                    }
                }
                nsitem = (*nsitem).prev;
            }
        }

        if localmode {
            break; /* do not look into upper levels */
        }

        ns_cur = (*nsitem).prev;
    }

    /* This is just to suppress possibly-uninitialized-variable warnings */
    if !names_used.is_null() {
        *names_used = 0;
    }
    return null_mut(); /* No match found */
}

/* ----------
 * plpgsql_ns_lookup_label		Lookup a label in the given namespace chain
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_ns_lookup_label(
    mut ns_cur: *mut PLpgSQL_nsitem,
    name: *const c_char,
) -> *mut PLpgSQL_nsitem {
    while !ns_cur.is_null() {
        if (*ns_cur).itemtype == PLPGSQL_NSTYPE_LABEL
            && strcmp((&raw const (*ns_cur).name).cast::<c_char>(), name) == 0
        {
            return ns_cur;
        }
        ns_cur = (*ns_cur).prev;
    }

    return null_mut(); /* label not found */
}

/* ----------
 * plpgsql_ns_find_nearest_loop		Find innermost loop label in namespace chain
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_ns_find_nearest_loop(
    mut ns_cur: *mut PLpgSQL_nsitem,
) -> *mut PLpgSQL_nsitem {
    while !ns_cur.is_null() {
        if (*ns_cur).itemtype == PLPGSQL_NSTYPE_LABEL
            && (*ns_cur).itemno == PLPGSQL_LABEL_LOOP as c_int
        {
            return ns_cur;
        }
        ns_cur = (*ns_cur).prev;
    }

    return null_mut(); /* no loop found */
}

/*
 * Statement type as a string, for use in error messages etc.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_stmt_typename(stmt: *mut PLpgSQL_stmt) -> *const c_char {
    match (*stmt).cmd_type {
        PLPGSQL_STMT_BLOCK => {
            return dgettext(TEXTDOMAIN.as_ptr(), c"statement block".as_ptr());
        }
        PLPGSQL_STMT_ASSIGN => {
            return dgettext(TEXTDOMAIN.as_ptr(), c"assignment".as_ptr());
        }
        PLPGSQL_STMT_IF => {
            return c"IF".as_ptr();
        }
        PLPGSQL_STMT_CASE => {
            return c"CASE".as_ptr();
        }
        PLPGSQL_STMT_LOOP => {
            return c"LOOP".as_ptr();
        }
        PLPGSQL_STMT_WHILE => {
            return c"WHILE".as_ptr();
        }
        PLPGSQL_STMT_FORI => {
            return dgettext(
                TEXTDOMAIN.as_ptr(),
                c"FOR with integer loop variable".as_ptr(),
            );
        }
        PLPGSQL_STMT_FORS => {
            return dgettext(TEXTDOMAIN.as_ptr(), c"FOR over SELECT rows".as_ptr());
        }
        PLPGSQL_STMT_FORC => {
            return dgettext(TEXTDOMAIN.as_ptr(), c"FOR over cursor".as_ptr());
        }
        PLPGSQL_STMT_FOREACH_A => {
            return dgettext(TEXTDOMAIN.as_ptr(), c"FOREACH over array".as_ptr());
        }
        PLPGSQL_STMT_EXIT => {
            return if (*(stmt as *mut PLpgSQL_stmt_exit)).is_exit {
                c"EXIT".as_ptr()
            } else {
                c"CONTINUE".as_ptr()
            };
        }
        PLPGSQL_STMT_RETURN => {
            return c"RETURN".as_ptr();
        }
        PLPGSQL_STMT_RETURN_NEXT => {
            return c"RETURN NEXT".as_ptr();
        }
        PLPGSQL_STMT_RETURN_QUERY => {
            return c"RETURN QUERY".as_ptr();
        }
        PLPGSQL_STMT_RAISE => {
            return c"RAISE".as_ptr();
        }
        PLPGSQL_STMT_ASSERT => {
            return c"ASSERT".as_ptr();
        }
        PLPGSQL_STMT_EXECSQL => {
            return dgettext(TEXTDOMAIN.as_ptr(), c"SQL statement".as_ptr());
        }
        PLPGSQL_STMT_DYNEXECUTE => {
            return c"EXECUTE".as_ptr();
        }
        PLPGSQL_STMT_DYNFORS => {
            return dgettext(TEXTDOMAIN.as_ptr(), c"FOR over EXECUTE statement".as_ptr());
        }
        PLPGSQL_STMT_GETDIAG => {
            return if (*(stmt as *mut PLpgSQL_stmt_getdiag)).is_stacked {
                c"GET STACKED DIAGNOSTICS".as_ptr()
            } else {
                c"GET DIAGNOSTICS".as_ptr()
            };
        }
        PLPGSQL_STMT_OPEN => {
            return c"OPEN".as_ptr();
        }
        PLPGSQL_STMT_FETCH => {
            return if (*(stmt as *mut PLpgSQL_stmt_fetch)).is_move {
                c"MOVE".as_ptr()
            } else {
                c"FETCH".as_ptr()
            };
        }
        PLPGSQL_STMT_CLOSE => {
            return c"CLOSE".as_ptr();
        }
        PLPGSQL_STMT_PERFORM => {
            return c"PERFORM".as_ptr();
        }
        PLPGSQL_STMT_CALL => {
            return if (*(stmt as *mut PLpgSQL_stmt_call)).is_call {
                c"CALL".as_ptr()
            } else {
                c"DO".as_ptr()
            };
        }
        PLPGSQL_STMT_COMMIT => {
            return c"COMMIT".as_ptr();
        }
        PLPGSQL_STMT_ROLLBACK => {
            return c"ROLLBACK".as_ptr();
        }
        _ => {}
    }

    return c"unknown".as_ptr();
}

/*
 * GET DIAGNOSTICS item name as a string, for use in error messages etc.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_getdiag_kindname(kind: PLpgSQL_getdiag_kind) -> *const c_char {
    match kind {
        PLPGSQL_GETDIAG_ROW_COUNT => {
            return c"ROW_COUNT".as_ptr();
        }
        PLPGSQL_GETDIAG_ROUTINE_OID => {
            return c"PG_ROUTINE_OID".as_ptr();
        }
        PLPGSQL_GETDIAG_CONTEXT => {
            return c"PG_CONTEXT".as_ptr();
        }
        PLPGSQL_GETDIAG_ERROR_CONTEXT => {
            return c"PG_EXCEPTION_CONTEXT".as_ptr();
        }
        PLPGSQL_GETDIAG_ERROR_DETAIL => {
            return c"PG_EXCEPTION_DETAIL".as_ptr();
        }
        PLPGSQL_GETDIAG_ERROR_HINT => {
            return c"PG_EXCEPTION_HINT".as_ptr();
        }
        PLPGSQL_GETDIAG_RETURNED_SQLSTATE => {
            return c"RETURNED_SQLSTATE".as_ptr();
        }
        PLPGSQL_GETDIAG_COLUMN_NAME => {
            return c"COLUMN_NAME".as_ptr();
        }
        PLPGSQL_GETDIAG_CONSTRAINT_NAME => {
            return c"CONSTRAINT_NAME".as_ptr();
        }
        PLPGSQL_GETDIAG_DATATYPE_NAME => {
            return c"PG_DATATYPE_NAME".as_ptr();
        }
        PLPGSQL_GETDIAG_MESSAGE_TEXT => {
            return c"MESSAGE_TEXT".as_ptr();
        }
        PLPGSQL_GETDIAG_TABLE_NAME => {
            return c"TABLE_NAME".as_ptr();
        }
        PLPGSQL_GETDIAG_SCHEMA_NAME => {
            return c"SCHEMA_NAME".as_ptr();
        }
        _ => {}
    }

    return c"unknown".as_ptr();
}

/**********************************************************************
 * Support for recursing through a PL/pgSQL statement tree
 *
 * The point of this code is to encapsulate knowledge of where the
 * sub-statements and expressions are in a statement tree, avoiding
 * duplication of code.  The caller supplies two callbacks, one to
 * be invoked on statements and one to be invoked on expressions.
 * (The recursion should be started by invoking the statement callback
 * on function->action.)  The statement callback should do any
 * statement-type-specific action it needs, then recurse by calling
 * plpgsql_statement_tree_walker().  The expression callback can be a
 * no-op if no per-expression behavior is needed.
 **********************************************************************/
type plpgsql_stmt_walker_callback =
    Option<unsafe extern "C" fn(stmt: *mut PLpgSQL_stmt, context: *mut c_void)>;
type plpgsql_expr_walker_callback =
    Option<unsafe extern "C" fn(expr: *mut PLpgSQL_expr, context: *mut c_void)>;

/*
 * As in nodeFuncs.h, we respectfully decline to support the C standard's
 * position that a pointer to struct is incompatible with "void *".  Instead,
 * silence related compiler warnings using casts in this macro wrapper.
 */
/*
 * #define plpgsql_statement_tree_walker(s, sw, ew, c) \
 *	plpgsql_statement_tree_walker_impl(s, (plpgsql_stmt_walker_callback) (sw), \
 *									   (plpgsql_expr_walker_callback) (ew), c)
 *
 * The two callbacks take the same context type T, which is what each call
 * of the C passes them (Bitmapset * for mark_stmt and mark_expr, void *
 * for free_stmt and free_expr); the casts change only what that pointer
 * parameter points to (port/RULES.md, section 3).
 */
#[inline(always)]
unsafe fn plpgsql_statement_tree_walker<T>(
    s: *mut PLpgSQL_stmt,
    sw: unsafe extern "C" fn(*mut PLpgSQL_stmt, *mut T),
    ew: unsafe extern "C" fn(*mut PLpgSQL_expr, *mut T),
    c: *mut T,
) {
    plpgsql_statement_tree_walker_impl(
        s,
        /* (plpgsql_stmt_walker_callback) (sw) */
        transmute::<unsafe extern "C" fn(*mut PLpgSQL_stmt, *mut T), plpgsql_stmt_walker_callback>(
            sw,
        ),
        /* (plpgsql_expr_walker_callback) (ew) */
        transmute::<unsafe extern "C" fn(*mut PLpgSQL_expr, *mut T), plpgsql_expr_walker_callback>(
            ew,
        ),
        c.cast::<c_void>(),
    );
}

unsafe fn plpgsql_statement_tree_walker_impl(
    stmt: *mut PLpgSQL_stmt,
    stmt_callback: plpgsql_stmt_walker_callback,
    expr_callback: plpgsql_expr_walker_callback,
    context: *mut c_void,
) {
    pg_func!(plpgsql_statement_tree_walker_impl);

    /*
     * #define S_WALK(st) stmt_callback(st, context)
     * #define E_WALK(ex) expr_callback(ex, context)
     * #define S_LIST_WALK(lst) foreach_ptr(PLpgSQL_stmt, st, lst) S_WALK(st)
     * #define E_LIST_WALK(lst) foreach_ptr(PLpgSQL_expr, ex, lst) E_WALK(ex)
     */
    let S_WALK = |st: *mut PLpgSQL_stmt| stmt_callback.unwrap_unchecked()(st, context);
    let E_WALK = |ex: *mut PLpgSQL_expr| expr_callback.unwrap_unchecked()(ex, context);
    let S_LIST_WALK = |lst: *mut List| {
        foreach_ptr!(PLpgSQL_stmt, st, st__state, lst, {
            S_WALK(st);
        });
    };
    let E_LIST_WALK = |lst: *mut List| {
        foreach_ptr!(PLpgSQL_expr, ex, ex__state, lst, {
            E_WALK(ex);
        });
    };

    match (*stmt).cmd_type {
        PLPGSQL_STMT_BLOCK => {
            let bstmt: *mut PLpgSQL_stmt_block = stmt as *mut PLpgSQL_stmt_block;

            S_LIST_WALK((*bstmt).body);
            if !(*bstmt).exceptions.is_null() {
                foreach_ptr!(
                    PLpgSQL_exception,
                    exc,
                    exc__state,
                    (*(*bstmt).exceptions).exc_list,
                    {
                        /* conditions list has no interesting sub-structure */
                        S_LIST_WALK((*exc).action);
                    }
                );
            }
        }
        PLPGSQL_STMT_ASSIGN => {
            let astmt: *mut PLpgSQL_stmt_assign = stmt as *mut PLpgSQL_stmt_assign;

            E_WALK((*astmt).expr);
        }
        PLPGSQL_STMT_IF => {
            let ifstmt: *mut PLpgSQL_stmt_if = stmt as *mut PLpgSQL_stmt_if;

            E_WALK((*ifstmt).cond);
            S_LIST_WALK((*ifstmt).then_body);
            foreach_ptr!(PLpgSQL_if_elsif, elif, elif__state, (*ifstmt).elsif_list, {
                E_WALK((*elif).cond);
                S_LIST_WALK((*elif).stmts);
            });
            S_LIST_WALK((*ifstmt).else_body);
        }
        PLPGSQL_STMT_CASE => {
            let cstmt: *mut PLpgSQL_stmt_case = stmt as *mut PLpgSQL_stmt_case;

            E_WALK((*cstmt).t_expr);
            foreach_ptr!(
                PLpgSQL_case_when,
                cwt,
                cwt__state,
                (*cstmt).case_when_list,
                {
                    E_WALK((*cwt).expr);
                    S_LIST_WALK((*cwt).stmts);
                }
            );
            S_LIST_WALK((*cstmt).else_stmts);
        }
        PLPGSQL_STMT_LOOP => {
            let lstmt: *mut PLpgSQL_stmt_loop = stmt as *mut PLpgSQL_stmt_loop;

            S_LIST_WALK((*lstmt).body);
        }
        PLPGSQL_STMT_WHILE => {
            let wstmt: *mut PLpgSQL_stmt_while = stmt as *mut PLpgSQL_stmt_while;

            E_WALK((*wstmt).cond);
            S_LIST_WALK((*wstmt).body);
        }
        PLPGSQL_STMT_FORI => {
            let fori: *mut PLpgSQL_stmt_fori = stmt as *mut PLpgSQL_stmt_fori;

            E_WALK((*fori).lower);
            E_WALK((*fori).upper);
            E_WALK((*fori).step);
            S_LIST_WALK((*fori).body);
        }
        PLPGSQL_STMT_FORS => {
            let fors: *mut PLpgSQL_stmt_fors = stmt as *mut PLpgSQL_stmt_fors;

            S_LIST_WALK((*fors).body);
            E_WALK((*fors).query);
        }
        PLPGSQL_STMT_FORC => {
            let forc: *mut PLpgSQL_stmt_forc = stmt as *mut PLpgSQL_stmt_forc;

            S_LIST_WALK((*forc).body);
            E_WALK((*forc).argquery);
        }
        PLPGSQL_STMT_FOREACH_A => {
            let fstmt: *mut PLpgSQL_stmt_foreach_a = stmt as *mut PLpgSQL_stmt_foreach_a;

            E_WALK((*fstmt).expr);
            S_LIST_WALK((*fstmt).body);
        }
        PLPGSQL_STMT_EXIT => {
            let estmt: *mut PLpgSQL_stmt_exit = stmt as *mut PLpgSQL_stmt_exit;

            E_WALK((*estmt).cond);
        }
        PLPGSQL_STMT_RETURN => {
            let rstmt: *mut PLpgSQL_stmt_return = stmt as *mut PLpgSQL_stmt_return;

            E_WALK((*rstmt).expr);
        }
        PLPGSQL_STMT_RETURN_NEXT => {
            let rstmt: *mut PLpgSQL_stmt_return_next = stmt as *mut PLpgSQL_stmt_return_next;

            E_WALK((*rstmt).expr);
        }
        PLPGSQL_STMT_RETURN_QUERY => {
            let rstmt: *mut PLpgSQL_stmt_return_query = stmt as *mut PLpgSQL_stmt_return_query;

            E_WALK((*rstmt).query);
            E_WALK((*rstmt).dynquery);
            E_LIST_WALK((*rstmt).params);
        }
        PLPGSQL_STMT_RAISE => {
            let rstmt: *mut PLpgSQL_stmt_raise = stmt as *mut PLpgSQL_stmt_raise;

            E_LIST_WALK((*rstmt).params);
            foreach_ptr!(PLpgSQL_raise_option, opt, opt__state, (*rstmt).options, {
                E_WALK((*opt).expr);
            });
        }
        PLPGSQL_STMT_ASSERT => {
            let astmt: *mut PLpgSQL_stmt_assert = stmt as *mut PLpgSQL_stmt_assert;

            E_WALK((*astmt).cond);
            E_WALK((*astmt).message);
        }
        PLPGSQL_STMT_EXECSQL => {
            let xstmt: *mut PLpgSQL_stmt_execsql = stmt as *mut PLpgSQL_stmt_execsql;

            E_WALK((*xstmt).sqlstmt);
        }
        PLPGSQL_STMT_DYNEXECUTE => {
            let dstmt: *mut PLpgSQL_stmt_dynexecute = stmt as *mut PLpgSQL_stmt_dynexecute;

            E_WALK((*dstmt).query);
            E_LIST_WALK((*dstmt).params);
        }
        PLPGSQL_STMT_DYNFORS => {
            let dstmt: *mut PLpgSQL_stmt_dynfors = stmt as *mut PLpgSQL_stmt_dynfors;

            S_LIST_WALK((*dstmt).body);
            E_WALK((*dstmt).query);
            E_LIST_WALK((*dstmt).params);
        }
        PLPGSQL_STMT_GETDIAG => { /* no interesting sub-structure */ }
        PLPGSQL_STMT_OPEN => {
            let ostmt: *mut PLpgSQL_stmt_open = stmt as *mut PLpgSQL_stmt_open;

            E_WALK((*ostmt).argquery);
            E_WALK((*ostmt).query);
            E_WALK((*ostmt).dynquery);
            E_LIST_WALK((*ostmt).params);
        }
        PLPGSQL_STMT_FETCH => {
            let fstmt: *mut PLpgSQL_stmt_fetch = stmt as *mut PLpgSQL_stmt_fetch;

            E_WALK((*fstmt).expr);
        }
        PLPGSQL_STMT_CLOSE => { /* no interesting sub-structure */ }
        PLPGSQL_STMT_PERFORM => {
            let pstmt: *mut PLpgSQL_stmt_perform = stmt as *mut PLpgSQL_stmt_perform;

            E_WALK((*pstmt).expr);
        }
        PLPGSQL_STMT_CALL => {
            let cstmt: *mut PLpgSQL_stmt_call = stmt as *mut PLpgSQL_stmt_call;

            E_WALK((*cstmt).expr);
        }
        PLPGSQL_STMT_COMMIT | PLPGSQL_STMT_ROLLBACK => { /* no interesting sub-structure */ }
        _ => {
            elog!(
                ERROR,
                "unrecognized cmd_type: %d",
                (*stmt).cmd_type as c_int
            );
        }
    }
}

/**********************************************************************
 * Mark assignment source expressions that have local target variables,
 * that is, the target variable is declared within the exception block
 * most closely containing the assignment itself.  (Such target variables
 * need not be preserved if the assignment's source expression raises an
 * error, since the variable will no longer be accessible afterwards.
 * Detecting this allows better optimization.)
 *
 * This code need not be called if the plpgsql function contains no exception
 * blocks, because mark_expr_as_assignment_source will have set all the flags
 * to true already.  Also, we need not reconsider default-value expressions
 * for variables, because variable declarations are necessarily within the
 * nearest exception block.  (In DECLARE ... BEGIN ... EXCEPTION ... END, the
 * variable initializations are done before entering the exception scope.)
 *
 * Within the recursion, local_dnos is a Bitmapset of dnos of variables
 * known to be declared within the current exception level.
 **********************************************************************/

unsafe extern "C" fn mark_stmt(stmt: *mut PLpgSQL_stmt, mut local_dnos: *mut Bitmapset) {
    if stmt.is_null() {
        return;
    }
    if (*stmt).cmd_type == PLPGSQL_STMT_BLOCK {
        let block: *mut PLpgSQL_stmt_block = stmt as *mut PLpgSQL_stmt_block;

        if !(*block).exceptions.is_null() {
            /*
             * The block creates a new exception scope, so variables declared
             * at outer levels are nonlocal.  For that matter, so are any
             * variables declared in the block's DECLARE section.  Hence, we
             * must pass down empty local_dnos.
             */
            plpgsql_statement_tree_walker(stmt, mark_stmt, mark_expr, null_mut());
        } else {
            /*
             * Otherwise, the block does not create a new exception scope, and
             * any variables it declares can also be considered local within
             * it.  Note that only initializable datum types (VAR, REC) are
             * included in initvarnos; but that's sufficient for our purposes.
             */
            local_dnos = bms_copy(local_dnos);
            let mut i: c_int = 0;
            while i < (*block).n_initvars {
                local_dnos = bms_add_member(local_dnos, *(*block).initvarnos.offset(i as isize));
                i += 1;
            }
            plpgsql_statement_tree_walker(stmt, mark_stmt, mark_expr, local_dnos);
            bms_free(local_dnos);
        }
    } else {
        plpgsql_statement_tree_walker(stmt, mark_stmt, mark_expr, local_dnos);
    }
}

unsafe extern "C" fn mark_expr(expr: *mut PLpgSQL_expr, local_dnos: *mut Bitmapset) {
    /*
     * If this expression has an assignment target, check whether the target
     * is local, and mark the expression accordingly.
     */
    if !expr.is_null() && (*expr).target_param >= 0 {
        (*expr).target_is_local = bms_is_member((*expr).target_param, local_dnos);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_mark_local_assignment_targets(func: *mut PLpgSQL_function) {
    let mut local_dnos: *mut Bitmapset;

    /* Function parameters can be treated as local targets at outer level */
    local_dnos = null_mut();
    let mut i: c_int = 0;
    while i < (*func).fn_nargs {
        local_dnos = bms_add_member(
            local_dnos,
            *(&raw const (*func).fn_argvarnos)
                .cast::<c_int>()
                .offset(i as isize),
        );
        i += 1;
    }
    mark_stmt((*func).action as *mut PLpgSQL_stmt, local_dnos);
    bms_free(local_dnos);
}

/**********************************************************************
 * Release memory when a PL/pgSQL function is no longer needed
 *
 * This code only needs to deal with cleaning up PLpgSQL_expr nodes,
 * which may contain references to saved SPI Plans that must be freed.
 * The function tree itself, along with subsidiary data, is freed in
 * one swoop by freeing the function's permanent memory context.
 **********************************************************************/

unsafe extern "C" fn free_stmt(stmt: *mut PLpgSQL_stmt, context: *mut c_void) {
    let _ = context;
    if stmt.is_null() {
        return;
    }
    plpgsql_statement_tree_walker(stmt, free_stmt, free_expr, null_mut());
}

unsafe extern "C" fn free_expr(expr: *mut PLpgSQL_expr, context: *mut c_void) {
    let _ = context;
    if !expr.is_null() && !(*expr).plan.is_null() {
        SPI_freeplan((*expr).plan);
        (*expr).plan = null_mut();
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_free_function_memory(func: *mut PLpgSQL_function) {
    pg_func!(plpgsql_free_function_memory);
    let mut i: c_int;

    /* Better not call this on an in-use function */
    Assert!((*func).cfunc.use_count == 0);

    /* Release plans associated with variable declarations */
    i = 0;
    while i < (*func).ndatums {
        let d: *mut PLpgSQL_datum = *(*func).datums.offset(i as isize);

        match (*d).dtype {
            PLPGSQL_DTYPE_VAR | PLPGSQL_DTYPE_PROMISE => {
                let var: *mut PLpgSQL_var = d as *mut PLpgSQL_var;

                free_expr((*var).default_val, null_mut());
                free_expr((*var).cursor_explicit_expr, null_mut());
            }
            PLPGSQL_DTYPE_ROW => {}
            PLPGSQL_DTYPE_REC => {
                let rec: *mut PLpgSQL_rec = d as *mut PLpgSQL_rec;

                free_expr((*rec).default_val, null_mut());
            }
            PLPGSQL_DTYPE_RECFIELD => {}
            _ => {
                elog!(ERROR, "unrecognized data type: %d", (*d).dtype as c_int);
            }
        }
        i += 1;
    }
    (*func).ndatums = 0;

    /* Release plans in statement tree */
    free_stmt((*func).action as *mut PLpgSQL_stmt, null_mut());
    (*func).action = null_mut();

    /*
     * And finally, release all memory except the PLpgSQL_function struct
     * itself (which has to be kept around because there may be multiple
     * fn_extra pointers to it).
     */
    if !(*func).fn_cxt.is_null() {
        MemoryContextDelete((*func).fn_cxt);
    }
    (*func).fn_cxt = null_mut();
}

/* Deletion callback used by funccache.c */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_delete_callback(cfunc: *mut CachedFunction) {
    plpgsql_free_function_memory(cfunc as *mut PLpgSQL_function);
}

/**********************************************************************
 * Debug functions for analyzing the compiled code
 *
 * Sadly, there doesn't seem to be any way to let plpgsql_statement_tree_walker
 * bear some of the burden for this.
 **********************************************************************/
static mut dump_indent: c_int = 0; /* no initializer in the C */

unsafe fn dump_ind() {
    let mut i: c_int;

    i = 0;
    while i < dump_indent {
        printf!(" ");
        i += 1;
    }
}

unsafe fn dump_stmt(stmt: *mut PLpgSQL_stmt) {
    pg_func!(dump_stmt);
    printf!("%3d:", (*stmt).lineno);
    match (*stmt).cmd_type {
        PLPGSQL_STMT_BLOCK => {
            dump_block(stmt as *mut PLpgSQL_stmt_block);
        }
        PLPGSQL_STMT_ASSIGN => {
            dump_assign(stmt as *mut PLpgSQL_stmt_assign);
        }
        PLPGSQL_STMT_IF => {
            dump_if(stmt as *mut PLpgSQL_stmt_if);
        }
        PLPGSQL_STMT_CASE => {
            dump_case(stmt as *mut PLpgSQL_stmt_case);
        }
        PLPGSQL_STMT_LOOP => {
            dump_loop(stmt as *mut PLpgSQL_stmt_loop);
        }
        PLPGSQL_STMT_WHILE => {
            dump_while(stmt as *mut PLpgSQL_stmt_while);
        }
        PLPGSQL_STMT_FORI => {
            dump_fori(stmt as *mut PLpgSQL_stmt_fori);
        }
        PLPGSQL_STMT_FORS => {
            dump_fors(stmt as *mut PLpgSQL_stmt_fors);
        }
        PLPGSQL_STMT_FORC => {
            dump_forc(stmt as *mut PLpgSQL_stmt_forc);
        }
        PLPGSQL_STMT_FOREACH_A => {
            dump_foreach_a(stmt as *mut PLpgSQL_stmt_foreach_a);
        }
        PLPGSQL_STMT_EXIT => {
            dump_exit(stmt as *mut PLpgSQL_stmt_exit);
        }
        PLPGSQL_STMT_RETURN => {
            dump_return(stmt as *mut PLpgSQL_stmt_return);
        }
        PLPGSQL_STMT_RETURN_NEXT => {
            dump_return_next(stmt as *mut PLpgSQL_stmt_return_next);
        }
        PLPGSQL_STMT_RETURN_QUERY => {
            dump_return_query(stmt as *mut PLpgSQL_stmt_return_query);
        }
        PLPGSQL_STMT_RAISE => {
            dump_raise(stmt as *mut PLpgSQL_stmt_raise);
        }
        PLPGSQL_STMT_ASSERT => {
            dump_assert(stmt as *mut PLpgSQL_stmt_assert);
        }
        PLPGSQL_STMT_EXECSQL => {
            dump_execsql(stmt as *mut PLpgSQL_stmt_execsql);
        }
        PLPGSQL_STMT_DYNEXECUTE => {
            dump_dynexecute(stmt as *mut PLpgSQL_stmt_dynexecute);
        }
        PLPGSQL_STMT_DYNFORS => {
            dump_dynfors(stmt as *mut PLpgSQL_stmt_dynfors);
        }
        PLPGSQL_STMT_GETDIAG => {
            dump_getdiag(stmt as *mut PLpgSQL_stmt_getdiag);
        }
        PLPGSQL_STMT_OPEN => {
            dump_open(stmt as *mut PLpgSQL_stmt_open);
        }
        PLPGSQL_STMT_FETCH => {
            dump_fetch(stmt as *mut PLpgSQL_stmt_fetch);
        }
        PLPGSQL_STMT_CLOSE => {
            dump_close(stmt as *mut PLpgSQL_stmt_close);
        }
        PLPGSQL_STMT_PERFORM => {
            dump_perform(stmt as *mut PLpgSQL_stmt_perform);
        }
        PLPGSQL_STMT_CALL => {
            dump_call(stmt as *mut PLpgSQL_stmt_call);
        }
        PLPGSQL_STMT_COMMIT => {
            dump_commit(stmt as *mut PLpgSQL_stmt_commit);
        }
        PLPGSQL_STMT_ROLLBACK => {
            dump_rollback(stmt as *mut PLpgSQL_stmt_rollback);
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized cmd_type: %d",
                (*stmt).cmd_type as c_int
            );
        }
    }
}

unsafe fn dump_stmts(stmts: *mut List) {
    let mut s: *mut ListCell;

    dump_indent += 2;
    foreach!(s, stmts, {
        dump_stmt(*lfirst(s) as *mut PLpgSQL_stmt);
    });
    dump_indent -= 2;
}

unsafe fn dump_block(block: *mut PLpgSQL_stmt_block) {
    let name: *mut c_char;

    if (*block).label.is_null() {
        name = c"*unnamed*".as_ptr() as *mut c_char;
    } else {
        name = (*block).label;
    }

    dump_ind();
    printf!("BLOCK <<%s>>\n", name);

    dump_stmts((*block).body);

    if !(*block).exceptions.is_null() {
        let mut e: *mut ListCell;

        foreach!(e, (*(*block).exceptions).exc_list, {
            let exc: *mut PLpgSQL_exception = *lfirst(e) as *mut PLpgSQL_exception;
            let mut cond: *mut PLpgSQL_condition;

            dump_ind();
            printf!("    EXCEPTION WHEN ");
            cond = (*exc).conditions;
            while !cond.is_null() {
                if cond != (*exc).conditions {
                    printf!(" OR ");
                }
                printf!("%s", (*cond).condname);
                cond = (*cond).next;
            }
            printf!(" THEN\n");
            dump_stmts((*exc).action);
        });
    }

    dump_ind();
    printf!("    END -- %s\n", name);
}

unsafe fn dump_assign(stmt: *mut PLpgSQL_stmt_assign) {
    dump_ind();
    printf!("ASSIGN var %d := ", (*stmt).varno);
    dump_expr((*stmt).expr);
    printf!("\n");
}

unsafe fn dump_if(stmt: *mut PLpgSQL_stmt_if) {
    let mut l: *mut ListCell;

    dump_ind();
    printf!("IF ");
    dump_expr((*stmt).cond);
    printf!(" THEN\n");
    dump_stmts((*stmt).then_body);
    foreach!(l, (*stmt).elsif_list, {
        let elif: *mut PLpgSQL_if_elsif = *lfirst(l) as *mut PLpgSQL_if_elsif;

        dump_ind();
        printf!("    ELSIF ");
        dump_expr((*elif).cond);
        printf!(" THEN\n");
        dump_stmts((*elif).stmts);
    });
    if !(*stmt).else_body.is_null() {
        dump_ind();
        printf!("    ELSE\n");
        dump_stmts((*stmt).else_body);
    }
    dump_ind();
    printf!("    ENDIF\n");
}

unsafe fn dump_case(stmt: *mut PLpgSQL_stmt_case) {
    let mut l: *mut ListCell;

    dump_ind();
    printf!("CASE %d ", (*stmt).t_varno);
    if !(*stmt).t_expr.is_null() {
        dump_expr((*stmt).t_expr);
    }
    printf!("\n");
    dump_indent += 6;
    foreach!(l, (*stmt).case_when_list, {
        let cwt: *mut PLpgSQL_case_when = *lfirst(l) as *mut PLpgSQL_case_when;

        dump_ind();
        printf!("WHEN ");
        dump_expr((*cwt).expr);
        printf!("\n");
        dump_ind();
        printf!("THEN\n");
        dump_indent += 2;
        dump_stmts((*cwt).stmts);
        dump_indent -= 2;
    });
    if (*stmt).have_else {
        dump_ind();
        printf!("ELSE\n");
        dump_indent += 2;
        dump_stmts((*stmt).else_stmts);
        dump_indent -= 2;
    }
    dump_indent -= 6;
    dump_ind();
    printf!("    ENDCASE\n");
}

unsafe fn dump_loop(stmt: *mut PLpgSQL_stmt_loop) {
    dump_ind();
    printf!("LOOP\n");

    dump_stmts((*stmt).body);

    dump_ind();
    printf!("    ENDLOOP\n");
}

unsafe fn dump_while(stmt: *mut PLpgSQL_stmt_while) {
    dump_ind();
    printf!("WHILE ");
    dump_expr((*stmt).cond);
    printf!("\n");

    dump_stmts((*stmt).body);

    dump_ind();
    printf!("    ENDWHILE\n");
}

unsafe fn dump_fori(stmt: *mut PLpgSQL_stmt_fori) {
    dump_ind();
    printf!(
        "FORI %s %s\n",
        (*(*stmt).var).refname,
        if (*stmt).reverse != 0 {
            c"REVERSE".as_ptr()
        } else {
            c"NORMAL".as_ptr()
        }
    );

    dump_indent += 2;
    dump_ind();
    printf!("    lower = ");
    dump_expr((*stmt).lower);
    printf!("\n");
    dump_ind();
    printf!("    upper = ");
    dump_expr((*stmt).upper);
    printf!("\n");
    if !(*stmt).step.is_null() {
        dump_ind();
        printf!("    step = ");
        dump_expr((*stmt).step);
        printf!("\n");
    }
    dump_indent -= 2;

    dump_stmts((*stmt).body);

    dump_ind();
    printf!("    ENDFORI\n");
}

unsafe fn dump_fors(stmt: *mut PLpgSQL_stmt_fors) {
    dump_ind();
    printf!("FORS %s ", (*(*stmt).var).refname);
    dump_expr((*stmt).query);
    printf!("\n");

    dump_stmts((*stmt).body);

    dump_ind();
    printf!("    ENDFORS\n");
}

unsafe fn dump_forc(stmt: *mut PLpgSQL_stmt_forc) {
    dump_ind();
    printf!("FORC %s ", (*(*stmt).var).refname);
    printf!("curvar=%d\n", (*stmt).curvar);

    dump_indent += 2;
    if !(*stmt).argquery.is_null() {
        dump_ind();
        printf!("  arguments = ");
        dump_expr((*stmt).argquery);
        printf!("\n");
    }
    dump_indent -= 2;

    dump_stmts((*stmt).body);

    dump_ind();
    printf!("    ENDFORC\n");
}

unsafe fn dump_foreach_a(stmt: *mut PLpgSQL_stmt_foreach_a) {
    dump_ind();
    printf!("FOREACHA var %d ", (*stmt).varno);
    if (*stmt).slice != 0 {
        printf!("SLICE %d ", (*stmt).slice);
    }
    printf!("IN ");
    dump_expr((*stmt).expr);
    printf!("\n");

    dump_stmts((*stmt).body);

    dump_ind();
    printf!("    ENDFOREACHA");
}

unsafe fn dump_open(stmt: *mut PLpgSQL_stmt_open) {
    dump_ind();
    printf!("OPEN curvar=%d\n", (*stmt).curvar);

    dump_indent += 2;
    if !(*stmt).argquery.is_null() {
        dump_ind();
        printf!("  arguments = '");
        dump_expr((*stmt).argquery);
        printf!("'\n");
    }
    if !(*stmt).query.is_null() {
        dump_ind();
        printf!("  query = '");
        dump_expr((*stmt).query);
        printf!("'\n");
    }
    if !(*stmt).dynquery.is_null() {
        dump_ind();
        printf!("  execute = '");
        dump_expr((*stmt).dynquery);
        printf!("'\n");

        if !(*stmt).params.is_null() {
            let mut lc: *mut ListCell;
            let mut i: c_int;

            dump_indent += 2;
            dump_ind();
            printf!("    USING\n");
            dump_indent += 2;
            i = 1;
            foreach!(lc, (*stmt).params, {
                dump_ind();
                /* i++ */
                printf!("    parameter $%d: ", i);
                i += 1;
                dump_expr(*lfirst(lc) as *mut PLpgSQL_expr);
                printf!("\n");
            });
            dump_indent -= 4;
        }
    }
    dump_indent -= 2;
}

unsafe fn dump_fetch(stmt: *mut PLpgSQL_stmt_fetch) {
    dump_ind();

    if !(*stmt).is_move {
        printf!("FETCH curvar=%d\n", (*stmt).curvar);
        dump_cursor_direction(stmt);

        dump_indent += 2;
        if !(*stmt).target.is_null() {
            dump_ind();
            printf!(
                "    target = %d %s\n",
                (*(*stmt).target).dno,
                (*(*stmt).target).refname
            );
        }
        dump_indent -= 2;
    } else {
        printf!("MOVE curvar=%d\n", (*stmt).curvar);
        dump_cursor_direction(stmt);
    }
}

unsafe fn dump_cursor_direction(stmt: *mut PLpgSQL_stmt_fetch) {
    dump_indent += 2;
    dump_ind();
    match (*stmt).direction {
        FETCH_FORWARD => {
            printf!("    FORWARD ");
        }
        FETCH_BACKWARD => {
            printf!("    BACKWARD ");
        }
        FETCH_ABSOLUTE => {
            printf!("    ABSOLUTE ");
        }
        FETCH_RELATIVE => {
            printf!("    RELATIVE ");
        }
        _ => {
            printf!(
                "??? unknown cursor direction %d",
                (*stmt).direction as c_int
            );
        }
    }

    if !(*stmt).expr.is_null() {
        dump_expr((*stmt).expr);
        printf!("\n");
    } else {
        printf!("%ld\n", (*stmt).how_many);
    }

    dump_indent -= 2;
}

unsafe fn dump_close(stmt: *mut PLpgSQL_stmt_close) {
    dump_ind();
    printf!("CLOSE curvar=%d\n", (*stmt).curvar);
}

unsafe fn dump_perform(stmt: *mut PLpgSQL_stmt_perform) {
    dump_ind();
    printf!("PERFORM expr = ");
    dump_expr((*stmt).expr);
    printf!("\n");
}

unsafe fn dump_call(stmt: *mut PLpgSQL_stmt_call) {
    dump_ind();
    printf!(
        "%s expr = ",
        if (*stmt).is_call {
            c"CALL".as_ptr()
        } else {
            c"DO".as_ptr()
        }
    );
    dump_expr((*stmt).expr);
    printf!("\n");
}

unsafe fn dump_commit(stmt: *mut PLpgSQL_stmt_commit) {
    dump_ind();
    if (*stmt).chain {
        printf!("COMMIT AND CHAIN\n");
    } else {
        printf!("COMMIT\n");
    }
}

unsafe fn dump_rollback(stmt: *mut PLpgSQL_stmt_rollback) {
    dump_ind();
    if (*stmt).chain {
        printf!("ROLLBACK AND CHAIN\n");
    } else {
        printf!("ROLLBACK\n");
    }
}

unsafe fn dump_exit(stmt: *mut PLpgSQL_stmt_exit) {
    dump_ind();
    printf!(
        "%s",
        if (*stmt).is_exit {
            c"EXIT".as_ptr()
        } else {
            c"CONTINUE".as_ptr()
        }
    );
    if !(*stmt).label.is_null() {
        printf!(" label='%s'", (*stmt).label);
    }
    if !(*stmt).cond.is_null() {
        printf!(" WHEN ");
        dump_expr((*stmt).cond);
    }
    printf!("\n");
}

unsafe fn dump_return(stmt: *mut PLpgSQL_stmt_return) {
    dump_ind();
    printf!("RETURN ");
    if (*stmt).retvarno >= 0 {
        printf!("variable %d", (*stmt).retvarno);
    } else if !(*stmt).expr.is_null() {
        dump_expr((*stmt).expr);
    } else {
        printf!("NULL");
    }
    printf!("\n");
}

unsafe fn dump_return_next(stmt: *mut PLpgSQL_stmt_return_next) {
    dump_ind();
    printf!("RETURN NEXT ");
    if (*stmt).retvarno >= 0 {
        printf!("variable %d", (*stmt).retvarno);
    } else if !(*stmt).expr.is_null() {
        dump_expr((*stmt).expr);
    } else {
        printf!("NULL");
    }
    printf!("\n");
}

unsafe fn dump_return_query(stmt: *mut PLpgSQL_stmt_return_query) {
    dump_ind();
    if !(*stmt).query.is_null() {
        printf!("RETURN QUERY ");
        dump_expr((*stmt).query);
        printf!("\n");
    } else {
        printf!("RETURN QUERY EXECUTE ");
        dump_expr((*stmt).dynquery);
        printf!("\n");
        if !(*stmt).params.is_null() {
            let mut lc: *mut ListCell;
            let mut i: c_int;

            dump_indent += 2;
            dump_ind();
            printf!("    USING\n");
            dump_indent += 2;
            i = 1;
            foreach!(lc, (*stmt).params, {
                dump_ind();
                /* i++ */
                printf!("    parameter $%d: ", i);
                i += 1;
                dump_expr(*lfirst(lc) as *mut PLpgSQL_expr);
                printf!("\n");
            });
            dump_indent -= 4;
        }
    }
}

unsafe fn dump_raise(stmt: *mut PLpgSQL_stmt_raise) {
    let mut lc: *mut ListCell;
    let mut i: c_int = 0;

    dump_ind();
    printf!("RAISE level=%d", (*stmt).elog_level);
    if !(*stmt).condname.is_null() {
        printf!(" condname='%s'", (*stmt).condname);
    }
    if !(*stmt).message.is_null() {
        printf!(" message='%s'", (*stmt).message);
    }
    printf!("\n");
    dump_indent += 2;
    foreach!(lc, (*stmt).params, {
        dump_ind();
        /* i++ */
        printf!("    parameter %d: ", i);
        i += 1;
        dump_expr(*lfirst(lc) as *mut PLpgSQL_expr);
        printf!("\n");
    });
    if !(*stmt).options.is_null() {
        dump_ind();
        printf!("    USING\n");
        dump_indent += 2;
        foreach!(lc, (*stmt).options, {
            let opt: *mut PLpgSQL_raise_option = *lfirst(lc) as *mut PLpgSQL_raise_option;

            dump_ind();
            match (*opt).opt_type {
                PLPGSQL_RAISEOPTION_ERRCODE => {
                    printf!("    ERRCODE = ");
                }
                PLPGSQL_RAISEOPTION_MESSAGE => {
                    printf!("    MESSAGE = ");
                }
                PLPGSQL_RAISEOPTION_DETAIL => {
                    printf!("    DETAIL = ");
                }
                PLPGSQL_RAISEOPTION_HINT => {
                    printf!("    HINT = ");
                }
                PLPGSQL_RAISEOPTION_COLUMN => {
                    printf!("    COLUMN = ");
                }
                PLPGSQL_RAISEOPTION_CONSTRAINT => {
                    printf!("    CONSTRAINT = ");
                }
                PLPGSQL_RAISEOPTION_DATATYPE => {
                    printf!("    DATATYPE = ");
                }
                PLPGSQL_RAISEOPTION_TABLE => {
                    printf!("    TABLE = ");
                }
                PLPGSQL_RAISEOPTION_SCHEMA => {
                    printf!("    SCHEMA = ");
                }
                _ => {}
            }
            dump_expr((*opt).expr);
            printf!("\n");
        });
        dump_indent -= 2;
    }
    dump_indent -= 2;
}

unsafe fn dump_assert(stmt: *mut PLpgSQL_stmt_assert) {
    dump_ind();
    printf!("ASSERT ");
    dump_expr((*stmt).cond);
    printf!("\n");

    dump_indent += 2;
    if !(*stmt).message.is_null() {
        dump_ind();
        printf!("    MESSAGE = ");
        dump_expr((*stmt).message);
        printf!("\n");
    }
    dump_indent -= 2;
}

unsafe fn dump_execsql(stmt: *mut PLpgSQL_stmt_execsql) {
    dump_ind();
    printf!("EXECSQL ");
    dump_expr((*stmt).sqlstmt);
    printf!("\n");

    dump_indent += 2;
    if !(*stmt).target.is_null() {
        dump_ind();
        printf!(
            "    INTO%s target = %d %s\n",
            if (*stmt).strict {
                c" STRICT".as_ptr()
            } else {
                c"".as_ptr()
            },
            (*(*stmt).target).dno,
            (*(*stmt).target).refname
        );
    }
    dump_indent -= 2;
}

unsafe fn dump_dynexecute(stmt: *mut PLpgSQL_stmt_dynexecute) {
    dump_ind();
    printf!("EXECUTE ");
    dump_expr((*stmt).query);
    printf!("\n");

    dump_indent += 2;
    if !(*stmt).target.is_null() {
        dump_ind();
        printf!(
            "    INTO%s target = %d %s\n",
            if (*stmt).strict {
                c" STRICT".as_ptr()
            } else {
                c"".as_ptr()
            },
            (*(*stmt).target).dno,
            (*(*stmt).target).refname
        );
    }
    if !(*stmt).params.is_null() {
        let mut lc: *mut ListCell;
        let mut i: c_int;

        dump_ind();
        printf!("    USING\n");
        dump_indent += 2;
        i = 1;
        foreach!(lc, (*stmt).params, {
            dump_ind();
            /* i++ */
            printf!("    parameter %d: ", i);
            i += 1;
            dump_expr(*lfirst(lc) as *mut PLpgSQL_expr);
            printf!("\n");
        });
        dump_indent -= 2;
    }
    dump_indent -= 2;
}

unsafe fn dump_dynfors(stmt: *mut PLpgSQL_stmt_dynfors) {
    dump_ind();
    printf!("FORS %s EXECUTE ", (*(*stmt).var).refname);
    dump_expr((*stmt).query);
    printf!("\n");
    if !(*stmt).params.is_null() {
        let mut lc: *mut ListCell;
        let mut i: c_int;

        dump_indent += 2;
        dump_ind();
        printf!("    USING\n");
        dump_indent += 2;
        i = 1;
        foreach!(lc, (*stmt).params, {
            dump_ind();
            /* i++ */
            printf!("    parameter $%d: ", i);
            i += 1;
            dump_expr(*lfirst(lc) as *mut PLpgSQL_expr);
            printf!("\n");
        });
        dump_indent -= 4;
    }
    dump_stmts((*stmt).body);
    dump_ind();
    printf!("    ENDFORS\n");
}

unsafe fn dump_getdiag(stmt: *mut PLpgSQL_stmt_getdiag) {
    let mut lc: *mut ListCell;

    dump_ind();
    printf!(
        "GET %s DIAGNOSTICS ",
        if (*stmt).is_stacked {
            c"STACKED".as_ptr()
        } else {
            c"CURRENT".as_ptr()
        }
    );
    foreach!(lc, (*stmt).diag_items, {
        let diag_item: *mut PLpgSQL_diag_item = *lfirst(lc) as *mut PLpgSQL_diag_item;

        if lc != list_head((*stmt).diag_items) {
            printf!(", ");
        }

        printf!(
            "{var %d} = %s",
            (*diag_item).target,
            plpgsql_getdiag_kindname((*diag_item).kind)
        );
    });
    printf!("\n");
}

unsafe fn dump_expr(expr: *mut PLpgSQL_expr) {
    printf!("'%s'", (*expr).query);
    if (*expr).target_param >= 0 {
        printf!(
            " target %d%s",
            (*expr).target_param,
            if (*expr).target_is_local {
                c" (local)".as_ptr()
            } else {
                c"".as_ptr()
            }
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_dumptree(func: *mut PLpgSQL_function) {
    let mut i: c_int;
    let mut d: *mut PLpgSQL_datum;

    printf!(
        "\nExecution tree of successfully compiled PL/pgSQL function %s:\n",
        (*func).fn_signature
    );

    printf!("\nFunction's data area:\n");
    i = 0;
    while i < (*func).ndatums {
        d = *(*func).datums.offset(i as isize);

        printf!("    entry %d: ", i);
        match (*d).dtype {
            PLPGSQL_DTYPE_VAR | PLPGSQL_DTYPE_PROMISE => {
                let var: *mut PLpgSQL_var = d as *mut PLpgSQL_var;

                printf!(
                    "VAR %-16s type %s (typoid %u) atttypmod %d\n",
                    (*var).refname,
                    (*(*var).datatype).typname,
                    (*(*var).datatype).typoid,
                    (*(*var).datatype).atttypmod
                );
                if (*var).isconst {
                    printf!("                                  CONSTANT\n");
                }
                if (*var).notnull {
                    printf!("                                  NOT NULL\n");
                }
                if !(*var).default_val.is_null() {
                    printf!("                                  DEFAULT ");
                    dump_expr((*var).default_val);
                    printf!("\n");
                }
                if !(*var).cursor_explicit_expr.is_null() {
                    if (*var).cursor_explicit_argrow >= 0 {
                        printf!(
                            "                                  CURSOR argument row %d\n",
                            (*var).cursor_explicit_argrow
                        );
                    }

                    printf!("                                  CURSOR IS ");
                    dump_expr((*var).cursor_explicit_expr);
                    printf!("\n");
                }
                if (*var).promise != PLPGSQL_PROMISE_NONE {
                    printf!(
                        "                                  PROMISE %d\n",
                        (*var).promise as c_int
                    );
                }
            }
            PLPGSQL_DTYPE_ROW => {
                let row: *mut PLpgSQL_row = d as *mut PLpgSQL_row;

                printf!("ROW %-16s fields", (*row).refname);
                let mut j: c_int = 0;
                while j < (*row).nfields {
                    printf!(
                        " %s=var %d",
                        *(*row).fieldnames.offset(j as isize),
                        *(*row).varnos.offset(j as isize)
                    );
                    j += 1;
                }
                printf!("\n");
            }
            PLPGSQL_DTYPE_REC => {
                printf!(
                    "REC %-16s typoid %u\n",
                    (*(d as *mut PLpgSQL_rec)).refname,
                    (*(d as *mut PLpgSQL_rec)).rectypeid
                );
                if (*(d as *mut PLpgSQL_rec)).isconst {
                    printf!("                                  CONSTANT\n");
                }
                if (*(d as *mut PLpgSQL_rec)).notnull {
                    printf!("                                  NOT NULL\n");
                }
                if !(*(d as *mut PLpgSQL_rec)).default_val.is_null() {
                    printf!("                                  DEFAULT ");
                    dump_expr((*(d as *mut PLpgSQL_rec)).default_val);
                    printf!("\n");
                }
            }
            PLPGSQL_DTYPE_RECFIELD => {
                printf!(
                    "RECFIELD %-16s of REC %d\n",
                    (*(d as *mut PLpgSQL_recfield)).fieldname,
                    (*(d as *mut PLpgSQL_recfield)).recparentno
                );
            }
            _ => {
                printf!("??? unknown data type %d\n", (*d).dtype as c_int);
            }
        }
        i += 1;
    }
    printf!("\nFunction's statements:\n");

    dump_indent = 0;
    printf!("%3d:", (*(*func).action).lineno);
    dump_block((*func).action);
    printf!(
        "\nEnd of execution tree of function %s\n\n",
        (*func).fn_signature
    );
    fflush(stdout);
}
