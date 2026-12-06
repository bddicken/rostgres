/*-------------------------------------------------------------------------
 *
 * queryjumblefuncs.rs
 *	 Query normalization and fingerprinting.
 *
 * Normalization is a process whereby similar queries, typically differing only
 * in their constants (though the exact rules are somewhat more subtle than
 * that) are recognized as equivalent, and are tracked as a single entry.  This
 * is particularly useful for non-prepared queries.
 *
 * Normalization is implemented by fingerprinting queries, selectively
 * serializing those fields of each query tree's nodes that are judged to be
 * essential to the query.  This is referred to as a query jumble.  This is
 * distinct from a regular serialization in that various extraneous
 * information is ignored as irrelevant or not essential to the query, such
 * as the collations of Vars and, most notably, the values of constants.
 *
 * This jumble is acquired at the end of parse analysis of each query, and
 * a 64-bit hash of it is stored into the query's Query.queryId field.
 * The server then copies this value around, making it available in plan
 * tree(s) generated from the query.  The executor can then use this value
 * to blame query costs on the proper queryId.
 *
 * Arrays of two or more constants and PARAM_EXTERN parameters are "squashed"
 * and contribute only once to the jumble.  This has the effect that queries
 * that differ only on the length of such lists have the same queryId.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/nodes/queryjumblefuncs.rs
 *
 * Ported from queryjumblefuncs.c.  The C #includes queryjumblefuncs.funcs.c
 * and queryjumblefuncs.switch.c, which gen_node_support.pl writes; this file
 * includes their Rust twins, queryjumblefuncs.funcs.rs and
 * queryjumblefuncs.switch.rs, which the script writes beside them in the
 * build directory.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]
/*
 * A generated function for a node type without fields does not use its
 * parameters; the C compiler does not warn about that.
 */
#![allow(unused_variables)]

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::{MaybeUninit, size_of};

use pg_sys::libc::{memcpy, strlen};
use pg_sys::*;

use crate::size_of_pointee;

pg_check_decl!(CleanQuerytext(_, _, _));
pg_check_decl!(JumbleQuery(_));
pg_check_decl!(EnableQueryId());
pg_check_decl!(ComputeConstantLengths(_, _, _));

const JUMBLE_SIZE: c_int = 1024; /* query serialization buffer size */

/* GUC parameters */
#[unsafe(no_mangle)]
pub static mut compute_query_id: c_int = COMPUTE_QUERY_ID_AUTO as c_int;

/*
 * True when compute_query_id is ON or AUTO, and a module requests them.
 *
 * Note that IsQueryIdEnabled() should be used instead of checking
 * query_id_enabled or compute_query_id directly when we want to know
 * whether query identifiers are computed in the core or not.
 */
#[unsafe(no_mangle)]
pub static mut query_id_enabled: bool = false;

/* the variables have the types nodes/queryjumble.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [&raw mut pg_sys::compute_query_id, &raw mut compute_query_id];
        let _: [*mut bool; 2] = [&raw mut pg_sys::query_id_enabled, &raw mut query_id_enabled];
    }
};

/*
 * Given a possibly multi-statement source string, confine our attention to the
 * relevant part of the string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CleanQuerytext(
    mut query: *const c_char,
    location: *mut c_int,
    len: *mut c_int,
) -> *const c_char {
    let mut query_location: c_int = *location;
    let mut query_len: c_int = *len;

    /* First apply starting offset, unless it's -1 (unknown). */
    if query_location >= 0 {
        Assert!(query_location as usize <= strlen(query) as usize);
        query = query.offset(query_location as isize);
        /* Length of 0 (or -1) means "rest of string" */
        if query_len <= 0 {
            query_len = strlen(query) as c_int;
        } else {
            Assert!(query_len as usize <= strlen(query) as usize);
        }
    } else {
        /* If query location is unknown, distrust query_len as well */
        query_location = 0;
        query_len = strlen(query) as c_int;
    }

    /*
     * Discard leading and trailing whitespace, too.  Use scanner_isspace()
     * not libc's isspace(), because we want to match the lexer's behavior.
     *
     * Note: the parser now strips leading comments and whitespace from the
     * reported stmt_location, so this first loop will only iterate in the
     * unusual case that the location didn't propagate to here.  But the
     * statement length will extend to the end-of-string or terminating
     * semicolon, so the second loop often does something useful.
     */
    while query_len > 0 && scanner_isspace(*query) {
        /* query++, query_location++, query_len--; */
        query = query.add(1);
        query_location = query_location.wrapping_add(1);
        query_len -= 1;
    }
    while query_len > 0 && scanner_isspace(*query.offset((query_len - 1) as isize)) {
        query_len -= 1;
    }

    *location = query_location;
    *len = query_len;

    query
}

/*
 * JumbleQuery
 *		Recursively process the given Query producing a 64-bit hash value by
 *		hashing the relevant fields and record that value in the Query's queryId
 *		field.  Return the JumbleState object used for jumbling the query.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JumbleQuery(query: *mut Query) -> *mut JumbleState {
    let jstate: *mut JumbleState;

    Assert!(IsQueryIdEnabled());

    jstate = InitJumble();

    (*query).queryId = DoJumble(jstate, query as *mut Node);

    /*
     * If we are unlucky enough to get a hash of zero, use 1 instead for
     * normal statements and 2 for utility queries.
     */
    if (*query).queryId == 0 as int64 {
        if !(*query).utilityStmt.is_null() {
            (*query).queryId = 2 as int64;
        } else {
            (*query).queryId = 1 as int64;
        }
    }

    jstate
}

/*
 * Enables query identifier computation.
 *
 * Third-party plugins can use this function to inform core that they require
 * a query identifier to be computed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EnableQueryId() {
    if compute_query_id != COMPUTE_QUERY_ID_OFF as c_int {
        query_id_enabled = true;
    }
}

/*
 * InitJumble
 *		Allocate a JumbleState object and make it ready to jumble.
 */
unsafe fn InitJumble() -> *mut JumbleState {
    let jstate: *mut JumbleState;

    jstate = palloc_object::<JumbleState>();

    /* Set up workspace for query jumbling */
    (*jstate).jumble = palloc(JUMBLE_SIZE as Size) as *mut c_uchar;
    (*jstate).jumble_len = 0;
    (*jstate).clocations_buf_size = 32;
    (*jstate).clocations =
        palloc(((*jstate).clocations_buf_size as Size).wrapping_mul(size_of::<LocationLen>()))
            as *mut LocationLen;
    (*jstate).clocations_count = 0;
    (*jstate).highest_extern_param_id = 0;
    (*jstate).pending_nulls = 0;
    (*jstate).has_squashed_lists = false;
    #[cfg(USE_ASSERT_CHECKING)]
    {
        (*jstate).total_jumble_len = 0;
    }

    jstate
}

/*
 * DoJumble
 *		Jumble the given Node using the given JumbleState and return the resulting
 *		jumble hash.
 */
unsafe fn DoJumble(jstate: *mut JumbleState, node: *mut Node) -> int64 {
    /* Jumble the given node */
    _jumbleNode(jstate, node);

    /* Flush any pending NULLs before doing the final hash */
    if (*jstate).pending_nulls > 0 {
        FlushPendingNulls(jstate);
    }

    /* Squashed list found, reset highest_extern_param_id */
    if (*jstate).has_squashed_lists {
        (*jstate).highest_extern_param_id = 0;
    }

    /* Process the jumble buffer and produce the hash value */
    DatumGetInt64(hash_any_extended(
        (*jstate).jumble,
        (*jstate).jumble_len as c_int,
        0,
    ))
}

/*
 * AppendJumbleInternal: Internal function for appending to the jumble buffer
 *
 * Note: Callers must ensure that size > 0.
 */
#[inline(always)]
unsafe fn AppendJumbleInternal(jstate: *mut JumbleState, mut item: *const c_uchar, mut size: Size) {
    let jumble: *mut c_uchar = (*jstate).jumble;
    let mut jumble_len: Size = (*jstate).jumble_len;

    /* Ensure the caller didn't mess up */
    Assert!(size > 0);

    /*
     * Fast path for when there's enough space left in the buffer.  This is
     * worthwhile as means the memcpy can be inlined into very efficient code
     * when 'size' is a compile-time constant.
     */
    if likely(size <= (JUMBLE_SIZE as Size).wrapping_sub(jumble_len)) {
        memcpy(
            jumble.add(jumble_len) as *mut c_void,
            item as *const c_void,
            size,
        );
        (*jstate).jumble_len = (*jstate).jumble_len.wrapping_add(size);

        #[cfg(USE_ASSERT_CHECKING)]
        {
            (*jstate).total_jumble_len = (*jstate).total_jumble_len.wrapping_add(size);
        }

        return;
    }

    /*
     * Whenever the jumble buffer is full, we hash the current contents and
     * reset the buffer to contain just that hash value, thus relying on the
     * hash to summarize everything so far.
     */
    loop {
        let part_size: Size;

        if unlikely(jumble_len >= JUMBLE_SIZE as Size) {
            let start_hash: int64;

            start_hash = DatumGetInt64(hash_any_extended(jumble, JUMBLE_SIZE, 0));
            memcpy(
                jumble as *mut c_void,
                &raw const start_hash as *const c_void,
                size_of::<int64>(),
            );
            jumble_len = size_of::<int64>();
        }
        part_size = Min(size, (JUMBLE_SIZE as Size).wrapping_sub(jumble_len));
        memcpy(
            jumble.add(jumble_len) as *mut c_void,
            item as *const c_void,
            part_size,
        );
        jumble_len = jumble_len.wrapping_add(part_size);
        item = item.add(part_size);
        size = size.wrapping_sub(part_size);

        #[cfg(USE_ASSERT_CHECKING)]
        {
            (*jstate).total_jumble_len = (*jstate).total_jumble_len.wrapping_add(part_size);
        }

        /* } while (size > 0); */
        if size == 0 {
            break;
        }
    }

    (*jstate).jumble_len = jumble_len;
}

/*
 * AppendJumble
 *		Add 'size' bytes of the given jumble 'value' to the jumble state
 */
#[inline(never)]
unsafe fn AppendJumble(jstate: *mut JumbleState, value: *const c_uchar, size: Size) {
    if (*jstate).pending_nulls > 0 {
        FlushPendingNulls(jstate);
    }

    AppendJumbleInternal(jstate, value, size);
}

/*
 * AppendJumbleNull
 *		For jumbling NULL pointers
 */
#[inline(always)]
unsafe fn AppendJumbleNull(jstate: *mut JumbleState) {
    (*jstate).pending_nulls = (*jstate).pending_nulls.wrapping_add(1);
}

/*
 * AppendJumble8
 *		Add the first byte from the given 'value' pointer to the jumble state
 */
#[inline(never)]
unsafe fn AppendJumble8(jstate: *mut JumbleState, value: *const c_uchar) {
    if (*jstate).pending_nulls > 0 {
        FlushPendingNulls(jstate);
    }

    AppendJumbleInternal(jstate, value, 1);
}

/*
 * AppendJumble16
 *		Add the first 2 bytes from the given 'value' pointer to the jumble
 *		state.
 */
#[inline(never)]
unsafe fn AppendJumble16(jstate: *mut JumbleState, value: *const c_uchar) {
    if (*jstate).pending_nulls > 0 {
        FlushPendingNulls(jstate);
    }

    AppendJumbleInternal(jstate, value, 2);
}

/*
 * AppendJumble32
 *		Add the first 4 bytes from the given 'value' pointer to the jumble
 *		state.
 */
#[inline(never)]
unsafe fn AppendJumble32(jstate: *mut JumbleState, value: *const c_uchar) {
    if (*jstate).pending_nulls > 0 {
        FlushPendingNulls(jstate);
    }

    AppendJumbleInternal(jstate, value, 4);
}

/*
 * AppendJumble64
 *		Add the first 8 bytes from the given 'value' pointer to the jumble
 *		state.
 */
#[inline(never)]
unsafe fn AppendJumble64(jstate: *mut JumbleState, value: *const c_uchar) {
    if (*jstate).pending_nulls > 0 {
        FlushPendingNulls(jstate);
    }

    AppendJumbleInternal(jstate, value, 8);
}

/*
 * FlushPendingNulls
 *		Incorporate the pending_nulls value into the jumble buffer.
 *
 * Note: Callers must ensure that there's at least 1 pending NULL.
 */
#[inline(always)]
unsafe fn FlushPendingNulls(jstate: *mut JumbleState) {
    Assert!((*jstate).pending_nulls > 0);

    AppendJumbleInternal(
        jstate,
        &raw const (*jstate).pending_nulls as *const c_uchar,
        4,
    );
    (*jstate).pending_nulls = 0;
}

/*
 * Record the location of some kind of constant within a query string.
 * These are not only bare constants but also expressions that ultimately
 * constitute a constant, such as those inside casts and simple function
 * calls; if extern_param, then it corresponds to a PARAM_EXTERN Param.
 *
 * If length is -1, it indicates a single such constant element.  If
 * it's a positive integer, it indicates the length of a squashable
 * list of them.
 */
unsafe fn RecordConstLocation(
    jstate: *mut JumbleState,
    extern_param: bool,
    location: c_int,
    len: c_int,
) {
    /* -1 indicates unknown or undefined location */
    if location >= 0 {
        let clocation: *mut LocationLen;

        /* enlarge array if needed */
        if (*jstate).clocations_count >= (*jstate).clocations_buf_size {
            (*jstate).clocations_buf_size = (*jstate).clocations_buf_size.wrapping_mul(2);
            (*jstate).clocations = repalloc(
                (*jstate).clocations as *mut c_void,
                ((*jstate).clocations_buf_size as Size).wrapping_mul(size_of::<LocationLen>()),
            ) as *mut LocationLen;
        }
        /* jstate->clocations[jstate->clocations_count] */
        clocation = (*jstate)
            .clocations
            .offset((*jstate).clocations_count as isize);
        (*clocation).location = location;

        /*
         * Lengths are either positive integers (indicating a squashable
         * list), or -1.
         */
        #[allow(clippy::double_comparisons)] /* the C's test */
        {
            Assert!(len > -1 || len == -1);
        }
        (*clocation).length = len;
        (*clocation).squashed = len > -1;
        (*clocation).extern_param = extern_param;
        (*jstate).clocations_count = (*jstate).clocations_count.wrapping_add(1);
    }
}

/*
 * Subroutine for _jumbleElements: Verify a few simple cases where we can
 * deduce that the expression is a constant:
 *
 * - See through any wrapping RelabelType and CoerceViaIO layers.
 * - If it's a FuncExpr, check that the function is a builtin
 *   cast and its arguments are Const.
 * - Otherwise test if the expression is a simple Const or a
 *   PARAM_EXTERN param.
 */
#[allow(clippy::if_same_then_else)] /* the C's two tests that return false */
unsafe fn IsSquashableConstant(mut element: *mut Node) -> bool {
    'restart: loop {
        match nodeTag(element) {
            T_RelabelType => {
                /* Unwrap RelabelType */
                element = (*(element as *mut RelabelType)).arg as *mut Node;
                continue 'restart;
            }

            T_CoerceViaIO => {
                /* Unwrap CoerceViaIO */
                element = (*(element as *mut CoerceViaIO)).arg as *mut Node;
                continue 'restart;
            }

            T_Const => {
                return true;
            }

            T_Param => {
                return (*castNode::<Param, _>(T_Param, element)).paramkind == PARAM_EXTERN;
            }

            T_FuncExpr => {
                let func: *mut FuncExpr = element as *mut FuncExpr;
                let mut temp: *mut ListCell;

                if (*func).funcformat != COERCE_IMPLICIT_CAST
                    && (*func).funcformat != COERCE_EXPLICIT_CAST
                {
                    return false;
                }

                if (*func).funcid > FirstGenbkiObjectId as Oid {
                    return false;
                }

                /*
                 * We can check function arguments recursively, being careful
                 * about recursing too deep.  At each recursion level it's
                 * enough to test the stack on the first element.  (Note that
                 * I wasn't able to hit this without bloating the stack
                 * artificially in this function: the parser errors out before
                 * stack size becomes a problem here.)
                 */
                foreach!(temp, (*func).args, temp__state, {
                    let arg: *mut Node = *lfirst(temp) as *mut Node;

                    if !IsA(arg, T_Const) {
                        if foreach_current_index!(temp__state) == 0 && stack_is_too_deep() {
                            return false;
                        } else if !IsSquashableConstant(arg) {
                            return false;
                        }
                    }
                });

                return true;
            }

            _ => {
                return false;
            }
        }
    }
}

/*
 * Subroutine for _jumbleElements: Verify whether the provided list
 * can be squashed, meaning it contains only constant expressions.
 *
 * Return value indicates if squashing is possible.
 *
 * Note that this function searches only for explicit Const nodes with
 * possibly very simple decorations on top and PARAM_EXTERN parameters,
 * and does not try to simplify expressions.
 */
unsafe fn IsSquashableConstantList(elements: *mut List) -> bool {
    let mut temp: *mut ListCell;

    /* If the list is too short, we don't try to squash it. */
    if list_length(elements) < 2 {
        return false;
    }

    foreach!(temp, elements, {
        if !IsSquashableConstant(*lfirst(temp) as *mut Node) {
            return false;
        }
    });

    true
}

/*
 * The C's JUMBLE_ macros use the locals jstate and expr of the function
 * they are in; the Rust ones take those as their first arguments, and the
 * field is named as in the C, see node_field! in crate.rs.
 */
macro_rules! JUMBLE_NODE {
    ($jstate:ident, $expr:ident, $($item:tt).+) => {
        _jumbleNode($jstate, node_field!($expr, $($item).+) as *mut Node)
    };
}
macro_rules! JUMBLE_ELEMENTS {
    ($jstate:ident, $expr:ident, $($list:tt).+, $node:ident) => {
        _jumbleElements($jstate, node_field!($expr, $($list).+) as *mut List, $node)
    };
}
macro_rules! JUMBLE_LOCATION {
    ($jstate:ident, $expr:ident, $($location:tt).+) => {
        RecordConstLocation($jstate, false, node_field!($expr, $($location).+), -1)
    };
}
macro_rules! JUMBLE_FIELD {
    ($jstate:ident, $expr:ident, $($item:tt).+) => {{
        if size_of_pointee(&raw const node_field!($expr, $($item).+)) == 8 {
            AppendJumble64($jstate, &raw const node_field!($expr, $($item).+) as *const c_uchar);
        } else if size_of_pointee(&raw const node_field!($expr, $($item).+)) == 4 {
            AppendJumble32($jstate, &raw const node_field!($expr, $($item).+) as *const c_uchar);
        } else if size_of_pointee(&raw const node_field!($expr, $($item).+)) == 2 {
            AppendJumble16($jstate, &raw const node_field!($expr, $($item).+) as *const c_uchar);
        } else if size_of_pointee(&raw const node_field!($expr, $($item).+)) == 1 {
            AppendJumble8($jstate, &raw const node_field!($expr, $($item).+) as *const c_uchar);
        } else {
            AppendJumble(
                $jstate,
                &raw const node_field!($expr, $($item).+) as *const c_uchar,
                size_of_pointee(&raw const node_field!($expr, $($item).+)),
            );
        }
    }};
}
macro_rules! JUMBLE_STRING {
    ($jstate:ident, $expr:ident, $($str:tt).+) => {{
        if !node_field!($expr, $($str).+).is_null() {
            AppendJumble(
                $jstate,
                node_field!($expr, $($str).+) as *const c_uchar,
                strlen(node_field!($expr, $($str).+)).wrapping_add(1) as Size,
            );
        } else {
            AppendJumbleNull($jstate);
        }
    }};
}
/*
 * Function name used for the node field attribute custom_query_jumble.
 * (The C pastes _jumble##nodetype##_##item together; the caller spells it
 * out as the last argument.)
 */
macro_rules! JUMBLE_CUSTOM {
    ($jstate:ident, $expr:ident, $nodetype:ident, $item:ident, $fnname:ident) => {
        $fnname($jstate, $expr, node_field!($expr, $item))
    };
}

/* #include "queryjumblefuncs.funcs.c" */
pg_sys::include_from_build_dir!("src/include/nodes/queryjumblefuncs.funcs.rs");

/* #include "queryjumblefuncs.switch.c": the macro queryjumblefuncs_switch!, used below */
pg_sys::include_from_build_dir!("src/include/nodes/queryjumblefuncs.switch.rs");

unsafe fn _jumbleNode(jstate: *mut JumbleState, node: *mut Node) {
    pg_func!(_jumbleNode);
    let expr: *mut Node = node;
    #[cfg(USE_ASSERT_CHECKING)]
    let prev_jumble_len: Size = (*jstate).total_jumble_len;

    if expr.is_null() {
        AppendJumbleNull(jstate);
        return;
    }

    /* Guard against stack overflow due to overly complex expressions */
    check_stack_depth();

    /*
     * We always emit the node's NodeTag, then any additional fields that are
     * considered significant, and then we recurse to any child nodes.
     */
    JUMBLE_FIELD!(jstate, expr, type);

    queryjumblefuncs_switch!(jstate, expr,
        T_List | T_IntList | T_OidList | T_XidList => {
            _jumbleList(jstate, expr);
        }

        _ => {
            /* Only a warning, since we can stumble along anyway */
            elog!(WARNING, "unrecognized node type: %d", nodeTag(expr) as c_int);
        }
    );

    /* Ensure we added something to the jumble buffer */
    #[cfg(USE_ASSERT_CHECKING)]
    Assert!((*jstate).total_jumble_len > prev_jumble_len);
}

unsafe fn _jumbleList(jstate: *mut JumbleState, node: *mut Node) {
    pg_func!(_jumbleList);
    let expr: *mut List = node as *mut List;
    let mut l: *mut ListCell;

    match (*expr).type_ {
        T_List => {
            foreach!(l, expr, {
                _jumbleNode(jstate, *lfirst(l) as *mut Node);
            });
        }
        T_IntList => {
            foreach!(l, expr, {
                AppendJumble32(jstate, lfirst_int(l) as *const c_uchar);
            });
        }
        T_OidList => {
            foreach!(l, expr, {
                /* &lfirst_oid(l) */
                AppendJumble32(jstate, &raw const (*l).oid_value as *const c_uchar);
            });
        }
        T_XidList => {
            foreach!(l, expr, {
                AppendJumble32(jstate, lfirst_xid(l) as *const c_uchar);
            });
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized list node type: %d",
                (*expr).type_ as c_int
            );
            /* return; */
        }
    }
}

/*
 * We try to jumble lists of expressions as one individual item regardless
 * of how many elements are in the list. This is know as squashing, which
 * results in different queries jumbling to the same query_id, if the only
 * difference is the number of elements in the list.
 *
 * We allow constants and PARAM_EXTERN parameters to be squashed. To normalize
 * such queries, we use the start and end locations of the list of elements in
 * a list.
 */
unsafe fn _jumbleElements(jstate: *mut JumbleState, elements: *mut List, node: *mut Node) {
    let mut normalize_list: bool = false;

    if IsSquashableConstantList(elements) {
        if IsA(node, T_ArrayExpr) {
            let aexpr: *mut ArrayExpr = node as *mut ArrayExpr;

            if (*aexpr).list_start > 0 && (*aexpr).list_end > 0 {
                RecordConstLocation(
                    jstate,
                    false,
                    (*aexpr).list_start.wrapping_add(1),
                    (*aexpr)
                        .list_end
                        .wrapping_sub((*aexpr).list_start)
                        .wrapping_sub(1),
                );
                normalize_list = true;
                (*jstate).has_squashed_lists = true;
            }
        }
    }

    if !normalize_list {
        _jumbleNode(jstate, elements as *mut Node);
    }
}

/*
 * We store the highest param ID of extern params.  This can later be used
 * to start the numbering of the placeholder for squashed lists.
 */
unsafe fn _jumbleParam(jstate: *mut JumbleState, node: *mut Node) {
    let expr: *mut Param = node as *mut Param;

    JUMBLE_FIELD!(jstate, expr, paramkind);
    JUMBLE_FIELD!(jstate, expr, paramid);
    JUMBLE_FIELD!(jstate, expr, paramtype);
    /* paramtypmod and paramcollid are ignored */

    if (*expr).paramkind == PARAM_EXTERN {
        /*
         * At this point, only external parameter locations outside of
         * squashable lists will be recorded.
         */
        RecordConstLocation(jstate, true, (*expr).location, -1);

        /*
         * Update the highest Param id seen, in order to start normalization
         * correctly.
         *
         * Note: This value is reset at the end of jumbling if there exists a
         * squashable list. See the comment in the definition of JumbleState.
         */
        if (*expr).paramid > (*jstate).highest_extern_param_id {
            (*jstate).highest_extern_param_id = (*expr).paramid;
        }
    }
}

unsafe fn _jumbleA_Const(jstate: *mut JumbleState, node: *mut Node) {
    pg_func!(_jumbleA_Const);
    let expr: *mut A_Const = node as *mut A_Const;

    JUMBLE_FIELD!(jstate, expr, isnull);
    if !(*expr).isnull {
        JUMBLE_FIELD!(jstate, expr, val.node.type);
        match nodeTag(&raw const (*expr).val) {
            T_Integer => {
                JUMBLE_FIELD!(jstate, expr, val.ival.ival);
            }
            T_Float => {
                JUMBLE_STRING!(jstate, expr, val.fval.fval);
            }
            T_Boolean => {
                JUMBLE_FIELD!(jstate, expr, val.boolval.boolval);
            }
            T_String => {
                JUMBLE_STRING!(jstate, expr, val.sval.sval);
            }
            T_BitString => {
                JUMBLE_STRING!(jstate, expr, val.bsval.bsval);
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized node type: %d",
                    nodeTag(&raw const (*expr).val) as c_int
                );
            }
        }
    }
}

unsafe fn _jumbleVariableSetStmt(jstate: *mut JumbleState, node: *mut Node) {
    let expr: *mut VariableSetStmt = node as *mut VariableSetStmt;

    JUMBLE_FIELD!(jstate, expr, kind);
    JUMBLE_STRING!(jstate, expr, name);

    /*
     * Account for the list of arguments in query jumbling only if told by the
     * parser.
     */
    if (*expr).jumble_args {
        JUMBLE_NODE!(jstate, expr, args);
    }
    JUMBLE_FIELD!(jstate, expr, is_local);
    JUMBLE_LOCATION!(jstate, expr, location);
}

/*
 * Custom query jumble function for RangeTblEntry.eref.
 */
#[allow(unused_variables)]
unsafe fn _jumbleRangeTblEntry_eref(
    jstate: *mut JumbleState,
    rte: *mut RangeTblEntry,
    expr: *mut Alias,
) {
    JUMBLE_FIELD!(jstate, expr, type);

    /*
     * This includes only the table name, the list of column names is ignored.
     */
    JUMBLE_STRING!(jstate, expr, aliasname);
}

/*
 * CompLocation: comparator for qsorting LocationLen structs by location
 */
unsafe extern "C" fn CompLocation(a: *const c_void, b: *const c_void) -> c_int {
    let l: c_int = (*(a as *const LocationLen)).location;
    let r: c_int = (*(b as *const LocationLen)).location;

    pg_cmp_s32(l, r)
}

/*
 * Given a valid SQL string and an array of constant-location records, return
 * the textual lengths of those constants in a newly allocated LocationLen
 * array, or NULL if there are no constants.
 *
 * The constants may use any allowed constant syntax, such as float literals,
 * bit-strings, single-quoted strings and dollar-quoted strings.  This is
 * accomplished by using the public API for the core scanner.
 *
 * It is the caller's job to ensure that the string is a valid SQL statement
 * with constants at the indicated locations.  Since in practice the string
 * has already been parsed, and the locations that the caller provides will
 * have originated from within the authoritative parser, this should not be
 * a problem.
 *
 * Multiple constants can have the same location.  We reset lengths of those
 * past the first to -1 so that they can later be ignored.
 *
 * If query_loc > 0, then "query" has been advanced by that much compared to
 * the original string start, as is the case with multi-statement strings, so
 * we need to translate the provided locations to compensate.  (This lets us
 * avoid re-scanning statements before the one of interest, so it's worth
 * doing.)
 *
 * N.B. There is an assumption that a '-' character at a Const location begins
 * a negative numeric constant.  This precludes there ever being another
 * reason for a constant to start with a '-'.
 *
 * It is the caller's responsibility to free the result, if necessary.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ComputeConstantLengths(
    jstate: *const JumbleState,
    query: *const c_char,
    query_loc: c_int,
) -> *mut LocationLen {
    let locs: *mut LocationLen;
    let yyscanner: core_yyscan_t;
    let mut yyextra: MaybeUninit<core_yy_extra_type> = MaybeUninit::uninit();
    let mut yylval: MaybeUninit<core_YYSTYPE> = MaybeUninit::uninit();
    /* YYLTYPE, #defined as int in parser/scanner.h; uninitialized in the C */
    let mut yylloc: c_int = 0;

    if (*jstate).clocations_count == 0 {
        return core::ptr::null_mut();
    }

    /* Copy constant locations to avoid modifying jstate */
    locs = palloc_array::<LocationLen>((*jstate).clocations_count as Size);
    memcpy(
        locs as *mut c_void,
        (*jstate).clocations as *const c_void,
        ((*jstate).clocations_count as Size).wrapping_mul(size_of::<LocationLen>()),
    );

    /*
     * Sort the records by location so that we can process them in order while
     * scanning the query text.
     */
    if (*jstate).clocations_count > 1 {
        pg_qsort(
            locs as *mut c_void,
            (*jstate).clocations_count as usize,
            size_of::<LocationLen>(),
            Some(CompLocation),
        );
    }

    /* initialize the flex scanner --- should match raw_parser() */
    yyscanner = scanner_init(
        query,
        yyextra.as_mut_ptr(),
        &raw const ScanKeywords,
        (&raw const ScanKeywordTokens).cast::<uint16>(),
    );

    /* Search for each constant, in sequence */
    let mut i: c_int = 0;
    while i < (*jstate).clocations_count {
        let loc: c_int;
        let mut tok: c_int;
        let lc: *mut LocationLen = locs.offset(i as isize);

        /* Ignore constants after the first one in the same location */
        if i > 0 && (*lc).location == (*locs.offset((i - 1) as isize)).location {
            (*lc).length = -1;
            i += 1;
            continue;
        }

        if (*lc).squashed {
            i += 1;
            continue; /* squashable list, ignore */
        }

        /*
         * Adjust the constant's location using the provided starting location
         * of the current statement.  This allows us to avoid scanning a
         * multi-statement string from the beginning.
         */
        loc = (*lc).location.wrapping_sub(query_loc);
        Assert!(loc >= 0);

        /*
         * We have a valid location for a constant that's not a dupe. Lex
         * tokens until we find the desired constant.
         */
        loop {
            tok = core_yylex(yylval.as_mut_ptr(), &raw mut yylloc, yyscanner);

            /* We should not hit end-of-string, but if we do, behave sanely */
            if tok == 0 {
                break; /* out of inner for-loop */
            }

            /*
             * We should find the token position exactly, but if we somehow
             * run past it, work with that.
             */
            if yylloc >= loc {
                if *query.offset(loc as isize) == b'-' as c_char {
                    /*
                     * It's a negative value - this is the one and only case
                     * where we replace more than a single token.
                     *
                     * Do not compensate for the special-case adjustment of
                     * location to that of the leading '-' operator in the
                     * event of a negative constant (see doNegate() in
                     * gram.y).  It is also useful for our purposes to start
                     * from the minus symbol.  In this way, queries like
                     * "select * from foo where bar = 1" and "select * from
                     * foo where bar = -2" can be treated similarly.
                     */
                    tok = core_yylex(yylval.as_mut_ptr(), &raw mut yylloc, yyscanner);
                    if tok == 0 {
                        break; /* out of inner for-loop */
                    }
                }

                /*
                 * We now rely on the assumption that flex has placed a zero
                 * byte after the text of the current token in scanbuf.
                 */
                (*lc).length = strlen((*yyextra.as_ptr()).scanbuf.offset(loc as isize)) as c_int;
                break; /* out of inner for-loop */
            }
        }

        /* If we hit end-of-string, give up, leaving remaining lengths -1 */
        if tok == 0 {
            break;
        }
        i += 1;
    }

    scanner_finish(yyscanner);

    locs
}
