/*-------------------------------------------------------------------------
 *
 * regis.rs
 *		Fast regex subset
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/tsearch/regis.rs
 *
 * Ported from regis.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{memset, strlen};
use pg_sys::*;

pg_check_decl!(RS_isRegis(_));
pg_check_decl!(RS_compile(_, _, _));
pg_check_decl!(RS_free(_));
pg_check_decl!(RS_execute(_, _));

const RS_IN_ONEOF: c_int = 1;
const RS_IN_ONEOF_IN: c_int = 2;
const RS_IN_NONEOF: c_int = 3;
const RS_IN_WAIT: c_int = 4;

/*
 * Test whether a regex is of the subset supported here.
 * Keep this in sync with RS_compile!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RS_isRegis(str: *const c_char) -> bool {
    pg_func!(RS_isRegis);
    let mut state: c_int = RS_IN_WAIT;
    let mut c: *const c_char = str;

    while *c != 0 {
        if state == RS_IN_WAIT {
            if t_isalpha_cstr(c) != 0 {
                /* okay */
            } else if t_iseq(c, b'[') {
                state = RS_IN_ONEOF;
            } else {
                return false;
            }
        } else if state == RS_IN_ONEOF {
            if t_iseq(c, b'^') {
                state = RS_IN_NONEOF;
            } else if t_isalpha_cstr(c) != 0 {
                state = RS_IN_ONEOF_IN;
            } else {
                return false;
            }
        } else if state == RS_IN_ONEOF_IN || state == RS_IN_NONEOF {
            if t_isalpha_cstr(c) != 0 {
                /* okay */
            } else if t_iseq(c, b']') {
                state = RS_IN_WAIT;
            } else {
                return false;
            }
        } else {
            elog!(ERROR, "internal error in RS_isRegis: state %d", state);
        }
        c = c.offset(pg_mblen_cstr(c) as isize);
    }

    state == RS_IN_WAIT
}

unsafe fn newRegisNode(prev: *mut RegisNode, len: c_int) -> *mut RegisNode {
    let ptr: *mut RegisNode;

    /* RNHDRSZ is a size_t: len is converted to size_t */
    ptr = palloc0(RNHDRSZ.wrapping_add(len as usize).wrapping_add(1)) as *mut RegisNode;
    if !prev.is_null() {
        (*prev).next = ptr;
    }
    ptr
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn RS_compile(r: *mut Regis, issuffix: bool, str: *const c_char) {
    pg_func!(RS_compile);
    /* the size_t is converted to int by the initialization */
    let len: c_int = strlen(str) as c_int;
    let mut state: c_int = RS_IN_WAIT;
    let mut c: *const c_char = str;
    let mut ptr: *mut RegisNode = null_mut();

    memset(r as *mut c_void, 0, size_of::<Regis>());
    Regis::set_issuffix_raw(r, if issuffix { 1 } else { 0 });

    while *c != 0 {
        if state == RS_IN_WAIT {
            if t_isalpha_cstr(c) != 0 {
                if !ptr.is_null() {
                    ptr = newRegisNode(ptr, len);
                } else {
                    (*r).node = newRegisNode(null_mut(), len);
                    ptr = (*r).node;
                }
                RegisNode::set_type_raw(ptr, RSF_ONEOF as uint32);
                /* the int is converted to the bit-field's type */
                RegisNode::set_len_raw(
                    ptr,
                    ts_copychar_cstr((&raw mut (*ptr).data).cast::<c_uchar>(), c) as uint32,
                );
            } else if t_iseq(c, b'[') {
                if !ptr.is_null() {
                    ptr = newRegisNode(ptr, len);
                } else {
                    (*r).node = newRegisNode(null_mut(), len);
                    ptr = (*r).node;
                }
                RegisNode::set_type_raw(ptr, RSF_ONEOF as uint32);
                state = RS_IN_ONEOF;
            } else {
                /* shouldn't get here */
                elog!(ERROR, "invalid regis pattern: \"%s\"", str);
            }
        } else if state == RS_IN_ONEOF {
            if t_iseq(c, b'^') {
                RegisNode::set_type_raw(ptr, RSF_NONEOF as uint32);
                state = RS_IN_NONEOF;
            } else if t_isalpha_cstr(c) != 0 {
                RegisNode::set_len_raw(
                    ptr,
                    ts_copychar_cstr((&raw mut (*ptr).data).cast::<c_uchar>(), c) as uint32,
                );
                state = RS_IN_ONEOF_IN;
            } else {
                /* shouldn't get here */
                elog!(ERROR, "invalid regis pattern: \"%s\"", str);
            }
        } else if state == RS_IN_ONEOF_IN || state == RS_IN_NONEOF {
            if t_isalpha_cstr(c) != 0 {
                /*
                 * ptr->len += ...: the 16-bit field is promoted to int, the
                 * sum is an int, and the assignment keeps its low bits.
                 */
                RegisNode::set_len_raw(
                    ptr,
                    (RegisNode::len_raw(ptr) as c_int).wrapping_add(ts_copychar_cstr(
                        (&raw mut (*ptr).data)
                            .cast::<c_uchar>()
                            .offset(RegisNode::len_raw(ptr) as c_int as isize),
                        c,
                    )) as uint32,
                );
            } else if t_iseq(c, b']') {
                state = RS_IN_WAIT;
            } else {
                /* shouldn't get here */
                elog!(ERROR, "invalid regis pattern: \"%s\"", str);
            }
        } else {
            elog!(ERROR, "internal error in RS_compile: state %d", state);
        }
        c = c.offset(pg_mblen_cstr(c) as isize);
    }

    if state != RS_IN_WAIT {
        /* shouldn't get here */
        elog!(ERROR, "invalid regis pattern: \"%s\"", str);
    }

    ptr = (*r).node;
    while !ptr.is_null() {
        /* r->nchar++: promoted to int, incremented, low bits kept */
        Regis::set_nchar_raw(r, (Regis::nchar_raw(r) as c_int + 1) as uint32);
        ptr = (*ptr).next;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn RS_free(r: *mut Regis) {
    let mut ptr: *mut RegisNode = (*r).node;
    let mut tmp: *mut RegisNode;

    while !ptr.is_null() {
        tmp = (*ptr).next;
        pfree(ptr as *mut c_void);
        ptr = tmp;
    }

    (*r).node = null_mut();
}

unsafe fn mb_strchr(str: *mut c_char, c: *mut c_char) -> bool {
    let clen: c_int;
    let mut plen: c_int;
    let mut i: c_int;
    let mut ptr: *mut c_char = str;
    let mut res: bool = false;

    clen = pg_mblen_cstr(c);
    while *ptr != 0 && !res {
        plen = pg_mblen_cstr(ptr);
        if plen == clen {
            i = plen;
            res = true;
            /* while (i--): i is not read after the loop */
            while i != 0 {
                i -= 1;
                if *ptr.offset(i as isize) != *c.offset(i as isize) {
                    res = false;
                    break;
                }
            }
        }

        ptr = ptr.offset(plen as isize);
    }

    res
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn RS_execute(r: *mut Regis, str: *mut c_char) -> bool {
    pg_func!(RS_execute);
    let mut ptr: *mut RegisNode = (*r).node;
    let mut c: *mut c_char = str;
    let mut len: c_int = 0;

    while *c != 0 {
        len += 1;
        c = c.offset(pg_mblen_cstr(c) as isize);
    }

    /* the 16-bit field is promoted to int */
    if len < Regis::nchar_raw(r) as c_int {
        return false;
    }

    c = str;
    if Regis::issuffix_raw(r) != 0 {
        len -= Regis::nchar_raw(r) as c_int;
        /* while (len-- > 0): len is not read after the loop */
        while len > 0 {
            len -= 1;
            c = c.offset(pg_mblen_cstr(c) as isize);
        }
    }

    while !ptr.is_null() {
        /* the 2-bit field is promoted to int */
        match RegisNode::type__raw(ptr) as c_int {
            RSF_ONEOF => {
                if !mb_strchr((&raw mut (*ptr).data).cast::<c_char>(), c) {
                    return false;
                }
            }
            RSF_NONEOF => {
                if mb_strchr((&raw mut (*ptr).data).cast::<c_char>(), c) {
                    return false;
                }
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized regis node type: %d",
                    RegisNode::type__raw(ptr) as c_int
                );
            }
        }
        ptr = (*ptr).next;
        c = c.offset(pg_mblen_cstr(c) as isize);
    }

    true
}
