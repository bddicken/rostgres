/*-------------------------------------------------------------------------
 *
 * outfuncs.rs
 *	  Output functions for Postgres tree nodes.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/nodes/outfuncs.rs
 *
 * Ported from outfuncs.c.  The C #includes outfuncs.funcs.c and
 * outfuncs.switch.c, which gen_node_support.pl writes; this file includes
 * their Rust twins, outfuncs.funcs.rs and outfuncs.switch.rs, which the
 * script writes beside them in the build directory.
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
use core::ptr::null;

use pg_sys::libc::isdigit;
use pg_sys::*;

pg_check_decl!(outToken(_, _));
pg_check_decl!(outBitmapset(_, _));
pg_check_decl!(outDatum(_, _, _, _));
pg_check_decl!(outNode(_, _));
pg_check_decl!(nodeToString(_));
pg_check_decl!(nodeToStringWithLocations(_));
pg_check_decl!(bmsToString(_));

/* State flag that determines how nodeToStringInternal() should treat location fields */
static mut write_location_fields: bool = false;

/*
 * appendStringInfo() with a format that the C pastes together from string
 * literals and CppAsString() (" :" CppAsString(fldname) " %d"), which here
 * is made by concat!() and stringify!(), with one argument or none.  The
 * format and the argument are checked against each other at compile time,
 * as appendStringInfo! checks a literal format.
 */
macro_rules! appendStringInfo_pasted {
    ($str:expr, $fmt:expr) => {{
        const __PG_FMT: pg_sys::printf::Parsed = pg_sys::printf::parse($fmt);
        const _: () = pg_sys::printf::check_count(&__PG_FMT, 0usize);
        appendStringInfo($str, concat!($fmt, "\0").as_ptr().cast::<c_char>())
    }};
    ($str:expr, $fmt:expr, $arg:expr) => {{
        const __PG_FMT: pg_sys::printf::Parsed = pg_sys::printf::parse($fmt);
        const _: () = pg_sys::printf::check_count(&__PG_FMT, 1usize);
        appendStringInfo(
            $str,
            concat!($fmt, "\0").as_ptr().cast::<c_char>(),
            <_ as pg_sys::printf::PrintfArg<{ __PG_FMT.kinds[0] }>>::into_abi($arg),
        )
    }};
}

/*
 * Macros to simplify output of different kinds of fields.  Use these
 * wherever possible to reduce the chance for silly typos.  Note that these
 * hard-wire conventions about the names of the local variables in an Out
 * routine.
 *
 * (The Rust macros take those locals, str and node, as their first
 * arguments; the field is named as in the C, see node_field! in crate.rs,
 * and the label written is the C's name of it.)
 */

/* Write the label for the node type */
macro_rules! WRITE_NODE_TYPE {
    ($str:ident, $nodelabel:literal) => {
        appendStringInfoString($str, concat!($nodelabel, "\0").as_ptr().cast::<c_char>())
    };
}

/* Write an integer field (anything written as ":fldname %d") */
macro_rules! WRITE_INT_FIELD {
    ($str:ident, $node:ident, $($fldname:tt).+) => {
        /* the field is promoted to int, as the C's variadic call does */
        appendStringInfo_pasted!(
            $str,
            concat!(" :", stringify!($($fldname).+), " %d"),
            node_field!($node, $($fldname).+) as c_int
        )
    };
}

/* Write an unsigned integer field (anything written as ":fldname %u") */
macro_rules! WRITE_UINT_FIELD {
    ($str:ident, $node:ident, $($fldname:tt).+) => {
        appendStringInfo_pasted!(
            $str,
            concat!(" :", stringify!($($fldname).+), " %u"),
            node_field!($node, $($fldname).+)
        )
    };
}

/* Write a signed integer field (anything written with INT64_FORMAT) */
macro_rules! WRITE_INT64_FIELD {
    ($str:ident, $node:ident, $($fldname:tt).+) => {
        appendStringInfo_pasted!(
            $str,
            concat!(" :", stringify!($($fldname).+), " %lld"),
            node_field!($node, $($fldname).+)
        )
    };
}

/* Write an unsigned integer field (anything written with UINT64_FORMAT) */
macro_rules! WRITE_UINT64_FIELD {
    ($str:ident, $node:ident, $($fldname:tt).+) => {
        appendStringInfo_pasted!(
            $str,
            concat!(" :", stringify!($($fldname).+), " %llu"),
            node_field!($node, $($fldname).+)
        )
    };
}

/* Write an OID field (don't hard-wire assumption that OID is same as uint) */
macro_rules! WRITE_OID_FIELD {
    ($str:ident, $node:ident, $($fldname:tt).+) => {
        appendStringInfo_pasted!(
            $str,
            concat!(" :", stringify!($($fldname).+), " %u"),
            node_field!($node, $($fldname).+)
        )
    };
}

/* Write a long-integer field */
macro_rules! WRITE_LONG_FIELD {
    ($str:ident, $node:ident, $($fldname:tt).+) => {
        appendStringInfo_pasted!(
            $str,
            concat!(" :", stringify!($($fldname).+), " %ld"),
            node_field!($node, $($fldname).+)
        )
    };
}

/* Write a char field (ie, one ascii character) */
macro_rules! WRITE_CHAR_FIELD {
    ($str:ident, $node:ident, $($fldname:tt).+) => {{
        appendStringInfo_pasted!($str, concat!(" :", stringify!($($fldname).+), " "));
        outChar($str, node_field!($node, $($fldname).+));
    }};
}

/* Write an enumerated-type field as an integer code */
macro_rules! WRITE_ENUM_FIELD {
    ($str:ident, $node:ident, $($fldname:tt).+, $enumtype:ty) => {
        appendStringInfo_pasted!(
            $str,
            concat!(" :", stringify!($($fldname).+), " %d"),
            node_field!($node, $($fldname).+) as c_int
        )
    };
}

/* Write a float field (actually, they're double) */
macro_rules! WRITE_FLOAT_FIELD {
    ($str:ident, $node:ident, $($fldname:tt).+) => {{
        appendStringInfo_pasted!($str, concat!(" :", stringify!($($fldname).+), " "));
        outDouble($str, node_field!($node, $($fldname).+));
    }};
}

/* Write a boolean field */
macro_rules! WRITE_BOOL_FIELD {
    ($str:ident, $node:ident, $($fldname:tt).+) => {
        appendStringInfo_pasted!(
            $str,
            concat!(" :", stringify!($($fldname).+), " %s"),
            booltostr(node_field!($node, $($fldname).+))
        )
    };
}

/* Write a character-string (possibly NULL) field */
macro_rules! WRITE_STRING_FIELD {
    ($str:ident, $node:ident, $($fldname:tt).+) => {{
        appendStringInfoString(
            $str,
            concat!(" :", stringify!($($fldname).+), " \0").as_ptr().cast::<c_char>(),
        );
        outToken($str, node_field!($node, $($fldname).+));
    }};
}

/* Write a parse location field (actually same as INT case) */
macro_rules! WRITE_LOCATION_FIELD {
    ($str:ident, $node:ident, $($fldname:tt).+) => {
        appendStringInfo_pasted!(
            $str,
            concat!(" :", stringify!($($fldname).+), " %d"),
            if write_location_fields {
                node_field!($node, $($fldname).+)
            } else {
                -1
            }
        )
    };
}

/* Write a Node field */
macro_rules! WRITE_NODE_FIELD {
    ($str:ident, $node:ident, $($fldname:tt).+) => {{
        appendStringInfoString(
            $str,
            concat!(" :", stringify!($($fldname).+), " \0").as_ptr().cast::<c_char>(),
        );
        outNode($str, node_field!($node, $($fldname).+) as *const c_void);
    }};
}

/* Write a bitmapset field */
macro_rules! WRITE_BITMAPSET_FIELD {
    ($str:ident, $node:ident, $($fldname:tt).+) => {{
        appendStringInfoString(
            $str,
            concat!(" :", stringify!($($fldname).+), " \0").as_ptr().cast::<c_char>(),
        );
        outBitmapset($str, node_field!($node, $($fldname).+));
    }};
}

/*
 * The elements of an array field, which the C passes to a function taking
 * a pointer to the first one: the field's value when it is a pointer, its
 * address when it is an inline array (the C's array-to-pointer
 * conversion).  The macros below give it the field's address.
 */
trait ArrayElems {
    type Elem;
    unsafe fn elems(self) -> *const Self::Elem;
}

impl<T> ArrayElems for *const *mut T {
    type Elem = T;
    #[inline(always)]
    unsafe fn elems(self) -> *const T {
        *self
    }
}

impl<T, const N: usize> ArrayElems for *const [T; N] {
    type Elem = T;
    #[inline(always)]
    unsafe fn elems(self) -> *const T {
        self as *const T
    }
}

/* Write a variable-length array (not a List) of Node pointers */
macro_rules! WRITE_NODE_ARRAY {
    ($str:ident, $node:ident, $($fldname:tt).+, $len:expr) => {{
        appendStringInfoString(
            $str,
            concat!(" :", stringify!($($fldname).+), " \0").as_ptr().cast::<c_char>(),
        );
        writeNodeArray(
            $str,
            (&raw const node_field!($node, $($fldname).+)).elems() as *const *const Node,
            ($len) as c_int,
        );
    }};
}

/* Write a variable-length array of AttrNumber */
macro_rules! WRITE_ATTRNUMBER_ARRAY {
    ($str:ident, $node:ident, $($fldname:tt).+, $len:expr) => {{
        appendStringInfoString(
            $str,
            concat!(" :", stringify!($($fldname).+), " \0").as_ptr().cast::<c_char>(),
        );
        writeAttrNumberCols(
            $str,
            (&raw const node_field!($node, $($fldname).+)).elems(),
            ($len) as c_int,
        );
    }};
}

/* Write a variable-length array of Oid */
macro_rules! WRITE_OID_ARRAY {
    ($str:ident, $node:ident, $($fldname:tt).+, $len:expr) => {{
        appendStringInfoString(
            $str,
            concat!(" :", stringify!($($fldname).+), " \0").as_ptr().cast::<c_char>(),
        );
        writeOidCols(
            $str,
            (&raw const node_field!($node, $($fldname).+)).elems(),
            ($len) as c_int,
        );
    }};
}

/* Write a variable-length array of Index */
macro_rules! WRITE_INDEX_ARRAY {
    ($str:ident, $node:ident, $($fldname:tt).+, $len:expr) => {{
        appendStringInfoString(
            $str,
            concat!(" :", stringify!($($fldname).+), " \0").as_ptr().cast::<c_char>(),
        );
        writeIndexCols(
            $str,
            (&raw const node_field!($node, $($fldname).+)).elems(),
            ($len) as c_int,
        );
    }};
}

/* Write a variable-length array of int */
macro_rules! WRITE_INT_ARRAY {
    ($str:ident, $node:ident, $($fldname:tt).+, $len:expr) => {{
        appendStringInfoString(
            $str,
            concat!(" :", stringify!($($fldname).+), " \0").as_ptr().cast::<c_char>(),
        );
        writeIntCols(
            $str,
            (&raw const node_field!($node, $($fldname).+)).elems(),
            ($len) as c_int,
        );
    }};
}

/* Write a variable-length array of bool */
macro_rules! WRITE_BOOL_ARRAY {
    ($str:ident, $node:ident, $($fldname:tt).+, $len:expr) => {{
        appendStringInfoString(
            $str,
            concat!(" :", stringify!($($fldname).+), " \0").as_ptr().cast::<c_char>(),
        );
        writeBoolCols(
            $str,
            (&raw const node_field!($node, $($fldname).+)).elems(),
            ($len) as c_int,
        );
    }};
}

/* #define booltostr(x)  ((x) ? "true" : "false") */
#[inline(always)]
fn booltostr(x: bool) -> *const c_char {
    if x {
        c"true".as_ptr()
    } else {
        c"false".as_ptr()
    }
}

/*
 * outToken
 *	  Convert an ordinary string (eg, an identifier) into a form that
 *	  will be decoded back to a plain token by read.c's functions.
 *
 *	  If a null string pointer is given, it is encoded as '<>'.
 *	  An empty string is encoded as '""'.  To avoid ambiguity, input
 *	  strings beginning with '<' or '"' receive a leading backslash.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn outToken(str: StringInfo, mut s: *const c_char) {
    if s.is_null() {
        appendStringInfoString(str, c"<>".as_ptr());
        return;
    }
    if *s == b'\0' as c_char {
        appendStringInfoString(str, c"\"\"".as_ptr());
        return;
    }

    /*
     * Look for characters or patterns that are treated specially by read.c
     * (either in pg_strtok() or in nodeRead()), and therefore need a
     * protective backslash.
     */
    /* These characters only need to be quoted at the start of the string */
    if *s == b'<' as c_char
        || *s == b'"' as c_char
        || isdigit(*s as c_uchar as c_int) != 0
        || ((*s == b'+' as c_char || *s == b'-' as c_char)
            && (isdigit(*s.add(1) as c_uchar as c_int) != 0 || *s.add(1) == b'.' as c_char))
    {
        appendStringInfoChar(str, b'\\' as c_char);
    }
    while *s != 0 {
        /* These chars must be backslashed anywhere in the string */
        if *s == b' ' as c_char
            || *s == b'\n' as c_char
            || *s == b'\t' as c_char
            || *s == b'(' as c_char
            || *s == b')' as c_char
            || *s == b'{' as c_char
            || *s == b'}' as c_char
            || *s == b'\\' as c_char
        {
            appendStringInfoChar(str, b'\\' as c_char);
        }
        /* appendStringInfoChar(str, *s++); */
        appendStringInfoChar(str, *s);
        s = s.add(1);
    }
}

/*
 * Convert one char.  Goes through outToken() so that special characters are
 * escaped.
 */
unsafe fn outChar(str: StringInfo, c: c_char) {
    /* uninitialized in the C */
    let mut in_: [c_char; 2] = [0; 2];

    /* Traditionally, we've represented \0 as <>, so keep doing that */
    if c == b'\0' as c_char {
        appendStringInfoString(str, c"<>".as_ptr());
        return;
    }

    in_[0] = c;
    in_[1] = b'\0' as c_char;

    outToken(str, in_.as_ptr());
}

/*
 * Convert a double value, attempting to ensure the value is preserved exactly.
 */
unsafe fn outDouble(str: StringInfo, d: f64) {
    let mut buf: MaybeUninit<[c_char; DOUBLE_SHORTEST_DECIMAL_LEN as usize]> =
        MaybeUninit::uninit();

    double_to_shortest_decimal_buf(d, buf.as_mut_ptr() as *mut c_char);
    appendStringInfoString(str, buf.as_ptr() as *const c_char);
}

/*
 * common implementation for scalar-array-writing functions
 *
 * The data format is either "<>" for a NULL pointer or "(item item item)".
 * fmtstr must include a leading space, and the rest of it must produce
 * something that will be seen as a single simple token by pg_strtok().
 * convfunc can be empty, or the name of a conversion macro or function.
 *
 * (In the Rust, convfunc is the conversion the C applies to arr[i] where
 * it passes it to appendStringInfo(): its own, or the default argument
 * promotion when it is empty.)
 */
macro_rules! WRITE_SCALAR_ARRAY {
    ($fnname:ident, $datatype:ty, $fmtstr:literal, $convfunc:expr) => {
        unsafe fn $fnname(str: StringInfo, arr: *const $datatype, len: c_int) {
            if !arr.is_null() {
                appendStringInfoChar(str, b'(' as c_char);
                let mut i: c_int = 0;
                while i < len {
                    appendStringInfo!(str, $fmtstr, ($convfunc)(*arr.offset(i as isize)));
                    i += 1;
                }
                appendStringInfoChar(str, b')' as c_char);
            } else {
                appendStringInfoString(str, c"<>".as_ptr());
            }
        }
    };
}

WRITE_SCALAR_ARRAY!(writeAttrNumberCols, AttrNumber, " %d", |x: AttrNumber| x
    as c_int);
WRITE_SCALAR_ARRAY!(writeOidCols, Oid, " %u", |x: Oid| x);
WRITE_SCALAR_ARRAY!(writeIndexCols, Index, " %u", |x: Index| x);
WRITE_SCALAR_ARRAY!(writeIntCols, c_int, " %d", |x: c_int| x);
WRITE_SCALAR_ARRAY!(writeBoolCols, bool, " %s", booltostr);

/*
 * Print an array (not a List) of Node pointers.
 *
 * The decoration is identical to that of scalar arrays, but we can't
 * quite use appendStringInfo() in the loop.
 */
unsafe fn writeNodeArray(str: StringInfo, arr: *const *const Node, len: c_int) {
    if !arr.is_null() {
        appendStringInfoChar(str, b'(' as c_char);
        let mut i: c_int = 0;
        while i < len {
            appendStringInfoChar(str, b' ' as c_char);
            outNode(str, *arr.offset(i as isize) as *const c_void);
            i += 1;
        }
        appendStringInfoChar(str, b')' as c_char);
    } else {
        appendStringInfoString(str, c"<>".as_ptr());
    }
}

/*
 * Print a List.
 */
unsafe fn _outList(str: StringInfo, node: *const List) {
    pg_func!(_outList);
    let mut lc: *const ListCell;

    appendStringInfoChar(str, b'(' as c_char);

    if IsA(node, T_IntList) {
        appendStringInfoChar(str, b'i' as c_char);
    } else if IsA(node, T_OidList) {
        appendStringInfoChar(str, b'o' as c_char);
    } else if IsA(node, T_XidList) {
        appendStringInfoChar(str, b'x' as c_char);
    }

    foreach!(lc, node, {
        /*
         * For the sake of backward compatibility, we emit a slightly
         * different whitespace format for lists of nodes vs. other types of
         * lists. XXX: is this necessary?
         */
        if IsA(node, T_List) {
            outNode(str, *lfirst(lc));
            if !lnext(node, lc).is_null() {
                appendStringInfoChar(str, b' ' as c_char);
            }
        } else if IsA(node, T_IntList) {
            appendStringInfo!(str, " %d", *lfirst_int(lc));
        } else if IsA(node, T_OidList) {
            appendStringInfo!(str, " %u", lfirst_oid(lc));
        } else if IsA(node, T_XidList) {
            appendStringInfo!(str, " %u", *lfirst_xid(lc));
        } else {
            elog!(
                ERROR,
                "unrecognized list node type: %d",
                (*node).type_ as c_int
            );
        }
    });

    appendStringInfoChar(str, b')' as c_char);
}

/*
 * outBitmapset -
 *	   converts a bitmap set of integers
 *
 * Note: the output format is "(b int int ...)", similar to an integer List.
 *
 * We export this function for use by extensions that define extensible nodes.
 * That's somewhat historical, though, because calling outNode() will work.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn outBitmapset(str: StringInfo, bms: *const Bitmapset) {
    let mut x: c_int;

    appendStringInfoChar(str, b'(' as c_char);
    appendStringInfoChar(str, b'b' as c_char);
    x = -1;
    loop {
        x = bms_next_member(bms, x);
        if x < 0 {
            break;
        }
        appendStringInfo!(str, " %d", x);
    }
    appendStringInfoChar(str, b')' as c_char);
}

/*
 * Print the value of a Datum given its type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn outDatum(str: StringInfo, value: Datum, typlen: c_int, typbyval: bool) {
    let length: Size;
    let s: *const c_char;

    length = datumGetSize(value, typbyval, typlen);

    if typbyval {
        s = (&raw const value) as *const c_char;
        appendStringInfo!(str, "%zu [ ", length);
        let mut i: Size = 0;
        while i < size_of::<Datum>() as Size {
            appendStringInfo!(str, "%d ", *s.add(i) as c_int);
            i += 1;
        }
        appendStringInfoChar(str, b']' as c_char);
    } else {
        s = DatumGetPointer(value) as *const c_char;
        if s.is_null() {
            appendStringInfoString(str, c"0 [ ]".as_ptr());
        } else {
            appendStringInfo!(str, "%zu [ ", length);
            let mut i: Size = 0;
            while i < length {
                appendStringInfo!(str, "%d ", *s.add(i) as c_int);
                i += 1;
            }
            appendStringInfoChar(str, b']' as c_char);
        }
    }
}

/* #include "outfuncs.funcs.c" */
pg_sys::include_from_build_dir!("src/include/nodes/outfuncs.funcs.rs");

/*
 * Support functions for nodes with custom_read_write attribute or
 * special_read_write attribute
 */

unsafe fn _outConst(str: StringInfo, node: *const Const) {
    WRITE_NODE_TYPE!(str, "CONST");

    WRITE_OID_FIELD!(str, node, consttype);
    WRITE_INT_FIELD!(str, node, consttypmod);
    WRITE_OID_FIELD!(str, node, constcollid);
    WRITE_INT_FIELD!(str, node, constlen);
    WRITE_BOOL_FIELD!(str, node, constbyval);
    WRITE_BOOL_FIELD!(str, node, constisnull);
    WRITE_LOCATION_FIELD!(str, node, location);

    appendStringInfoString(str, c" :constvalue ".as_ptr());
    if (*node).constisnull {
        appendStringInfoString(str, c"<>".as_ptr());
    } else {
        outDatum(
            str,
            (*node).constvalue,
            (*node).constlen as c_int,
            (*node).constbyval,
        );
    }
}

unsafe fn _outBoolExpr(str: StringInfo, node: *const BoolExpr) {
    let mut opstr: *const c_char = null();

    WRITE_NODE_TYPE!(str, "BOOLEXPR");

    /* do-it-yourself enum representation */
    match (*node).boolop {
        AND_EXPR => {
            opstr = c"and".as_ptr();
        }
        OR_EXPR => {
            opstr = c"or".as_ptr();
        }
        NOT_EXPR => {
            opstr = c"not".as_ptr();
        }
        _ => {}
    }
    appendStringInfoString(str, c" :boolop ".as_ptr());
    outToken(str, opstr);

    WRITE_NODE_FIELD!(str, node, args);
    WRITE_LOCATION_FIELD!(str, node, location);
}

unsafe fn _outForeignKeyOptInfo(str: StringInfo, node: *const ForeignKeyOptInfo) {
    WRITE_NODE_TYPE!(str, "FOREIGNKEYOPTINFO");

    WRITE_UINT_FIELD!(str, node, con_relid);
    WRITE_UINT_FIELD!(str, node, ref_relid);
    WRITE_INT_FIELD!(str, node, nkeys);
    WRITE_ATTRNUMBER_ARRAY!(str, node, conkey, (*node).nkeys);
    WRITE_ATTRNUMBER_ARRAY!(str, node, confkey, (*node).nkeys);
    WRITE_OID_ARRAY!(str, node, conpfeqop, (*node).nkeys);
    WRITE_INT_FIELD!(str, node, nmatched_ec);
    WRITE_INT_FIELD!(str, node, nconst_ec);
    WRITE_INT_FIELD!(str, node, nmatched_rcols);
    WRITE_INT_FIELD!(str, node, nmatched_ri);
    /* for compactness, just print the number of matches per column: */
    appendStringInfoString(str, c" :eclass".as_ptr());
    let mut i: c_int = 0;
    while i < (*node).nkeys {
        appendStringInfo!(
            str,
            " %d",
            (!(*(&raw const (*node).eclass)
                .cast::<*mut EquivalenceClass>()
                .offset(i as isize))
            .is_null()) as c_int
        );
        i += 1;
    }
    appendStringInfoString(str, c" :rinfos".as_ptr());
    let mut i: c_int = 0;
    while i < (*node).nkeys {
        appendStringInfo!(
            str,
            " %d",
            list_length(
                *(&raw const (*node).rinfos)
                    .cast::<*mut List>()
                    .offset(i as isize)
            )
        );
        i += 1;
    }
}

unsafe fn _outEquivalenceClass(str: StringInfo, mut node: *const EquivalenceClass) {
    /*
     * To simplify reading, we just chase up to the topmost merged EC and
     * print that, without bothering to show the merge-ees separately.
     */
    while !(*node).ec_merged.is_null() {
        node = (*node).ec_merged;
    }

    WRITE_NODE_TYPE!(str, "EQUIVALENCECLASS");

    WRITE_NODE_FIELD!(str, node, ec_opfamilies);
    WRITE_OID_FIELD!(str, node, ec_collation);
    WRITE_INT_FIELD!(str, node, ec_childmembers_size);
    WRITE_NODE_FIELD!(str, node, ec_members);
    WRITE_NODE_ARRAY!(str, node, ec_childmembers, (*node).ec_childmembers_size);
    WRITE_NODE_FIELD!(str, node, ec_sources);
    /* Only ec_derives_list is written; hash is not serialized. */
    WRITE_NODE_FIELD!(str, node, ec_derives_list);
    WRITE_BITMAPSET_FIELD!(str, node, ec_relids);
    WRITE_BOOL_FIELD!(str, node, ec_has_const);
    WRITE_BOOL_FIELD!(str, node, ec_has_volatile);
    WRITE_BOOL_FIELD!(str, node, ec_broken);
    WRITE_UINT_FIELD!(str, node, ec_sortref);
    WRITE_UINT_FIELD!(str, node, ec_min_security);
    WRITE_UINT_FIELD!(str, node, ec_max_security);
}

unsafe fn _outExtensibleNode(str: StringInfo, node: *const ExtensibleNode) {
    let methods: *const ExtensibleNodeMethods;

    methods = GetExtensibleNodeMethods((*node).extnodename, false);

    WRITE_NODE_TYPE!(str, "EXTENSIBLENODE");

    WRITE_STRING_FIELD!(str, node, extnodename);

    /* serialize the private fields */
    (*methods).nodeOut.unwrap_unchecked()(str, node);
}

unsafe fn _outRangeTblEntry(str: StringInfo, node: *const RangeTblEntry) {
    pg_func!(_outRangeTblEntry);
    WRITE_NODE_TYPE!(str, "RANGETBLENTRY");

    WRITE_NODE_FIELD!(str, node, alias);
    WRITE_NODE_FIELD!(str, node, eref);
    WRITE_ENUM_FIELD!(str, node, rtekind, RTEKind);

    match (*node).rtekind {
        RTE_RELATION => {
            WRITE_OID_FIELD!(str, node, relid);
            WRITE_BOOL_FIELD!(str, node, inh);
            WRITE_CHAR_FIELD!(str, node, relkind);
            WRITE_INT_FIELD!(str, node, rellockmode);
            WRITE_UINT_FIELD!(str, node, perminfoindex);
            WRITE_NODE_FIELD!(str, node, tablesample);
        }
        RTE_SUBQUERY => {
            WRITE_NODE_FIELD!(str, node, subquery);
            WRITE_BOOL_FIELD!(str, node, security_barrier);
            /* we re-use these RELATION fields, too: */
            WRITE_OID_FIELD!(str, node, relid);
            WRITE_BOOL_FIELD!(str, node, inh);
            WRITE_CHAR_FIELD!(str, node, relkind);
            WRITE_INT_FIELD!(str, node, rellockmode);
            WRITE_UINT_FIELD!(str, node, perminfoindex);
        }
        RTE_JOIN => {
            WRITE_ENUM_FIELD!(str, node, jointype, JoinType);
            WRITE_INT_FIELD!(str, node, joinmergedcols);
            WRITE_NODE_FIELD!(str, node, joinaliasvars);
            WRITE_NODE_FIELD!(str, node, joinleftcols);
            WRITE_NODE_FIELD!(str, node, joinrightcols);
            WRITE_NODE_FIELD!(str, node, join_using_alias);
        }
        RTE_FUNCTION => {
            WRITE_NODE_FIELD!(str, node, functions);
            WRITE_BOOL_FIELD!(str, node, funcordinality);
        }
        RTE_TABLEFUNC => {
            WRITE_NODE_FIELD!(str, node, tablefunc);
        }
        RTE_VALUES => {
            WRITE_NODE_FIELD!(str, node, values_lists);
            WRITE_NODE_FIELD!(str, node, coltypes);
            WRITE_NODE_FIELD!(str, node, coltypmods);
            WRITE_NODE_FIELD!(str, node, colcollations);
        }
        RTE_CTE => {
            WRITE_STRING_FIELD!(str, node, ctename);
            WRITE_UINT_FIELD!(str, node, ctelevelsup);
            WRITE_BOOL_FIELD!(str, node, self_reference);
            WRITE_NODE_FIELD!(str, node, coltypes);
            WRITE_NODE_FIELD!(str, node, coltypmods);
            WRITE_NODE_FIELD!(str, node, colcollations);
        }
        RTE_NAMEDTUPLESTORE => {
            WRITE_STRING_FIELD!(str, node, enrname);
            WRITE_FLOAT_FIELD!(str, node, enrtuples);
            WRITE_NODE_FIELD!(str, node, coltypes);
            WRITE_NODE_FIELD!(str, node, coltypmods);
            WRITE_NODE_FIELD!(str, node, colcollations);
            /* we re-use these RELATION fields, too: */
            WRITE_OID_FIELD!(str, node, relid);
        }
        RTE_RESULT => { /* no extra fields */ }
        RTE_GROUP => {
            WRITE_NODE_FIELD!(str, node, groupexprs);
        }
        _ => {
            elog!(ERROR, "unrecognized RTE kind: %d", (*node).rtekind as c_int);
        }
    }

    WRITE_BOOL_FIELD!(str, node, lateral);
    WRITE_BOOL_FIELD!(str, node, inFromCl);
    WRITE_NODE_FIELD!(str, node, securityQuals);
}

unsafe fn _outA_Expr(str: StringInfo, node: *const A_Expr) {
    pg_func!(_outA_Expr);
    WRITE_NODE_TYPE!(str, "A_EXPR");

    match (*node).kind {
        AEXPR_OP => {
            WRITE_NODE_FIELD!(str, node, name);
        }
        AEXPR_OP_ANY => {
            appendStringInfoString(str, c" ANY".as_ptr());
            WRITE_NODE_FIELD!(str, node, name);
        }
        AEXPR_OP_ALL => {
            appendStringInfoString(str, c" ALL".as_ptr());
            WRITE_NODE_FIELD!(str, node, name);
        }
        AEXPR_DISTINCT => {
            appendStringInfoString(str, c" DISTINCT".as_ptr());
            WRITE_NODE_FIELD!(str, node, name);
        }
        AEXPR_NOT_DISTINCT => {
            appendStringInfoString(str, c" NOT_DISTINCT".as_ptr());
            WRITE_NODE_FIELD!(str, node, name);
        }
        AEXPR_NULLIF => {
            appendStringInfoString(str, c" NULLIF".as_ptr());
            WRITE_NODE_FIELD!(str, node, name);
        }
        AEXPR_IN => {
            appendStringInfoString(str, c" IN".as_ptr());
            WRITE_NODE_FIELD!(str, node, name);
        }
        AEXPR_LIKE => {
            appendStringInfoString(str, c" LIKE".as_ptr());
            WRITE_NODE_FIELD!(str, node, name);
        }
        AEXPR_ILIKE => {
            appendStringInfoString(str, c" ILIKE".as_ptr());
            WRITE_NODE_FIELD!(str, node, name);
        }
        AEXPR_SIMILAR => {
            appendStringInfoString(str, c" SIMILAR".as_ptr());
            WRITE_NODE_FIELD!(str, node, name);
        }
        AEXPR_BETWEEN => {
            appendStringInfoString(str, c" BETWEEN".as_ptr());
            WRITE_NODE_FIELD!(str, node, name);
        }
        AEXPR_NOT_BETWEEN => {
            appendStringInfoString(str, c" NOT_BETWEEN".as_ptr());
            WRITE_NODE_FIELD!(str, node, name);
        }
        AEXPR_BETWEEN_SYM => {
            appendStringInfoString(str, c" BETWEEN_SYM".as_ptr());
            WRITE_NODE_FIELD!(str, node, name);
        }
        AEXPR_NOT_BETWEEN_SYM => {
            appendStringInfoString(str, c" NOT_BETWEEN_SYM".as_ptr());
            WRITE_NODE_FIELD!(str, node, name);
        }
        _ => {
            elog!(ERROR, "unrecognized A_Expr_Kind: %d", (*node).kind as c_int);
        }
    }

    WRITE_NODE_FIELD!(str, node, lexpr);
    WRITE_NODE_FIELD!(str, node, rexpr);
    WRITE_LOCATION_FIELD!(str, node, rexpr_list_start);
    WRITE_LOCATION_FIELD!(str, node, rexpr_list_end);
    WRITE_LOCATION_FIELD!(str, node, location);
}

unsafe fn _outInteger(str: StringInfo, node: *const Integer) {
    appendStringInfo!(str, "%d", (*node).ival);
}

unsafe fn _outFloat(str: StringInfo, node: *const Float) {
    /*
     * We assume the value is a valid numeric literal and so does not need
     * quoting.
     */
    appendStringInfoString(str, (*node).fval);
}

unsafe fn _outBoolean(str: StringInfo, node: *const Boolean) {
    appendStringInfoString(
        str,
        if (*node).boolval {
            c"true".as_ptr()
        } else {
            c"false".as_ptr()
        },
    );
}

unsafe fn _outString(str: StringInfo, node: *const String) {
    /*
     * We use outToken to provide escaping of the string's content, but we
     * don't want it to convert an empty string to '""', because we're putting
     * double quotes around the string already.
     */
    appendStringInfoChar(str, b'"' as c_char);
    if *(*node).sval != b'\0' as c_char {
        outToken(str, (*node).sval);
    }
    appendStringInfoChar(str, b'"' as c_char);
}

unsafe fn _outBitString(str: StringInfo, node: *const BitString) {
    /*
     * The lexer will always produce a string starting with 'b' or 'x'.  There
     * might be characters following that that need escaping, but outToken
     * won't escape the 'b' or 'x'.  This is relied on by nodeTokenType.
     */
    Assert!(*(*node).bsval == b'b' as c_char || *(*node).bsval == b'x' as c_char);
    outToken(str, (*node).bsval);
}

unsafe fn _outA_Const(str: StringInfo, node: *const A_Const) {
    WRITE_NODE_TYPE!(str, "A_CONST");

    if (*node).isnull {
        appendStringInfoString(str, c" NULL".as_ptr());
    } else {
        appendStringInfoString(str, c" :val ".as_ptr());
        outNode(str, &raw const (*node).val as *const c_void);
    }
    WRITE_LOCATION_FIELD!(str, node, location);
}

/* #include "outfuncs.switch.c": the macro outfuncs_switch!, used below */
pg_sys::include_from_build_dir!("src/include/nodes/outfuncs.switch.rs");

/*
 * outNode -
 *	  converts a Node into ascii string and append it to 'str'
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn outNode(str: StringInfo, obj: *const c_void) {
    pg_func!(outNode);
    /* Guard against stack overflow due to overly complex expressions */
    check_stack_depth();

    if obj.is_null() {
        appendStringInfoString(str, c"<>".as_ptr());
    } else if IsA(obj, T_List) || IsA(obj, T_IntList) || IsA(obj, T_OidList) || IsA(obj, T_XidList)
    {
        _outList(str, obj as *const List);
    }
    /* nodeRead does not want to see { } around these! */
    else if IsA(obj, T_Integer) {
        _outInteger(str, obj as *const Integer);
    } else if IsA(obj, T_Float) {
        _outFloat(str, obj as *const Float);
    } else if IsA(obj, T_Boolean) {
        _outBoolean(str, obj as *const Boolean);
    } else if IsA(obj, T_String) {
        _outString(str, obj as *const String);
    } else if IsA(obj, T_BitString) {
        _outBitString(str, obj as *const BitString);
    } else if IsA(obj, T_Bitmapset) {
        outBitmapset(str, obj as *const Bitmapset);
    } else {
        appendStringInfoChar(str, b'{' as c_char);
        outfuncs_switch!(str, obj,
            _ => {
                /*
                 * This should be an ERROR, but it's too useful to be able to
                 * dump structures that outNode only understands part of.
                 */
                elog!(
                    WARNING,
                    "could not dump unrecognized node type: %d",
                    nodeTag(obj) as c_int
                );
            }
        );
        appendStringInfoChar(str, b'}' as c_char);
    }
}

/*
 * nodeToString -
 *	   returns the ascii representation of the Node as a palloc'd string
 *
 * write_loc_fields determines whether location fields are output with their
 * actual value rather than -1.  The actual value can be useful for debugging,
 * but for most uses, the actual value is not useful, since the original query
 * string is no longer available.
 */
unsafe fn nodeToStringInternal(obj: *const c_void, write_loc_fields: bool) -> *mut c_char {
    let mut str: MaybeUninit<StringInfoData> = MaybeUninit::uninit();
    let save_write_location_fields: bool;

    save_write_location_fields = write_location_fields;
    write_location_fields = write_loc_fields;

    /* see stringinfo.h for an explanation of this maneuver */
    initStringInfo(str.as_mut_ptr());
    outNode(str.as_mut_ptr(), obj);

    write_location_fields = save_write_location_fields;

    (*str.as_ptr()).data
}

/*
 * Externally visible entry points
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nodeToString(obj: *const c_void) -> *mut c_char {
    nodeToStringInternal(obj, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nodeToStringWithLocations(obj: *const c_void) -> *mut c_char {
    nodeToStringInternal(obj, true)
}

/*
 * bmsToString -
 *	   returns the ascii representation of the Bitmapset as a palloc'd string
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bmsToString(bms: *const Bitmapset) -> *mut c_char {
    let mut str: MaybeUninit<StringInfoData> = MaybeUninit::uninit();

    /* see stringinfo.h for an explanation of this maneuver */
    initStringInfo(str.as_mut_ptr());
    outBitmapset(str.as_mut_ptr(), bms);
    (*str.as_ptr()).data
}
