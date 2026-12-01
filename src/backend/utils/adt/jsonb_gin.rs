/*-------------------------------------------------------------------------
 *
 * jsonb_gin.rs
 *	 GIN support functions for jsonb
 *
 * Copyright (c) 2014-2026, PostgreSQL Global Development Group
 *
 * We provide two opclasses for jsonb indexing: jsonb_ops and jsonb_path_ops.
 * For their description see json.sgml and comments in jsonb.h.
 *
 * The operators support, among the others, "jsonb @? jsonpath" and
 * "jsonb @@ jsonpath".  Expressions containing these operators are easily
 * expressed through each other.
 *
 *	jb @? 'path' <=> jb @@ 'EXISTS(path)'
 *	jb @@ 'expr' <=> jb @? '$ ? (expr)'
 *
 * Thus, we're going to consider only @@ operator, while regarding @? operator
 * the same is true for jb @@ 'EXISTS(path)'.
 *
 * Result of jsonpath query extraction is a tree, which leaf nodes are index
 * entries and non-leaf nodes are AND/OR logical expressions.  Basically we
 * extract following statements out of jsonpath:
 *
 *	1) "accessors_chain = const",
 *	2) "EXISTS(accessors_chain)".
 *
 * Accessors chain may consist of .key, [*] and [index] accessors.  jsonb_ops
 * additionally supports .* and .**.
 *
 * For now, both jsonb_ops and jsonb_path_ops supports only statements of
 * the 1st find.  jsonb_ops might also support statements of the 2nd kind,
 * but given we have no statistics keys extracted from accessors chain
 * are likely non-selective.  Therefore, we choose to not confuse optimizer
 * and skip statements of the 2nd kind altogether.  In future versions that
 * might be changed.
 *
 * In jsonb_ops statement of the 1st kind is split into expression of AND'ed
 * keys and const.  Sometimes const might be interpreted as both value or key
 * in jsonb_ops.  Then statement of 1st kind is decomposed into the expression
 * below.
 *
 *	key1 AND key2 AND ... AND keyN AND (const_as_value OR const_as_key)
 *
 * jsonb_path_ops transforms each statement of the 1st kind into single hash
 * entry below.
 *
 *	HASH(key1, key2, ... , keyN, const)
 *
 * Despite statements of the 2nd kind are not supported by both jsonb_ops and
 * jsonb_path_ops, EXISTS(path) expressions might be still supported,
 * when statements of 1st kind could be extracted out of their filters.
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/jsonb_gin.rs
 *
 * Ported from jsonb_gin.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strlen};
use pg_sys::*;

pg_check_decl!(gin_compare_jsonb(_));
pg_check_decl!(gin_extract_jsonb(_));
pg_check_decl!(gin_extract_jsonb_query(_));
pg_check_decl!(gin_consistent_jsonb(_));
pg_check_decl!(gin_triconsistent_jsonb(_));
pg_check_decl!(gin_extract_jsonb_path(_));
pg_check_decl!(gin_extract_jsonb_query_path(_));
pg_check_decl!(gin_consistent_jsonb_path(_));
pg_check_decl!(gin_triconsistent_jsonb_path(_));

#[repr(C)]
struct PathHashStack {
    hash: uint32,
    parent: *mut PathHashStack,
}

/* Buffer for GIN entries */
#[repr(C)]
struct GinEntries {
    buf: *mut Datum,
    count: c_int,
    allocated: c_int,
}

/*
 * typedef enum { ... } JsonPathGinNodeType;
 *
 * The enumerators are written as constants of the enum's type, which is
 * unsigned int (no enumerator is negative), as bindgen writes C enums.
 */
type JsonPathGinNodeType = c_uint;
const JSP_GIN_OR: JsonPathGinNodeType = 0;
const JSP_GIN_AND: JsonPathGinNodeType = 1;
const JSP_GIN_ENTRY: JsonPathGinNodeType = 2;

/* The anonymous union of JsonPathGinNode.val, named for Rust */
#[repr(C)]
#[derive(Clone, Copy)]
union JsonPathGinNode_val {
    /* valid for OR and AND nodes */
    nargs: c_int,
    /* index in GinEntries array, valid for ENTRY nodes after entries output */
    entryIndex: c_int,
    /* path hash or key name/scalar, valid for ENTRY nodes before entries output */
    entryDatum: Datum,
}

/* Node in jsonpath expression tree */
#[repr(C)]
struct JsonPathGinNode {
    type_: JsonPathGinNodeType,
    val: JsonPathGinNode_val,
    /* JsonPathGinNode *args[FLEXIBLE_ARRAY_MEMBER]; valid for OR and AND nodes */
    args: [*mut JsonPathGinNode; 0],
}

/*
 * jsonb_ops entry extracted from jsonpath item.  Corresponding path item
 * may be: '.key', '.*', '.**', '[index]' or '[*]'.
 * Entry type is stored in 'type' field.
 */
#[repr(C)]
struct JsonPathGinPathItem {
    parent: *mut JsonPathGinPathItem,
    keyName: Datum,          /* key name (for '.key' path item) or NULL */
    type_: JsonPathItemType, /* type of jsonpath item */
}

/* GIN representation of the extracted json path */
#[repr(C)]
#[derive(Clone, Copy)]
union JsonPathGinPath {
    items: *mut JsonPathGinPathItem, /* list of path items (jsonb_ops) */
    hash: uint32,                    /* hash of the path (jsonb_path_ops) */
}

/* Callback, which stores information about path item into JsonPathGinPath */
type JsonPathGinAddPathItemFunc =
    Option<unsafe fn(path: *mut JsonPathGinPath, jsp: *mut JsonPathItem) -> bool>;

/*
 * Callback, which extracts set of nodes from statement of 1st kind
 * (scalar != NULL) or statement of 2nd kind (scalar == NULL).
 */
type JsonPathGinExtractNodesFunc = Option<
    unsafe fn(
        cxt: *mut JsonPathGinContext,
        path: JsonPathGinPath,
        scalar: *mut JsonbValue,
        nodes: *mut List,
    ) -> *mut List,
>;

/* Context for jsonpath entries extraction */
#[repr(C)]
struct JsonPathGinContext {
    add_path_item: JsonPathGinAddPathItemFunc,
    extract_nodes: JsonPathGinExtractNodesFunc,
    lax: bool,
}

/*
 * The forward declarations of make_text_key, make_scalar_key and
 * extract_jsp_bool_expr are not needed in Rust.
 */

/*
 * The address of node->args[i], the flexible array member.
 */
#[inline(always)]
unsafe fn jsp_gin_node_arg(node: *mut JsonPathGinNode, i: c_int) -> *mut *mut JsonPathGinNode {
    (&raw mut (*node).args)
        .cast::<*mut JsonPathGinNode>()
        .offset(i as isize)
}

/* Initialize GinEntries struct */
unsafe fn init_gin_entries(entries: *mut GinEntries, preallocated: c_int) {
    (*entries).allocated = preallocated;
    (*entries).buf = if preallocated != 0 {
        palloc_array::<Datum>(preallocated as Size)
    } else {
        null_mut()
    };
    (*entries).count = 0;
}

/* Add new entry to GinEntries */
unsafe fn add_gin_entry(entries: *mut GinEntries, entry: Datum) -> c_int {
    let id: c_int = (*entries).count;

    if (*entries).count >= (*entries).allocated {
        if (*entries).allocated != 0 {
            (*entries).allocated = (*entries).allocated.wrapping_mul(2);
            (*entries).buf = repalloc_array::<Datum>((*entries).buf, (*entries).allocated as Size);
        } else {
            (*entries).allocated = 8;
            (*entries).buf = palloc_array::<Datum>((*entries).allocated as Size);
        }
    }

    /* entries->buf[entries->count++] = entry; */
    *(*entries).buf.offset((*entries).count as isize) = entry;
    (*entries).count = (*entries).count.wrapping_add(1);

    id
}

/*
 *
 * jsonb_ops GIN opclass support functions
 *
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_compare_jsonb(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let arg2: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let result: int32;
    let a1p: *mut c_char;
    let a2p: *mut c_char;
    let len1: c_int;
    let len2: c_int;

    a1p = VARDATA_ANY(arg1);
    a2p = VARDATA_ANY(arg2);

    len1 = VARSIZE_ANY_EXHDR(arg1) as c_int;
    len2 = VARSIZE_ANY_EXHDR(arg2) as c_int;

    /* Compare text as bttextcmp does, but always using C collation */
    result = varstr_cmp(a1p, len1, a2p, len2, C_COLLATION_OID as Oid);

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    Int32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_extract_jsonb(fcinfo: FunctionCallInfo) -> Datum {
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let nentries: *mut int32 = PG_GETARG_POINTER(fcinfo, 1) as *mut int32;
    let total: c_int = JB_ROOT_COUNT(jb) as c_int;
    let mut it: *mut JsonbIterator;
    let mut v = MaybeUninit::<JsonbValue>::uninit();
    let mut r: JsonbIteratorToken;
    let mut entries = MaybeUninit::<GinEntries>::uninit();

    /* If the root level is empty, we certainly have no keys */
    if total == 0 {
        *nentries = 0;
        return PointerGetDatum(null_mut::<c_void>());
    }

    /* Otherwise, use 2 * root count as initial estimate of result size */
    init_gin_entries(entries.as_mut_ptr(), total.wrapping_mul(2));

    it = JsonbIteratorInit(&raw mut (*jb).root);

    /* while ((r = JsonbIteratorNext(&it, &v, false)) != WJB_DONE) */
    loop {
        r = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), false);
        if r == WJB_DONE {
            break;
        }

        match r {
            WJB_KEY => {
                add_gin_entry(entries.as_mut_ptr(), make_scalar_key(v.as_ptr(), true));
            }
            WJB_ELEM => {
                /* Pretend string array elements are keys, see jsonb.h */
                add_gin_entry(
                    entries.as_mut_ptr(),
                    make_scalar_key(v.as_ptr(), (*v.as_ptr()).type_ == jbvString),
                );
            }
            WJB_VALUE => {
                add_gin_entry(entries.as_mut_ptr(), make_scalar_key(v.as_ptr(), false));
            }
            _ => { /* we can ignore structural items */ }
        }
    }

    *nentries = (*entries.as_ptr()).count;

    PointerGetDatum((*entries.as_ptr()).buf)
}

/* Append JsonPathGinPathItem to JsonPathGinPath (jsonb_ops) */
unsafe fn jsonb_ops__add_path_item(path: *mut JsonPathGinPath, jsp: *mut JsonPathItem) -> bool {
    let pentry: *mut JsonPathGinPathItem;
    let keyName: Datum;

    match (*jsp).type_ {
        jpiRoot => {
            (*path).items = null_mut(); /* reset path */
            return true;
        }

        jpiKey => {
            let mut len: c_int = 0;
            let key: *mut c_char = jspGetString(jsp, &raw mut len);

            keyName = make_text_key(JGINFLAG_KEY as c_char, key, len);
        }

        jpiAny | jpiAnyKey | jpiAnyArray | jpiIndexArray => {
            keyName = PointerGetDatum(null_mut::<c_void>());
        }

        _ => {
            /* other path items like item methods are not supported */
            return false;
        }
    }

    pentry = palloc_object::<JsonPathGinPathItem>();

    (*pentry).type_ = (*jsp).type_;
    (*pentry).keyName = keyName;
    (*pentry).parent = (*path).items;

    (*path).items = pentry;

    true
}

/* Combine existing path hash with next key hash (jsonb_path_ops) */
unsafe fn jsonb_path_ops__add_path_item(
    path: *mut JsonPathGinPath,
    jsp: *mut JsonPathItem,
) -> bool {
    match (*jsp).type_ {
        jpiRoot => {
            (*path).hash = 0; /* reset path hash */
            true
        }

        jpiKey => {
            let mut jbv: JsonbValue = zeroed();

            jbv.type_ = jbvString;
            jbv.val.string.val = jspGetString(jsp, &raw mut jbv.val.string.len);

            JsonbHashScalarValue(&raw const jbv, &raw mut (*path).hash);
            true
        }

        jpiIndexArray | jpiAnyArray => {
            true /* path hash is unchanged */
        }

        _ => {
            /* other items (wildcard paths, item methods) are not supported */
            false
        }
    }
}

unsafe fn make_jsp_entry_node(entry: Datum) -> *mut JsonPathGinNode {
    let node: *mut JsonPathGinNode =
        palloc(offset_of!(JsonPathGinNode, args)) as *mut JsonPathGinNode;

    (*node).type_ = JSP_GIN_ENTRY;
    (*node).val.entryDatum = entry;

    node
}

unsafe fn make_jsp_entry_node_scalar(scalar: *mut JsonbValue, iskey: bool) -> *mut JsonPathGinNode {
    make_jsp_entry_node(make_scalar_key(scalar, iskey))
}

unsafe fn make_jsp_expr_node(type_: JsonPathGinNodeType, nargs: c_int) -> *mut JsonPathGinNode {
    /* nargs is converted to size_t, as in the C */
    let node: *mut JsonPathGinNode = palloc(
        offset_of!(JsonPathGinNode, args)
            .wrapping_add(size_of::<*mut JsonPathGinNode>().wrapping_mul(nargs as Size)),
    ) as *mut JsonPathGinNode;

    (*node).type_ = type_;
    (*node).val.nargs = nargs;

    node
}

unsafe fn make_jsp_expr_node_args(
    type_: JsonPathGinNodeType,
    args: *mut List,
) -> *mut JsonPathGinNode {
    let node: *mut JsonPathGinNode = make_jsp_expr_node(type_, list_length(args));
    let mut lc: *mut ListCell;
    let mut i: c_int = 0;

    foreach!(lc, args, {
        /* node->args[i++] = lfirst(lc); */
        *jsp_gin_node_arg(node, i) = *lfirst(lc) as *mut JsonPathGinNode;
        i += 1;
    });

    node
}

unsafe fn make_jsp_expr_node_binary(
    type_: JsonPathGinNodeType,
    arg1: *mut JsonPathGinNode,
    arg2: *mut JsonPathGinNode,
) -> *mut JsonPathGinNode {
    let node: *mut JsonPathGinNode = make_jsp_expr_node(type_, 2);

    *jsp_gin_node_arg(node, 0) = arg1;
    *jsp_gin_node_arg(node, 1) = arg2;

    node
}

/* Append a list of nodes from the jsonpath (jsonb_ops). */
unsafe fn jsonb_ops__extract_nodes(
    cxt: *mut JsonPathGinContext,
    path: JsonPathGinPath,
    scalar: *mut JsonbValue,
    mut nodes: *mut List,
) -> *mut List {
    let mut pentry: *mut JsonPathGinPathItem;

    if !scalar.is_null() {
        let node: *mut JsonPathGinNode;

        /*
         * Append path entry nodes only if scalar is provided.  See header
         * comment for details.
         */
        pentry = path.items;
        while !pentry.is_null() {
            if (*pentry).type_ == jpiKey {
                /* only keys are indexed */
                nodes = lappend(nodes, make_jsp_entry_node((*pentry).keyName) as *mut c_void);
            }
            pentry = (*pentry).parent;
        }

        /* Append scalar node for equality queries. */
        if (*scalar).type_ == jbvString {
            let last: *mut JsonPathGinPathItem = path.items;
            let key_entry: GinTernaryValue;

            /*
             * Assuming that jsonb_ops interprets string array elements as
             * keys, we may extract key or non-key entry or even both.  In the
             * latter case we create OR-node.  It is possible in lax mode
             * where arrays are automatically unwrapped, or in strict mode for
             * jpiAny items.  Also, root scalars are stored as single-element
             * arrays, so those will be key entries.
             */

            if (*cxt).lax {
                key_entry = GIN_MAYBE as GinTernaryValue;
            } else if last.is_null() {
                /* root ($) */
                key_entry = GIN_TRUE as GinTernaryValue;
            } else if (*last).type_ == jpiAnyArray || (*last).type_ == jpiIndexArray {
                key_entry = GIN_TRUE as GinTernaryValue;
            } else if (*last).type_ == jpiAny {
                key_entry = GIN_MAYBE as GinTernaryValue;
            } else {
                key_entry = GIN_FALSE as GinTernaryValue;
            }

            if key_entry as c_int == GIN_MAYBE {
                let n1: *mut JsonPathGinNode = make_jsp_entry_node_scalar(scalar, true);
                let n2: *mut JsonPathGinNode = make_jsp_entry_node_scalar(scalar, false);

                node = make_jsp_expr_node_binary(JSP_GIN_OR, n1, n2);
            } else {
                node = make_jsp_entry_node_scalar(scalar, key_entry as c_int == GIN_TRUE);
            }
        } else {
            node = make_jsp_entry_node_scalar(scalar, false);
        }

        nodes = lappend(nodes, node as *mut c_void);
    }

    nodes
}

/* Append a list of nodes from the jsonpath (jsonb_path_ops). */
#[allow(unused_variables)] /* cxt is unused, as in the C */
unsafe fn jsonb_path_ops__extract_nodes(
    cxt: *mut JsonPathGinContext,
    path: JsonPathGinPath,
    scalar: *mut JsonbValue,
    nodes: *mut List,
) -> *mut List {
    if !scalar.is_null() {
        /* append path hash node for equality queries */
        let mut hash: uint32 = path.hash;

        JsonbHashScalarValue(scalar, &raw mut hash);

        lappend(
            nodes,
            make_jsp_entry_node(UInt32GetDatum(hash)) as *mut c_void,
        )
    } else {
        /* jsonb_path_ops doesn't support EXISTS queries => nothing to append */
        nodes
    }
}

/*
 * Extract a list of expression nodes that need to be AND-ed by the caller.
 * Extracted expression is 'path == scalar' if 'scalar' is non-NULL, and
 * 'EXISTS(path)' otherwise.
 */
unsafe fn extract_jsp_path_expr_nodes(
    cxt: *mut JsonPathGinContext,
    mut path: JsonPathGinPath,
    mut jsp: *mut JsonPathItem,
    scalar: *mut JsonbValue,
) -> *mut List {
    let mut next = MaybeUninit::<JsonPathItem>::uninit();
    let mut nodes: *mut List = NIL;

    loop {
        match (*jsp).type_ {
            jpiCurrent => {}

            jpiFilter => {
                let mut arg = MaybeUninit::<JsonPathItem>::uninit();
                let filter: *mut JsonPathGinNode;

                jspGetArg(jsp, arg.as_mut_ptr());

                filter = extract_jsp_bool_expr(cxt, path, arg.as_mut_ptr(), false);

                if !filter.is_null() {
                    nodes = lappend(nodes, filter as *mut c_void);
                }
            }

            _ => {
                if !(*cxt).add_path_item.unwrap_unchecked()(&raw mut path, jsp) {
                    /*
                     * Path is not supported by the index opclass, return only
                     * the extracted filter nodes.
                     */
                    return nodes;
                }
            }
        }

        /* jsp may point to next; jspGetNext() reads it before writing */
        if !jspGetNext(jsp, next.as_mut_ptr()) {
            break;
        }

        jsp = next.as_mut_ptr();
    }

    /*
     * Append nodes from the path expression itself to the already extracted
     * list of filter nodes.
     */
    (*cxt).extract_nodes.unwrap_unchecked()(cxt, path, scalar, nodes)
}

/*
 * Extract an expression node from one of following jsonpath path expressions:
 *   EXISTS(jsp)    (when 'scalar' is NULL)
 *   jsp == scalar  (when 'scalar' is not NULL).
 * Returns NULL if no usable filter expression can be extracted.
 *
 * The current path (@) is passed in 'path'.
 */
unsafe fn extract_jsp_path_expr(
    cxt: *mut JsonPathGinContext,
    path: JsonPathGinPath,
    jsp: *mut JsonPathItem,
    scalar: *mut JsonbValue,
) -> *mut JsonPathGinNode {
    /* extract a list of nodes to be AND-ed */
    let nodes: *mut List = extract_jsp_path_expr_nodes(cxt, path, jsp, scalar);

    if nodes == NIL {
        /* no nodes were extracted => full scan is needed for this path */
        return null_mut();
    }

    if list_length(nodes) == 1 {
        return *linitial(nodes) as *mut JsonPathGinNode; /* avoid extra AND-node */
    }

    /* construct AND-node for path with filters */
    make_jsp_expr_node_args(JSP_GIN_AND, nodes)
}

/*
 * Recursively extract a GIN qual from the boolean jsonpath expression.
 * Returns NULL if no usable indexqual can be extracted.
 */
unsafe fn extract_jsp_bool_expr(
    cxt: *mut JsonPathGinContext,
    path: JsonPathGinPath,
    jsp: *mut JsonPathItem,
    not: bool,
) -> *mut JsonPathGinNode {
    pg_func!(extract_jsp_bool_expr);
    check_stack_depth();

    match (*jsp).type_ {
        /* expr && expr */
        /* expr || expr */
        jpiAnd | jpiOr => {
            /* We use De Morgan's laws to handle a passed-down NOT */
            let is_and: bool = not ^ ((*jsp).type_ == jpiAnd);
            let mut arg = MaybeUninit::<JsonPathItem>::uninit();
            let larg: *mut JsonPathGinNode;
            let rarg: *mut JsonPathGinNode;
            let type_: JsonPathGinNodeType;

            jspGetLeftArg(jsp, arg.as_mut_ptr());
            larg = extract_jsp_bool_expr(cxt, path, arg.as_mut_ptr(), not);

            jspGetRightArg(jsp, arg.as_mut_ptr());
            rarg = extract_jsp_bool_expr(cxt, path, arg.as_mut_ptr(), not);

            if larg.is_null() || rarg.is_null() {
                /*
                 * For OR, we have to fail if either arm is unsupported.
                 * For AND, we can just ignore the unsupported arm and
                 * apply the supported one, relying on indexscan qual
                 * recheck to reject rows that don't match the other arm.
                 */
                if !is_and {
                    return null_mut();
                }

                return if !larg.is_null() { larg } else { rarg };
            }

            type_ = if is_and { JSP_GIN_AND } else { JSP_GIN_OR };

            make_jsp_expr_node_binary(type_, larg, rarg)
        }

        jpiNot => {
            /* !expr  */
            let mut arg = MaybeUninit::<JsonPathItem>::uninit();

            jspGetArg(jsp, arg.as_mut_ptr());

            /* extract child expression inverting 'not' flag */
            extract_jsp_bool_expr(cxt, path, arg.as_mut_ptr(), !not)
        }

        jpiExists => {
            /* EXISTS(path) */
            let mut arg = MaybeUninit::<JsonPathItem>::uninit();

            if not {
                return null_mut(); /* NOT EXISTS is not supported */
            }

            jspGetArg(jsp, arg.as_mut_ptr());

            extract_jsp_path_expr(cxt, path, arg.as_mut_ptr(), null_mut())
        }

        jpiNotEqual => {
            /*
             * 'not' == true case is not supported here because '!(path !=
             * scalar)' is not equivalent to 'path == scalar' in the general
             * case because of sequence comparison semantics: 'path == scalar'
             * === 'EXISTS (path, @ == scalar)', '!(path != scalar)' ===
             * 'FOR_ALL(path, @ == scalar)'. So, we should translate '!(path
             * != scalar)' into GIN query 'path == scalar || EMPTY(path)', but
             * 'EMPTY(path)' queries are not supported by the both jsonb
             * opclasses.  However in strict mode we could omit 'EMPTY(path)'
             * part if the path can return exactly one item (it does not
             * contain wildcard accessors or item methods like .keyvalue()
             * etc.).
             */
            null_mut()
        }

        jpiEqual => {
            /* path == scalar */
            let mut left_item = MaybeUninit::<JsonPathItem>::uninit();
            let mut right_item = MaybeUninit::<JsonPathItem>::uninit();
            let path_item: *mut JsonPathItem;
            let scalar_item: *mut JsonPathItem;
            let mut scalar: JsonbValue = zeroed();

            /* Can't support !(x == y) */
            if not {
                return null_mut();
            }

            jspGetLeftArg(jsp, left_item.as_mut_ptr());
            jspGetRightArg(jsp, right_item.as_mut_ptr());

            /* To build an indexqual, one side must be a simple scalar */
            if jspIsScalar((*left_item.as_ptr()).type_) && !jspHasNext(left_item.as_ptr()) {
                scalar_item = left_item.as_mut_ptr();
                path_item = right_item.as_mut_ptr();
            } else if jspIsScalar((*right_item.as_ptr()).type_) && !jspHasNext(right_item.as_ptr())
            {
                scalar_item = right_item.as_mut_ptr();
                path_item = left_item.as_mut_ptr();
            } else {
                return null_mut();
            }

            match (*scalar_item).type_ {
                jpiNull => {
                    scalar.type_ = jbvNull;
                }
                jpiBool => {
                    scalar.type_ = jbvBool;
                    scalar.val.boolean = *(*scalar_item).content.value.data != 0;
                }
                jpiNumeric => {
                    scalar.type_ = jbvNumeric;
                    scalar.val.numeric = (*scalar_item).content.value.data as Numeric;
                }
                jpiString => {
                    scalar.type_ = jbvString;
                    scalar.val.string.val = (*scalar_item).content.value.data;
                    scalar.val.string.len = (*scalar_item).content.value.datalen;
                }
                _ => {
                    elog!(
                        ERROR,
                        "invalid scalar jsonpath item type: %d",
                        (*scalar_item).type_ as c_int
                    );
                }
            }

            extract_jsp_path_expr(cxt, path, path_item, &raw mut scalar)
        }

        _ => {
            null_mut() /* not a boolean expression */
        }
    }
}

/* Recursively emit all GIN entries found in the node tree */
unsafe fn emit_jsp_gin_entries(node: *mut JsonPathGinNode, entries: *mut GinEntries) {
    check_stack_depth();

    match (*node).type_ {
        JSP_GIN_ENTRY => {
            /* replace datum with its index in the array */
            (*node).val.entryIndex = add_gin_entry(entries, (*node).val.entryDatum);
        }

        JSP_GIN_OR | JSP_GIN_AND => {
            let mut i: c_int;

            i = 0;
            while i < (*node).val.nargs {
                emit_jsp_gin_entries(*jsp_gin_node_arg(node, i), entries);
                i += 1;
            }
        }

        /* The C switch has no default: any other value changes nothing. */
        _ => {}
    }
}

/*
 * Recursively extract GIN entries from jsonpath query.
 * Root expression node is put into (*extra_data)[0].
 */
unsafe fn extract_jsp_query(
    jp: *mut JsonPath,
    strat: StrategyNumber,
    pathOps: bool,
    nentries: *mut int32,
    extra_data: *mut *mut Pointer,
) -> *mut Datum {
    let mut cxt: JsonPathGinContext = zeroed();
    let mut root = MaybeUninit::<JsonPathItem>::uninit();
    let node: *mut JsonPathGinNode;
    let path: JsonPathGinPath = zeroed();
    let mut entries: GinEntries = zeroed();

    cxt.lax = ((*jp).header & JSONPATH_LAX) != 0;

    if pathOps {
        cxt.add_path_item = Some(jsonb_path_ops__add_path_item);
        cxt.extract_nodes = Some(jsonb_path_ops__extract_nodes);
    } else {
        cxt.add_path_item = Some(jsonb_ops__add_path_item);
        cxt.extract_nodes = Some(jsonb_ops__extract_nodes);
    }

    jspInit(root.as_mut_ptr(), jp);

    /* strat is promoted to int for the comparison */
    node = if strat as c_int == JsonbJsonpathExistsStrategyNumber {
        extract_jsp_path_expr(&raw mut cxt, path, root.as_mut_ptr(), null_mut())
    } else {
        extract_jsp_bool_expr(&raw mut cxt, path, root.as_mut_ptr(), false)
    };

    if node.is_null() {
        *nentries = 0;
        return null_mut();
    }

    emit_jsp_gin_entries(node, &raw mut entries);

    *nentries = entries.count;
    if *nentries == 0 {
        return null_mut();
    }

    *extra_data = palloc0_array::<Pointer>(entries.count as Size);
    **extra_data = node as Pointer;

    entries.buf
}

/*
 * Recursively execute jsonpath expression.
 * 'check' is a bool[] or a GinTernaryValue[] depending on 'ternary' flag.
 */
unsafe fn execute_jsp_gin_node(
    node: *mut JsonPathGinNode,
    check: *mut c_void,
    ternary: bool,
) -> GinTernaryValue {
    pg_func!(execute_jsp_gin_node);
    let mut res: GinTernaryValue;
    let mut v: GinTernaryValue;
    let mut i: c_int;

    match (*node).type_ {
        JSP_GIN_AND => {
            res = GIN_TRUE as GinTernaryValue;
            i = 0;
            while i < (*node).val.nargs {
                v = execute_jsp_gin_node(*jsp_gin_node_arg(node, i), check, ternary);
                if v as c_int == GIN_FALSE {
                    return GIN_FALSE as GinTernaryValue;
                } else if v as c_int == GIN_MAYBE {
                    res = GIN_MAYBE as GinTernaryValue;
                }
                i += 1;
            }
            res
        }

        JSP_GIN_OR => {
            res = GIN_FALSE as GinTernaryValue;
            i = 0;
            while i < (*node).val.nargs {
                v = execute_jsp_gin_node(*jsp_gin_node_arg(node, i), check, ternary);
                if v as c_int == GIN_TRUE {
                    return GIN_TRUE as GinTernaryValue;
                } else if v as c_int == GIN_MAYBE {
                    res = GIN_MAYBE as GinTernaryValue;
                }
                i += 1;
            }
            res
        }

        JSP_GIN_ENTRY => {
            let index: c_int = (*node).val.entryIndex;

            if ternary {
                *(check as *mut GinTernaryValue).offset(index as isize)
            } else if *(check as *mut bool).offset(index as isize) {
                GIN_TRUE as GinTernaryValue
            } else {
                GIN_FALSE as GinTernaryValue
            }
        }

        _ => {
            /* the C's "return GIN_FALSE;" after elog() is unreachable */
            elog!(
                ERROR,
                "invalid jsonpath gin node type: %d",
                (*node).type_ as c_int
            );
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_extract_jsonb_query(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(gin_extract_jsonb_query);
    let nentries: *mut int32 = PG_GETARG_POINTER(fcinfo, 1) as *mut int32;
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 2);
    let searchMode: *mut int32 = PG_GETARG_POINTER(fcinfo, 6) as *mut int32;
    let entries: *mut Datum;

    /* strategy is promoted to int for each comparison */
    if strategy as c_int == JsonbContainsStrategyNumber {
        /* Query is a jsonb, so just apply gin_extract_jsonb... */
        entries = DatumGetPointer(DirectFunctionCall2(
            gin_extract_jsonb,
            PG_GETARG_DATUM(fcinfo, 0),
            PointerGetDatum(nentries),
        )) as *mut Datum;
        /* ...although "contains {}" requires a full index scan */
        if *nentries == 0 {
            *searchMode = GIN_SEARCH_MODE_ALL;
        }
    } else if strategy as c_int == JsonbExistsStrategyNumber {
        /* Query is a text string, which we treat as a key */
        let query: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);

        *nentries = 1;
        entries = palloc_object::<Datum>();
        *entries.add(0) = make_text_key(
            JGINFLAG_KEY as c_char,
            VARDATA_ANY(query),
            VARSIZE_ANY_EXHDR(query) as c_int,
        );
    } else if strategy as c_int == JsonbExistsAnyStrategyNumber
        || strategy as c_int == JsonbExistsAllStrategyNumber
    {
        /* Query is a text array; each element is treated as a key */
        let query: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
        let mut key_datums: *mut Datum = null_mut();
        let mut key_nulls: *mut bool = null_mut();
        let mut key_count: c_int = 0;
        let mut i: c_int;
        let mut j: c_int;

        deconstruct_array_builtin(
            query,
            TEXTOID as Oid,
            &raw mut key_datums,
            &raw mut key_nulls,
            &raw mut key_count,
        );

        entries = palloc_array::<Datum>(key_count as Size);

        i = 0;
        j = 0;
        while i < key_count {
            /* Nulls in the array are ignored */
            if *key_nulls.offset(i as isize) {
                i += 1;
                continue;
            }
            /* We rely on the array elements not being toasted */
            *entries.offset(j as isize) = make_text_key(
                JGINFLAG_KEY as c_char,
                VARDATA_ANY(DatumGetPointer(*key_datums.offset(i as isize))),
                VARSIZE_ANY_EXHDR(DatumGetPointer(*key_datums.offset(i as isize))) as c_int,
            );
            j += 1;
            i += 1;
        }

        *nentries = j;
        /* ExistsAll with no keys should match everything */
        if j == 0 && strategy as c_int == JsonbExistsAllStrategyNumber {
            *searchMode = GIN_SEARCH_MODE_ALL;
        }
    } else if strategy as c_int == JsonbJsonpathPredicateStrategyNumber
        || strategy as c_int == JsonbJsonpathExistsStrategyNumber
    {
        let jp: *mut JsonPath = PG_GETARG_JSONPATH_P(fcinfo, 0);
        let extra_data: *mut *mut Pointer = PG_GETARG_POINTER(fcinfo, 4) as *mut *mut Pointer;

        entries = extract_jsp_query(jp, strategy, false, nentries, extra_data);

        if entries.is_null() {
            *searchMode = GIN_SEARCH_MODE_ALL;
        }
    } else {
        /* the C's "entries = NULL;" after elog() is unreachable */
        elog!(ERROR, "unrecognized strategy number: %d", strategy as c_int);
    }

    PointerGetDatum(entries)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_consistent_jsonb(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(gin_consistent_jsonb);
    let check: *mut bool = PG_GETARG_POINTER(fcinfo, 0) as *mut bool;
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 1);
    #[cfg(NOT_USED)]
    let query: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 2);
    let nkeys: int32 = PG_GETARG_INT32(fcinfo, 3);

    let extra_data: *mut Pointer = PG_GETARG_POINTER(fcinfo, 4) as *mut Pointer;
    let recheck: *mut bool = PG_GETARG_POINTER(fcinfo, 5) as *mut bool;
    let mut res: bool = true;
    let mut i: int32;

    if strategy as c_int == JsonbContainsStrategyNumber {
        /*
         * We must always recheck, since we can't tell from the index whether
         * the positions of the matched items match the structure of the query
         * object.  (Even if we could, we'd also have to worry about hashed
         * keys and the index's failure to distinguish keys from string array
         * elements.)  However, the tuple certainly doesn't match unless it
         * contains all the query keys.
         */
        *recheck = true;
        i = 0;
        while i < nkeys {
            if !*check.offset(i as isize) {
                res = false;
                break;
            }
            i += 1;
        }
    } else if strategy as c_int == JsonbExistsStrategyNumber {
        /*
         * Although the key is certainly present in the index, we must recheck
         * because (1) the key might be hashed, and (2) the index match might
         * be for a key that's not at top level of the JSON object.  For (1),
         * we could look at the query key to see if it's hashed and not
         * recheck if not, but the index lacks enough info to tell about (2).
         */
        *recheck = true;
        res = true;
    } else if strategy as c_int == JsonbExistsAnyStrategyNumber {
        /* As for plain exists, we must recheck */
        *recheck = true;
        res = true;
    } else if strategy as c_int == JsonbExistsAllStrategyNumber {
        /* As for plain exists, we must recheck */
        *recheck = true;
        /* ... but unless all the keys are present, we can say "false" */
        i = 0;
        while i < nkeys {
            if !*check.offset(i as isize) {
                res = false;
                break;
            }
            i += 1;
        }
    } else if strategy as c_int == JsonbJsonpathPredicateStrategyNumber
        || strategy as c_int == JsonbJsonpathExistsStrategyNumber
    {
        *recheck = true;

        if nkeys > 0 {
            Assert!(!extra_data.is_null() && !(*extra_data.add(0)).is_null());
            res = execute_jsp_gin_node(
                *extra_data.add(0) as *mut JsonPathGinNode,
                check as *mut c_void,
                false,
            ) as c_int
                != GIN_FALSE;
        }
    } else {
        elog!(ERROR, "unrecognized strategy number: %d", strategy as c_int);
    }

    BoolGetDatum(res)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_triconsistent_jsonb(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(gin_triconsistent_jsonb);
    let check: *mut GinTernaryValue = PG_GETARG_POINTER(fcinfo, 0) as *mut GinTernaryValue;
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 1);
    #[cfg(NOT_USED)]
    let query: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 2);
    let nkeys: int32 = PG_GETARG_INT32(fcinfo, 3);
    let extra_data: *mut Pointer = PG_GETARG_POINTER(fcinfo, 4) as *mut Pointer;
    let mut res: GinTernaryValue = GIN_MAYBE as GinTernaryValue;
    let mut i: int32;

    /*
     * Note that we never return GIN_TRUE, only GIN_MAYBE or GIN_FALSE; this
     * corresponds to always forcing recheck in the regular consistent
     * function, for the reasons listed there.
     */
    if strategy as c_int == JsonbContainsStrategyNumber
        || strategy as c_int == JsonbExistsAllStrategyNumber
    {
        /* All extracted keys must be present */
        i = 0;
        while i < nkeys {
            if *check.offset(i as isize) as c_int == GIN_FALSE {
                res = GIN_FALSE as GinTernaryValue;
                break;
            }
            i += 1;
        }
    } else if strategy as c_int == JsonbExistsStrategyNumber
        || strategy as c_int == JsonbExistsAnyStrategyNumber
    {
        /* At least one extracted key must be present */
        res = GIN_FALSE as GinTernaryValue;
        i = 0;
        while i < nkeys {
            if *check.offset(i as isize) as c_int == GIN_TRUE
                || *check.offset(i as isize) as c_int == GIN_MAYBE
            {
                res = GIN_MAYBE as GinTernaryValue;
                break;
            }
            i += 1;
        }
    } else if strategy as c_int == JsonbJsonpathPredicateStrategyNumber
        || strategy as c_int == JsonbJsonpathExistsStrategyNumber
    {
        if nkeys > 0 {
            Assert!(!extra_data.is_null() && !(*extra_data.add(0)).is_null());
            res = execute_jsp_gin_node(
                *extra_data.add(0) as *mut JsonPathGinNode,
                check as *mut c_void,
                true,
            );

            /* Should always recheck the result */
            if res as c_int == GIN_TRUE {
                res = GIN_MAYBE as GinTernaryValue;
            }
        }
    } else {
        elog!(ERROR, "unrecognized strategy number: %d", strategy as c_int);
    }

    GinTernaryValueGetDatum(res)
}

/*
 *
 * jsonb_path_ops GIN opclass support functions
 *
 * In a jsonb_path_ops index, the GIN keys are uint32 hashes, one per JSON
 * value; but the JSON key(s) leading to each value are also included in its
 * hash computation.  This means we can only support containment queries,
 * but the index can distinguish, for example, {"foo": 42} from {"bar": 42}
 * since different hashes will be generated.
 *
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_extract_jsonb_path(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(gin_extract_jsonb_path);
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let nentries: *mut int32 = PG_GETARG_POINTER(fcinfo, 1) as *mut int32;
    let total: c_int = JB_ROOT_COUNT(jb) as c_int;
    let mut it: *mut JsonbIterator;
    let mut v = MaybeUninit::<JsonbValue>::uninit();
    let mut r: JsonbIteratorToken;
    let mut tail: PathHashStack = zeroed();
    let mut stack: *mut PathHashStack;
    let mut entries = MaybeUninit::<GinEntries>::uninit();

    /* If the root level is empty, we certainly have no keys */
    if total == 0 {
        *nentries = 0;
        return PointerGetDatum(null_mut::<c_void>());
    }

    /* Otherwise, use 2 * root count as initial estimate of result size */
    init_gin_entries(entries.as_mut_ptr(), total.wrapping_mul(2));

    /* We keep a stack of partial hashes corresponding to parent key levels */
    tail.parent = null_mut();
    tail.hash = 0;
    stack = &raw mut tail;

    it = JsonbIteratorInit(&raw mut (*jb).root);

    /* while ((r = JsonbIteratorNext(&it, &v, false)) != WJB_DONE) */
    loop {
        r = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), false);
        if r == WJB_DONE {
            break;
        }

        let parent: *mut PathHashStack;

        match r {
            WJB_BEGIN_ARRAY | WJB_BEGIN_OBJECT => {
                /* Push a stack level for this object */
                parent = stack;
                stack = palloc_object::<PathHashStack>();

                /*
                 * We pass forward hashes from outer nesting levels so that
                 * the hashes for nested values will include outer keys as
                 * well as their own keys.
                 *
                 * Nesting an array within another array will not alter
                 * innermost scalar element hash values, but that seems
                 * inconsequential.
                 */
                (*stack).hash = (*parent).hash;
                (*stack).parent = parent;
            }
            WJB_KEY => {
                /* mix this key into the current outer hash */
                JsonbHashScalarValue(v.as_ptr(), &raw mut (*stack).hash);
                /* hash is now ready to incorporate the value */
            }
            WJB_ELEM | WJB_VALUE => {
                /* mix the element or value's hash into the prepared hash */
                JsonbHashScalarValue(v.as_ptr(), &raw mut (*stack).hash);
                /* and emit an index entry */
                add_gin_entry(entries.as_mut_ptr(), UInt32GetDatum((*stack).hash));
                /* reset hash for next key, value, or sub-object */
                (*stack).hash = (*(*stack).parent).hash;
            }
            WJB_END_ARRAY | WJB_END_OBJECT => {
                /* Pop the stack */
                parent = (*stack).parent;
                pfree(stack as *mut c_void);
                stack = parent;
                /* reset hash for next key, value, or sub-object */
                if !(*stack).parent.is_null() {
                    (*stack).hash = (*(*stack).parent).hash;
                } else {
                    (*stack).hash = 0;
                }
            }
            _ => {
                elog!(ERROR, "invalid JsonbIteratorNext rc: %d", r as c_int);
            }
        }
    }

    *nentries = (*entries.as_ptr()).count;

    PointerGetDatum((*entries.as_ptr()).buf)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_extract_jsonb_query_path(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(gin_extract_jsonb_query_path);
    let nentries: *mut int32 = PG_GETARG_POINTER(fcinfo, 1) as *mut int32;
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 2);
    let searchMode: *mut int32 = PG_GETARG_POINTER(fcinfo, 6) as *mut int32;
    let entries: *mut Datum;

    if strategy as c_int == JsonbContainsStrategyNumber {
        /* Query is a jsonb, so just apply gin_extract_jsonb_path ... */
        entries = DatumGetPointer(DirectFunctionCall2(
            gin_extract_jsonb_path,
            PG_GETARG_DATUM(fcinfo, 0),
            PointerGetDatum(nentries),
        )) as *mut Datum;

        /* ... although "contains {}" requires a full index scan */
        if *nentries == 0 {
            *searchMode = GIN_SEARCH_MODE_ALL;
        }
    } else if strategy as c_int == JsonbJsonpathPredicateStrategyNumber
        || strategy as c_int == JsonbJsonpathExistsStrategyNumber
    {
        let jp: *mut JsonPath = PG_GETARG_JSONPATH_P(fcinfo, 0);
        let extra_data: *mut *mut Pointer = PG_GETARG_POINTER(fcinfo, 4) as *mut *mut Pointer;

        entries = extract_jsp_query(jp, strategy, true, nentries, extra_data);

        if entries.is_null() {
            *searchMode = GIN_SEARCH_MODE_ALL;
        }
    } else {
        /* the C's "entries = NULL;" after elog() is unreachable */
        elog!(ERROR, "unrecognized strategy number: %d", strategy as c_int);
    }

    PointerGetDatum(entries)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_consistent_jsonb_path(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(gin_consistent_jsonb_path);
    let check: *mut bool = PG_GETARG_POINTER(fcinfo, 0) as *mut bool;
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 1);
    #[cfg(NOT_USED)]
    let query: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 2);
    let nkeys: int32 = PG_GETARG_INT32(fcinfo, 3);
    let extra_data: *mut Pointer = PG_GETARG_POINTER(fcinfo, 4) as *mut Pointer;
    let recheck: *mut bool = PG_GETARG_POINTER(fcinfo, 5) as *mut bool;
    let mut res: bool = true;
    let mut i: int32;

    if strategy as c_int == JsonbContainsStrategyNumber {
        /*
         * jsonb_path_ops is necessarily lossy, not only because of hash
         * collisions but also because it doesn't preserve complete
         * information about the structure of the JSON object.  Besides, there
         * are some special rules around the containment of raw scalars in
         * arrays that are not handled here.  So we must always recheck a
         * match.  However, if not all of the keys are present, the tuple
         * certainly doesn't match.
         */
        *recheck = true;
        i = 0;
        while i < nkeys {
            if !*check.offset(i as isize) {
                res = false;
                break;
            }
            i += 1;
        }
    } else if strategy as c_int == JsonbJsonpathPredicateStrategyNumber
        || strategy as c_int == JsonbJsonpathExistsStrategyNumber
    {
        *recheck = true;

        if nkeys > 0 {
            Assert!(!extra_data.is_null() && !(*extra_data.add(0)).is_null());
            res = execute_jsp_gin_node(
                *extra_data.add(0) as *mut JsonPathGinNode,
                check as *mut c_void,
                false,
            ) as c_int
                != GIN_FALSE;
        }
    } else {
        elog!(ERROR, "unrecognized strategy number: %d", strategy as c_int);
    }

    BoolGetDatum(res)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_triconsistent_jsonb_path(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(gin_triconsistent_jsonb_path);
    let check: *mut GinTernaryValue = PG_GETARG_POINTER(fcinfo, 0) as *mut GinTernaryValue;
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 1);
    #[cfg(NOT_USED)]
    let query: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 2);
    let nkeys: int32 = PG_GETARG_INT32(fcinfo, 3);
    let extra_data: *mut Pointer = PG_GETARG_POINTER(fcinfo, 4) as *mut Pointer;
    let mut res: GinTernaryValue = GIN_MAYBE as GinTernaryValue;
    let mut i: int32;

    if strategy as c_int == JsonbContainsStrategyNumber {
        /*
         * Note that we never return GIN_TRUE, only GIN_MAYBE or GIN_FALSE;
         * this corresponds to always forcing recheck in the regular
         * consistent function, for the reasons listed there.
         */
        i = 0;
        while i < nkeys {
            if *check.offset(i as isize) as c_int == GIN_FALSE {
                res = GIN_FALSE as GinTernaryValue;
                break;
            }
            i += 1;
        }
    } else if strategy as c_int == JsonbJsonpathPredicateStrategyNumber
        || strategy as c_int == JsonbJsonpathExistsStrategyNumber
    {
        if nkeys > 0 {
            Assert!(!extra_data.is_null() && !(*extra_data.add(0)).is_null());
            res = execute_jsp_gin_node(
                *extra_data.add(0) as *mut JsonPathGinNode,
                check as *mut c_void,
                true,
            );

            /* Should always recheck the result */
            if res as c_int == GIN_TRUE {
                res = GIN_MAYBE as GinTernaryValue;
            }
        }
    } else {
        elog!(ERROR, "unrecognized strategy number: %d", strategy as c_int);
    }

    GinTernaryValueGetDatum(res)
}

/*
 * Construct a jsonb_ops GIN key from a flag byte and a textual representation
 * (which need not be null-terminated).  This function is responsible
 * for hashing overlength text representations; it will add the
 * JGINFLAG_HASHED bit to the flag value if it does that.
 */
unsafe fn make_text_key(mut flag: c_char, mut str: *const c_char, mut len: c_int) -> Datum {
    let item: *mut text;
    /* uninitialized in the C; snprintf() fills it */
    let mut hashbuf: [c_char; 10] = [0; 10];

    if len > JGIN_MAXLENGTH {
        let hashval: uint32;

        hashval = DatumGetUInt32(hash_any(str as *const c_uchar, len));
        snprintf!(hashbuf.as_mut_ptr(), size_of_val(&hashbuf), "%08x", hashval);
        str = hashbuf.as_ptr();
        len = 8;
        /* flag is promoted to int, OR'd and converted back to char */
        flag = (flag as c_int | JGINFLAG_HASHED) as c_char;
    }

    /*
     * Now build the text Datum.  For simplicity we build a 4-byte-header
     * varlena text Datum here, but we expect it will get converted to short
     * header format when stored in the index.
     */
    item = palloc(VARHDRSZ.wrapping_add(len).wrapping_add(1) as Size) as *mut text;
    SET_VARSIZE(item, VARHDRSZ.wrapping_add(len).wrapping_add(1) as Size);

    *VARDATA(item) = flag;

    memcpy(
        VARDATA(item).add(1) as *mut c_void,
        str as *const c_void,
        len as usize,
    );

    PointerGetDatum(item)
}

/*
 * Create a textual representation of a JsonbValue that will serve as a GIN
 * key in a jsonb_ops index.  is_key is true if the JsonbValue is a key,
 * or if it is a string array element (since we pretend those are keys,
 * see jsonb.h).
 */
unsafe fn make_scalar_key(scalarVal: *const JsonbValue, is_key: bool) -> Datum {
    pg_func!(make_scalar_key);
    let item: Datum;
    let cstr: *mut c_char;

    match (*scalarVal).type_ {
        jbvNull => {
            Assert!(!is_key);
            item = make_text_key(JGINFLAG_NULL as c_char, c"".as_ptr(), 0);
        }
        jbvBool => {
            Assert!(!is_key);
            item = make_text_key(
                JGINFLAG_BOOL as c_char,
                if (*scalarVal).val.boolean {
                    c"t".as_ptr()
                } else {
                    c"f".as_ptr()
                },
                1,
            );
        }
        jbvNumeric => {
            Assert!(!is_key);

            /*
             * A normalized textual representation, free of trailing zeroes,
             * is required so that numerically equal values will produce equal
             * strings.
             *
             * It isn't ideal that numerics are stored in a relatively bulky
             * textual format.  However, it's a notationally convenient way of
             * storing a "union" type in the GIN B-Tree, and indexing Jsonb
             * strings takes precedence.
             */
            cstr = numeric_normalize((*scalarVal).val.numeric);
            item = make_text_key(JGINFLAG_NUM as c_char, cstr, strlen(cstr) as c_int);
            pfree(cstr as *mut c_void);
        }
        jbvString => {
            item = make_text_key(
                (if is_key { JGINFLAG_KEY } else { JGINFLAG_STR }) as c_char,
                (*scalarVal).val.string.val,
                (*scalarVal).val.string.len,
            );
        }
        _ => {
            /* the C's "item = 0;" after elog() is unreachable */
            elog!(
                ERROR,
                "unrecognized jsonb scalar type: %d",
                (*scalarVal).type_ as c_int
            );
        }
    }

    item
}
