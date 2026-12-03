/*-------------------------------------------------------------------------
 *
 * attmap.rs
 *	  Attribute mapping support.
 *
 * This file provides utility routines to build and manage attribute
 * mappings by comparing input and output TupleDescs.  Such mappings
 * are typically used by DDL operating on inheritance and partition trees
 * to do a conversion between rowtypes logically equivalent but with
 * columns in a different order, taking into account dropped columns.
 * They are also used by the tuple conversion routines in tupconvert.c.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/common/attmap.rs
 *
 * Ported from attmap.c.  _() is written gettext(), its expansion.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(make_attrmap(_));
pg_check_decl!(free_attrmap(_));
pg_check_decl!(build_attrmap_by_position(_, _, _));
pg_check_decl!(build_attrmap_by_name(_, _, _));
pg_check_decl!(build_attrmap_by_name_if_req(_, _, _));

/*
 * static bool check_attrmap_match(TupleDesc indesc,
 *								TupleDesc outdesc,
 *								AttrMap *attrMap);
 */

/*
 * make_attrmap
 *
 * Utility routine to allocate an attribute map in the current memory
 * context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_attrmap(maplen: c_int) -> *mut AttrMap {
    let res: *mut AttrMap;

    res = palloc0_object::<AttrMap>();
    (*res).maplen = maplen;
    /* the int count is converted to the Size palloc0_array multiplies in */
    (*res).attnums = palloc0_array::<AttrNumber>(maplen as Size);
    res
}

/*
 * free_attrmap
 *
 * Utility routine to release an attribute map.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_attrmap(map: *mut AttrMap) {
    pfree((*map).attnums as *mut c_void);
    pfree(map as *mut c_void);
}

/*
 * build_attrmap_by_position
 *
 * Return a palloc'd bare attribute map for tuple conversion, matching input
 * and output columns by position.  Dropped columns are ignored in both input
 * and output, marked as 0.  This is normally a subroutine for
 * convert_tuples_by_position in tupconvert.c, but it can be used standalone.
 *
 * Note: the errdetail messages speak of indesc as the "returned" rowtype,
 * outdesc as the "expected" rowtype.  This is okay for current uses but
 * might need generalization in future.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_attrmap_by_position(
    indesc: TupleDesc,
    outdesc: TupleDesc,
    msg: *const c_char,
) -> *mut AttrMap {
    pg_func!(build_attrmap_by_position);
    let attrMap: *mut AttrMap;
    let mut nincols: c_int;
    let mut noutcols: c_int;
    let n: c_int;
    let mut i: c_int;
    let mut j: c_int;
    let mut same: bool;

    /*
     * The length is computed as the number of attributes of the expected
     * rowtype as it includes dropped attributes in its count.
     */
    n = (*outdesc).natts;
    attrMap = make_attrmap(n);

    j = 0; /* j is next physical input attribute */
    noutcols = 0;
    nincols = noutcols; /* these count non-dropped attributes */
    same = true;
    i = 0;
    while i < n {
        let outatt: Form_pg_attribute = TupleDescAttr(outdesc, i);

        if (*outatt).attisdropped {
            i += 1;
            continue; /* attrMap->attnums[i] is already 0 */
        }
        noutcols += 1;
        while j < (*indesc).natts {
            let inatt: Form_pg_attribute = TupleDescAttr(indesc, j);

            if (*inatt).attisdropped {
                j += 1;
                continue;
            }
            nincols += 1;

            /* Found matching column, now check type */
            if (*outatt).atttypid != (*inatt).atttypid
                || ((*outatt).atttypmod != (*inatt).atttypmod && (*outatt).atttypmod >= 0)
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg_internal!("%s", gettext(msg)),
                    errdetail!(
                        "Returned type %s does not match expected type %s in column \"%s\" (position %d).",
                        format_type_with_typemod((*inatt).atttypid, (*inatt).atttypmod),
                        format_type_with_typemod((*outatt).atttypid, (*outatt).atttypmod),
                        NameStr(&raw const (*outatt).attname),
                        noutcols
                    )
                );
            }
            *(*attrMap).attnums.offset(i as isize) = (j + 1) as AttrNumber;
            j += 1;
            break;
        }
        if *(*attrMap).attnums.offset(i as isize) == 0 {
            same = false; /* we'll complain below */
        }
        i += 1;
    }

    /* Check for unused input columns */
    while j < (*indesc).natts {
        /* attisdropped is a bool:1 bit-field of CompactAttribute */
        if CompactAttribute::attisdropped_raw(TupleDescCompactAttr(indesc, j)) {
            j += 1;
            continue;
        }
        nincols += 1;
        same = false; /* we'll complain below */
        j += 1;
    }

    /* Report column count mismatch using the non-dropped-column counts */
    if !same {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg_internal!("%s", gettext(msg)),
            errdetail!(
                "Number of returned columns (%d) does not match expected column count (%d).",
                nincols,
                noutcols
            )
        );
    }

    /* Check if the map has a one-to-one match */
    if check_attrmap_match(indesc, outdesc, attrMap) {
        /* Runtime conversion is not needed */
        free_attrmap(attrMap);
        return core::ptr::null_mut();
    }

    attrMap
}

/*
 * build_attrmap_by_name
 *
 * Return a palloc'd bare attribute map for tuple conversion, matching input
 * and output columns by name.  (Dropped columns are ignored in both input and
 * output.)  This is normally a subroutine for convert_tuples_by_name in
 * tupconvert.c, but can be used standalone.
 *
 * If 'missing_ok' is true, a column from 'outdesc' not being present in
 * 'indesc' is not flagged as an error; AttrMap.attnums[] entry for such an
 * outdesc column will be 0 in that case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_attrmap_by_name(
    indesc: TupleDesc,
    outdesc: TupleDesc,
    missing_ok: bool,
) -> *mut AttrMap {
    pg_func!(build_attrmap_by_name);
    let attrMap: *mut AttrMap;
    let outnatts: c_int;
    let innatts: c_int;
    let mut i: c_int;
    let mut nextindesc: c_int = -1;

    outnatts = (*outdesc).natts;
    innatts = (*indesc).natts;

    attrMap = make_attrmap(outnatts);
    i = 0;
    while i < outnatts {
        let outatt: Form_pg_attribute = TupleDescAttr(outdesc, i);
        let attname: *mut c_char;
        let atttypid: Oid;
        let atttypmod: int32;
        let mut j: c_int;

        if (*outatt).attisdropped {
            i += 1;
            continue; /* attrMap->attnums[i] is already 0 */
        }
        attname = NameStr(&raw const (*outatt).attname);
        atttypid = (*outatt).atttypid;
        atttypmod = (*outatt).atttypmod;

        /*
         * Now search for an attribute with the same name in the indesc. It
         * seems likely that a partitioned table will have the attributes in
         * the same order as the partition, so the search below is optimized
         * for that case.  It is possible that columns are dropped in one of
         * the relations, but not the other, so we use the 'nextindesc'
         * counter to track the starting point of the search.  If the inner
         * loop encounters dropped columns then it will have to skip over
         * them, but it should leave 'nextindesc' at the correct position for
         * the next outer loop.
         */
        j = 0;
        while j < innatts {
            let inatt: Form_pg_attribute;

            nextindesc += 1;
            if nextindesc >= innatts {
                nextindesc = 0;
            }

            inatt = TupleDescAttr(indesc, nextindesc);
            if (*inatt).attisdropped {
                j += 1;
                continue;
            }
            if strcmp(attname, NameStr(&raw const (*inatt).attname)) == 0 {
                /* Found it, check type */
                if atttypid != (*inatt).atttypid || atttypmod != (*inatt).atttypmod {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATATYPE_MISMATCH),
                        errmsg!("could not convert row type"),
                        errdetail!(
                            "Attribute \"%s\" of type %s does not match corresponding attribute of type %s.",
                            attname,
                            format_type_be((*outdesc).tdtypeid),
                            format_type_be((*indesc).tdtypeid)
                        )
                    );
                }
                *(*attrMap).attnums.offset(i as isize) = (*inatt).attnum;
                break;
            }
            j += 1;
        }
        if *(*attrMap).attnums.offset(i as isize) == 0 && !missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("could not convert row type"),
                errdetail!(
                    "Attribute \"%s\" of type %s does not exist in type %s.",
                    attname,
                    format_type_be((*outdesc).tdtypeid),
                    format_type_be((*indesc).tdtypeid)
                )
            );
        }
        i += 1;
    }
    attrMap
}

/*
 * build_attrmap_by_name_if_req
 *
 * Returns mapping created by build_attrmap_by_name, or NULL if no
 * conversion is required.  This is a convenience routine for
 * convert_tuples_by_name() in tupconvert.c and other functions, but it
 * can be used standalone.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_attrmap_by_name_if_req(
    indesc: TupleDesc,
    outdesc: TupleDesc,
    missing_ok: bool,
) -> *mut AttrMap {
    let attrMap: *mut AttrMap;

    /* Verify compatibility and prepare attribute-number map */
    attrMap = build_attrmap_by_name(indesc, outdesc, missing_ok);

    /* Check if the map has a one-to-one match */
    if check_attrmap_match(indesc, outdesc, attrMap) {
        /* Runtime conversion is not needed */
        free_attrmap(attrMap);
        return core::ptr::null_mut();
    }

    attrMap
}

/*
 * check_attrmap_match
 *
 * Check to see if the map is a one-to-one match, in which case we need
 * not to do a tuple conversion, and the attribute map is not necessary.
 */
unsafe fn check_attrmap_match(
    indesc: TupleDesc,
    outdesc: TupleDesc,
    attrMap: *mut AttrMap,
) -> bool {
    let mut i: c_int;

    /* no match if attribute numbers are not the same */
    if (*indesc).natts != (*outdesc).natts {
        return false;
    }

    i = 0;
    while i < (*attrMap).maplen {
        let inatt: *mut CompactAttribute = TupleDescCompactAttr(indesc, i);
        let outatt: *mut CompactAttribute;

        /*
         * If the input column has a missing attribute, we need a conversion.
         */
        /* bit-fields of CompactAttribute, read through bindgen's accessors */
        if CompactAttribute::atthasmissing_raw(inatt) {
            return false;
        }

        /* the AttrNumber is promoted to int; i + 1 cannot overflow (i < maplen) */
        if *(*attrMap).attnums.offset(i as isize) as c_int == (i + 1) {
            i += 1;
            continue;
        }

        outatt = TupleDescCompactAttr(outdesc, i);

        /*
         * If it's a dropped column and the corresponding input column is also
         * dropped, we don't need a conversion.  However, attlen and
         * attalignby must agree.
         */
        if *(*attrMap).attnums.offset(i as isize) == 0
            && CompactAttribute::attisdropped_raw(inatt)
            && (*inatt).attlen == (*outatt).attlen
            && (*inatt).attalignby == (*outatt).attalignby
        {
            i += 1;
            continue;
        }

        return false;
    }

    true
}
