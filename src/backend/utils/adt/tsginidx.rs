/*-------------------------------------------------------------------------
 *
 * tsginidx.rs
 *	 GIN support functions for tsvector_ops
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/tsginidx.rs
 *
 * Ported from tsginidx.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};
use core::mem::zeroed;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(gin_cmp_tslexeme(_));
pg_check_decl!(gin_cmp_prefix(_));
pg_check_decl!(gin_extract_tsvector(_));
pg_check_decl!(gin_extract_tsquery(_));
pg_check_decl!(gin_tsquery_consistent(_));
pg_check_decl!(gin_tsquery_triconsistent(_));
pg_check_decl!(gin_extract_tsvector_2args(_));
pg_check_decl!(gin_extract_tsquery_5args(_));
pg_check_decl!(gin_tsquery_consistent_6args(_));
pg_check_decl!(gin_extract_tsquery_oldsig(_));
pg_check_decl!(gin_tsquery_consistent_oldsig(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_cmp_tslexeme(fcinfo: FunctionCallInfo) -> Datum {
    let a: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let b: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let cmp: c_int;

    cmp = tsCompareString(
        VARDATA_ANY(a),
        VARSIZE_ANY_EXHDR(a) as c_int,
        VARDATA_ANY(b),
        VARSIZE_ANY_EXHDR(b) as c_int,
        false,
    );

    PG_FREE_IF_COPY(fcinfo, a, 0);
    PG_FREE_IF_COPY(fcinfo, b, 1);
    Int32GetDatum(cmp)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_cmp_prefix(fcinfo: FunctionCallInfo) -> Datum {
    let a: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let b: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);

    #[cfg(NOT_USED)]
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 2);
    #[cfg(NOT_USED)]
    let extra_data: Pointer = PG_GETARG_POINTER(fcinfo, 3);
    let mut cmp: c_int;

    cmp = tsCompareString(
        VARDATA_ANY(a),
        VARSIZE_ANY_EXHDR(a) as c_int,
        VARDATA_ANY(b),
        VARSIZE_ANY_EXHDR(b) as c_int,
        true,
    );

    if cmp < 0 {
        cmp = 1; /* prevent continue scan */
    }

    PG_FREE_IF_COPY(fcinfo, a, 0);
    PG_FREE_IF_COPY(fcinfo, b, 1);
    Int32GetDatum(cmp)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_extract_tsvector(fcinfo: FunctionCallInfo) -> Datum {
    let vector: TSVector = PG_GETARG_TSVECTOR(fcinfo, 0);
    let nentries: *mut int32 = PG_GETARG_POINTER(fcinfo, 1) as *mut int32;
    let mut entries: *mut Datum = null_mut();

    *nentries = (*vector).size;
    if (*vector).size > 0 {
        let mut i: c_int;
        let mut we: *mut WordEntry = ARRPTR(vector);

        entries = palloc_array::<Datum>((*vector).size as Size);

        i = 0;
        while i < (*vector).size {
            let txt: *mut text;

            /*
             * we->pos and we->len are bit-fields of a uint32, narrower than
             * an int, so each is promoted to int where it is used.
             */
            txt = cstring_to_text_with_len(
                STRPTR(vector).offset(WordEntry::pos_raw(we) as c_int as isize),
                WordEntry::len_raw(we) as c_int,
            );
            *entries.offset(i as isize) = PointerGetDatum(txt);

            we = we.add(1);
            i += 1;
        }
    }

    PG_FREE_IF_COPY(fcinfo, vector, 0);
    PointerGetDatum(entries)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_extract_tsquery(fcinfo: FunctionCallInfo) -> Datum {
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 0);
    let nentries: *mut int32 = PG_GETARG_POINTER(fcinfo, 1) as *mut int32;
    #[cfg(NOT_USED)]
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 2);
    let ptr_partialmatch: *mut *mut bool = PG_GETARG_POINTER(fcinfo, 3) as *mut *mut bool;
    let extra_data: *mut *mut Pointer = PG_GETARG_POINTER(fcinfo, 4) as *mut *mut Pointer;
    #[cfg(NOT_USED)]
    let nullFlags: *mut *mut bool = PG_GETARG_POINTER(fcinfo, 5) as *mut *mut bool;
    let searchMode: *mut int32 = PG_GETARG_POINTER(fcinfo, 6) as *mut int32;
    let mut entries: *mut Datum = null_mut();

    *nentries = 0;

    if (*query).size > 0 {
        let item: *mut QueryItem = GETQUERY(query);
        let mut i: int32;
        let mut j: int32;
        let partialmatch: *mut bool;
        let map_item_operand: *mut c_int;

        /*
         * If the query doesn't have any required positive matches (for
         * instance, it's something like '! foo'), we have to do a full index
         * scan.
         */
        if tsquery_requires_match(item) {
            *searchMode = GIN_SEARCH_MODE_DEFAULT;
        } else {
            *searchMode = GIN_SEARCH_MODE_ALL;
        }

        /* count number of VAL items */
        j = 0;
        i = 0;
        while i < (*query).size {
            if (*item.offset(i as isize)).type_ as c_int == QI_VAL {
                j += 1;
            }
            i += 1;
        }
        *nentries = j;

        entries = palloc_array::<Datum>(j as Size);
        /* partialmatch = *ptr_partialmatch = palloc_array(bool, j); */
        *ptr_partialmatch = palloc_array::<bool>(j as Size);
        partialmatch = *ptr_partialmatch;

        /*
         * Make map to convert item's number to corresponding operand's (the
         * same, entry's) number. Entry's number is used in check array in
         * consistent method. We use the same map for each entry.
         */
        *extra_data = palloc_array::<Pointer>(j as Size);
        map_item_operand = palloc0_array::<c_int>((*query).size as Size);

        /* Now rescan the VAL items and fill in the arrays */
        j = 0;
        i = 0;
        while i < (*query).size {
            if (*item.offset(i as isize)).type_ as c_int == QI_VAL {
                let val: *mut QueryOperand = &raw mut (*item.offset(i as isize)).qoperand;
                let txt: *mut text;

                /*
                 * val->distance and val->length are bit-fields of a uint32,
                 * narrower than an int, so each is promoted to int where it
                 * is used.
                 */
                txt = cstring_to_text_with_len(
                    GETOPERAND(query).offset(QueryOperand::distance_raw(val) as c_int as isize),
                    QueryOperand::length_raw(val) as c_int,
                );
                *entries.offset(j as isize) = PointerGetDatum(txt);
                *partialmatch.offset(j as isize) = (*val).prefix;
                *(*extra_data).offset(j as isize) = map_item_operand as Pointer;
                *map_item_operand.offset(i as isize) = j;
                j += 1;
            }
            i += 1;
        }
    }

    PG_FREE_IF_COPY(fcinfo, query, 0);

    PointerGetDatum(entries)
}

#[repr(C)]
struct GinChkVal {
    first_item: *mut QueryItem,
    check: *mut GinTernaryValue,
    map_item_operand: *mut c_int,
}

/*
 * TS_execute callback for matching a tsquery operand to GIN index data
 */
/*
 * Static in the C, but called through a TSExecuteCallback, a C function
 * pointer, so it has the C ABI.
 */
unsafe extern "C" fn checkcondition_gin(
    checkval: *mut c_void,
    val: *mut QueryOperand,
    data: *mut ExecPhraseData,
) -> TSTernaryValue {
    let gcv: *mut GinChkVal = checkval as *mut GinChkVal;
    let j: c_int;
    let mut result: GinTernaryValue;

    /* convert item's number to corresponding entry's (operand's) number */
    j = *(*gcv)
        .map_item_operand
        .offset((val as *mut QueryItem).offset_from((*gcv).first_item));

    /* determine presence of current entry in indexed value */
    result = *(*gcv).check.offset(j as isize);

    /*
     * If any val requiring a weight is used or caller needs position
     * information then we must recheck, so replace TRUE with MAYBE.
     */
    if result as c_int == GIN_TRUE {
        if (*val).weight != 0 || !data.is_null() {
            result = GIN_MAYBE as GinTernaryValue;
        }
    }

    /*
     * We rely on GinTernaryValue and TSTernaryValue using equivalent value
     * assignments.  We could use a switch statement to map the values if that
     * ever stops being true, but it seems unlikely to happen.
     */
    result as TSTernaryValue
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_tsquery_consistent(fcinfo: FunctionCallInfo) -> Datum {
    let check: *mut bool = PG_GETARG_POINTER(fcinfo, 0) as *mut bool;
    #[cfg(NOT_USED)]
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 1);
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 2);
    #[cfg(NOT_USED)]
    let nkeys: int32 = PG_GETARG_INT32(fcinfo, 3);
    let extra_data: *mut Pointer = PG_GETARG_POINTER(fcinfo, 4) as *mut Pointer;
    let recheck: *mut bool = PG_GETARG_POINTER(fcinfo, 5) as *mut bool;
    let mut res: bool = false;

    /* Initially assume query doesn't require recheck */
    *recheck = false;

    if (*query).size > 0 {
        let mut gcv: GinChkVal = zeroed();

        /*
         * check-parameter array has one entry for each value (operand) in the
         * query.
         */
        gcv.first_item = GETQUERY(query);
        gcv.check = check as *mut GinTernaryValue;
        gcv.map_item_operand = *extra_data.add(0) as *mut c_int;

        /* The C switch has no default: any other value changes nothing. */
        match TS_execute_ternary(
            GETQUERY(query),
            (&raw mut gcv) as *mut c_void,
            TS_EXEC_PHRASE_NO_POS as uint32,
            Some(checkcondition_gin),
        ) {
            TS_NO => {
                res = false;
            }
            TS_YES => {
                res = true;
            }
            TS_MAYBE => {
                res = true;
                *recheck = true;
            }
            _ => {}
        }
    }

    BoolGetDatum(res)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_tsquery_triconsistent(fcinfo: FunctionCallInfo) -> Datum {
    let check: *mut GinTernaryValue = PG_GETARG_POINTER(fcinfo, 0) as *mut GinTernaryValue;
    #[cfg(NOT_USED)]
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 1);
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 2);
    #[cfg(NOT_USED)]
    let nkeys: int32 = PG_GETARG_INT32(fcinfo, 3);
    let extra_data: *mut Pointer = PG_GETARG_POINTER(fcinfo, 4) as *mut Pointer;
    let mut res: GinTernaryValue = GIN_FALSE as GinTernaryValue;

    if (*query).size > 0 {
        let mut gcv: GinChkVal = zeroed();

        /*
         * check-parameter array has one entry for each value (operand) in the
         * query.
         */
        gcv.first_item = GETQUERY(query);
        gcv.check = check;
        gcv.map_item_operand = *extra_data.add(0) as *mut c_int;

        /* TSTernaryValue is converted to GinTernaryValue, a char */
        res = TS_execute_ternary(
            GETQUERY(query),
            (&raw mut gcv) as *mut c_void,
            TS_EXEC_PHRASE_NO_POS as uint32,
            Some(checkcondition_gin),
        ) as GinTernaryValue;
    }

    GinTernaryValueGetDatum(res)
}

/*
 * Formerly, gin_extract_tsvector had only two arguments.  Now it has three,
 * but we still need a pg_proc entry with two args to support reloading
 * pre-9.1 contrib/tsearch2 opclass declarations.  This compatibility
 * function should go away eventually.  (Note: you might say "hey, but the
 * code above is only *using* two args, so let's just declare it that way".
 * If you try that you'll find the opr_sanity regression test complains.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_extract_tsvector_2args(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(gin_extract_tsvector_2args);
    if (PG_NARGS(fcinfo) as c_int) < 3 {
        /* should not happen */
        elog!(ERROR, "gin_extract_tsvector requires three arguments");
    }
    gin_extract_tsvector(fcinfo)
}

/*
 * Likewise, we need a stub version of gin_extract_tsquery declared with
 * only five arguments.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_extract_tsquery_5args(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(gin_extract_tsquery_5args);
    if (PG_NARGS(fcinfo) as c_int) < 7 {
        /* should not happen */
        elog!(ERROR, "gin_extract_tsquery requires seven arguments");
    }
    gin_extract_tsquery(fcinfo)
}

/*
 * Likewise, we need a stub version of gin_tsquery_consistent declared with
 * only six arguments.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_tsquery_consistent_6args(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(gin_tsquery_consistent_6args);
    if (PG_NARGS(fcinfo) as c_int) < 8 {
        /* should not happen */
        elog!(ERROR, "gin_tsquery_consistent requires eight arguments");
    }
    gin_tsquery_consistent(fcinfo)
}

/*
 * Likewise, a stub version of gin_extract_tsquery declared with argument
 * types that are no longer considered appropriate.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_extract_tsquery_oldsig(fcinfo: FunctionCallInfo) -> Datum {
    gin_extract_tsquery(fcinfo)
}

/*
 * Likewise, a stub version of gin_tsquery_consistent declared with argument
 * types that are no longer considered appropriate.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_tsquery_consistent_oldsig(fcinfo: FunctionCallInfo) -> Datum {
    gin_tsquery_consistent(fcinfo)
}
