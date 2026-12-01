/*-------------------------------------------------------------------------
 *
 * jsonpath.rs
 *	 Input/output and supporting routines for jsonpath
 *
 * jsonpath expression is a chain of path items.  First path item is $, $var,
 * literal or arithmetic expression.  Subsequent path items are accessors
 * (.key, .*, [subscripts], [*]), filters (? (predicate)) and methods (.type(),
 * .size() etc).
 *
 * For instance, structure of path items for simple expression:
 *
 *		$.a[*].type()
 *
 * is pretty evident:
 *
 *		$ => .a => [*] => .type()
 *
 * Some path items such as arithmetic operations, predicates or array
 * subscripts may comprise subtrees.  For instance, more complex expression
 *
 *		($.a + $[1 to 5, 7] ? (@ > 3).double()).type()
 *
 * have following structure of path items:
 *
 *			  +  =>  .type()
 *		  ___/ \___
 *		 /		   \
 *		$ => .a 	$  =>  []  =>	?  =>  .double()
 *						  _||_		|
 *						 /	  \ 	>
 *						to	  to   / \
 *					   / \	  /   @   3
 *					  1   5  7
 *
 * Binary encoding of jsonpath constitutes a sequence of 4-bytes aligned
 * variable-length path items connected by links.  Every item has a header
 * consisting of item type (enum JsonPathItemType) and offset of next item
 * (zero means no next item).  After the header, item may have payload
 * depending on item type.  For instance, payload of '.key' accessor item is
 * length of key name and key name itself.  Payload of '>' arithmetic operator
 * item is offsets of right and left operands.
 *
 * So, binary representation of sample expression above is:
 * (bottom arrows are next links, top lines are argument links)
 *
 *								  _____
 *		 _____				  ___/____ \				__
 *	  _ /_	  \ 		_____/__/____ \ \	   __    _ /_ \
 *	 / /  \    \	   /	/  /	 \ \ \ 	  /  \  / /  \ \
 * +(LR)  $ .a	$  [](* to *, * to *) 1 5 7 ?(A)  >(LR)   @ 3 .double() .type()
 * |	  |  ^	|  ^|						 ^|					  ^		   ^
 * |	  |__|	|__||________________________||___________________|		   |
 * |_______________________________________________________________________|
 *
 * Copyright (c) 2019-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	src/backend/utils/adt/jsonpath.rs
 *
 * Ported from jsonpath.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{strlen, strncmp};
use pg_sys::*;

pg_check_decl!(jsonpath_in(_));
pg_check_decl!(jsonpath_recv(_));
pg_check_decl!(jsonpath_out(_));
pg_check_decl!(jsonpath_send(_));
pg_check_decl!(jspOperationName(_));
pg_check_decl!(jspInit(_, _));
pg_check_decl!(jspInitByBuffer(_, _, _));
pg_check_decl!(jspGetArg(_, _));
pg_check_decl!(jspGetNext(_, _));
pg_check_decl!(jspGetLeftArg(_, _));
pg_check_decl!(jspGetRightArg(_, _));
pg_check_decl!(jspGetBool(_));
pg_check_decl!(jspGetNumeric(_));
pg_check_decl!(jspGetString(_, _));
pg_check_decl!(jspGetArraySubscript(_, _, _, _));
pg_check_decl!(jspIsMutable(_, _, _));

/**************************** INPUT/OUTPUT ********************************/

/*
 * jsonpath type input function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonpath_in(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    /* the size_t is converted to int by the initialization */
    let len: c_int = strlen(in_) as c_int;

    jsonPathFromCstring(in_, len, (*fcinfo).context)
}

/*
 * jsonpath type recv function
 *
 * The type is sent as text in binary mode, so this is almost the same
 * as the input function, but it's prefixed with a version number so we
 * can change the binary format sent in future if necessary. For now,
 * only version 1 is supported.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonpath_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(jsonpath_recv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    /* the uint32 is converted to int by the initialization */
    let version: c_int = pq_getmsgint(buf, 1) as c_int;
    let str: *mut c_char;
    let mut nbytes: c_int = 0;

    if version == JSONPATH_VERSION {
        str = pq_getmsgtext(buf, (*buf).len.wrapping_sub((*buf).cursor), &raw mut nbytes);
    } else {
        elog!(ERROR, "unsupported jsonpath version number: %d", version);
    }

    jsonPathFromCstring(str, nbytes, null_mut())
}

/*
 * jsonpath type output function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonpath_out(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut JsonPath = PG_GETARG_JSONPATH_P(fcinfo, 0);

    /* PG_RETURN_CSTRING(); the Size from VARSIZE is converted to int */
    CStringGetDatum(jsonPathToCstring(null_mut(), in_, VARSIZE(in_) as c_int))
}

/*
 * jsonpath type send function
 *
 * Just send jsonpath as a version number, then a string of text
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonpath_send(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut JsonPath = PG_GETARG_JSONPATH_P(fcinfo, 0);
    let mut buf: MaybeUninit<StringInfoData> = MaybeUninit::uninit();
    let mut jtext: MaybeUninit<StringInfoData> = MaybeUninit::uninit();
    let version: c_int = JSONPATH_VERSION;

    initStringInfo(jtext.as_mut_ptr());
    /* the Size from VARSIZE is converted to int */
    let _ = jsonPathToCstring(jtext.as_mut_ptr(), in_, VARSIZE(in_) as c_int);

    pq_begintypsend(buf.as_mut_ptr());
    /* the int version is converted to the uint8 parameter */
    pq_sendint8(buf.as_mut_ptr(), version as uint8);
    pq_sendtext(
        buf.as_mut_ptr(),
        (*jtext.as_ptr()).data,
        (*jtext.as_ptr()).len,
    );
    pfree((*jtext.as_ptr()).data as *mut c_void);

    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 * Converts C-string to a jsonpath value.
 *
 * Uses jsonpath parser to turn string into an AST, then
 * flattenJsonPathParseItem() does second pass turning AST into binary
 * representation of jsonpath.
 */
unsafe fn jsonPathFromCstring(in_: *mut c_char, len: c_int, escontext: *mut Node) -> Datum {
    pg_func!(jsonPathFromCstring);
    let jsonpath: *mut JsonPathParseResult = parsejsonpath(in_, len, escontext);
    let res: *mut JsonPath;
    let mut buf: MaybeUninit<StringInfoData> = MaybeUninit::uninit();

    if SOFT_ERROR_OCCURRED(escontext) {
        return 0 as Datum;
    }

    if jsonpath.is_null() {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid input syntax for type %s: \"%s\"", c"jsonpath", in_)
        );
    }

    initStringInfo(buf.as_mut_ptr());
    enlargeStringInfo(
        buf.as_mut_ptr(),
        4i32.wrapping_mul(len), /* estimation */
    );

    /* the size_t is converted to the int parameter */
    appendStringInfoSpaces(buf.as_mut_ptr(), JSONPATH_HDRSZ as c_int);

    if !flattenJsonPathParseItem(
        buf.as_mut_ptr(),
        null_mut(),
        escontext,
        (*jsonpath).expr,
        0,
        false,
    ) {
        return 0 as Datum;
    }

    res = (*buf.as_ptr()).data as *mut JsonPath;
    /* the int is converted to the Size parameter */
    SET_VARSIZE(res, (*buf.as_ptr()).len as Size);
    /* the int constant is converted to the uint32 header */
    (*res).header = JSONPATH_VERSION as uint32;
    if (*jsonpath).lax {
        (*res).header |= JSONPATH_LAX;
    }

    /* PG_RETURN_JSONPATH_P() */
    PointerGetDatum(res)
}

/*
 * Converts jsonpath value to a C-string.
 *
 * If 'out' argument is non-null, the resulting C-string is stored inside the
 * StringBuffer.  The resulting string is always returned.
 */
unsafe fn jsonPathToCstring(
    mut out: StringInfo,
    in_: *mut JsonPath,
    estimated_len: c_int,
) -> *mut c_char {
    let mut buf: MaybeUninit<StringInfoData> = MaybeUninit::uninit();
    let mut v: MaybeUninit<JsonPathItem> = MaybeUninit::uninit();

    if out.is_null() {
        out = buf.as_mut_ptr();
        initStringInfo(out);
    }
    enlargeStringInfo(out, estimated_len);

    if ((*in_).header & JSONPATH_LAX) == 0 {
        appendStringInfoString(out, c"strict ".as_ptr());
    }

    jspInit(v.as_mut_ptr(), in_);
    printJsonPathItem(out, v.as_mut_ptr(), false, true);

    (*out).data
}

/*
 * Recursive function converting given jsonpath parse item and all its
 * children into a binary representation.
 */
unsafe fn flattenJsonPathParseItem(
    buf: StringInfo,
    result: *mut c_int,
    escontext: *mut Node,
    item: *mut JsonPathParseItem,
    nestingLevel: c_int,
    insideArraySubscript: bool,
) -> bool {
    pg_func!(flattenJsonPathParseItem);
    /* position from beginning of jsonpath data */
    /* int - size_t is computed in size_t, then converted to int32 */
    let pos: int32 = ((*buf).len as usize).wrapping_sub(JSONPATH_HDRSZ) as int32;
    let mut chld: int32 = 0;
    let next: int32;
    let mut argNestingLevel: c_int = 0;

    check_stack_depth();
    CHECK_FOR_INTERRUPTS();

    appendStringInfoChar(buf, (*item).type_ as c_char);

    /*
     * We align buffer to int32 because a series of int32 values often goes
     * after the header, and we want to read them directly by dereferencing
     * int32 pointer (see jspInitByBuffer()).
     */
    alignStringInfoInt(buf);

    /*
     * Reserve space for next item pointer.  Actual value will be recorded
     * later, after next and children items processing.
     */
    next = reserveSpaceForItemPointer(buf);

    match (*item).type_ {
        jpiString | jpiVariable | jpiKey => {
            appendBinaryStringInfo(
                buf,
                (&raw const (*item).value.string.len) as *const c_void,
                size_of::<uint32>() as c_int,
            );
            /* the uint32 length is converted to the int parameter */
            appendBinaryStringInfo(
                buf,
                (*item).value.string.val as *const c_void,
                (*item).value.string.len as c_int,
            );
            appendStringInfoChar(buf, b'\0' as c_char);
        }
        jpiNumeric => {
            /* the Size from VARSIZE is converted to the int parameter */
            appendBinaryStringInfo(
                buf,
                (*item).value.numeric as *const c_void,
                VARSIZE((*item).value.numeric) as c_int,
            );
        }
        jpiBool => {
            appendBinaryStringInfo(
                buf,
                (&raw const (*item).value.boolean) as *const c_void,
                size_of::<bool>() as c_int,
            );
        }
        jpiAnd | jpiOr | jpiEqual | jpiNotEqual | jpiLess | jpiGreater | jpiLessOrEqual
        | jpiGreaterOrEqual | jpiAdd | jpiSub | jpiMul | jpiDiv | jpiMod | jpiStartsWith
        | jpiDecimal | jpiStrReplace | jpiStrSplitPart => {
            /*
             * First, reserve place for left/right arg's positions, then
             * record both args and sets actual position in reserved
             * places.
             */
            let left: int32 = reserveSpaceForItemPointer(buf);
            let right: int32 = reserveSpaceForItemPointer(buf);

            if (*item).value.args.left.is_null() {
                chld = pos;
            } else if !flattenJsonPathParseItem(
                buf,
                &raw mut chld,
                escontext,
                (*item).value.args.left,
                nestingLevel + argNestingLevel,
                insideArraySubscript,
            ) {
                return false;
            }
            *((*buf).data.offset(left as isize) as *mut int32) = chld.wrapping_sub(pos);

            if (*item).value.args.right.is_null() {
                chld = pos;
            } else if !flattenJsonPathParseItem(
                buf,
                &raw mut chld,
                escontext,
                (*item).value.args.right,
                nestingLevel + argNestingLevel,
                insideArraySubscript,
            ) {
                return false;
            }
            *((*buf).data.offset(right as isize) as *mut int32) = chld.wrapping_sub(pos);
        }
        jpiLikeRegex => {
            let offs: int32;

            appendBinaryStringInfo(
                buf,
                (&raw const (*item).value.like_regex.flags) as *const c_void,
                size_of::<uint32>() as c_int,
            );
            offs = reserveSpaceForItemPointer(buf);
            appendBinaryStringInfo(
                buf,
                (&raw const (*item).value.like_regex.patternlen) as *const c_void,
                size_of::<uint32>() as c_int,
            );
            /* the uint32 length is converted to the int parameter */
            appendBinaryStringInfo(
                buf,
                (*item).value.like_regex.pattern as *const c_void,
                (*item).value.like_regex.patternlen as c_int,
            );
            appendStringInfoChar(buf, b'\0' as c_char);

            if !flattenJsonPathParseItem(
                buf,
                &raw mut chld,
                escontext,
                (*item).value.like_regex.expr,
                nestingLevel,
                insideArraySubscript,
            ) {
                return false;
            }
            *((*buf).data.offset(offs as isize) as *mut int32) = chld.wrapping_sub(pos);
        }
        /*
         * jpiFilter falls through into the unary cases after incrementing
         * argNestingLevel; the increment is done under a test of the type.
         */
        jpiFilter | jpiIsUnknown | jpiNot | jpiPlus | jpiMinus | jpiExists | jpiDatetime
        | jpiTime | jpiTimeTz | jpiTimestamp | jpiTimestampTz | jpiStrLtrim | jpiStrRtrim
        | jpiStrBtrim => {
            if (*item).type_ == jpiFilter {
                argNestingLevel += 1;
            }
            /* pg_fallthrough */

            let arg: int32 = reserveSpaceForItemPointer(buf);

            if (*item).value.arg.is_null() {
                chld = pos;
            } else if !flattenJsonPathParseItem(
                buf,
                &raw mut chld,
                escontext,
                (*item).value.arg,
                nestingLevel + argNestingLevel,
                insideArraySubscript,
            ) {
                return false;
            }
            *((*buf).data.offset(arg as isize) as *mut int32) = chld.wrapping_sub(pos);
        }
        jpiNull => {}
        jpiRoot => {}
        jpiAnyArray | jpiAnyKey => {}
        jpiCurrent => {
            if nestingLevel <= 0 {
                ereturn!(
                    escontext,
                    false,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("@ is not allowed in root expressions")
                );
            }
        }
        jpiLast => {
            if !insideArraySubscript {
                ereturn!(
                    escontext,
                    false,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("LAST is allowed only in array subscripts")
                );
            }
        }
        jpiIndexArray => {
            /* the int is converted to int32 by the initialization */
            let nelems: int32 = (*item).value.array.nelems as int32;
            let offset: c_int;
            let mut i: c_int;

            appendBinaryStringInfo(
                buf,
                (&raw const nelems) as *const c_void,
                size_of::<int32>() as c_int,
            );

            offset = (*buf).len;

            /* computed in size_t, converted to the int parameter */
            appendStringInfoSpaces(
                buf,
                (size_of::<int32>() * 2).wrapping_mul(nelems as usize) as c_int,
            );

            i = 0;
            while i < nelems {
                let ppos: *mut int32;
                let mut topos: int32 = 0;
                let mut frompos: int32 = 0;

                if !flattenJsonPathParseItem(
                    buf,
                    &raw mut frompos,
                    escontext,
                    (*(*item).value.array.elems.offset(i as isize)).from,
                    nestingLevel,
                    true,
                ) {
                    return false;
                }
                frompos = frompos.wrapping_sub(pos);

                if !(*(*item).value.array.elems.offset(i as isize)).to.is_null() {
                    if !flattenJsonPathParseItem(
                        buf,
                        &raw mut topos,
                        escontext,
                        (*(*item).value.array.elems.offset(i as isize)).to,
                        nestingLevel,
                        true,
                    ) {
                        return false;
                    }
                    topos = topos.wrapping_sub(pos);
                } else {
                    topos = 0;
                }

                /* offset + i * 2 * sizeof(int32) is computed in size_t */
                ppos = (*buf).data.add(
                    (offset as usize)
                        .wrapping_add(((i * 2) as usize).wrapping_mul(size_of::<int32>())),
                ) as *mut int32;

                *ppos.add(0) = frompos;
                *ppos.add(1) = topos;
                i += 1;
            }
        }
        jpiAny => {
            appendBinaryStringInfo(
                buf,
                (&raw const (*item).value.anybounds.first) as *const c_void,
                size_of::<uint32>() as c_int,
            );
            appendBinaryStringInfo(
                buf,
                (&raw const (*item).value.anybounds.last) as *const c_void,
                size_of::<uint32>() as c_int,
            );
        }
        jpiType | jpiSize | jpiAbs | jpiFloor | jpiCeiling | jpiDouble | jpiKeyValue
        | jpiBigint | jpiBoolean | jpiDate | jpiInteger | jpiNumber | jpiStringFunc
        | jpiStrLower | jpiStrUpper | jpiStrInitcap => {}
        _ => {
            /* the enum (an unsigned int) is printed with %d */
            elog!(
                ERROR,
                "unrecognized jsonpath item type: %d",
                (*item).type_ as c_int
            );
        }
    }

    if !(*item).next.is_null() {
        if !flattenJsonPathParseItem(
            buf,
            &raw mut chld,
            escontext,
            (*item).next,
            nestingLevel,
            insideArraySubscript,
        ) {
            return false;
        }
        chld = chld.wrapping_sub(pos);
        *((*buf).data.offset(next as isize) as *mut int32) = chld;
    }

    if !result.is_null() {
        *result = pos;
    }
    true
}

/*
 * Align StringInfo to int by adding zero padding bytes
 */
unsafe fn alignStringInfoInt(buf: StringInfo) {
    /* computed in uintptr_t; the cases fall through, written out here */
    match INTALIGN((*buf).len as usize).wrapping_sub((*buf).len as usize) {
        3 => {
            appendStringInfoCharMacro(buf, 0);
            appendStringInfoCharMacro(buf, 0);
            appendStringInfoCharMacro(buf, 0);
        }
        2 => {
            appendStringInfoCharMacro(buf, 0);
            appendStringInfoCharMacro(buf, 0);
        }
        1 => {
            appendStringInfoCharMacro(buf, 0);
        }
        _ => {}
    }
}

/*
 * Reserve space for int32 JsonPathItem pointer.  Now zero pointer is written,
 * actual value will be recorded at '(int32 *) &buf->data[pos]' later.
 */
unsafe fn reserveSpaceForItemPointer(buf: StringInfo) -> int32 {
    let pos: int32 = (*buf).len;
    let ptr: int32 = 0;

    appendBinaryStringInfo(
        buf,
        (&raw const ptr) as *const c_void,
        size_of::<int32>() as c_int,
    );

    pos
}

/*
 * Prints text representation of given jsonpath item and all its children.
 */
unsafe fn printJsonPathItem(
    buf: StringInfo,
    v: *mut JsonPathItem,
    inKey: bool,
    printBracketes: bool,
) {
    pg_func!(printJsonPathItem);
    let mut elem: MaybeUninit<JsonPathItem> = MaybeUninit::uninit();
    let mut i: c_int;
    let mut len: int32 = 0;
    let str: *mut c_char;

    check_stack_depth();
    CHECK_FOR_INTERRUPTS();

    match (*v).type_ {
        jpiNull => {
            appendStringInfoString(buf, c"null".as_ptr());
        }
        jpiString => {
            str = jspGetString(v, &raw mut len);
            escape_json_with_len(buf, str, len);
        }
        jpiNumeric => {
            if jspHasNext(v) {
                appendStringInfoChar(buf, b'(' as c_char);
            }
            appendStringInfoString(
                buf,
                DatumGetCString(DirectFunctionCall1(
                    numeric_out,
                    NumericGetDatum(jspGetNumeric(v)),
                )),
            );
            if jspHasNext(v) {
                appendStringInfoChar(buf, b')' as c_char);
            }
        }
        jpiBool => {
            if jspGetBool(v) {
                appendStringInfoString(buf, c"true".as_ptr());
            } else {
                appendStringInfoString(buf, c"false".as_ptr());
            }
        }
        jpiAnd | jpiOr | jpiEqual | jpiNotEqual | jpiLess | jpiGreater | jpiLessOrEqual
        | jpiGreaterOrEqual | jpiAdd | jpiSub | jpiMul | jpiDiv | jpiMod | jpiStartsWith => {
            if printBracketes {
                appendStringInfoChar(buf, b'(' as c_char);
            }
            jspGetLeftArg(v, elem.as_mut_ptr());
            printJsonPathItem(
                buf,
                elem.as_mut_ptr(),
                false,
                operationPriority((*elem.as_ptr()).type_) <= operationPriority((*v).type_),
            );
            appendStringInfoChar(buf, b' ' as c_char);
            appendStringInfoString(buf, jspOperationName((*v).type_));
            appendStringInfoChar(buf, b' ' as c_char);
            jspGetRightArg(v, elem.as_mut_ptr());
            printJsonPathItem(
                buf,
                elem.as_mut_ptr(),
                false,
                operationPriority((*elem.as_ptr()).type_) <= operationPriority((*v).type_),
            );
            if printBracketes {
                appendStringInfoChar(buf, b')' as c_char);
            }
        }
        jpiNot => {
            appendStringInfoString(buf, c"!(".as_ptr());
            jspGetArg(v, elem.as_mut_ptr());
            printJsonPathItem(buf, elem.as_mut_ptr(), false, false);
            appendStringInfoChar(buf, b')' as c_char);
        }
        jpiIsUnknown => {
            appendStringInfoChar(buf, b'(' as c_char);
            jspGetArg(v, elem.as_mut_ptr());
            printJsonPathItem(buf, elem.as_mut_ptr(), false, false);
            appendStringInfoString(buf, c") is unknown".as_ptr());
        }
        jpiPlus | jpiMinus => {
            if printBracketes {
                appendStringInfoChar(buf, b'(' as c_char);
            }
            appendStringInfoChar(
                buf,
                if (*v).type_ == jpiPlus {
                    b'+' as c_char
                } else {
                    b'-' as c_char
                },
            );
            jspGetArg(v, elem.as_mut_ptr());
            printJsonPathItem(
                buf,
                elem.as_mut_ptr(),
                false,
                operationPriority((*elem.as_ptr()).type_) <= operationPriority((*v).type_),
            );
            if printBracketes {
                appendStringInfoChar(buf, b')' as c_char);
            }
        }
        jpiAnyArray => {
            appendStringInfoString(buf, c"[*]".as_ptr());
        }
        jpiAnyKey => {
            if inKey {
                appendStringInfoChar(buf, b'.' as c_char);
            }
            appendStringInfoChar(buf, b'*' as c_char);
        }
        jpiIndexArray => {
            appendStringInfoChar(buf, b'[' as c_char);
            i = 0;
            while i < (*v).content.array.nelems {
                let mut from: MaybeUninit<JsonPathItem> = MaybeUninit::uninit();
                let mut to: MaybeUninit<JsonPathItem> = MaybeUninit::uninit();
                let range: bool = jspGetArraySubscript(v, from.as_mut_ptr(), to.as_mut_ptr(), i);

                if i != 0 {
                    appendStringInfoChar(buf, b',' as c_char);
                }

                printJsonPathItem(buf, from.as_mut_ptr(), false, false);

                if range {
                    appendStringInfoString(buf, c" to ".as_ptr());
                    printJsonPathItem(buf, to.as_mut_ptr(), false, false);
                }
                i += 1;
            }
            appendStringInfoChar(buf, b']' as c_char);
        }
        jpiAny => {
            if inKey {
                appendStringInfoChar(buf, b'.' as c_char);
            }

            if (*v).content.anybounds.first == 0 && (*v).content.anybounds.last == PG_UINT32_MAX {
                appendStringInfoString(buf, c"**".as_ptr());
            } else if (*v).content.anybounds.first == (*v).content.anybounds.last {
                if (*v).content.anybounds.first == PG_UINT32_MAX {
                    appendStringInfoString(buf, c"**{last}".as_ptr());
                } else {
                    appendStringInfo!(buf, "**{%u}", (*v).content.anybounds.first);
                }
            } else if (*v).content.anybounds.first == PG_UINT32_MAX {
                appendStringInfo!(buf, "**{last to %u}", (*v).content.anybounds.last);
            } else if (*v).content.anybounds.last == PG_UINT32_MAX {
                appendStringInfo!(buf, "**{%u to last}", (*v).content.anybounds.first);
            } else {
                appendStringInfo!(
                    buf,
                    "**{%u to %u}",
                    (*v).content.anybounds.first,
                    (*v).content.anybounds.last
                );
            }
        }
        jpiKey => {
            if inKey {
                appendStringInfoChar(buf, b'.' as c_char);
            }
            str = jspGetString(v, &raw mut len);
            escape_json_with_len(buf, str, len);
        }
        jpiCurrent => {
            Assert!(!inKey);
            appendStringInfoChar(buf, b'@' as c_char);
        }
        jpiRoot => {
            Assert!(!inKey);
            appendStringInfoChar(buf, b'$' as c_char);
        }
        jpiVariable => {
            appendStringInfoChar(buf, b'$' as c_char);
            str = jspGetString(v, &raw mut len);
            escape_json_with_len(buf, str, len);
        }
        jpiFilter => {
            appendStringInfoString(buf, c"?(".as_ptr());
            jspGetArg(v, elem.as_mut_ptr());
            printJsonPathItem(buf, elem.as_mut_ptr(), false, false);
            appendStringInfoChar(buf, b')' as c_char);
        }
        jpiExists => {
            appendStringInfoString(buf, c"exists (".as_ptr());
            jspGetArg(v, elem.as_mut_ptr());
            printJsonPathItem(buf, elem.as_mut_ptr(), false, false);
            appendStringInfoChar(buf, b')' as c_char);
        }
        jpiType => {
            appendStringInfoString(buf, c".type()".as_ptr());
        }
        jpiSize => {
            appendStringInfoString(buf, c".size()".as_ptr());
        }
        jpiAbs => {
            appendStringInfoString(buf, c".abs()".as_ptr());
        }
        jpiFloor => {
            appendStringInfoString(buf, c".floor()".as_ptr());
        }
        jpiCeiling => {
            appendStringInfoString(buf, c".ceiling()".as_ptr());
        }
        jpiDouble => {
            appendStringInfoString(buf, c".double()".as_ptr());
        }
        jpiDatetime => {
            appendStringInfoString(buf, c".datetime(".as_ptr());
            if (*v).content.arg != 0 {
                jspGetArg(v, elem.as_mut_ptr());
                printJsonPathItem(buf, elem.as_mut_ptr(), false, false);
            }
            appendStringInfoChar(buf, b')' as c_char);
        }
        jpiKeyValue => {
            appendStringInfoString(buf, c".keyvalue()".as_ptr());
        }
        jpiLast => {
            appendStringInfoString(buf, c"last".as_ptr());
        }
        jpiLikeRegex => {
            if printBracketes {
                appendStringInfoChar(buf, b'(' as c_char);
            }

            jspInitByBuffer(elem.as_mut_ptr(), (*v).base, (*v).content.like_regex.expr);
            printJsonPathItem(
                buf,
                elem.as_mut_ptr(),
                false,
                operationPriority((*elem.as_ptr()).type_) <= operationPriority((*v).type_),
            );

            appendStringInfoString(buf, c" like_regex ".as_ptr());

            escape_json_with_len(
                buf,
                (*v).content.like_regex.pattern,
                (*v).content.like_regex.patternlen,
            );

            if (*v).content.like_regex.flags != 0 {
                appendStringInfoString(buf, c" flag \"".as_ptr());

                /* the int flag constants are converted to the uint32 flags */
                if ((*v).content.like_regex.flags & JSP_REGEX_ICASE as uint32) != 0 {
                    appendStringInfoChar(buf, b'i' as c_char);
                }
                if ((*v).content.like_regex.flags & JSP_REGEX_DOTALL as uint32) != 0 {
                    appendStringInfoChar(buf, b's' as c_char);
                }
                if ((*v).content.like_regex.flags & JSP_REGEX_MLINE as uint32) != 0 {
                    appendStringInfoChar(buf, b'm' as c_char);
                }
                if ((*v).content.like_regex.flags & JSP_REGEX_WSPACE as uint32) != 0 {
                    appendStringInfoChar(buf, b'x' as c_char);
                }
                if ((*v).content.like_regex.flags & JSP_REGEX_QUOTE as uint32) != 0 {
                    appendStringInfoChar(buf, b'q' as c_char);
                }

                appendStringInfoChar(buf, b'"' as c_char);
            }

            if printBracketes {
                appendStringInfoChar(buf, b')' as c_char);
            }
        }
        jpiBigint => {
            appendStringInfoString(buf, c".bigint()".as_ptr());
        }
        jpiBoolean => {
            appendStringInfoString(buf, c".boolean()".as_ptr());
        }
        jpiDate => {
            appendStringInfoString(buf, c".date()".as_ptr());
        }
        jpiDecimal => {
            appendStringInfoString(buf, c".decimal(".as_ptr());
            if (*v).content.args.left != 0 {
                jspGetLeftArg(v, elem.as_mut_ptr());
                printJsonPathItem(buf, elem.as_mut_ptr(), false, false);
            }
            if (*v).content.args.right != 0 {
                appendStringInfoChar(buf, b',' as c_char);
                jspGetRightArg(v, elem.as_mut_ptr());
                printJsonPathItem(buf, elem.as_mut_ptr(), false, false);
            }
            appendStringInfoChar(buf, b')' as c_char);
        }
        jpiInteger => {
            appendStringInfoString(buf, c".integer()".as_ptr());
        }
        jpiNumber => {
            appendStringInfoString(buf, c".number()".as_ptr());
        }
        jpiStringFunc => {
            appendStringInfoString(buf, c".string()".as_ptr());
        }
        jpiTime => {
            appendStringInfoString(buf, c".time(".as_ptr());
            if (*v).content.arg != 0 {
                jspGetArg(v, elem.as_mut_ptr());
                printJsonPathItem(buf, elem.as_mut_ptr(), false, false);
            }
            appendStringInfoChar(buf, b')' as c_char);
        }
        jpiTimeTz => {
            appendStringInfoString(buf, c".time_tz(".as_ptr());
            if (*v).content.arg != 0 {
                jspGetArg(v, elem.as_mut_ptr());
                printJsonPathItem(buf, elem.as_mut_ptr(), false, false);
            }
            appendStringInfoChar(buf, b')' as c_char);
        }
        jpiTimestamp => {
            appendStringInfoString(buf, c".timestamp(".as_ptr());
            if (*v).content.arg != 0 {
                jspGetArg(v, elem.as_mut_ptr());
                printJsonPathItem(buf, elem.as_mut_ptr(), false, false);
            }
            appendStringInfoChar(buf, b')' as c_char);
        }
        jpiTimestampTz => {
            appendStringInfoString(buf, c".timestamp_tz(".as_ptr());
            if (*v).content.arg != 0 {
                jspGetArg(v, elem.as_mut_ptr());
                printJsonPathItem(buf, elem.as_mut_ptr(), false, false);
            }
            appendStringInfoChar(buf, b')' as c_char);
        }
        jpiStrReplace => {
            appendStringInfoString(buf, c".replace(".as_ptr());
            jspGetLeftArg(v, elem.as_mut_ptr());
            printJsonPathItem(buf, elem.as_mut_ptr(), false, false);
            appendStringInfoChar(buf, b',' as c_char);
            jspGetRightArg(v, elem.as_mut_ptr());
            printJsonPathItem(buf, elem.as_mut_ptr(), false, false);
            appendStringInfoChar(buf, b')' as c_char);
        }
        jpiStrLower => {
            appendStringInfoString(buf, c".lower()".as_ptr());
        }
        jpiStrUpper => {
            appendStringInfoString(buf, c".upper()".as_ptr());
        }
        jpiStrSplitPart => {
            appendStringInfoString(buf, c".split_part(".as_ptr());
            jspGetLeftArg(v, elem.as_mut_ptr());
            printJsonPathItem(buf, elem.as_mut_ptr(), false, false);
            appendStringInfoChar(buf, b',' as c_char);
            jspGetRightArg(v, elem.as_mut_ptr());
            printJsonPathItem(buf, elem.as_mut_ptr(), false, false);
            appendStringInfoChar(buf, b')' as c_char);
        }
        jpiStrLtrim => {
            appendStringInfoString(buf, c".ltrim(".as_ptr());
            if (*v).content.arg != 0 {
                jspGetArg(v, elem.as_mut_ptr());
                printJsonPathItem(buf, elem.as_mut_ptr(), false, false);
            }
            appendStringInfoChar(buf, b')' as c_char);
        }
        jpiStrRtrim => {
            appendStringInfoString(buf, c".rtrim(".as_ptr());
            if (*v).content.arg != 0 {
                jspGetArg(v, elem.as_mut_ptr());
                printJsonPathItem(buf, elem.as_mut_ptr(), false, false);
            }
            appendStringInfoChar(buf, b')' as c_char);
        }
        jpiStrBtrim => {
            appendStringInfoString(buf, c".btrim(".as_ptr());
            if (*v).content.arg != 0 {
                jspGetArg(v, elem.as_mut_ptr());
                printJsonPathItem(buf, elem.as_mut_ptr(), false, false);
            }
            appendStringInfoChar(buf, b')' as c_char);
        }
        jpiStrInitcap => {
            appendStringInfoString(buf, c".initcap()".as_ptr());
        }
        _ => {
            /* the enum (an unsigned int) is printed with %d */
            elog!(
                ERROR,
                "unrecognized jsonpath item type: %d",
                (*v).type_ as c_int
            );
        }
    }

    if jspGetNext(v, elem.as_mut_ptr()) {
        printJsonPathItem(buf, elem.as_mut_ptr(), true, true);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jspOperationName(type_: JsonPathItemType) -> *const c_char {
    pg_func!(jspOperationName);
    match type_ {
        jpiAnd => c"&&".as_ptr(),
        jpiOr => c"||".as_ptr(),
        jpiEqual => c"==".as_ptr(),
        jpiNotEqual => c"!=".as_ptr(),
        jpiLess => c"<".as_ptr(),
        jpiGreater => c">".as_ptr(),
        jpiLessOrEqual => c"<=".as_ptr(),
        jpiGreaterOrEqual => c">=".as_ptr(),
        jpiAdd | jpiPlus => c"+".as_ptr(),
        jpiSub | jpiMinus => c"-".as_ptr(),
        jpiMul => c"*".as_ptr(),
        jpiDiv => c"/".as_ptr(),
        jpiMod => c"%".as_ptr(),
        jpiType => c"type".as_ptr(),
        jpiSize => c"size".as_ptr(),
        jpiAbs => c"abs".as_ptr(),
        jpiFloor => c"floor".as_ptr(),
        jpiCeiling => c"ceiling".as_ptr(),
        jpiDouble => c"double".as_ptr(),
        jpiDatetime => c"datetime".as_ptr(),
        jpiKeyValue => c"keyvalue".as_ptr(),
        jpiStartsWith => c"starts with".as_ptr(),
        jpiLikeRegex => c"like_regex".as_ptr(),
        jpiBigint => c"bigint".as_ptr(),
        jpiBoolean => c"boolean".as_ptr(),
        jpiDate => c"date".as_ptr(),
        jpiDecimal => c"decimal".as_ptr(),
        jpiInteger => c"integer".as_ptr(),
        jpiNumber => c"number".as_ptr(),
        jpiStringFunc => c"string".as_ptr(),
        jpiTime => c"time".as_ptr(),
        jpiTimeTz => c"time_tz".as_ptr(),
        jpiTimestamp => c"timestamp".as_ptr(),
        jpiTimestampTz => c"timestamp_tz".as_ptr(),
        jpiStrReplace => c"replace".as_ptr(),
        jpiStrLower => c"lower".as_ptr(),
        jpiStrUpper => c"upper".as_ptr(),
        jpiStrLtrim => c"ltrim".as_ptr(),
        jpiStrRtrim => c"rtrim".as_ptr(),
        jpiStrBtrim => c"btrim".as_ptr(),
        jpiStrInitcap => c"initcap".as_ptr(),
        jpiStrSplitPart => c"split_part".as_ptr(),
        _ => {
            /* the enum (an unsigned int) is printed with %d */
            elog!(ERROR, "unrecognized jsonpath item type: %d", type_ as c_int);
            /* return NULL; not reached */
        }
    }
}

unsafe fn operationPriority(op: JsonPathItemType) -> c_int {
    match op {
        jpiOr => 0,
        jpiAnd => 1,
        jpiEqual | jpiNotEqual | jpiLess | jpiGreater | jpiLessOrEqual | jpiGreaterOrEqual
        | jpiStartsWith => 2,
        jpiAdd | jpiSub => 3,
        jpiMul | jpiDiv | jpiMod => 4,
        jpiPlus | jpiMinus => 5,
        _ => 6,
    }
}

/******************* Support functions for JsonPath *************************/

/*
 * Support macros to read stored values
 *
 * Each macro assigns the value read to its first argument and advances the
 * position.  The twins return the value read, which the caller assigns with
 * the conversion the assignment makes in C, and advance the position
 * through a pointer.
 */

/*
 * #define read_byte(v, b, p) do {
 *     (v) = *(uint8*)((b) + (p));
 *     (p) += 1;
 * } while(0)
 */
unsafe fn read_byte(b: *mut c_char, p: *mut int32) -> uint8 {
    let v: uint8 = *(b.offset(*p as isize) as *const uint8);
    *p = (*p).wrapping_add(1);
    v
}

/*
 * #define read_int32(v, b, p) do {
 *     (v) = *(uint32*)((b) + (p));
 *     (p) += sizeof(int32);
 * } while(0)
 *
 * The position is int32; the addition is made in size_t and converted back.
 */
unsafe fn read_int32(b: *mut c_char, p: *mut int32) -> uint32 {
    let v: uint32 = *(b.offset(*p as isize) as *const uint32);
    *p = (*p as usize).wrapping_add(size_of::<int32>()) as int32;
    v
}

/*
 * #define read_int32_n(v, b, p, n) do {
 *     (v) = (void *)((b) + (p));
 *     (p) += sizeof(int32) * (n);
 * } while(0)
 *
 * n is an int; sizeof(int32) * (n) is computed in size_t.
 */
unsafe fn read_int32_n(b: *mut c_char, p: *mut int32, n: c_int) -> *mut c_void {
    let v: *mut c_void = b.offset(*p as isize) as *mut c_void;
    *p = (*p as usize).wrapping_add(size_of::<int32>().wrapping_mul(n as usize)) as int32;
    v
}

/*
 * Read root node and fill root node representation
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jspInit(v: *mut JsonPathItem, js: *mut JsonPath) {
    /* the int constant is converted to unsigned int for the comparison */
    Assert!(((*js).header & !JSONPATH_LAX) == JSONPATH_VERSION as c_uint);
    jspInitByBuffer(v, (&raw mut (*js).data) as *mut c_char, 0);
}

/*
 * Read node from buffer and fill its representation
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jspInitByBuffer(v: *mut JsonPathItem, base: *mut c_char, mut pos: int32) {
    pg_func!(jspInitByBuffer);
    (*v).base = base.offset(pos as isize);

    /* the uint8 is converted to the enum (an unsigned int) */
    (*v).type_ = read_byte(base, &raw mut pos) as JsonPathItemType;
    /* computed in uintptr_t, converted to int32 by the assignment */
    pos = INTALIGN(base.offset(pos as isize) as usize).wrapping_sub(base as usize) as int32;
    (*v).nextPos = read_int32(base, &raw mut pos) as int32;

    match (*v).type_ {
        jpiNull | jpiRoot | jpiCurrent | jpiAnyArray | jpiAnyKey | jpiType | jpiSize | jpiAbs
        | jpiFloor | jpiCeiling | jpiDouble | jpiKeyValue | jpiLast | jpiBigint | jpiBoolean
        | jpiDate | jpiInteger | jpiNumber | jpiStringFunc | jpiStrLower | jpiStrUpper
        | jpiStrInitcap => {}
        /*
         * jpiString, jpiKey and jpiVariable read the length and fall through
         * into jpiNumeric and jpiBool; the read is done under a test of the
         * type.
         */
        jpiString | jpiKey | jpiVariable | jpiNumeric | jpiBool => {
            if (*v).type_ == jpiString || (*v).type_ == jpiKey || (*v).type_ == jpiVariable {
                (*v).content.value.datalen = read_int32(base, &raw mut pos) as int32;
            }
            /* pg_fallthrough */
            (*v).content.value.data = base.offset(pos as isize);
        }
        jpiAnd | jpiOr | jpiEqual | jpiNotEqual | jpiLess | jpiGreater | jpiLessOrEqual
        | jpiGreaterOrEqual | jpiAdd | jpiSub | jpiMul | jpiDiv | jpiMod | jpiStartsWith
        | jpiDecimal | jpiStrReplace | jpiStrSplitPart => {
            (*v).content.args.left = read_int32(base, &raw mut pos) as int32;
            (*v).content.args.right = read_int32(base, &raw mut pos) as int32;
        }
        jpiNot | jpiIsUnknown | jpiExists | jpiPlus | jpiMinus | jpiFilter | jpiDatetime
        | jpiTime | jpiTimeTz | jpiTimestamp | jpiTimestampTz | jpiStrLtrim | jpiStrRtrim
        | jpiStrBtrim => {
            (*v).content.arg = read_int32(base, &raw mut pos) as int32;
        }
        jpiIndexArray => {
            (*v).content.array.nelems = read_int32(base, &raw mut pos) as int32;
            /* nelems * 2 is computed in int */
            (*v).content.array.elems = read_int32_n(
                base,
                &raw mut pos,
                (*v).content.array.nelems.wrapping_mul(2),
            ) as _;
        }
        jpiAny => {
            (*v).content.anybounds.first = read_int32(base, &raw mut pos);
            (*v).content.anybounds.last = read_int32(base, &raw mut pos);
        }
        jpiLikeRegex => {
            (*v).content.like_regex.flags = read_int32(base, &raw mut pos);
            (*v).content.like_regex.expr = read_int32(base, &raw mut pos) as int32;
            (*v).content.like_regex.patternlen = read_int32(base, &raw mut pos) as int32;
            (*v).content.like_regex.pattern = base.offset(pos as isize);
        }
        _ => {
            /* the enum (an unsigned int) is printed with %d */
            elog!(
                ERROR,
                "unrecognized jsonpath item type: %d",
                (*v).type_ as c_int
            );
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jspGetArg(v: *mut JsonPathItem, a: *mut JsonPathItem) {
    Assert!(
        (*v).type_ == jpiNot
            || (*v).type_ == jpiIsUnknown
            || (*v).type_ == jpiPlus
            || (*v).type_ == jpiMinus
            || (*v).type_ == jpiFilter
            || (*v).type_ == jpiExists
            || (*v).type_ == jpiDatetime
            || (*v).type_ == jpiTime
            || (*v).type_ == jpiTimeTz
            || (*v).type_ == jpiTimestamp
            || (*v).type_ == jpiTimestampTz
            || (*v).type_ == jpiStrLtrim
            || (*v).type_ == jpiStrRtrim
            || (*v).type_ == jpiStrBtrim
    );

    jspInitByBuffer(a, (*v).base, (*v).content.arg);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jspGetNext(v: *mut JsonPathItem, a: *mut JsonPathItem) -> bool {
    if jspHasNext(v) {
        Assert!(
            (*v).type_ == jpiNull
                || (*v).type_ == jpiString
                || (*v).type_ == jpiNumeric
                || (*v).type_ == jpiBool
                || (*v).type_ == jpiAnd
                || (*v).type_ == jpiOr
                || (*v).type_ == jpiNot
                || (*v).type_ == jpiIsUnknown
                || (*v).type_ == jpiEqual
                || (*v).type_ == jpiNotEqual
                || (*v).type_ == jpiLess
                || (*v).type_ == jpiGreater
                || (*v).type_ == jpiLessOrEqual
                || (*v).type_ == jpiGreaterOrEqual
                || (*v).type_ == jpiAdd
                || (*v).type_ == jpiSub
                || (*v).type_ == jpiMul
                || (*v).type_ == jpiDiv
                || (*v).type_ == jpiMod
                || (*v).type_ == jpiPlus
                || (*v).type_ == jpiMinus
                || (*v).type_ == jpiAnyArray
                || (*v).type_ == jpiAnyKey
                || (*v).type_ == jpiIndexArray
                || (*v).type_ == jpiAny
                || (*v).type_ == jpiKey
                || (*v).type_ == jpiCurrent
                || (*v).type_ == jpiRoot
                || (*v).type_ == jpiVariable
                || (*v).type_ == jpiFilter
                || (*v).type_ == jpiExists
                || (*v).type_ == jpiType
                || (*v).type_ == jpiSize
                || (*v).type_ == jpiAbs
                || (*v).type_ == jpiFloor
                || (*v).type_ == jpiCeiling
                || (*v).type_ == jpiDouble
                || (*v).type_ == jpiDatetime
                || (*v).type_ == jpiKeyValue
                || (*v).type_ == jpiLast
                || (*v).type_ == jpiStartsWith
                || (*v).type_ == jpiLikeRegex
                || (*v).type_ == jpiBigint
                || (*v).type_ == jpiBoolean
                || (*v).type_ == jpiDate
                || (*v).type_ == jpiDecimal
                || (*v).type_ == jpiInteger
                || (*v).type_ == jpiNumber
                || (*v).type_ == jpiStringFunc
                || (*v).type_ == jpiTime
                || (*v).type_ == jpiTimeTz
                || (*v).type_ == jpiTimestamp
                || (*v).type_ == jpiTimestampTz
                || (*v).type_ == jpiStrReplace
                || (*v).type_ == jpiStrLower
                || (*v).type_ == jpiStrUpper
                || (*v).type_ == jpiStrLtrim
                || (*v).type_ == jpiStrRtrim
                || (*v).type_ == jpiStrBtrim
                || (*v).type_ == jpiStrInitcap
                || (*v).type_ == jpiStrSplitPart
        );

        if !a.is_null() {
            jspInitByBuffer(a, (*v).base, (*v).nextPos);
        }
        return true;
    }

    false
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jspGetLeftArg(v: *mut JsonPathItem, a: *mut JsonPathItem) {
    Assert!(
        (*v).type_ == jpiAnd
            || (*v).type_ == jpiOr
            || (*v).type_ == jpiEqual
            || (*v).type_ == jpiNotEqual
            || (*v).type_ == jpiLess
            || (*v).type_ == jpiGreater
            || (*v).type_ == jpiLessOrEqual
            || (*v).type_ == jpiGreaterOrEqual
            || (*v).type_ == jpiAdd
            || (*v).type_ == jpiSub
            || (*v).type_ == jpiMul
            || (*v).type_ == jpiDiv
            || (*v).type_ == jpiMod
            || (*v).type_ == jpiStartsWith
            || (*v).type_ == jpiDecimal
            || (*v).type_ == jpiStrReplace
            || (*v).type_ == jpiStrSplitPart
    );

    jspInitByBuffer(a, (*v).base, (*v).content.args.left);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jspGetRightArg(v: *mut JsonPathItem, a: *mut JsonPathItem) {
    Assert!(
        (*v).type_ == jpiAnd
            || (*v).type_ == jpiOr
            || (*v).type_ == jpiEqual
            || (*v).type_ == jpiNotEqual
            || (*v).type_ == jpiLess
            || (*v).type_ == jpiGreater
            || (*v).type_ == jpiLessOrEqual
            || (*v).type_ == jpiGreaterOrEqual
            || (*v).type_ == jpiAdd
            || (*v).type_ == jpiSub
            || (*v).type_ == jpiMul
            || (*v).type_ == jpiDiv
            || (*v).type_ == jpiMod
            || (*v).type_ == jpiStartsWith
            || (*v).type_ == jpiDecimal
            || (*v).type_ == jpiStrReplace
            || (*v).type_ == jpiStrSplitPart
    );

    jspInitByBuffer(a, (*v).base, (*v).content.args.right);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jspGetBool(v: *mut JsonPathItem) -> bool {
    Assert!((*v).type_ == jpiBool);

    /* (bool) of a char: any nonzero byte is true */
    *(*v).content.value.data != 0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jspGetNumeric(v: *mut JsonPathItem) -> Numeric {
    Assert!((*v).type_ == jpiNumeric);

    (*v).content.value.data as Numeric
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jspGetString(v: *mut JsonPathItem, len: *mut int32) -> *mut c_char {
    Assert!((*v).type_ == jpiKey || (*v).type_ == jpiString || (*v).type_ == jpiVariable);

    if !len.is_null() {
        *len = (*v).content.value.datalen;
    }
    (*v).content.value.data
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jspGetArraySubscript(
    v: *mut JsonPathItem,
    from: *mut JsonPathItem,
    to: *mut JsonPathItem,
    i: c_int,
) -> bool {
    Assert!((*v).type_ == jpiIndexArray);

    jspInitByBuffer(
        from,
        (*v).base,
        (*(*v).content.array.elems.offset(i as isize)).from,
    );

    if (*(*v).content.array.elems.offset(i as isize)).to == 0 {
        return false;
    }

    jspInitByBuffer(
        to,
        (*v).base,
        (*(*v).content.array.elems.offset(i as isize)).to,
    );

    true
}

/* SQL/JSON datatype status: */
/*
 * A C enum whose values are all nonnegative: its type is unsigned int, as
 * the compilers Postgres supports choose.
 */
type JsonPathDatatypeStatus = c_uint;
const jpdsNonDateTime: JsonPathDatatypeStatus = 0; /* null, bool, numeric, string, array, object */
const jpdsUnknownDateTime: JsonPathDatatypeStatus = 1; /* unknown datetime type */
const jpdsDateTimeZoned: JsonPathDatatypeStatus = 2; /* timetz, timestamptz */
const jpdsDateTimeNonZoned: JsonPathDatatypeStatus = 3; /* time, timestamp, date */

/* Context for jspIsMutableWalker() */
#[repr(C)]
struct JsonPathMutableContext {
    varnames: *mut List,             /* list of variable names */
    varexprs: *mut List,             /* list of variable expressions */
    current: JsonPathDatatypeStatus, /* status of @ item */
    lax: bool,                       /* jsonpath is lax or strict */
    mutable: bool,                   /* resulting mutability status */
}

/*
 * Function to check whether jsonpath expression is mutable to be used in the
 * planner function contain_mutable_functions().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jspIsMutable(
    path: *mut JsonPath,
    varnames: *mut List,
    varexprs: *mut List,
) -> bool {
    let mut cxt: MaybeUninit<JsonPathMutableContext> = MaybeUninit::uninit();
    let mut jpi: MaybeUninit<JsonPathItem> = MaybeUninit::uninit();
    let c: *mut JsonPathMutableContext = cxt.as_mut_ptr();

    (*c).varnames = varnames;
    (*c).varexprs = varexprs;
    (*c).current = jpdsNonDateTime;
    (*c).lax = ((*path).header & JSONPATH_LAX) != 0;
    (*c).mutable = false;

    jspInit(jpi.as_mut_ptr(), path);
    let _ = jspIsMutableWalker(jpi.as_mut_ptr(), c);

    (*c).mutable
}

/*
 * Recursive walker for jspIsMutable()
 */
unsafe fn jspIsMutableWalker(
    mut jpi: *mut JsonPathItem,
    cxt: *mut JsonPathMutableContext,
) -> JsonPathDatatypeStatus {
    let mut next: MaybeUninit<JsonPathItem> = MaybeUninit::uninit();
    let mut status: JsonPathDatatypeStatus = jpdsNonDateTime;

    while !(*cxt).mutable {
        let mut arg: MaybeUninit<JsonPathItem> = MaybeUninit::uninit();
        let leftStatus: JsonPathDatatypeStatus;
        let rightStatus: JsonPathDatatypeStatus;

        match (*jpi).type_ {
            jpiRoot => {
                Assert!(status == jpdsNonDateTime);
            }

            jpiCurrent => {
                Assert!(status == jpdsNonDateTime);
                status = (*cxt).current;
            }

            jpiFilter => {
                let prevStatus: JsonPathDatatypeStatus = (*cxt).current;

                (*cxt).current = status;
                jspGetArg(jpi, arg.as_mut_ptr());
                jspIsMutableWalker(arg.as_mut_ptr(), cxt);

                (*cxt).current = prevStatus;
            }

            jpiVariable => {
                let mut len: int32 = 0;
                let name: *const c_char = jspGetString(jpi, &raw mut len);
                let mut lc1: *mut ListCell;
                let mut lc2: *mut ListCell;

                Assert!(status == jpdsNonDateTime);

                forboth!(lc1, (*cxt).varnames, lc2, (*cxt).varexprs, {
                    let varname: *mut String = lfirst_node::<String>(T_String, lc1);
                    let varexpr: *mut Node = *lfirst(lc2) as *mut Node;

                    /* the int32 len is converted to the size_t parameter */
                    if strncmp((*varname).sval, name, len as usize) != 0 {
                        continue;
                    }

                    match exprType(varexpr) {
                        t if t == DATEOID as Oid || t == TIMEOID as Oid || t == TIMESTAMPOID as Oid => {
                            status = jpdsDateTimeNonZoned;
                        }

                        t if t == TIMETZOID as Oid || t == TIMESTAMPTZOID as Oid => {
                            status = jpdsDateTimeZoned;
                        }

                        _ => {
                            status = jpdsNonDateTime;
                        }
                    }

                    break;
                });
            }

            jpiEqual | jpiNotEqual | jpiLess | jpiGreater | jpiLessOrEqual | jpiGreaterOrEqual => {
                Assert!(status == jpdsNonDateTime);
                jspGetLeftArg(jpi, arg.as_mut_ptr());
                leftStatus = jspIsMutableWalker(arg.as_mut_ptr(), cxt);

                jspGetRightArg(jpi, arg.as_mut_ptr());
                rightStatus = jspIsMutableWalker(arg.as_mut_ptr(), cxt);

                /*
                 * Comparison of datetime type with different timezone status
                 * is mutable.
                 */
                if leftStatus != jpdsNonDateTime
                    && rightStatus != jpdsNonDateTime
                    && (leftStatus == jpdsUnknownDateTime
                        || rightStatus == jpdsUnknownDateTime
                        || leftStatus != rightStatus)
                {
                    (*cxt).mutable = true;
                }
            }

            jpiNot | jpiIsUnknown | jpiExists | jpiPlus | jpiMinus => {
                Assert!(status == jpdsNonDateTime);
                jspGetArg(jpi, arg.as_mut_ptr());
                jspIsMutableWalker(arg.as_mut_ptr(), cxt);
            }

            jpiAnd | jpiOr | jpiAdd | jpiSub | jpiMul | jpiDiv | jpiMod | jpiStartsWith => {
                Assert!(status == jpdsNonDateTime);
                jspGetLeftArg(jpi, arg.as_mut_ptr());
                jspIsMutableWalker(arg.as_mut_ptr(), cxt);
                jspGetRightArg(jpi, arg.as_mut_ptr());
                jspIsMutableWalker(arg.as_mut_ptr(), cxt);
            }

            /*
             * jpiIndexArray walks its subscripts and falls through into
             * jpiAnyArray; the walk is done under a test of the type.
             */
            jpiIndexArray | jpiAnyArray => {
                if (*jpi).type_ == jpiIndexArray {
                    let mut i: c_int = 0;
                    while i < (*jpi).content.array.nelems {
                        let mut from: MaybeUninit<JsonPathItem> = MaybeUninit::uninit();
                        let mut to: MaybeUninit<JsonPathItem> = MaybeUninit::uninit();

                        if jspGetArraySubscript(jpi, from.as_mut_ptr(), to.as_mut_ptr(), i) {
                            jspIsMutableWalker(to.as_mut_ptr(), cxt);
                        }

                        jspIsMutableWalker(from.as_mut_ptr(), cxt);
                        i += 1;
                    }
                }
                /* pg_fallthrough */

                if !(*cxt).lax {
                    status = jpdsNonDateTime;
                }
            }

            jpiAny => {
                if (*jpi).content.anybounds.first > 0 {
                    status = jpdsNonDateTime;
                }
            }

            jpiDatetime => {
                if (*jpi).content.arg != 0 {
                    let template: *mut c_char;

                    jspGetArg(jpi, arg.as_mut_ptr());
                    if (*arg.as_ptr()).type_ != jpiString {
                        status = jpdsNonDateTime;
                        /* break; there will be runtime error */
                    } else {
                        template = jspGetString(arg.as_mut_ptr(), null_mut());
                        if datetime_format_has_tz(template) {
                            status = jpdsDateTimeZoned;
                        } else {
                            status = jpdsDateTimeNonZoned;
                        }
                    }
                } else {
                    status = jpdsUnknownDateTime;
                }
            }

            jpiLikeRegex => {
                Assert!(status == jpdsNonDateTime);
                jspInitByBuffer(arg.as_mut_ptr(), (*jpi).base, (*jpi).content.like_regex.expr);
                jspIsMutableWalker(arg.as_mut_ptr(), cxt);
            }

            /* literals */
            jpiNull | jpiString | jpiNumeric | jpiBool => {}
            /* accessors */
            jpiKey | jpiAnyKey
            /* special items */
            | jpiSubscript | jpiLast
            /* item methods */
            | jpiType | jpiSize | jpiAbs | jpiFloor | jpiCeiling | jpiDouble | jpiKeyValue
            | jpiBigint | jpiBoolean | jpiDecimal | jpiInteger | jpiNumber | jpiStringFunc
            | jpiStrReplace | jpiStrLower | jpiStrUpper | jpiStrLtrim | jpiStrRtrim
            | jpiStrBtrim | jpiStrInitcap | jpiStrSplitPart => {
                status = jpdsNonDateTime;
            }

            jpiTime | jpiDate | jpiTimestamp => {
                status = jpdsDateTimeNonZoned;
                (*cxt).mutable = true;
            }

            jpiTimeTz | jpiTimestampTz => {
                status = jpdsDateTimeNonZoned;
                (*cxt).mutable = true;
            }

            /* the C switch has no default: other values do nothing */
            _ => {}
        }

        /* jpi may point to next; jspGetNext() reads it before writing */
        if !jspGetNext(jpi, next.as_mut_ptr()) {
            break;
        }

        jpi = next.as_mut_ptr();
    }

    status
}
