/*-------------------------------------------------------------------------
 *
 * value.rs
 *	  implementation of value nodes
 *
 *
 * Copyright (c) 2003-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/nodes/value.rs
 *
 * Ported from value.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};

use pg_sys::*;

pg_check_decl!(makeInteger(_));
pg_check_decl!(makeFloat(_));
pg_check_decl!(makeBoolean(_));
pg_check_decl!(makeString(_));
pg_check_decl!(makeBitString(_));

/*
 *	makeInteger
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeInteger(i: c_int) -> *mut Integer {
    let v: *mut Integer = makeNode::<Integer>(T_Integer);

    (*v).ival = i;
    v
}

/*
 *	makeFloat
 *
 * Caller is responsible for passing a palloc'd string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeFloat(numericStr: *mut c_char) -> *mut Float {
    let v: *mut Float = makeNode::<Float>(T_Float);

    (*v).fval = numericStr;
    v
}

/*
 *	makeBoolean
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeBoolean(val: bool) -> *mut Boolean {
    let v: *mut Boolean = makeNode::<Boolean>(T_Boolean);

    (*v).boolval = val;
    v
}

/*
 *	makeString
 *
 * Caller is responsible for passing a palloc'd string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeString(str: *mut c_char) -> *mut String {
    let v: *mut String = makeNode::<String>(T_String);

    (*v).sval = str;
    v
}

/*
 *	makeBitString
 *
 * Caller is responsible for passing a palloc'd string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeBitString(str: *mut c_char) -> *mut BitString {
    let v: *mut BitString = makeNode::<BitString>(T_BitString);

    (*v).bsval = str;
    v
}
