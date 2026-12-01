/*-------------------------------------------------------------------------
 *
 * tsquery_op.rs
 *	  Various operations with tsquery
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/tsquery_op.rs
 *
 * Ported from tsquery_op.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::size_of;

use pg_sys::libc::{memcpy, strcmp};
use pg_sys::*;

pg_check_decl!(tsquery_numnode(_));
pg_check_decl!(tsquery_and(_));
pg_check_decl!(tsquery_or(_));
pg_check_decl!(tsquery_phrase_distance(_));
pg_check_decl!(tsquery_phrase(_));
pg_check_decl!(tsquery_not(_));
pg_check_decl!(tsquery_cmp(_));
pg_check_decl!(tsquery_lt(_));
pg_check_decl!(tsquery_le(_));
pg_check_decl!(tsquery_eq(_));
pg_check_decl!(tsquery_ge(_));
pg_check_decl!(tsquery_gt(_));
pg_check_decl!(tsquery_ne(_));
pg_check_decl!(makeTSQuerySign(_));
pg_check_decl!(tsq_mcontains(_));
pg_check_decl!(tsq_mcontained(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsquery_numnode(fcinfo: FunctionCallInfo) -> Datum {
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 0);
    let nnode: c_int = (*query).size;

    PG_FREE_IF_COPY(fcinfo, query, 0);
    Int32GetDatum(nnode)
}

unsafe fn join_tsqueries(a: TSQuery, b: TSQuery, operator: int8, distance: uint16) -> *mut QTNode {
    let res: *mut QTNode = palloc0_object::<QTNode>();

    (*res).flags |= QTN_NEEDFREE as uint32;

    (*res).valnode = palloc0_object::<QueryItem>();
    (*(*res).valnode).type_ = QI_OPR as QueryItemType;
    (*(*res).valnode).qoperator.oper = operator;
    if operator as c_int == OP_PHRASE {
        /* distance is a uint16; the field is an int16 */
        (*(*res).valnode).qoperator.distance = distance as int16;
    }

    (*res).child = palloc0_array::<*mut QTNode>(2);
    *(*res).child.add(0) = QT2QTN(GETQUERY(b), GETOPERAND(b));
    *(*res).child.add(1) = QT2QTN(GETQUERY(a), GETOPERAND(a));
    (*res).nchild = 2;

    res
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsquery_and(fcinfo: FunctionCallInfo) -> Datum {
    let a: TSQuery = PG_GETARG_TSQUERY_COPY(fcinfo, 0);
    let b: TSQuery = PG_GETARG_TSQUERY_COPY(fcinfo, 1);
    let res: *mut QTNode;
    let query: TSQuery;

    if (*a).size == 0 {
        PG_FREE_IF_COPY(fcinfo, a, 1);
        return PointerGetDatum(b);
    } else if (*b).size == 0 {
        PG_FREE_IF_COPY(fcinfo, b, 1);
        return PointerGetDatum(a);
    }

    res = join_tsqueries(a, b, OP_AND as int8, 0);

    query = QTN2QT(res);

    QTNFree(res);
    PG_FREE_IF_COPY(fcinfo, a, 0);
    PG_FREE_IF_COPY(fcinfo, b, 1);

    TSQueryGetDatum(query)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsquery_or(fcinfo: FunctionCallInfo) -> Datum {
    let a: TSQuery = PG_GETARG_TSQUERY_COPY(fcinfo, 0);
    let b: TSQuery = PG_GETARG_TSQUERY_COPY(fcinfo, 1);
    let res: *mut QTNode;
    let query: TSQuery;

    if (*a).size == 0 {
        PG_FREE_IF_COPY(fcinfo, a, 1);
        return PointerGetDatum(b);
    } else if (*b).size == 0 {
        PG_FREE_IF_COPY(fcinfo, b, 1);
        return PointerGetDatum(a);
    }

    res = join_tsqueries(a, b, OP_OR as int8, 0);

    query = QTN2QT(res);

    QTNFree(res);
    PG_FREE_IF_COPY(fcinfo, a, 0);
    PG_FREE_IF_COPY(fcinfo, b, 1);

    TSQueryGetDatum(query)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsquery_phrase_distance(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(tsquery_phrase_distance);
    let a: TSQuery = PG_GETARG_TSQUERY_COPY(fcinfo, 0);
    let b: TSQuery = PG_GETARG_TSQUERY_COPY(fcinfo, 1);
    let res: *mut QTNode;
    let query: TSQuery;
    let distance: int32 = PG_GETARG_INT32(fcinfo, 2);

    if distance < 0 || distance > MAXENTRYPOS {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "distance in phrase operator must be an integer value between zero and %d inclusive",
                MAXENTRYPOS
            )
        );
    }
    if (*a).size == 0 {
        PG_FREE_IF_COPY(fcinfo, a, 1);
        return PointerGetDatum(b);
    } else if (*b).size == 0 {
        PG_FREE_IF_COPY(fcinfo, b, 1);
        return PointerGetDatum(a);
    }

    res = join_tsqueries(a, b, OP_PHRASE as int8, distance as uint16);

    query = QTN2QT(res);

    QTNFree(res);
    PG_FREE_IF_COPY(fcinfo, a, 0);
    PG_FREE_IF_COPY(fcinfo, b, 1);

    TSQueryGetDatum(query)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsquery_phrase(fcinfo: FunctionCallInfo) -> Datum {
    DirectFunctionCall3(
        tsquery_phrase_distance,
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_DATUM(fcinfo, 1),
        Int32GetDatum(1),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsquery_not(fcinfo: FunctionCallInfo) -> Datum {
    let a: TSQuery = PG_GETARG_TSQUERY_COPY(fcinfo, 0);
    let res: *mut QTNode;
    let query: TSQuery;

    if (*a).size == 0 {
        return PointerGetDatum(a);
    }

    res = palloc0_object::<QTNode>();

    (*res).flags |= QTN_NEEDFREE as uint32;

    (*res).valnode = palloc0_object::<QueryItem>();
    (*(*res).valnode).type_ = QI_OPR as QueryItemType;
    (*(*res).valnode).qoperator.oper = OP_NOT as int8;

    (*res).child = palloc0_object::<*mut QTNode>();
    *(*res).child.add(0) = QT2QTN(GETQUERY(a), GETOPERAND(a));
    (*res).nchild = 1;

    query = QTN2QT(res);

    QTNFree(res);
    PG_FREE_IF_COPY(fcinfo, a, 0);

    PointerGetDatum(query)
}

unsafe fn CompareTSQ(a: TSQuery, b: TSQuery) -> c_int {
    if (*a).size != (*b).size {
        return if (*a).size < (*b).size { -1 } else { 1 };
    } else if VARSIZE(a) != VARSIZE(b) {
        return if VARSIZE(a) < VARSIZE(b) { -1 } else { 1 };
    } else if (*a).size != 0 {
        let an: *mut QTNode = QT2QTN(GETQUERY(a), GETOPERAND(a));
        let bn: *mut QTNode = QT2QTN(GETQUERY(b), GETOPERAND(b));
        let res: c_int = QTNodeCompare(an, bn);

        QTNFree(an);
        QTNFree(bn);

        return res;
    }

    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsquery_cmp(fcinfo: FunctionCallInfo) -> Datum {
    let a: TSQuery = PG_GETARG_TSQUERY_COPY(fcinfo, 0);
    let b: TSQuery = PG_GETARG_TSQUERY_COPY(fcinfo, 1);
    let res: c_int = CompareTSQ(a, b);

    PG_FREE_IF_COPY(fcinfo, a, 0);
    PG_FREE_IF_COPY(fcinfo, b, 1);

    Int32GetDatum(res)
}

/*
 * CONDITION in the C macro is an expression over the function's local
 * variable res.  A Rust macro's locals are not visible to the tokens of an
 * invocation, so the twin takes the name of that local from the invocation:
 * the condition's first token, which in every invocation is res.  The
 * invocations then read exactly as the C's.
 *
 * The C macro ends in "extern int no_such_variable" (keep compiler quiet -
 * no extra ;), which swallows the semicolon after an invocation.  A Rust
 * macro invocation takes that semicolon itself.
 */
macro_rules! CMPFUNC {
    ($NAME:ident, $res:ident $($CONDITION:tt)+) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $NAME(fcinfo: FunctionCallInfo) -> Datum {
            let a: TSQuery = PG_GETARG_TSQUERY_COPY(fcinfo, 0);
            let b: TSQuery = PG_GETARG_TSQUERY_COPY(fcinfo, 1);
            let $res: c_int = CompareTSQ(a, b);

            PG_FREE_IF_COPY(fcinfo, a, 0);
            PG_FREE_IF_COPY(fcinfo, b, 1);

            BoolGetDatum($res $($CONDITION)+)
        }
    };
}

CMPFUNC!(tsquery_lt, res < 0);
CMPFUNC!(tsquery_le, res <= 0);
CMPFUNC!(tsquery_eq, res == 0);
CMPFUNC!(tsquery_ge, res >= 0);
CMPFUNC!(tsquery_gt, res > 0);
CMPFUNC!(tsquery_ne, res != 0);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeTSQuerySign(a: TSQuery) -> TSQuerySign {
    let mut i: c_int;
    let mut ptr: *mut QueryItem = GETQUERY(a);
    let mut sign: TSQuerySign = 0;

    i = 0;
    while i < (*a).size {
        if (*ptr).type_ as c_int == QI_VAL {
            /*
             * TSQS_SIGLEN is a size_t, so the unsigned int is converted to
             * size_t for the %.
             */
            sign |=
                (1 as TSQuerySign) << (((*ptr).qoperand.valcrc as c_uint) as usize % TSQS_SIGLEN);
        }
        ptr = ptr.add(1);
        i += 1;
    }

    sign
}

unsafe fn collectTSQueryValues(a: TSQuery, nvalues_p: *mut c_int) -> *mut *mut c_char {
    let mut ptr: *mut QueryItem = GETQUERY(a);
    let operand: *mut c_char = GETOPERAND(a);
    let values: *mut *mut c_char;
    let mut nvalues: c_int = 0;
    let mut i: c_int;

    values = palloc_array::<*mut c_char>((*a).size as Size);

    i = 0;
    while i < (*a).size {
        if (*ptr).type_ as c_int == QI_VAL {
            /*
             * length and distance are bit-fields of a uint32, narrower than
             * an int, so each is promoted to int where it is used.
             */
            let len: c_int = QueryOperand::length_raw(&raw const (*ptr).qoperand) as c_int;
            let val: *mut c_char;

            val = palloc((len + 1) as Size) as *mut c_char;
            memcpy(
                val as *mut c_void,
                operand.offset(
                    QueryOperand::distance_raw(&raw const (*ptr).qoperand) as c_int as isize,
                ) as *const c_void,
                len as usize,
            );
            *val.offset(len as isize) = b'\0' as c_char;

            /* values[nvalues++] = val; */
            *values.offset(nvalues as isize) = val;
            nvalues += 1;
        }
        ptr = ptr.add(1);
        i += 1;
    }

    *nvalues_p = nvalues;
    values
}

/*
 * Static in the C, but called through the comparator argument of qsort()
 * and qunique(), a C function pointer, so it has the C ABI.
 */
unsafe extern "C" fn cmp_string(a: *const c_void, b: *const c_void) -> c_int {
    let sa: *const c_char = *(a as *const *mut c_char);
    let sb: *const c_char = *(b as *const *mut c_char);

    strcmp(sa, sb)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsq_mcontains(fcinfo: FunctionCallInfo) -> Datum {
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 0);
    let ex: TSQuery = PG_GETARG_TSQUERY(fcinfo, 1);
    let query_values: *mut *mut c_char;
    let mut query_nvalues: c_int = 0;
    let ex_values: *mut *mut c_char;
    let mut ex_nvalues: c_int = 0;
    let mut result: bool = true;

    /* Extract the query terms into arrays */
    query_values = collectTSQueryValues(query, &raw mut query_nvalues);
    ex_values = collectTSQueryValues(ex, &raw mut ex_nvalues);

    /* Sort and remove duplicates from both arrays */
    /* The counts are ints, converted to size_t and back by the calls. */
    qsort(
        query_values,
        query_nvalues as usize,
        size_of::<*mut c_char>(),
        cmp_string,
    );
    query_nvalues = qunique(
        query_values,
        query_nvalues as usize,
        size_of::<*mut c_char>(),
        cmp_string,
    ) as c_int;
    qsort(
        ex_values,
        ex_nvalues as usize,
        size_of::<*mut c_char>(),
        cmp_string,
    );
    ex_nvalues = qunique(
        ex_values,
        ex_nvalues as usize,
        size_of::<*mut c_char>(),
        cmp_string,
    ) as c_int;

    if ex_nvalues > query_nvalues {
        result = false;
    } else {
        let mut i: c_int;
        let mut j: c_int = 0;

        i = 0;
        while i < ex_nvalues {
            /* for (; j < query_nvalues; j++) */
            while j < query_nvalues {
                if strcmp(
                    *ex_values.offset(i as isize),
                    *query_values.offset(j as isize),
                ) == 0
                {
                    break;
                }
                j += 1;
            }
            if j == query_nvalues {
                result = false;
                break;
            }
            i += 1;
        }
    }

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsq_mcontained(fcinfo: FunctionCallInfo) -> Datum {
    DirectFunctionCall2(
        tsq_mcontains,
        PG_GETARG_DATUM(fcinfo, 1),
        PG_GETARG_DATUM(fcinfo, 0),
    )
}
