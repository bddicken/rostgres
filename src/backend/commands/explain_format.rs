/*-------------------------------------------------------------------------
 *
 * explain_format.rs
 *	  Format routines for explaining query execution plans
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994-5, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/commands/explain_format.rs
 *
 * Ported from explain_format.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_double, c_int, c_void};
use core::mem::size_of_val;
use core::ptr::null;

use pg_sys::libc::strchr;
use pg_sys::*;

pg_check_decl!(ExplainPropertyList(_, _, _));
pg_check_decl!(ExplainPropertyListNested(_, _, _));
pg_check_decl!(ExplainPropertyText(_, _, _));
pg_check_decl!(ExplainPropertyInteger(_, _, _, _));
pg_check_decl!(ExplainPropertyUInteger(_, _, _, _));
pg_check_decl!(ExplainPropertyFloat(_, _, _, _, _));
pg_check_decl!(ExplainPropertyBool(_, _, _));
pg_check_decl!(ExplainOpenGroup(_, _, _, _));
pg_check_decl!(ExplainCloseGroup(_, _, _, _));
pg_check_decl!(ExplainOpenSetAsideGroup(_, _, _, _, _));
pg_check_decl!(ExplainSaveGroup(_, _, _));
pg_check_decl!(ExplainRestoreGroup(_, _, _));
pg_check_decl!(ExplainDummyGroup(_, _, _));
pg_check_decl!(ExplainBeginOutput(_));
pg_check_decl!(ExplainEndOutput(_));
pg_check_decl!(ExplainSeparatePlans(_));
pg_check_decl!(ExplainIndentText(_));

/* OR-able flags for ExplainXMLTag() */
const X_OPENING: c_int = 0;
const X_CLOSING: c_int = 1;
const X_CLOSE_IMMEDIATE: c_int = 2;
const X_NOWHITESPACE: c_int = 4;

/*
 * Explain a property, such as sort keys or targets, that takes the form of
 * a list of unlabeled items.  "data" is a list of C strings.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainPropertyList(
    qlabel: *const c_char,
    data: *mut List,
    es: *mut ExplainState,
) {
    let mut lc: *mut ListCell;
    let mut first: bool = true;

    match (*es).format {
        EXPLAIN_FORMAT_TEXT => {
            ExplainIndentText(es);
            appendStringInfo!((*es).str_, "%s: ", qlabel);
            foreach!(lc, data, {
                if !first {
                    appendStringInfoString((*es).str_, c", ".as_ptr());
                }
                appendStringInfoString((*es).str_, *lfirst(lc) as *const c_char);
                first = false;
            });
            appendStringInfoChar((*es).str_, b'\n' as c_char);
        }

        EXPLAIN_FORMAT_XML => {
            ExplainXMLTag(qlabel, X_OPENING, es);
            foreach!(lc, data, {
                let str: *mut c_char;

                appendStringInfoSpaces((*es).str_, (*es).indent.wrapping_mul(2).wrapping_add(2));
                appendStringInfoString((*es).str_, c"<Item>".as_ptr());
                str = escape_xml(*lfirst(lc) as *const c_char);
                appendStringInfoString((*es).str_, str);
                pfree(str as *mut c_void);
                appendStringInfoString((*es).str_, c"</Item>\n".as_ptr());
            });
            ExplainXMLTag(qlabel, X_CLOSING, es);
        }

        EXPLAIN_FORMAT_JSON => {
            ExplainJSONLineEnding(es);
            appendStringInfoSpaces((*es).str_, (*es).indent.wrapping_mul(2));
            escape_json((*es).str_, qlabel);
            appendStringInfoString((*es).str_, c": [".as_ptr());
            foreach!(lc, data, {
                if !first {
                    appendStringInfoString((*es).str_, c", ".as_ptr());
                }
                escape_json((*es).str_, *lfirst(lc) as *const c_char);
                first = false;
            });
            appendStringInfoChar((*es).str_, b']' as c_char);
        }

        EXPLAIN_FORMAT_YAML => {
            ExplainYAMLLineStarting(es);
            appendStringInfo!((*es).str_, "%s: ", qlabel);
            foreach!(lc, data, {
                appendStringInfoChar((*es).str_, b'\n' as c_char);
                appendStringInfoSpaces((*es).str_, (*es).indent.wrapping_mul(2).wrapping_add(2));
                appendStringInfoString((*es).str_, c"- ".as_ptr());
                escape_yaml((*es).str_, *lfirst(lc) as *const c_char);
            });
        }

        /* the C's switch has no default: any other value does nothing */
        _ => {}
    }
}

/*
 * Explain a property that takes the form of a list of unlabeled items within
 * another list.  "data" is a list of C strings.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainPropertyListNested(
    qlabel: *const c_char,
    data: *mut List,
    es: *mut ExplainState,
) {
    let mut lc: *mut ListCell;
    let mut first: bool = true;

    match (*es).format {
        EXPLAIN_FORMAT_TEXT | EXPLAIN_FORMAT_XML => {
            ExplainPropertyList(qlabel, data, es);
            return;
        }

        EXPLAIN_FORMAT_JSON => {
            ExplainJSONLineEnding(es);
            appendStringInfoSpaces((*es).str_, (*es).indent.wrapping_mul(2));
            appendStringInfoChar((*es).str_, b'[' as c_char);
            foreach!(lc, data, {
                if !first {
                    appendStringInfoString((*es).str_, c", ".as_ptr());
                }
                escape_json((*es).str_, *lfirst(lc) as *const c_char);
                first = false;
            });
            appendStringInfoChar((*es).str_, b']' as c_char);
        }

        EXPLAIN_FORMAT_YAML => {
            ExplainYAMLLineStarting(es);
            appendStringInfoString((*es).str_, c"- [".as_ptr());
            foreach!(lc, data, {
                if !first {
                    appendStringInfoString((*es).str_, c", ".as_ptr());
                }
                escape_yaml((*es).str_, *lfirst(lc) as *const c_char);
                first = false;
            });
            appendStringInfoChar((*es).str_, b']' as c_char);
        }

        /* the C's switch has no default: any other value does nothing */
        _ => {}
    }
}

/*
 * Explain a simple property.
 *
 * If "numeric" is true, the value is a number (or other value that
 * doesn't need quoting in JSON).
 *
 * If unit is non-NULL the text format will display it after the value.
 *
 * This usually should not be invoked directly, but via one of the datatype
 * specific routines ExplainPropertyText, ExplainPropertyInteger, etc.
 */
unsafe fn ExplainProperty(
    qlabel: *const c_char,
    unit: *const c_char,
    value: *const c_char,
    numeric: bool,
    es: *mut ExplainState,
) {
    match (*es).format {
        EXPLAIN_FORMAT_TEXT => {
            ExplainIndentText(es);
            if !unit.is_null() {
                appendStringInfo!((*es).str_, "%s: %s %s\n", qlabel, value, unit);
            } else {
                appendStringInfo!((*es).str_, "%s: %s\n", qlabel, value);
            }
        }

        EXPLAIN_FORMAT_XML => {
            let str: *mut c_char;

            appendStringInfoSpaces((*es).str_, (*es).indent.wrapping_mul(2));
            ExplainXMLTag(qlabel, X_OPENING | X_NOWHITESPACE, es);
            str = escape_xml(value);
            appendStringInfoString((*es).str_, str);
            pfree(str as *mut c_void);
            ExplainXMLTag(qlabel, X_CLOSING | X_NOWHITESPACE, es);
            appendStringInfoChar((*es).str_, b'\n' as c_char);
        }

        EXPLAIN_FORMAT_JSON => {
            ExplainJSONLineEnding(es);
            appendStringInfoSpaces((*es).str_, (*es).indent.wrapping_mul(2));
            escape_json((*es).str_, qlabel);
            appendStringInfoString((*es).str_, c": ".as_ptr());
            if numeric {
                appendStringInfoString((*es).str_, value);
            } else {
                escape_json((*es).str_, value);
            }
        }

        EXPLAIN_FORMAT_YAML => {
            ExplainYAMLLineStarting(es);
            appendStringInfo!((*es).str_, "%s: ", qlabel);
            if numeric {
                appendStringInfoString((*es).str_, value);
            } else {
                escape_yaml((*es).str_, value);
            }
        }

        /* the C's switch has no default: any other value does nothing */
        _ => {}
    }
}

/*
 * Explain a string-valued property.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainPropertyText(
    qlabel: *const c_char,
    value: *const c_char,
    es: *mut ExplainState,
) {
    ExplainProperty(qlabel, null(), value, false, es);
}

/*
 * Explain an integer-valued property.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainPropertyInteger(
    qlabel: *const c_char,
    unit: *const c_char,
    value: int64,
    es: *mut ExplainState,
) {
    /* uninitialized in the C; snprintf() fills it */
    let mut buf: [c_char; 32] = [0; 32];

    /* INT64_FORMAT */
    snprintf!(buf.as_mut_ptr(), size_of_val(&buf), "%lld", value);
    ExplainProperty(qlabel, unit, buf.as_ptr(), true, es);
}

/*
 * Explain an unsigned integer-valued property.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainPropertyUInteger(
    qlabel: *const c_char,
    unit: *const c_char,
    value: uint64,
    es: *mut ExplainState,
) {
    /* uninitialized in the C; snprintf() fills it */
    let mut buf: [c_char; 32] = [0; 32];

    /* UINT64_FORMAT */
    snprintf!(buf.as_mut_ptr(), size_of_val(&buf), "%llu", value);
    ExplainProperty(qlabel, unit, buf.as_ptr(), true, es);
}

/*
 * Explain a float-valued property, using the specified number of
 * fractional digits.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainPropertyFloat(
    qlabel: *const c_char,
    unit: *const c_char,
    value: c_double,
    ndigits: c_int,
    es: *mut ExplainState,
) {
    let buf: *mut c_char;

    buf = psprintf!("%.*f", ndigits, value);
    ExplainProperty(qlabel, unit, buf, true, es);
    pfree(buf as *mut c_void);
}

/*
 * Explain a bool-valued property.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainPropertyBool(
    qlabel: *const c_char,
    value: bool,
    es: *mut ExplainState,
) {
    ExplainProperty(
        qlabel,
        null(),
        if value {
            c"true".as_ptr()
        } else {
            c"false".as_ptr()
        },
        true,
        es,
    );
}

/*
 * Open a group of related objects.
 *
 * objtype is the type of the group object, labelname is its label within
 * a containing object (if any).
 *
 * If labeled is true, the group members will be labeled properties,
 * while if it's false, they'll be unlabeled objects.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainOpenGroup(
    objtype: *const c_char,
    labelname: *const c_char,
    labeled: bool,
    es: *mut ExplainState,
) {
    match (*es).format {
        EXPLAIN_FORMAT_TEXT => { /* nothing to do */ }

        EXPLAIN_FORMAT_XML => {
            ExplainXMLTag(objtype, X_OPENING, es);
            (*es).indent = (*es).indent.wrapping_add(1);
        }

        EXPLAIN_FORMAT_JSON => {
            ExplainJSONLineEnding(es);
            appendStringInfoSpaces((*es).str_, 2_i32.wrapping_mul((*es).indent));
            if !labelname.is_null() {
                escape_json((*es).str_, labelname);
                appendStringInfoString((*es).str_, c": ".as_ptr());
            }
            appendStringInfoChar((*es).str_, if labeled { b'{' } else { b'[' } as c_char);

            /*
             * In JSON format, the grouping_stack is an integer list.  0 means
             * we've emitted nothing at this grouping level, 1 means we've
             * emitted something (and so the next item needs a comma). See
             * ExplainJSONLineEnding().
             */
            (*es).grouping_stack = lcons_int(0, (*es).grouping_stack);
            (*es).indent = (*es).indent.wrapping_add(1);
        }

        EXPLAIN_FORMAT_YAML => {
            /*
             * In YAML format, the grouping stack is an integer list.  0 means
             * we've emitted nothing at this grouping level AND this grouping
             * level is unlabeled and must be marked with "- ".  See
             * ExplainYAMLLineStarting().
             */
            ExplainYAMLLineStarting(es);
            if !labelname.is_null() {
                appendStringInfo!((*es).str_, "%s: ", labelname);
                (*es).grouping_stack = lcons_int(1, (*es).grouping_stack);
            } else {
                appendStringInfoString((*es).str_, c"- ".as_ptr());
                (*es).grouping_stack = lcons_int(0, (*es).grouping_stack);
            }
            (*es).indent = (*es).indent.wrapping_add(1);
        }

        /* the C's switch has no default: any other value does nothing */
        _ => {}
    }
}

/*
 * Close a group of related objects.
 * Parameters must match the corresponding ExplainOpenGroup call.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn ExplainCloseGroup(
    objtype: *const c_char,
    labelname: *const c_char,
    labeled: bool,
    es: *mut ExplainState,
) {
    match (*es).format {
        EXPLAIN_FORMAT_TEXT => { /* nothing to do */ }

        EXPLAIN_FORMAT_XML => {
            (*es).indent = (*es).indent.wrapping_sub(1);
            ExplainXMLTag(objtype, X_CLOSING, es);
        }

        EXPLAIN_FORMAT_JSON => {
            (*es).indent = (*es).indent.wrapping_sub(1);
            appendStringInfoChar((*es).str_, b'\n' as c_char);
            appendStringInfoSpaces((*es).str_, 2_i32.wrapping_mul((*es).indent));
            appendStringInfoChar((*es).str_, if labeled { b'}' } else { b']' } as c_char);
            (*es).grouping_stack = list_delete_first((*es).grouping_stack);
        }

        EXPLAIN_FORMAT_YAML => {
            (*es).indent = (*es).indent.wrapping_sub(1);
            (*es).grouping_stack = list_delete_first((*es).grouping_stack);
        }

        /* the C's switch has no default: any other value does nothing */
        _ => {}
    }
}

/*
 * Open a group of related objects, without emitting actual data.
 *
 * Prepare the formatting state as though we were beginning a group with
 * the identified properties, but don't actually emit anything.  Output
 * subsequent to this call can be redirected into a separate output buffer,
 * and then eventually appended to the main output buffer after doing a
 * regular ExplainOpenGroup call (with the same parameters).
 *
 * The extra "depth" parameter is the new group's depth compared to current.
 * It could be more than one, in case the eventual output will be enclosed
 * in additional nesting group levels.  We assume we don't need to track
 * formatting state for those levels while preparing this group's output.
 *
 * There is no ExplainCloseSetAsideGroup --- in current usage, we always
 * pop this state with ExplainSaveGroup.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn ExplainOpenSetAsideGroup(
    objtype: *const c_char,
    labelname: *const c_char,
    labeled: bool,
    depth: c_int,
    es: *mut ExplainState,
) {
    match (*es).format {
        EXPLAIN_FORMAT_TEXT => { /* nothing to do */ }

        EXPLAIN_FORMAT_XML => {
            (*es).indent = (*es).indent.wrapping_add(depth);
        }

        EXPLAIN_FORMAT_JSON => {
            (*es).grouping_stack = lcons_int(0, (*es).grouping_stack);
            (*es).indent = (*es).indent.wrapping_add(depth);
        }

        EXPLAIN_FORMAT_YAML => {
            if !labelname.is_null() {
                (*es).grouping_stack = lcons_int(1, (*es).grouping_stack);
            } else {
                (*es).grouping_stack = lcons_int(0, (*es).grouping_stack);
            }
            (*es).indent = (*es).indent.wrapping_add(depth);
        }

        /* the C's switch has no default: any other value does nothing */
        _ => {}
    }
}

/*
 * Pop one level of grouping state, allowing for a re-push later.
 *
 * This is typically used after ExplainOpenSetAsideGroup; pass the
 * same "depth" used for that.
 *
 * This should not emit any output.  If state needs to be saved,
 * save it at *state_save.  Currently, an integer save area is sufficient
 * for all formats, but we might need to revisit that someday.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainSaveGroup(
    es: *mut ExplainState,
    depth: c_int,
    state_save: *mut c_int,
) {
    match (*es).format {
        EXPLAIN_FORMAT_TEXT => { /* nothing to do */ }

        EXPLAIN_FORMAT_XML => {
            (*es).indent = (*es).indent.wrapping_sub(depth);
        }

        EXPLAIN_FORMAT_JSON => {
            (*es).indent = (*es).indent.wrapping_sub(depth);
            *state_save = *linitial_int((*es).grouping_stack);
            (*es).grouping_stack = list_delete_first((*es).grouping_stack);
        }

        EXPLAIN_FORMAT_YAML => {
            (*es).indent = (*es).indent.wrapping_sub(depth);
            *state_save = *linitial_int((*es).grouping_stack);
            (*es).grouping_stack = list_delete_first((*es).grouping_stack);
        }

        /* the C's switch has no default: any other value does nothing */
        _ => {}
    }
}

/*
 * Re-push one level of grouping state, undoing the effects of ExplainSaveGroup.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainRestoreGroup(
    es: *mut ExplainState,
    depth: c_int,
    state_save: *mut c_int,
) {
    match (*es).format {
        EXPLAIN_FORMAT_TEXT => { /* nothing to do */ }

        EXPLAIN_FORMAT_XML => {
            (*es).indent = (*es).indent.wrapping_add(depth);
        }

        EXPLAIN_FORMAT_JSON => {
            (*es).grouping_stack = lcons_int(*state_save, (*es).grouping_stack);
            (*es).indent = (*es).indent.wrapping_add(depth);
        }

        EXPLAIN_FORMAT_YAML => {
            (*es).grouping_stack = lcons_int(*state_save, (*es).grouping_stack);
            (*es).indent = (*es).indent.wrapping_add(depth);
        }

        /* the C's switch has no default: any other value does nothing */
        _ => {}
    }
}

/*
 * Emit a "dummy" group that never has any members.
 *
 * objtype is the type of the group object, labelname is its label within
 * a containing object (if any).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainDummyGroup(
    objtype: *const c_char,
    labelname: *const c_char,
    es: *mut ExplainState,
) {
    match (*es).format {
        EXPLAIN_FORMAT_TEXT => { /* nothing to do */ }

        EXPLAIN_FORMAT_XML => {
            ExplainXMLTag(objtype, X_CLOSE_IMMEDIATE, es);
        }

        EXPLAIN_FORMAT_JSON => {
            ExplainJSONLineEnding(es);
            appendStringInfoSpaces((*es).str_, 2_i32.wrapping_mul((*es).indent));
            if !labelname.is_null() {
                escape_json((*es).str_, labelname);
                appendStringInfoString((*es).str_, c": ".as_ptr());
            }
            escape_json((*es).str_, objtype);
        }

        EXPLAIN_FORMAT_YAML => {
            ExplainYAMLLineStarting(es);
            if !labelname.is_null() {
                escape_yaml((*es).str_, labelname);
                appendStringInfoString((*es).str_, c": ".as_ptr());
            } else {
                appendStringInfoString((*es).str_, c"- ".as_ptr());
            }
            escape_yaml((*es).str_, objtype);
        }

        /* the C's switch has no default: any other value does nothing */
        _ => {}
    }
}

/*
 * Emit the start-of-output boilerplate.
 *
 * This is just enough different from processing a subgroup that we need
 * a separate pair of subroutines.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainBeginOutput(es: *mut ExplainState) {
    match (*es).format {
        EXPLAIN_FORMAT_TEXT => { /* nothing to do */ }

        EXPLAIN_FORMAT_XML => {
            appendStringInfoString(
                (*es).str_,
                c"<explain xmlns=\"http://www.postgresql.org/2009/explain\">\n".as_ptr(),
            );
            (*es).indent = (*es).indent.wrapping_add(1);
        }

        EXPLAIN_FORMAT_JSON => {
            /* top-level structure is an array of plans */
            appendStringInfoChar((*es).str_, b'[' as c_char);
            (*es).grouping_stack = lcons_int(0, (*es).grouping_stack);
            (*es).indent = (*es).indent.wrapping_add(1);
        }

        EXPLAIN_FORMAT_YAML => {
            (*es).grouping_stack = lcons_int(0, (*es).grouping_stack);
        }

        /* the C's switch has no default: any other value does nothing */
        _ => {}
    }
}

/*
 * Emit the end-of-output boilerplate.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainEndOutput(es: *mut ExplainState) {
    match (*es).format {
        EXPLAIN_FORMAT_TEXT => { /* nothing to do */ }

        EXPLAIN_FORMAT_XML => {
            (*es).indent = (*es).indent.wrapping_sub(1);
            appendStringInfoString((*es).str_, c"</explain>".as_ptr());
        }

        EXPLAIN_FORMAT_JSON => {
            (*es).indent = (*es).indent.wrapping_sub(1);
            appendStringInfoString((*es).str_, c"\n]".as_ptr());
            (*es).grouping_stack = list_delete_first((*es).grouping_stack);
        }

        EXPLAIN_FORMAT_YAML => {
            (*es).grouping_stack = list_delete_first((*es).grouping_stack);
        }

        /* the C's switch has no default: any other value does nothing */
        _ => {}
    }
}

/*
 * Put an appropriate separator between multiple plans
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainSeparatePlans(es: *mut ExplainState) {
    match (*es).format {
        EXPLAIN_FORMAT_TEXT => {
            /* add a blank line */
            appendStringInfoChar((*es).str_, b'\n' as c_char);
        }

        EXPLAIN_FORMAT_XML | EXPLAIN_FORMAT_JSON | EXPLAIN_FORMAT_YAML => { /* nothing to do */ }

        /* the C's switch has no default: any other value does nothing */
        _ => {}
    }
}

/*
 * Emit opening or closing XML tag.
 *
 * "flags" must contain X_OPENING, X_CLOSING, or X_CLOSE_IMMEDIATE.
 * Optionally, OR in X_NOWHITESPACE to suppress the whitespace we'd normally
 * add.
 *
 * XML restricts tag names more than our other output formats, eg they can't
 * contain white space or slashes.  Replace invalid characters with dashes,
 * so that for example "I/O Read Time" becomes "I-O-Read-Time".
 */
unsafe fn ExplainXMLTag(tagname: *const c_char, flags: c_int, es: *mut ExplainState) {
    let mut s: *const c_char;
    let valid: *const c_char =
        c"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_.".as_ptr();

    if (flags & X_NOWHITESPACE) == 0 {
        appendStringInfoSpaces((*es).str_, 2_i32.wrapping_mul((*es).indent));
    }
    appendStringInfoCharMacro((*es).str_, b'<' as c_char);
    if (flags & X_CLOSING) != 0 {
        appendStringInfoCharMacro((*es).str_, b'/' as c_char);
    }
    s = tagname;
    while *s != 0 {
        appendStringInfoChar(
            (*es).str_,
            if !strchr(valid, *s as c_int).is_null() {
                *s
            } else {
                b'-' as c_char
            },
        );
        s = s.add(1);
    }
    if (flags & X_CLOSE_IMMEDIATE) != 0 {
        appendStringInfoString((*es).str_, c" /".as_ptr());
    }
    appendStringInfoCharMacro((*es).str_, b'>' as c_char);
    if (flags & X_NOWHITESPACE) == 0 {
        appendStringInfoCharMacro((*es).str_, b'\n' as c_char);
    }
}

/*
 * Indent a text-format line.
 *
 * We indent by two spaces per indentation level.  However, when emitting
 * data for a parallel worker there might already be data on the current line
 * (cf. ExplainOpenWorker); in that case, don't indent any more.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExplainIndentText(es: *mut ExplainState) {
    Assert!((*es).format == EXPLAIN_FORMAT_TEXT);
    if (*(*es).str_).len == 0
        || *(*(*es).str_)
            .data
            .offset((*(*es).str_).len.wrapping_sub(1) as isize)
            == b'\n' as c_char
    {
        appendStringInfoSpaces((*es).str_, (*es).indent.wrapping_mul(2));
    }
}

/*
 * Emit a JSON line ending.
 *
 * JSON requires a comma after each property but the last.  To facilitate this,
 * in JSON format, the text emitted for each property begins just prior to the
 * preceding line-break (and comma, if applicable).
 */
unsafe fn ExplainJSONLineEnding(es: *mut ExplainState) {
    Assert!((*es).format == EXPLAIN_FORMAT_JSON);
    if *linitial_int((*es).grouping_stack) != 0 {
        appendStringInfoChar((*es).str_, b',' as c_char);
    } else {
        *linitial_int((*es).grouping_stack) = 1;
    }
    appendStringInfoChar((*es).str_, b'\n' as c_char);
}

/*
 * Indent a YAML line.
 *
 * YAML lines are ordinarily indented by two spaces per indentation level.
 * The text emitted for each property begins just prior to the preceding
 * line-break, except for the first property in an unlabeled group, for which
 * it begins immediately after the "- " that introduces the group.  The first
 * property of the group appears on the same line as the opening "- ".
 */
unsafe fn ExplainYAMLLineStarting(es: *mut ExplainState) {
    Assert!((*es).format == EXPLAIN_FORMAT_YAML);
    if *linitial_int((*es).grouping_stack) == 0 {
        *linitial_int((*es).grouping_stack) = 1;
    } else {
        appendStringInfoChar((*es).str_, b'\n' as c_char);
        appendStringInfoSpaces((*es).str_, (*es).indent.wrapping_mul(2));
    }
}

/*
 * YAML is a superset of JSON; unfortunately, the YAML quoting rules are
 * ridiculously complicated -- as documented in sections 5.3 and 7.3.3 of
 * http://yaml.org/spec/1.2/spec.html -- so we chose to just quote everything.
 * Empty strings, strings with leading or trailing whitespace, and strings
 * containing a variety of special characters must certainly be quoted or the
 * output is invalid; and other seemingly harmless strings like "0xa" or
 * "true" must be quoted, lest they be interpreted as a hexadecimal or Boolean
 * constant rather than a string.
 */
unsafe fn escape_yaml(buf: StringInfo, str: *const c_char) {
    escape_json(buf, str);
}
