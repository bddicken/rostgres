/*-------------------------------------------------------------------------
 *
 * read.rs
 *	  routines to convert a string (legal ascii representation of node) back
 *	  to nodes
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/nodes/read.rs
 *
 * Ported from read.c.
 *
 * HISTORY
 *	  AUTHOR			DATE			MAJOR EVENT
 *	  Andrew Yu			Nov 2, 1994		file creation
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::ptr::null;

use pg_sys::libc::{ERANGE, atoi, errno, isdigit, memcpy, strncmp, strtol, strtoul};
use pg_sys::*;

pg_check_decl!(stringToNode(_));
#[cfg(DEBUG_NODE_TESTS_ENABLED)]
pg_check_decl!(stringToNodeWithLocations(_));
pg_check_decl!(pg_strtok(_));
pg_check_decl!(debackslash(_, _));
pg_check_decl!(nodeRead(_, _));

/* Static state for pg_strtok */
static mut pg_strtok_ptr: *const c_char = null();

/* State flag that determines how readfuncs.c should treat location fields */
#[cfg(DEBUG_NODE_TESTS_ENABLED)]
#[unsafe(no_mangle)]
pub static mut restore_location_fields: bool = false;

/* the variable has the type nodes/readfuncs.h declares for it */
#[cfg(DEBUG_NODE_TESTS_ENABLED)]
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::restore_location_fields,
            &raw mut restore_location_fields,
        ];
    }
};

/*
 * stringToNode -
 *	  builds a Node tree from its string representation (assumed valid)
 *
 * restore_loc_fields instructs readfuncs.c whether to restore location
 * fields rather than set them to -1.  This is currently only supported
 * in builds with DEBUG_NODE_TESTS_ENABLED defined.
 */
#[cfg_attr(not(DEBUG_NODE_TESTS_ENABLED), allow(unused_variables))]
unsafe fn stringToNodeInternal(str: *const c_char, restore_loc_fields: bool) -> *mut c_void {
    let retval: *mut c_void;
    let save_strtok: *const c_char;
    #[cfg(DEBUG_NODE_TESTS_ENABLED)]
    let save_restore_location_fields: bool;

    /*
     * We save and restore the pre-existing state of pg_strtok. This makes the
     * world safe for re-entrant invocation of stringToNode, without incurring
     * a lot of notational overhead by having to pass the next-character
     * pointer around through all the readfuncs.c code.
     */
    save_strtok = pg_strtok_ptr;

    pg_strtok_ptr = str; /* point pg_strtok at the string to read */

    /*
     * If enabled, likewise save/restore the location field handling flag.
     */
    #[cfg(DEBUG_NODE_TESTS_ENABLED)]
    {
        save_restore_location_fields = restore_location_fields;
        restore_location_fields = restore_loc_fields;
    }

    retval = nodeRead(null(), 0); /* do the reading */

    pg_strtok_ptr = save_strtok;

    #[cfg(DEBUG_NODE_TESTS_ENABLED)]
    {
        restore_location_fields = save_restore_location_fields;
    }

    retval
}

/*
 * Externally visible entry points
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn stringToNode(str: *const c_char) -> *mut c_void {
    stringToNodeInternal(str, false)
}

#[cfg(DEBUG_NODE_TESTS_ENABLED)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn stringToNodeWithLocations(str: *const c_char) -> *mut c_void {
    stringToNodeInternal(str, true)
}

/*****************************************************************************
 *
 * the lisp token parser
 *
 *****************************************************************************/

/*
 * pg_strtok --- retrieve next "token" from a string.
 *
 * Works kinda like strtok, except it never modifies the source string.
 * (Instead of storing nulls into the string, the length of the token
 * is returned to the caller.)
 * Also, the rules about what is a token are hard-wired rather than being
 * configured by passing a set of terminating characters.
 *
 * The string is assumed to have been initialized already by stringToNode.
 *
 * The rules for tokens are:
 *	* Whitespace (space, tab, newline) always separates tokens.
 *	* The characters '(', ')', '{', '}' form individual tokens even
 *	  without any whitespace around them.
 *	* Otherwise, a token is all the characters up to the next whitespace
 *	  or occurrence of one of the four special characters.
 *	* A backslash '\' can be used to quote whitespace or one of the four
 *	  special characters, so that it is treated as a plain token character.
 *	  Backslashes themselves must also be backslashed for consistency.
 *	  Any other character can be, but need not be, backslashed as well.
 *	* If the resulting token is '<>' (with no backslash), it is returned
 *	  as a non-NULL pointer to the token but with length == 0.  Note that
 *	  there is no other way to get a zero-length token.
 *
 * Returns a pointer to the start of the next token, and the length of the
 * token (including any embedded backslashes!) in *length.  If there are
 * no more tokens, NULL and 0 are returned.
 *
 * NOTE: this routine doesn't remove backslashes; the caller must do so
 * if necessary (see "debackslash").
 *
 * NOTE: prior to release 7.0, this routine also had a special case to treat
 * a token starting with '"' as extending to the next '"'.  This code was
 * broken, however, since it would fail to cope with a string containing an
 * embedded '"'.  I have therefore removed this special case, and instead
 * introduced rules for using backslashes to quote characters.  Higher-level
 * code should add backslashes to a string constant to ensure it is treated
 * as a single token.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strtok(length: *mut c_int) -> *const c_char {
    let mut local_str: *const c_char; /* working pointer to string */
    let ret_str: *const c_char; /* start of token to return */

    local_str = pg_strtok_ptr;

    while *local_str == b' ' as c_char
        || *local_str == b'\n' as c_char
        || *local_str == b'\t' as c_char
    {
        local_str = local_str.add(1);
    }

    if *local_str == b'\0' as c_char {
        *length = 0;
        pg_strtok_ptr = local_str;
        return null(); /* no more tokens */
    }

    /*
     * Now pointing at start of next token.
     */
    ret_str = local_str;

    if *local_str == b'(' as c_char
        || *local_str == b')' as c_char
        || *local_str == b'{' as c_char
        || *local_str == b'}' as c_char
    {
        /* special 1-character token */
        local_str = local_str.add(1);
    } else {
        /* Normal token, possibly containing backslashes */
        while *local_str != b'\0' as c_char
            && *local_str != b' ' as c_char
            && *local_str != b'\n' as c_char
            && *local_str != b'\t' as c_char
            && *local_str != b'(' as c_char
            && *local_str != b')' as c_char
            && *local_str != b'{' as c_char
            && *local_str != b'}' as c_char
        {
            if *local_str == b'\\' as c_char && *local_str.add(1) != b'\0' as c_char {
                local_str = local_str.add(2);
            } else {
                local_str = local_str.add(1);
            }
        }
    }

    *length = local_str.offset_from(ret_str) as c_int;

    /* Recognize special case for "empty" token */
    if *length == 2 && *ret_str.add(0) == b'<' as c_char && *ret_str.add(1) == b'>' as c_char {
        *length = 0;
    }

    pg_strtok_ptr = local_str;

    ret_str
}

/*
 * debackslash -
 *	  create a palloc'd string holding the given token.
 *	  any protective backslashes in the token are removed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn debackslash(mut token: *const c_char, mut length: c_int) -> *mut c_char {
    let result: *mut c_char = palloc(length.wrapping_add(1) as Size) as *mut c_char;
    let mut ptr: *mut c_char = result;

    while length > 0 {
        if *token == b'\\' as c_char && length > 1 {
            token = token.add(1);
            length -= 1;
        }
        *ptr = *token;
        ptr = ptr.add(1);
        token = token.add(1);
        length -= 1;
    }
    *ptr = b'\0' as c_char;
    result
}

const RIGHT_PAREN: c_int = 1000000 + 1;
const LEFT_PAREN: c_int = 1000000 + 2;
const LEFT_BRACE: c_int = 1000000 + 3;
const OTHER_TOKEN: c_int = 1000000 + 4;

/*
 * nodeTokenType -
 *	  returns the type of the node token contained in token.
 *	  It returns one of the following valid NodeTags:
 *		T_Integer, T_Float, T_Boolean, T_String, T_BitString
 *	  and some of its own:
 *		RIGHT_PAREN, LEFT_PAREN, LEFT_BRACE, OTHER_TOKEN
 *
 *	  Assumption: the ascii representation is legal
 */
unsafe fn nodeTokenType(token: *const c_char, length: c_int) -> NodeTag {
    let retval: NodeTag;
    let mut numptr: *const c_char;
    let mut numlen: c_int;

    /*
     * Check if the token is a number
     */
    numptr = token;
    numlen = length;
    if *numptr == b'+' as c_char || *numptr == b'-' as c_char {
        numptr = numptr.add(1);
        numlen -= 1;
    }
    if (numlen > 0 && isdigit(*numptr as c_uchar as c_int) != 0)
        || (numlen > 1
            && *numptr == b'.' as c_char
            && isdigit(*numptr.add(1) as c_uchar as c_int) != 0)
    {
        /*
         * Yes.  Figure out whether it is integral or float; this requires
         * both a syntax check and a range check. strtoint() can do both for
         * us. We know the token will end at a character that strtoint will
         * stop at, so we do not need to modify the string.
         */
        let mut endptr: *mut c_char = core::ptr::null_mut();

        *errno() = 0;
        let _ = strtoint(numptr, &raw mut endptr, 10);
        if !core::ptr::eq(endptr, token.offset(length as isize)) || *errno() == ERANGE {
            return T_Float;
        }
        return T_Integer;
    }
    /*
     * these three cases do not need length checks, since pg_strtok() will
     * always treat them as single-byte tokens
     */
    else if *token == b'(' as c_char {
        retval = LEFT_PAREN as NodeTag;
    } else if *token == b')' as c_char {
        retval = RIGHT_PAREN as NodeTag;
    } else if *token == b'{' as c_char {
        retval = LEFT_BRACE as NodeTag;
    } else if (length == 4 && strncmp(token, c"true".as_ptr(), 4) == 0)
        || (length == 5 && strncmp(token, c"false".as_ptr(), 5) == 0)
    {
        retval = T_Boolean;
    } else if *token == b'"' as c_char
        && length > 1
        && *token.offset((length - 1) as isize) == b'"' as c_char
    {
        retval = T_String;
    } else if *token == b'b' as c_char || *token == b'x' as c_char {
        retval = T_BitString;
    } else {
        retval = OTHER_TOKEN as NodeTag;
    }
    retval
}

/*
 * nodeRead -
 *	  Slightly higher-level reader.
 *
 * This routine applies some semantic knowledge on top of the purely
 * lexical tokenizer pg_strtok().   It can read
 *	* Value token nodes (integers, floats, booleans, or strings);
 *	* General nodes (via parseNodeString() from readfuncs.c);
 *	* Lists of the above;
 *	* Lists of integers, OIDs, or TransactionIds.
 * The return value is declared void *, not Node *, to avoid having to
 * cast it explicitly in callers that assign to fields of different types.
 *
 * External callers should always pass NULL/0 for the arguments.  Internally
 * a non-NULL token may be passed when the upper recursion level has already
 * scanned the first token of a node's representation.
 *
 * We assume pg_strtok is already initialized with a string to read (hence
 * this should only be invoked from within a stringToNode operation).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nodeRead(mut token: *const c_char, mut tok_len: c_int) -> *mut c_void {
    pg_func!(nodeRead);
    let result: *mut Node;
    let type_: NodeTag;

    if token.is_null() {
        /* need to read a token? */
        token = pg_strtok(&raw mut tok_len);

        if token.is_null() {
            /* end of input */
            return core::ptr::null_mut();
        }
    }

    type_ = nodeTokenType(token, tok_len);

    match type_ as c_int {
        LEFT_BRACE => {
            result = parseNodeString();
            token = pg_strtok(&raw mut tok_len);
            if token.is_null() || *token.add(0) != b'}' as c_char {
                elog!(ERROR, "did not find '}' at end of input node");
            }
        }
        LEFT_PAREN => {
            let mut l: *mut List = NIL;

            /*----------
             * Could be an integer list:	(i int int ...)
             * or an OID list:				(o int int ...)
             * or an XID list:				(x int int ...)
             * or a bitmapset:				(b int int ...)
             * or a list of nodes/values:	(node node ...)
             *----------
             */
            token = pg_strtok(&raw mut tok_len);
            if token.is_null() {
                elog!(ERROR, "unterminated List structure");
            }
            if tok_len == 1 && *token.add(0) == b'i' as c_char {
                /* List of integers */
                loop {
                    let val: c_int;
                    let mut endptr: *mut c_char = core::ptr::null_mut();

                    token = pg_strtok(&raw mut tok_len);
                    if token.is_null() {
                        elog!(ERROR, "unterminated List structure");
                    }
                    if *token.add(0) == b')' as c_char {
                        break;
                    }
                    val = strtol(token, &raw mut endptr, 10) as c_int;
                    if !core::ptr::eq(endptr, token.offset(tok_len as isize)) {
                        elog!(ERROR, "unrecognized integer: \"%.*s\"", tok_len, token);
                    }
                    l = lappend_int(l, val);
                }
                result = l as *mut Node;
            } else if tok_len == 1 && *token.add(0) == b'o' as c_char {
                /* List of OIDs */
                loop {
                    let val: Oid;
                    let mut endptr: *mut c_char = core::ptr::null_mut();

                    token = pg_strtok(&raw mut tok_len);
                    if token.is_null() {
                        elog!(ERROR, "unterminated List structure");
                    }
                    if *token.add(0) == b')' as c_char {
                        break;
                    }
                    val = strtoul(token, &raw mut endptr, 10) as Oid;
                    if !core::ptr::eq(endptr, token.offset(tok_len as isize)) {
                        elog!(ERROR, "unrecognized OID: \"%.*s\"", tok_len, token);
                    }
                    l = lappend_oid(l, val);
                }
                result = l as *mut Node;
            } else if tok_len == 1 && *token.add(0) == b'x' as c_char {
                /* List of TransactionIds */
                loop {
                    let val: TransactionId;
                    let mut endptr: *mut c_char = core::ptr::null_mut();

                    token = pg_strtok(&raw mut tok_len);
                    if token.is_null() {
                        elog!(ERROR, "unterminated List structure");
                    }
                    if *token.add(0) == b')' as c_char {
                        break;
                    }
                    val = strtoul(token, &raw mut endptr, 10) as TransactionId;
                    if !core::ptr::eq(endptr, token.offset(tok_len as isize)) {
                        elog!(ERROR, "unrecognized Xid: \"%.*s\"", tok_len, token);
                    }
                    l = lappend_xid(l, val);
                }
                result = l as *mut Node;
            } else if tok_len == 1 && *token.add(0) == b'b' as c_char {
                /* Bitmapset -- see also _readBitmapset() */
                let mut bms: *mut Bitmapset = core::ptr::null_mut();

                loop {
                    let val: c_int;
                    let mut endptr: *mut c_char = core::ptr::null_mut();

                    token = pg_strtok(&raw mut tok_len);
                    if token.is_null() {
                        elog!(ERROR, "unterminated Bitmapset structure");
                    }
                    if tok_len == 1 && *token.add(0) == b')' as c_char {
                        break;
                    }
                    val = strtol(token, &raw mut endptr, 10) as c_int;
                    if !core::ptr::eq(endptr, token.offset(tok_len as isize)) {
                        elog!(ERROR, "unrecognized integer: \"%.*s\"", tok_len, token);
                    }
                    bms = bms_add_member(bms, val);
                }
                result = bms as *mut Node;
            } else {
                /* List of other node types */
                loop {
                    /* We have already scanned next token... */
                    if *token.add(0) == b')' as c_char {
                        break;
                    }
                    l = lappend(l, nodeRead(token, tok_len));
                    token = pg_strtok(&raw mut tok_len);
                    if token.is_null() {
                        elog!(ERROR, "unterminated List structure");
                    }
                }
                result = l as *mut Node;
            }
        }
        RIGHT_PAREN => {
            elog!(ERROR, "unexpected right parenthesis");
        }
        OTHER_TOKEN => {
            if tok_len == 0 {
                /* must be "<>" --- represents a null pointer */
                result = core::ptr::null_mut();
            } else {
                elog!(ERROR, "unrecognized token: \"%.*s\"", tok_len, token);
            }
        }
        t if t == T_Integer as c_int => {
            /*
             * we know that the token terminates on a char atoi will stop at
             */
            result = makeInteger(atoi(token)) as *mut Node;
        }
        t if t == T_Float as c_int => {
            let fval: *mut c_char = palloc(tok_len.wrapping_add(1) as Size) as *mut c_char;

            memcpy(fval as *mut c_void, token as *const c_void, tok_len as Size);
            *fval.offset(tok_len as isize) = b'\0' as c_char;
            result = makeFloat(fval) as *mut Node;
        }
        t if t == T_Boolean as c_int => {
            result = makeBoolean(*token.add(0) == b't' as c_char) as *mut Node;
        }
        t if t == T_String as c_int => {
            /* need to remove leading and trailing quotes, and backslashes */
            result = makeString(debackslash(token.add(1), tok_len - 2)) as *mut Node;
        }
        t if t == T_BitString as c_int => {
            /* need to remove backslashes, but there are no quotes */
            result = makeBitString(debackslash(token, tok_len)) as *mut Node;
        }
        _ => {
            elog!(ERROR, "unrecognized node type: %d", type_ as c_int);
        }
    }

    result as *mut c_void
}
