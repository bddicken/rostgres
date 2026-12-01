/*-------------------------------------------------------------------------
 *
 * amutils.rs
 *	  SQL-level APIs related to index access methods.
 *
 * Copyright (c) 2016-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/amutils.rs
 *
 * Ported from amutils.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};

use pg_sys::*;

pg_check_decl!(pg_indexam_has_property(_));
pg_check_decl!(pg_index_has_property(_));
pg_check_decl!(pg_index_column_has_property(_));
pg_check_decl!(pg_indexam_progress_phasename(_));

/* Convert string property name to enum, for efficiency */
#[repr(C)]
#[allow(non_camel_case_types)] /* the C's name */
struct am_propname {
    name: *const c_char,
    prop: IndexAMProperty,
}

/*
 * The table is a static const in the C.  A Rust static must be Sync, which a
 * struct holding a raw pointer is not by default; every name points to a
 * string literal and nothing ever writes through it.
 */
unsafe impl Sync for am_propname {}

static am_propnames: [am_propname; 18] = [
    am_propname {
        name: c"asc".as_ptr(),
        prop: AMPROP_ASC,
    },
    am_propname {
        name: c"desc".as_ptr(),
        prop: AMPROP_DESC,
    },
    am_propname {
        name: c"nulls_first".as_ptr(),
        prop: AMPROP_NULLS_FIRST,
    },
    am_propname {
        name: c"nulls_last".as_ptr(),
        prop: AMPROP_NULLS_LAST,
    },
    am_propname {
        name: c"orderable".as_ptr(),
        prop: AMPROP_ORDERABLE,
    },
    am_propname {
        name: c"distance_orderable".as_ptr(),
        prop: AMPROP_DISTANCE_ORDERABLE,
    },
    am_propname {
        name: c"returnable".as_ptr(),
        prop: AMPROP_RETURNABLE,
    },
    am_propname {
        name: c"search_array".as_ptr(),
        prop: AMPROP_SEARCH_ARRAY,
    },
    am_propname {
        name: c"search_nulls".as_ptr(),
        prop: AMPROP_SEARCH_NULLS,
    },
    am_propname {
        name: c"clusterable".as_ptr(),
        prop: AMPROP_CLUSTERABLE,
    },
    am_propname {
        name: c"index_scan".as_ptr(),
        prop: AMPROP_INDEX_SCAN,
    },
    am_propname {
        name: c"bitmap_scan".as_ptr(),
        prop: AMPROP_BITMAP_SCAN,
    },
    am_propname {
        name: c"backward_scan".as_ptr(),
        prop: AMPROP_BACKWARD_SCAN,
    },
    am_propname {
        name: c"can_order".as_ptr(),
        prop: AMPROP_CAN_ORDER,
    },
    am_propname {
        name: c"can_unique".as_ptr(),
        prop: AMPROP_CAN_UNIQUE,
    },
    am_propname {
        name: c"can_multi_col".as_ptr(),
        prop: AMPROP_CAN_MULTI_COL,
    },
    am_propname {
        name: c"can_exclude".as_ptr(),
        prop: AMPROP_CAN_EXCLUDE,
    },
    am_propname {
        name: c"can_include".as_ptr(),
        prop: AMPROP_CAN_INCLUDE,
    },
];

unsafe fn lookup_prop_name(name: *const c_char) -> IndexAMProperty {
    let mut i: c_int;

    /* lengthof() is a size_t, so the comparison is done in size_t */
    i = 0;
    while (i as usize) < am_propnames.len() {
        if pg_strcasecmp(am_propnames[i as usize].name, name) == 0 {
            return am_propnames[i as usize].prop;
        }
        i += 1;
    }

    /* We do not throw an error, so that AMs can define their own properties */
    AMPROP_UNKNOWN
}

/*
 * Common code for properties that are just bit tests of indoptions.
 *
 * tuple: the pg_index heaptuple
 * attno: identify the index column to test the indoptions of.
 * guard: if false, a boolean false result is forced (saves code in caller).
 * iopt_mask: mask for interesting indoption bit.
 * iopt_expect: value for a "true" result (should be 0 or iopt_mask).
 *
 * Returns false to indicate a NULL result (for "unknown/inapplicable"),
 * otherwise sets *res to the boolean value to return.
 */
unsafe fn test_indoption(
    tuple: HeapTuple,
    attno: c_int,
    guard: bool,
    iopt_mask: int16,
    iopt_expect: int16,
    res: *mut bool,
) -> bool {
    let datum: Datum;
    let indoption: *mut int2vector;
    let indoption_val: int16;

    if !guard {
        *res = false;
        return true;
    }

    /* Anum_pg_index_indoption is an int, converted to the AttrNumber parameter */
    datum = SysCacheGetAttrNotNull(INDEXRELID, tuple, Anum_pg_index_indoption as AttrNumber);

    indoption = DatumGetPointer(datum) as *mut int2vector;
    /* values[] is a flexible array member; attno - 1 is an int index */
    indoption_val = *(&raw const (*indoption).values)
        .cast::<int16>()
        .offset((attno - 1) as isize);

    /* each int16 is promoted to int */
    *res = (indoption_val as c_int & iopt_mask as c_int) == iopt_expect as c_int;

    true
}

/*
 * Test property of an index AM, index, or index column.
 *
 * This is common code for different SQL-level funcs, so the amoid and
 * index_oid parameters are mutually exclusive; we look up the amoid from the
 * index_oid if needed, or if no index oid is given, we're looking at AM-wide
 * properties.
 */
unsafe fn indexam_property(
    fcinfo: FunctionCallInfo,
    propname: *const c_char,
    mut amoid: Oid,
    index_oid: Oid,
    attno: c_int,
) -> Datum {
    let mut res: bool = false;
    let mut isnull: bool = false;
    let mut natts: c_int = 0;
    let prop: IndexAMProperty;
    let routine: *const IndexAmRoutine;

    /* Try to convert property name to enum (no error if not known) */
    prop = lookup_prop_name(propname);

    /* If we have an index OID, look up the AM, and get # of columns too */
    if OidIsValid(index_oid) {
        let tuple: HeapTuple;
        let rd_rel: Form_pg_class;

        Assert!(!OidIsValid(amoid));
        tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(index_oid));
        if !HeapTupleIsValid(tuple) {
            PG_RETURN_NULL!(fcinfo);
        }
        rd_rel = GETSTRUCT(tuple) as Form_pg_class;
        if (*rd_rel).relkind != RELKIND_INDEX as c_char
            && (*rd_rel).relkind != RELKIND_PARTITIONED_INDEX as c_char
        {
            ReleaseSysCache(tuple);
            PG_RETURN_NULL!(fcinfo);
        }
        amoid = (*rd_rel).relam;
        /* relnatts is an int16 */
        natts = (*rd_rel).relnatts as c_int;
        ReleaseSysCache(tuple);
    }

    /*
     * At this point, either index_oid == InvalidOid or it's a valid index
     * OID. Also, after this test and the one below, either attno == 0 for
     * index-wide or AM-wide tests, or it's a valid column number in a valid
     * index.
     */
    if attno < 0 || attno > natts {
        PG_RETURN_NULL!(fcinfo);
    }

    /*
     * Get AM information.  If we don't have a valid AM OID, return NULL.
     */
    routine = GetIndexAmRoutineByAmId(amoid, true);
    if routine.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    /*
     * If there's an AM property routine, give it a chance to override the
     * generic logic.  Proceed if it returns false.
     */
    if (*routine).amproperty.is_some()
        && (*routine).amproperty.unwrap_unchecked()(
            index_oid,
            attno,
            prop,
            propname,
            &raw mut res,
            &raw mut isnull,
        )
    {
        if isnull {
            PG_RETURN_NULL!(fcinfo);
        }
        return BoolGetDatum(res);
    }

    if attno > 0 {
        let tuple: HeapTuple;
        let rd_index: Form_pg_index;
        let mut iskey: bool = true;

        /*
         * Handle column-level properties. Many of these need the pg_index row
         * (which we also need to use to check for nonkey atts) so we fetch
         * that first.
         */
        tuple = SearchSysCache1(INDEXRELID, ObjectIdGetDatum(index_oid));
        if !HeapTupleIsValid(tuple) {
            PG_RETURN_NULL!(fcinfo);
        }
        rd_index = GETSTRUCT(tuple) as Form_pg_index;

        Assert!(index_oid == (*rd_index).indexrelid);
        Assert!(attno > 0 && attno <= (*rd_index).indnatts as c_int);

        isnull = true;

        /*
         * If amcaninclude, we might be looking at an attno for a nonkey
         * column, for which we (generically) assume that most properties are
         * null.
         */
        if (*routine).amcaninclude && attno > (*rd_index).indnkeyatts as c_int {
            iskey = false;
        }

        /* the INDOPTION_xxx constants are ints, converted to the int16 parameters */
        match prop {
            AMPROP_ASC => {
                if iskey
                    && test_indoption(
                        tuple,
                        attno,
                        (*routine).amcanorder,
                        INDOPTION_DESC as int16,
                        0,
                        &raw mut res,
                    )
                {
                    isnull = false;
                }
            }

            AMPROP_DESC => {
                if iskey
                    && test_indoption(
                        tuple,
                        attno,
                        (*routine).amcanorder,
                        INDOPTION_DESC as int16,
                        INDOPTION_DESC as int16,
                        &raw mut res,
                    )
                {
                    isnull = false;
                }
            }

            AMPROP_NULLS_FIRST => {
                if iskey
                    && test_indoption(
                        tuple,
                        attno,
                        (*routine).amcanorder,
                        INDOPTION_NULLS_FIRST as int16,
                        INDOPTION_NULLS_FIRST as int16,
                        &raw mut res,
                    )
                {
                    isnull = false;
                }
            }

            AMPROP_NULLS_LAST => {
                if iskey
                    && test_indoption(
                        tuple,
                        attno,
                        (*routine).amcanorder,
                        INDOPTION_NULLS_FIRST as int16,
                        0,
                        &raw mut res,
                    )
                {
                    isnull = false;
                }
            }

            AMPROP_ORDERABLE => {
                /*
                 * generic assumption is that nonkey columns are not orderable
                 */
                res = if iskey { (*routine).amcanorder } else { false };
                isnull = false;
            }

            AMPROP_DISTANCE_ORDERABLE => {
                /*
                 * The conditions for whether a column is distance-orderable
                 * are really up to the AM (at time of writing, only GiST
                 * supports it at all). The planner has its own idea based on
                 * whether it finds an operator with amoppurpose 'o', but
                 * getting there from just the index column type seems like a
                 * lot of work. So instead we expect the AM to handle this in
                 * its amproperty routine. The generic result is to return
                 * false if the AM says it never supports this, or if this is
                 * a nonkey column, and null otherwise (meaning we don't
                 * know).
                 */
                if !iskey || !(*routine).amcanorderbyop {
                    res = false;
                    isnull = false;
                }
            }

            AMPROP_RETURNABLE => {
                /* note that we ignore iskey for this property */

                isnull = false;
                res = false;

                if (*routine).amcanreturn.is_some() {
                    /*
                     * If possible, the AM should handle this test in its
                     * amproperty function without opening the rel. But this
                     * is the generic fallback if it does not.
                     */
                    let indexrel: Relation = index_open(index_oid, AccessShareLock);

                    res = index_can_return(indexrel, attno);
                    index_close(indexrel, AccessShareLock);
                }
            }

            AMPROP_SEARCH_ARRAY => {
                if iskey {
                    res = (*routine).amsearcharray;
                    isnull = false;
                }
            }

            AMPROP_SEARCH_NULLS => {
                if iskey {
                    res = (*routine).amsearchnulls;
                    isnull = false;
                }
            }

            _ => {}
        }

        ReleaseSysCache(tuple);

        if !isnull {
            return BoolGetDatum(res);
        }
        PG_RETURN_NULL!(fcinfo);
    }

    if OidIsValid(index_oid) {
        /*
         * Handle index-level properties.  Currently, these only depend on the
         * AM, but that might not be true forever, so we make users name an
         * index not just an AM.
         */
        match prop {
            AMPROP_CLUSTERABLE => return BoolGetDatum((*routine).amclusterable),

            /* routine->amgettuple ? true : false */
            AMPROP_INDEX_SCAN => return BoolGetDatum((*routine).amgettuple.is_some()),

            /* routine->amgetbitmap ? true : false */
            AMPROP_BITMAP_SCAN => return BoolGetDatum((*routine).amgetbitmap.is_some()),

            AMPROP_BACKWARD_SCAN => return BoolGetDatum((*routine).amcanbackward),

            _ => PG_RETURN_NULL!(fcinfo),
        }
    }

    /*
     * Handle AM-level properties (those that control what you can say in
     * CREATE INDEX).
     */
    match prop {
        AMPROP_CAN_ORDER => BoolGetDatum((*routine).amcanorder),

        AMPROP_CAN_UNIQUE => BoolGetDatum((*routine).amcanunique),

        AMPROP_CAN_MULTI_COL => BoolGetDatum((*routine).amcanmulticol),

        /* routine->amgettuple ? true : false */
        AMPROP_CAN_EXCLUDE => BoolGetDatum((*routine).amgettuple.is_some()),

        AMPROP_CAN_INCLUDE => BoolGetDatum((*routine).amcaninclude),

        _ => PG_RETURN_NULL!(fcinfo),
    }
}

/*
 * Test property of an AM specified by AM OID
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_indexam_has_property(fcinfo: FunctionCallInfo) -> Datum {
    let amoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let propname: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 1));

    indexam_property(fcinfo, propname, amoid, InvalidOid, 0)
}

/*
 * Test property of an index specified by index OID
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_index_has_property(fcinfo: FunctionCallInfo) -> Datum {
    let relid: Oid = PG_GETARG_OID(fcinfo, 0);
    let propname: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 1));

    indexam_property(fcinfo, propname, InvalidOid, relid, 0)
}

/*
 * Test property of an index column specified by index OID and column number
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_index_column_has_property(fcinfo: FunctionCallInfo) -> Datum {
    let relid: Oid = PG_GETARG_OID(fcinfo, 0);
    let attno: int32 = PG_GETARG_INT32(fcinfo, 1);
    let propname: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 2));

    /* Reject attno 0 immediately, so that attno > 0 identifies this case */
    if attno <= 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    indexam_property(fcinfo, propname, InvalidOid, relid, attno)
}

/*
 * Return the name of the given phase, as used for progress reporting by the
 * given AM.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_indexam_progress_phasename(fcinfo: FunctionCallInfo) -> Datum {
    let amoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let phasenum: int64 = PG_GETARG_INT64(fcinfo, 1);
    let routine: *const IndexAmRoutine;
    let name: *mut c_char;

    routine = GetIndexAmRoutineByAmId(amoid, true);
    if routine.is_null() || (*routine).ambuildphasename.is_none() {
        PG_RETURN_NULL!(fcinfo);
    }

    name = (*routine).ambuildphasename.unwrap_unchecked()(phasenum);
    if name.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    CStringGetTextDatum(name)
}
