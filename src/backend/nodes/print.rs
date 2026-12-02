/*-------------------------------------------------------------------------
 *
 * print.rs
 *	  various print routines (used mostly for debugging)
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/nodes/print.rs
 *
 * Ported from print.c.
 *
 * HISTORY
 *	  AUTHOR			DATE			MAJOR EVENT
 *	  Andrew Yu			Oct 26, 1994	file creation
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::libc::{fflush, stdout};
use pg_sys::*;

pg_check_decl!(print(_));
pg_check_decl!(pprint(_));
pg_check_decl!(elog_node_display(_, _, _, _));
pg_check_decl!(format_node_dump(_));
pg_check_decl!(pretty_format_node_dump(_));
pg_check_decl!(print_rt(_));
pg_check_decl!(print_expr(_, _));
pg_check_decl!(print_pathkeys(_, _));
pg_check_decl!(print_tl(_, _));
pg_check_decl!(print_slot(_));

/*
 * print
 *	  print contents of Node to stdout
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn print(obj: *const c_void) {
    let s: *mut c_char;
    let f: *mut c_char;

    s = nodeToStringWithLocations(obj);
    f = format_node_dump(s);
    pfree(s as *mut c_void);
    printf!("%s\n", f);
    fflush(stdout);
    pfree(f as *mut c_void);
}

/*
 * pprint
 *	  pretty-print contents of Node to stdout
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pprint(obj: *const c_void) {
    let s: *mut c_char;
    let f: *mut c_char;

    s = nodeToStringWithLocations(obj);
    f = pretty_format_node_dump(s);
    pfree(s as *mut c_void);
    printf!("%s\n", f);
    fflush(stdout);
    pfree(f as *mut c_void);
}

/*
 * elog_node_display
 *	  send pretty-printed contents of Node to postmaster log
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn elog_node_display(
    lev: c_int,
    title: *const c_char,
    obj: *const c_void,
    pretty: bool,
) {
    pg_func!(elog_node_display);
    let s: *mut c_char;
    let f: *mut c_char;

    s = nodeToStringWithLocations(obj);
    if pretty {
        f = pretty_format_node_dump(s);
    } else {
        f = format_node_dump(s);
    }
    pfree(s as *mut c_void);
    ereport!(
        lev,
        errmsg_internal!("%s:", title),
        errdetail_internal!("%s", f)
    );
    pfree(f as *mut c_void);
}

/*
 * Format a nodeToString output for display on a terminal.
 *
 * The result is a palloc'd string.
 *
 * This version just tries to break at whitespace.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn format_node_dump(dump: *const c_char) -> *mut c_char {
    /* #define LINELEN		78 */
    const LINELEN: c_int = 78;
    let mut line: [c_char; (LINELEN + 1) as usize] = [0; (LINELEN + 1) as usize]; /* uninitialized in the C */
    let line_p: *mut c_char = line.as_mut_ptr();
    let mut str = MaybeUninit::<StringInfoData>::uninit();
    let mut i: c_int;
    let mut j: c_int;
    let mut k: c_int;

    initStringInfo(str.as_mut_ptr());
    i = 0;
    loop {
        j = 0;
        while j < LINELEN && *dump.offset(i as isize) != b'\0' as c_char {
            *line_p.offset(j as isize) = *dump.offset(i as isize);
            i += 1;
            j += 1;
        }
        if *dump.offset(i as isize) == b'\0' as c_char {
            break;
        }
        if *dump.offset(i as isize) == b' ' as c_char {
            /* ok to break at adjacent space */
            i += 1;
        } else {
            k = j - 1;
            while k > 0 {
                if *line_p.offset(k as isize) == b' ' as c_char {
                    break;
                }
                k -= 1;
            }
            if k > 0 {
                /* back up; will reprint all after space */
                i -= j - k - 1;
                j = k;
            }
        }
        *line_p.offset(j as isize) = b'\0' as c_char;
        appendStringInfo!(str.as_mut_ptr(), "%s\n", line_p);
    }
    if j > 0 {
        *line_p.offset(j as isize) = b'\0' as c_char;
        appendStringInfo!(str.as_mut_ptr(), "%s\n", line_p);
    }
    (*str.as_mut_ptr()).data
    /* #undef LINELEN */
}

/*
 * Format a nodeToString output for display on a terminal.
 *
 * The result is a palloc'd string.
 *
 * This version tries to indent intelligently.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pretty_format_node_dump(dump: *const c_char) -> *mut c_char {
    /* #define INDENTSTOP	3 */
    const INDENTSTOP: c_int = 3;
    /* #define MAXINDENT	60 */
    const MAXINDENT: c_int = 60;
    /* #define LINELEN		78 */
    const LINELEN: c_int = 78;
    let mut line: [c_char; (LINELEN + 1) as usize] = [0; (LINELEN + 1) as usize]; /* uninitialized in the C */
    let line_p: *mut c_char = line.as_mut_ptr();
    let mut str = MaybeUninit::<StringInfoData>::uninit();
    let mut indentLev: c_int;
    let mut indentDist: c_int;
    let mut i: c_int;
    let mut j: c_int;

    initStringInfo(str.as_mut_ptr());
    indentLev = 0; /* logical indent level */
    indentDist = 0; /* physical indent distance */
    i = 0;
    loop {
        j = 0;
        while j < indentDist {
            *line_p.offset(j as isize) = b' ' as c_char;
            j += 1;
        }
        while j < LINELEN && *dump.offset(i as isize) != b'\0' as c_char {
            *line_p.offset(j as isize) = *dump.offset(i as isize);
            match *line_p.offset(j as isize) as u8 {
                b'}' => {
                    if j != indentDist {
                        /* print data before the } */
                        *line_p.offset(j as isize) = b'\0' as c_char;
                        appendStringInfo!(str.as_mut_ptr(), "%s\n", line_p);
                    }
                    /* print the } at indentDist */
                    *line_p.offset(indentDist as isize) = b'}' as c_char;
                    *line_p.offset((indentDist + 1) as isize) = b'\0' as c_char;
                    appendStringInfo!(str.as_mut_ptr(), "%s\n", line_p);
                    /* outdent */
                    if indentLev > 0 {
                        indentLev -= 1;
                        indentDist = Min(indentLev * INDENTSTOP, MAXINDENT);
                    }
                    j = indentDist - 1;
                    /* j will equal indentDist on next loop iteration */
                    /* suppress whitespace just after } */
                    while *dump.offset((i + 1) as isize) == b' ' as c_char {
                        i += 1;
                    }
                }
                b')' => {
                    /* force line break after ), unless another ) follows */
                    if *dump.offset((i + 1) as isize) != b')' as c_char {
                        *line_p.offset((j + 1) as isize) = b'\0' as c_char;
                        appendStringInfo!(str.as_mut_ptr(), "%s\n", line_p);
                        j = indentDist - 1;
                        while *dump.offset((i + 1) as isize) == b' ' as c_char {
                            i += 1;
                        }
                    }
                }
                b'{' => {
                    /* force line break before { */
                    if j != indentDist {
                        *line_p.offset(j as isize) = b'\0' as c_char;
                        appendStringInfo!(str.as_mut_ptr(), "%s\n", line_p);
                    }
                    /* indent */
                    indentLev += 1;
                    indentDist = Min(indentLev * INDENTSTOP, MAXINDENT);
                    j = 0;
                    while j < indentDist {
                        *line_p.offset(j as isize) = b' ' as c_char;
                        j += 1;
                    }
                    *line_p.offset(j as isize) = *dump.offset(i as isize);
                }
                b':' => {
                    /* force line break before : */
                    if j != indentDist {
                        *line_p.offset(j as isize) = b'\0' as c_char;
                        appendStringInfo!(str.as_mut_ptr(), "%s\n", line_p);
                    }
                    j = indentDist;
                    *line_p.offset(j as isize) = *dump.offset(i as isize);
                }
                _ => {}
            }
            i += 1;
            j += 1;
        }
        *line_p.offset(j as isize) = b'\0' as c_char;
        if *dump.offset(i as isize) == b'\0' as c_char {
            break;
        }
        appendStringInfo!(str.as_mut_ptr(), "%s\n", line_p);
    }
    if j > 0 {
        appendStringInfo!(str.as_mut_ptr(), "%s\n", line_p);
    }
    (*str.as_mut_ptr()).data
    /* #undef INDENTSTOP */
    /* #undef MAXINDENT */
    /* #undef LINELEN */
}

/*
 * print_rt
 *	  print contents of range table
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn print_rt(rtable: *const List) {
    let mut l: *const ListCell;
    let mut i: c_int = 1;

    printf!("resno\trefname  \trelid\tinFromCl\n");
    printf!("-----\t---------\t-----\t--------\n");
    foreach!(l, rtable, {
        let rte: *mut RangeTblEntry = *lfirst(l) as *mut RangeTblEntry;

        match (*rte).rtekind {
            RTE_RELATION => {
                printf!(
                    "%d\t%s\t%u\t%c",
                    i,
                    (*(*rte).eref).aliasname,
                    (*rte).relid,
                    (*rte).relkind as c_int
                );
            }
            RTE_SUBQUERY => {
                printf!("%d\t%s\t[subquery]", i, (*(*rte).eref).aliasname);
            }
            RTE_JOIN => {
                printf!("%d\t%s\t[join]", i, (*(*rte).eref).aliasname);
            }
            RTE_FUNCTION => {
                printf!("%d\t%s\t[rangefunction]", i, (*(*rte).eref).aliasname);
            }
            RTE_TABLEFUNC => {
                printf!("%d\t%s\t[table function]", i, (*(*rte).eref).aliasname);
            }
            RTE_VALUES => {
                printf!("%d\t%s\t[values list]", i, (*(*rte).eref).aliasname);
            }
            RTE_CTE => {
                printf!("%d\t%s\t[cte]", i, (*(*rte).eref).aliasname);
            }
            RTE_NAMEDTUPLESTORE => {
                printf!("%d\t%s\t[tuplestore]", i, (*(*rte).eref).aliasname);
            }
            RTE_RESULT => {
                printf!("%d\t%s\t[result]", i, (*(*rte).eref).aliasname);
            }
            RTE_GROUP => {
                printf!("%d\t%s\t[group]", i, (*(*rte).eref).aliasname);
            }
            _ => {
                printf!("%d\t%s\t[unknown rtekind]", i, (*(*rte).eref).aliasname);
            }
        }

        printf!(
            "\t%s\t%s\n",
            if (*rte).inh {
                c"inh".as_ptr()
            } else {
                c"".as_ptr()
            },
            if (*rte).inFromCl {
                c"inFromCl".as_ptr()
            } else {
                c"".as_ptr()
            }
        );
        i += 1;
    });
}

/*
 * print_expr
 *	  print an expression
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn print_expr(expr: *const Node, rtable: *const List) {
    if expr.is_null() {
        printf!("<>");
        return;
    }

    if IsA(expr, T_Var) {
        let var: *const Var = expr as *const Var;
        let relname: *mut c_char;
        let attname: *mut c_char;

        match (*var).varno {
            INNER_VAR => {
                relname = c"INNER".as_ptr() as *mut c_char;
                attname = c"?".as_ptr() as *mut c_char;
            }
            OUTER_VAR => {
                relname = c"OUTER".as_ptr() as *mut c_char;
                attname = c"?".as_ptr() as *mut c_char;
            }
            INDEX_VAR => {
                relname = c"INDEX".as_ptr() as *mut c_char;
                attname = c"?".as_ptr() as *mut c_char;
            }
            _ => {
                let rte: *mut RangeTblEntry;

                Assert!((*var).varno > 0 && (*var).varno <= list_length(rtable));
                rte = rt_fetch((*var).varno, rtable);
                relname = (*(*rte).eref).aliasname;
                attname = get_rte_attribute_name(rte, (*var).varattno);
            }
        }
        printf!("%s.%s", relname, attname);
    } else if IsA(expr, T_Const) {
        let c: *const Const = expr as *const Const;
        let mut typoutput: Oid = InvalidOid;
        let mut typIsVarlena: bool = false;
        let outputstr: *mut c_char;

        if (*c).constisnull {
            printf!("NULL");
            return;
        }

        getTypeOutputInfo((*c).consttype, &raw mut typoutput, &raw mut typIsVarlena);

        outputstr = OidOutputFunctionCall(typoutput, (*c).constvalue);
        printf!("%s", outputstr);
        pfree(outputstr as *mut c_void);
    } else if IsA(expr, T_OpExpr) {
        let e: *const OpExpr = expr as *const OpExpr;
        let opname: *mut c_char;

        opname = get_opname((*e).opno);
        if list_length((*e).args) > 1 {
            print_expr(get_leftop(e as *const Expr), rtable);
            printf!(
                " %s ",
                if !opname.is_null() {
                    opname as *const c_char
                } else {
                    c"(invalid operator)".as_ptr()
                }
            );
            print_expr(get_rightop(e as *const Expr), rtable);
        } else {
            printf!(
                "%s ",
                if !opname.is_null() {
                    opname as *const c_char
                } else {
                    c"(invalid operator)".as_ptr()
                }
            );
            print_expr(get_leftop(e as *const Expr), rtable);
        }
    } else if IsA(expr, T_FuncExpr) {
        let e: *const FuncExpr = expr as *const FuncExpr;
        let funcname: *mut c_char;
        let mut l: *mut ListCell;

        funcname = get_func_name((*e).funcid);
        printf!(
            "%s(",
            if !funcname.is_null() {
                funcname as *const c_char
            } else {
                c"(invalid function)".as_ptr()
            }
        );
        foreach!(l, (*e).args, {
            print_expr(*lfirst(l) as *const Node, rtable);
            if !lnext((*e).args, l).is_null() {
                printf!(",");
            }
        });
        printf!(")");
    } else {
        printf!("unknown expr");
    }
}

/*
 * print_pathkeys -
 *	  pathkeys list of PathKeys
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn print_pathkeys(pathkeys: *const List, rtable: *const List) {
    let mut i: *const ListCell;

    printf!("(");
    foreach!(i, pathkeys, {
        let pathkey: *mut PathKey = *lfirst(i) as *mut PathKey;
        let mut eclass: *mut EquivalenceClass;
        let mut k: *mut ListCell;
        let mut first: bool = true;

        eclass = (*pathkey).pk_eclass;
        /* chase up, in case pathkey is non-canonical */
        while !(*eclass).ec_merged.is_null() {
            eclass = (*eclass).ec_merged;
        }

        printf!("(");
        foreach!(k, (*eclass).ec_members, {
            let mem: *mut EquivalenceMember = *lfirst(k) as *mut EquivalenceMember;

            if first {
                first = false;
            } else {
                printf!(", ");
            }
            print_expr((*mem).em_expr as *mut Node, rtable);
        });
        printf!(")");
        if !lnext(pathkeys, i).is_null() {
            printf!(", ");
        }
    });
    printf!(")\n");
}

/*
 * print_tl
 *	  print targetlist in a more legible way.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn print_tl(tlist: *const List, rtable: *const List) {
    let mut tl: *const ListCell;

    printf!("(\n");
    foreach!(tl, tlist, {
        let tle: *mut TargetEntry = *lfirst(tl) as *mut TargetEntry;

        printf!(
            "\t%d %s\t",
            (*tle).resno as c_int,
            if !(*tle).resname.is_null() {
                (*tle).resname as *const c_char
            } else {
                c"<null>".as_ptr()
            }
        );
        if (*tle).ressortgroupref != 0 {
            printf!("(%u):\t", (*tle).ressortgroupref);
        } else {
            printf!("    :\t");
        }
        print_expr((*tle).expr as *mut Node, rtable);
        printf!("\n");
    });
    printf!(")\n");
}

/*
 * print_slot
 *	  print out the tuple with the given TupleTableSlot
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn print_slot(slot: *mut TupleTableSlot) {
    if TupIsNull(slot) {
        printf!("tuple is null.\n");
        return;
    }
    if (*slot).tts_tupleDescriptor.is_null() {
        printf!("no tuple descriptor.\n");
        return;
    }

    debugtup(slot, null_mut());
}
