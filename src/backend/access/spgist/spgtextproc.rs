/*-------------------------------------------------------------------------
 *
 * spgtextproc.rs
 *	  implementation of radix tree (compressed trie) over text
 *
 * In a text_ops SPGiST index, inner tuples can have a prefix which is the
 * common prefix of all strings indexed under that tuple.  The node labels
 * represent the next byte of the string(s) after the prefix.  Assuming we
 * always use the longest possible prefix, we will get more than one node
 * label unless the prefix length is restricted by SPGIST_MAX_PREFIX_LENGTH.
 *
 * To reconstruct the indexed string for any index entry, concatenate the
 * inner-tuple prefixes and node labels starting at the root and working
 * down to the leaf entry, then append the datum in the leaf entry.
 * (While descending the tree, "level" is the number of bytes reconstructed
 * so far.)
 *
 * However, there are two special cases for node labels: -1 indicates that
 * there are no more bytes after the prefix-so-far, and -2 indicates that we
 * had to split an existing allTheSame tuple (in such a case we have to create
 * a node label that doesn't correspond to any string byte).  In either case,
 * the node label does not contribute anything to the reconstructed string.
 *
 * Previously, we used a node label of zero for both special cases, but
 * this was problematic because one can't tell whether a string ending at
 * the current level can be pushed down into such a child node.  For
 * backwards compatibility, we still support such node labels for reading;
 * but no new entries will ever be pushed down into a zero-labeled child.
 * No new entries ever get pushed into a -2-labeled child, either.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/spgist/spgtextproc.rs
 *
 * Ported from spgtextproc.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null;

use pg_sys::libc::{memcmp, memcpy};
use pg_sys::*;

pg_check_decl!(spg_text_config(_));
pg_check_decl!(spg_text_choose(_));
pg_check_decl!(spg_text_picksplit(_));
pg_check_decl!(spg_text_inner_consistent(_));
pg_check_decl!(spg_text_leaf_consistent(_));

/*
 * In the worst case, an inner tuple in a text radix tree could have as many
 * as 258 nodes (one for each possible byte value, plus the two special
 * cases).  Each node can take 16 bytes on MAXALIGN=8 machines.  The inner
 * tuple must fit on an index page of size BLCKSZ.  Rather than assuming we
 * know the exact amount of overhead imposed by page headers, tuple headers,
 * etc, we leave 100 bytes for that (the actual overhead should be no more
 * than 56 bytes at this writing, so there is slop in this number).
 * So we can safely create prefixes up to BLCKSZ - 258 * 16 - 100 bytes long.
 * Unfortunately, because 258 * 16 is over 4K, there is no safe prefix length
 * when BLCKSZ is less than 8K; it is always possible to get "SPGiST inner
 * tuple size exceeds maximum" if there are too many distinct next-byte values
 * at a given place in the tree.  Since use of nonstandard block sizes appears
 * to be negligible in the field, we just live with that fact for now,
 * choosing a max prefix size of 32 bytes when BLCKSZ is configured smaller
 * than default.
 */
/* #define SPGIST_MAX_PREFIX_LENGTH	Max((int) (BLCKSZ - 258 * 16 - 100), 32) */
fn SPGIST_MAX_PREFIX_LENGTH() -> c_int {
    Max(BLCKSZ - 258 * 16 - 100, 32)
}

/*
 * Strategy for collation aware operator on text is equal to btree strategy
 * plus value of 10.
 *
 * Current collation aware strategies and their corresponding btree strategies:
 * 11 BTLessStrategyNumber
 * 12 BTLessEqualStrategyNumber
 * 14 BTGreaterEqualStrategyNumber
 * 15 BTGreaterStrategyNumber
 */
const SPG_STRATEGY_ADDITION: c_int = 10;
/*
 * #define SPG_IS_COLLATION_AWARE_STRATEGY(s) ((s) > SPG_STRATEGY_ADDITION \
 *										 && (s) != RTPrefixStrategyNumber)
 *
 * The callers pass a StrategyNumber, promoted to int.
 */
fn SPG_IS_COLLATION_AWARE_STRATEGY(s: c_int) -> bool {
    s > SPG_STRATEGY_ADDITION && s != RTPrefixStrategyNumber
}

/* Struct for sorting values in picksplit */
#[repr(C)]
struct spgNodePtr {
    d: Datum,
    i: c_int,
    c: int16,
}

/* sizeof and offsetof from the C (64-bit) */
const _: () = assert!(size_of::<spgNodePtr>() == 16);
const _: () = assert!(offset_of!(spgNodePtr, d) == 0);
const _: () = assert!(offset_of!(spgNodePtr, i) == 8);
const _: () = assert!(offset_of!(spgNodePtr, c) == 12);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_text_config(fcinfo: FunctionCallInfo) -> Datum {
    /*
     * #ifdef NOT_USED
     *	spgConfigIn *cfgin = (spgConfigIn *) PG_GETARG_POINTER(0);
     * #endif
     */
    let cfg: *mut spgConfigOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgConfigOut;

    (*cfg).prefixType = TEXTOID as Oid;
    (*cfg).labelType = INT2OID as Oid;
    (*cfg).canReturnData = true;
    (*cfg).longValuesOK = true; /* suffixing will shorten long values */
    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Form a text datum from the given not-necessarily-null-terminated string,
 * using short varlena header format if possible
 */
unsafe fn formTextDatum(data: *const c_char, datalen: c_int) -> Datum {
    let p: *mut c_char;

    /* computed in int, converted to Size by the call */
    p = palloc(datalen.wrapping_add(VARHDRSZ) as Size) as *mut c_char;

    /* datalen + VARHDRSZ_SHORT is computed in size_t */
    if (datalen as Size).wrapping_add(VARHDRSZ_SHORT) <= VARATT_SHORT_MAX as Size {
        SET_VARSIZE_SHORT(p, (datalen as Size).wrapping_add(VARHDRSZ_SHORT));
        if datalen != 0 {
            memcpy(
                p.wrapping_add(VARHDRSZ_SHORT) as *mut c_void,
                data as *const c_void,
                datalen as Size,
            );
        }
    } else {
        SET_VARSIZE(p, datalen.wrapping_add(VARHDRSZ) as Size);
        memcpy(
            p.wrapping_offset(VARHDRSZ as isize) as *mut c_void,
            data as *const c_void,
            datalen as Size,
        );
    }

    PointerGetDatum(p)
}

/*
 * Find the length of the common prefix of a and b
 */
unsafe fn commonPrefix(
    mut a: *const c_char,
    mut b: *const c_char,
    lena: c_int,
    lenb: c_int,
) -> c_int {
    let mut i: c_int = 0;

    while i < lena && i < lenb && *a == *b {
        a = a.wrapping_add(1);
        b = b.wrapping_add(1);
        i += 1;
    }

    i
}

/*
 * Binary search an array of int16 datums for a match to c
 *
 * On success, *i gets the match location; on failure, it gets where to insert
 */
unsafe fn searchChar(nodeLabels: *const Datum, nNodes: c_int, c: int16, i: *mut c_int) -> bool {
    let mut StopLow: c_int = 0;
    let mut StopHigh: c_int = nNodes;

    while StopLow < StopHigh {
        /* both bounds lie in [0, nNodes], nNodes a count of inner tuple nodes */
        let StopMiddle: c_int = (StopLow + StopHigh) >> 1;
        let middle: int16 = DatumGetInt16(*nodeLabels.offset(StopMiddle as isize));

        if c < middle {
            StopHigh = StopMiddle;
        } else if c > middle {
            StopLow = StopMiddle + 1;
        } else {
            *i = StopMiddle;
            return true;
        }
    }

    *i = StopHigh;
    false
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_text_choose(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut spgChooseIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgChooseIn;
    let out: *mut spgChooseOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgChooseOut;
    let inText: *mut text = DatumGetTextPP((*in_).datum);
    let inStr: *mut c_char = VARDATA_ANY(inText);
    let inSize: c_int = VARSIZE_ANY_EXHDR(inText) as c_int;
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut prefixStr: *mut c_char = core::ptr::null_mut();
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut prefixSize: c_int = 0;
    let mut commonLen: c_int = 0;
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut nodeChar: int16 = 0;
    let mut i: c_int = 0;

    /* Check for prefix match, set nodeChar to first byte after prefix */
    if (*in_).hasPrefix {
        let prefixText: *mut text = DatumGetTextPP((*in_).prefixDatum);

        prefixStr = VARDATA_ANY(prefixText);
        prefixSize = VARSIZE_ANY_EXHDR(prefixText) as c_int;

        commonLen = commonPrefix(
            inStr.wrapping_offset((*in_).level as isize),
            prefixStr,
            inSize.wrapping_sub((*in_).level),
            prefixSize,
        );

        if commonLen == prefixSize {
            if inSize.wrapping_sub((*in_).level) > commonLen {
                nodeChar = *(inStr
                    .wrapping_offset((*in_).level as isize)
                    .wrapping_offset(commonLen as isize)
                    as *const c_uchar) as int16;
            } else {
                nodeChar = -1;
            }
        } else {
            /* Must split tuple because incoming value doesn't match prefix */
            (*out).resultType = spgSplitTuple;

            if commonLen == 0 {
                (*out).result.splitTuple.prefixHasPrefix = false;
            } else {
                (*out).result.splitTuple.prefixHasPrefix = true;
                (*out).result.splitTuple.prefixPrefixDatum = formTextDatum(prefixStr, commonLen);
            }
            (*out).result.splitTuple.prefixNNodes = 1;
            (*out).result.splitTuple.prefixNodeLabels = palloc_object::<Datum>();
            *(*out).result.splitTuple.prefixNodeLabels.offset(0) = Int16GetDatum(
                *(prefixStr.wrapping_offset(commonLen as isize) as *const c_uchar) as int16,
            );

            (*out).result.splitTuple.childNodeN = 0;

            if prefixSize.wrapping_sub(commonLen) == 1 {
                (*out).result.splitTuple.postfixHasPrefix = false;
            } else {
                (*out).result.splitTuple.postfixHasPrefix = true;
                (*out).result.splitTuple.postfixPrefixDatum = formTextDatum(
                    prefixStr
                        .wrapping_offset(commonLen as isize)
                        .wrapping_add(1),
                    prefixSize.wrapping_sub(commonLen).wrapping_sub(1),
                );
            }

            /* PG_RETURN_VOID() */
            return 0 as Datum;
        }
    } else if inSize > (*in_).level {
        nodeChar = *(inStr.wrapping_offset((*in_).level as isize) as *const c_uchar) as int16;
    } else {
        nodeChar = -1;
    }

    /* Look up nodeChar in the node label array */
    if searchChar((*in_).nodeLabels, (*in_).nNodes, nodeChar, &raw mut i) {
        /*
         * Descend to existing node.  (If in->allTheSame, the core code will
         * ignore our nodeN specification here, but that's OK.  We still have
         * to provide the correct levelAdd and restDatum values, and those are
         * the same regardless of which node gets chosen by core.)
         */
        let mut levelAdd: c_int;

        (*out).resultType = spgMatchNode;
        (*out).result.matchNode.nodeN = i;
        levelAdd = commonLen;
        if nodeChar >= 0 {
            levelAdd = levelAdd.wrapping_add(1);
        }
        (*out).result.matchNode.levelAdd = levelAdd;
        if inSize.wrapping_sub((*in_).level).wrapping_sub(levelAdd) > 0 {
            (*out).result.matchNode.restDatum = formTextDatum(
                inStr
                    .wrapping_offset((*in_).level as isize)
                    .wrapping_offset(levelAdd as isize),
                inSize.wrapping_sub((*in_).level).wrapping_sub(levelAdd),
            );
        } else {
            (*out).result.matchNode.restDatum = formTextDatum(null(), 0);
        }
    } else if (*in_).allTheSame {
        /*
         * Can't use AddNode action, so split the tuple.  The upper tuple has
         * the same prefix as before and uses a dummy node label -2 for the
         * lower tuple.  The lower tuple has no prefix and the same node
         * labels as the original tuple.
         *
         * Note: it might seem tempting to shorten the upper tuple's prefix,
         * if it has one, then use its last byte as label for the lower tuple.
         * But that doesn't win since we know the incoming value matches the
         * whole prefix: we'd just end up splitting the lower tuple again.
         */
        (*out).resultType = spgSplitTuple;
        (*out).result.splitTuple.prefixHasPrefix = (*in_).hasPrefix;
        (*out).result.splitTuple.prefixPrefixDatum = (*in_).prefixDatum;
        (*out).result.splitTuple.prefixNNodes = 1;
        (*out).result.splitTuple.prefixNodeLabels = palloc_object::<Datum>();
        *(*out).result.splitTuple.prefixNodeLabels.offset(0) = Int16GetDatum(-2);
        (*out).result.splitTuple.childNodeN = 0;
        (*out).result.splitTuple.postfixHasPrefix = false;
    } else {
        /* Add a node for the not-previously-seen nodeChar value */
        (*out).resultType = spgAddNode;
        (*out).result.addNode.nodeLabel = Int16GetDatum(nodeChar);
        (*out).result.addNode.nodeN = i;
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

/* qsort comparator to sort spgNodePtr structs by "c" */
unsafe extern "C" fn cmpNodePtr(a: *const c_void, b: *const c_void) -> c_int {
    let aa: *const spgNodePtr = a as *const spgNodePtr;
    let bb: *const spgNodePtr = b as *const spgNodePtr;

    pg_cmp_s16((*aa).c, (*bb).c)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_text_picksplit(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut spgPickSplitIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgPickSplitIn;
    let out: *mut spgPickSplitOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgPickSplitOut;
    let text0: *mut text = DatumGetTextPP(*(*in_).datums.offset(0));
    let mut i: c_int;
    let mut commonLen: c_int;
    let nodes: *mut spgNodePtr;

    /* Identify longest common prefix, if any */
    commonLen = VARSIZE_ANY_EXHDR(text0) as c_int;
    i = 1;
    while i < (*in_).nTuples && commonLen > 0 {
        let texti: *mut text = DatumGetTextPP(*(*in_).datums.offset(i as isize));
        let tmp: c_int = commonPrefix(
            VARDATA_ANY(text0),
            VARDATA_ANY(texti),
            VARSIZE_ANY_EXHDR(text0) as c_int,
            VARSIZE_ANY_EXHDR(texti) as c_int,
        );

        if tmp < commonLen {
            commonLen = tmp;
        }
        i += 1;
    }

    /*
     * Limit the prefix length, if necessary, to ensure that the resulting
     * inner tuple will fit on a page.
     */
    commonLen = Min(commonLen, SPGIST_MAX_PREFIX_LENGTH());

    /* Set node prefix to be that string, if it's not empty */
    if commonLen == 0 {
        (*out).hasPrefix = false;
    } else {
        (*out).hasPrefix = true;
        (*out).prefixDatum = formTextDatum(VARDATA_ANY(text0), commonLen);
    }

    /* Extract the node label (first non-common byte) from each value */
    nodes = palloc_array::<spgNodePtr>((*in_).nTuples as Size);

    i = 0;
    while i < (*in_).nTuples {
        let texti: *mut text = DatumGetTextPP(*(*in_).datums.offset(i as isize));

        /* commonLen is converted to size_t for the comparison */
        if (commonLen as Size) < VARSIZE_ANY_EXHDR(texti) {
            (*nodes.offset(i as isize)).c = *(VARDATA_ANY(texti).wrapping_offset(commonLen as isize)
                as *const c_uchar) as int16;
        } else {
            (*nodes.offset(i as isize)).c = -1; /* use -1 if string is all common */
        }
        (*nodes.offset(i as isize)).i = i;
        (*nodes.offset(i as isize)).d = *(*in_).datums.offset(i as isize);
        i += 1;
    }

    /*
     * Sort by label values so that we can group the values into nodes.  This
     * also ensures that the nodes are ordered by label value, allowing the
     * use of binary search in searchChar.
     */
    qsort(
        nodes,
        (*in_).nTuples as Size,
        size_of::<spgNodePtr>(),
        cmpNodePtr,
    );

    /* And emit results */
    (*out).nNodes = 0;
    (*out).nodeLabels = palloc_array::<Datum>((*in_).nTuples as Size);
    (*out).mapTuplesToNodes = palloc_array::<c_int>((*in_).nTuples as Size);
    (*out).leafTupleDatums = palloc_array::<Datum>((*in_).nTuples as Size);

    i = 0;
    while i < (*in_).nTuples {
        let texti: *mut text = DatumGetTextPP((*nodes.offset(i as isize)).d);
        let leafD: Datum;

        if i == 0 || (*nodes.offset(i as isize)).c != (*nodes.offset((i - 1) as isize)).c {
            *(*out).nodeLabels.offset((*out).nNodes as isize) =
                Int16GetDatum((*nodes.offset(i as isize)).c);
            (*out).nNodes += 1;
        }

        if (commonLen as Size) < VARSIZE_ANY_EXHDR(texti) {
            /* the length is computed in size_t, converted to int by the call */
            leafD = formTextDatum(
                VARDATA_ANY(texti)
                    .wrapping_offset(commonLen as isize)
                    .wrapping_add(1),
                VARSIZE_ANY_EXHDR(texti)
                    .wrapping_sub(commonLen as Size)
                    .wrapping_sub(1) as c_int,
            );
        } else {
            leafD = formTextDatum(null(), 0);
        }

        *(*out)
            .leafTupleDatums
            .offset((*nodes.offset(i as isize)).i as isize) = leafD;
        *(*out)
            .mapTuplesToNodes
            .offset((*nodes.offset(i as isize)).i as isize) = (*out).nNodes - 1;
        i += 1;
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_text_inner_consistent(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(spg_text_inner_consistent);
    let in_: *mut spgInnerConsistentIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgInnerConsistentIn;
    let out: *mut spgInnerConsistentOut =
        PG_GETARG_POINTER(fcinfo, 1) as *mut spgInnerConsistentOut;
    let collate_is_c: bool = (*pg_newlocale_from_collation(PG_GET_COLLATION(fcinfo))).collate_is_c;
    let reconstructedValue: *mut text;
    let reconstrText: *mut text;
    let mut maxReconstrLen: c_int;
    let mut prefixText: *mut text = core::ptr::null_mut();
    let mut prefixSize: c_int = 0;
    let mut i: c_int;

    /*
     * Reconstruct values represented at this tuple, including parent data,
     * prefix of this tuple if any, and the node label if it's non-dummy.
     * in->level should be the length of the previously reconstructed value,
     * and the number of bytes added here is prefixSize or prefixSize + 1.
     *
     * Note: we assume that in->reconstructedValue isn't toasted and doesn't
     * have a short varlena header.  This is okay because it must have been
     * created by a previous invocation of this routine, and we always emit
     * long-format reconstructed values.
     */
    reconstructedValue = DatumGetPointer((*in_).reconstructedValue) as *mut text;
    Assert!(if reconstructedValue.is_null() {
        (*in_).level == 0
    } else {
        VARSIZE_ANY_EXHDR(reconstructedValue) == (*in_).level as Size
    });

    maxReconstrLen = (*in_).level.wrapping_add(1);
    if (*in_).hasPrefix {
        prefixText = DatumGetTextPP((*in_).prefixDatum);
        prefixSize = VARSIZE_ANY_EXHDR(prefixText) as c_int;
        maxReconstrLen = maxReconstrLen.wrapping_add(prefixSize);
    }

    /* computed in int, converted to Size */
    reconstrText = palloc(VARHDRSZ.wrapping_add(maxReconstrLen) as Size) as *mut text;
    SET_VARSIZE(reconstrText, VARHDRSZ.wrapping_add(maxReconstrLen) as Size);

    if (*in_).level != 0 {
        memcpy(
            VARDATA(reconstrText) as *mut c_void,
            VARDATA(reconstructedValue) as *const c_void,
            (*in_).level as Size,
        );
    }
    if prefixSize != 0 {
        memcpy(
            VARDATA(reconstrText).wrapping_offset((*in_).level as isize) as *mut c_void,
            VARDATA_ANY(prefixText) as *const c_void,
            prefixSize as Size,
        );
    }
    /* last byte of reconstrText will be filled in below */

    /*
     * Scan the child nodes.  For each one, complete the reconstructed value
     * and see if it's consistent with the query.  If so, emit an entry into
     * the output arrays.
     */
    (*out).nodeNumbers = palloc_array::<c_int>((*in_).nNodes as Size);
    (*out).levelAdds = palloc_array::<c_int>((*in_).nNodes as Size);
    (*out).reconstructedValues = palloc_array::<Datum>((*in_).nNodes as Size);
    (*out).nNodes = 0;

    i = 0;
    while i < (*in_).nNodes {
        let nodeChar: int16 = DatumGetInt16(*(*in_).nodeLabels.offset(i as isize));
        let thisLen: c_int;
        let mut res: bool = true;
        let mut j: c_int;

        /* If nodeChar is a dummy value, don't include it in data */
        if nodeChar <= 0 {
            thisLen = maxReconstrLen.wrapping_sub(1);
        } else {
            /* converted to unsigned char by the assignment */
            *(VARDATA(reconstrText) as *mut c_uchar)
                .wrapping_offset(maxReconstrLen.wrapping_sub(1) as isize) = nodeChar as c_uchar;
            thisLen = maxReconstrLen;
        }

        j = 0;
        while j < (*in_).nkeys {
            let mut strategy: StrategyNumber = (*(*in_).scankeys.offset(j as isize)).sk_strategy;
            let inText: *mut text;
            let inSize: c_int;
            let r: c_int;

            /*
             * If it's a collation-aware operator, but the collation is C, we
             * can treat it as non-collation-aware.  With non-C collation we
             * need to traverse whole tree :-( so there's no point in making
             * any check here.  (Note also that our reconstructed value may
             * well end with a partial multibyte character, so that applying
             * any encoding-sensitive test to it would be risky anyhow.)
             */
            if SPG_IS_COLLATION_AWARE_STRATEGY(strategy as c_int) {
                if collate_is_c {
                    /* computed in int, converted back to StrategyNumber */
                    strategy = (strategy as c_int - SPG_STRATEGY_ADDITION) as StrategyNumber;
                } else {
                    j += 1;
                    continue;
                }
            }

            inText = DatumGetTextPP((*(*in_).scankeys.offset(j as isize)).sk_argument);
            inSize = VARSIZE_ANY_EXHDR(inText) as c_int;

            r = memcmp(
                VARDATA(reconstrText) as *const c_void,
                VARDATA_ANY(inText) as *const c_void,
                Min(inSize, thisLen) as Size,
            );

            match strategy as c_int {
                BTLessStrategyNumber | BTLessEqualStrategyNumber => {
                    if r > 0 {
                        res = false;
                    }
                }
                BTEqualStrategyNumber => {
                    if r != 0 || inSize < thisLen {
                        res = false;
                    }
                }
                BTGreaterEqualStrategyNumber | BTGreaterStrategyNumber => {
                    if r < 0 {
                        res = false;
                    }
                }
                RTPrefixStrategyNumber => {
                    if r != 0 {
                        res = false;
                    }
                }
                _ => {
                    elog!(
                        ERROR,
                        "unrecognized strategy number: %d",
                        (*(*in_).scankeys.offset(j as isize)).sk_strategy as c_int
                    );
                }
            }

            if !res {
                break; /* no need to consider remaining conditions */
            }
            j += 1;
        }

        if res {
            *(*out).nodeNumbers.offset((*out).nNodes as isize) = i;
            *(*out).levelAdds.offset((*out).nNodes as isize) = thisLen.wrapping_sub((*in_).level);
            SET_VARSIZE(reconstrText, VARHDRSZ.wrapping_add(thisLen) as Size);
            *(*out).reconstructedValues.offset((*out).nNodes as isize) =
                datumCopy(PointerGetDatum(reconstrText), false, -1);
            (*out).nNodes += 1;
        }
        i += 1;
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_text_leaf_consistent(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(spg_text_leaf_consistent);
    let in_: *mut spgLeafConsistentIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgLeafConsistentIn;
    let out: *mut spgLeafConsistentOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgLeafConsistentOut;
    let level: c_int = (*in_).level;
    let leafValue: *mut text;
    let mut reconstrValue: *mut text = core::ptr::null_mut();
    let fullValue: *mut c_char;
    let fullLen: c_int;
    let mut res: bool;
    let mut j: c_int;

    /* all tests are exact */
    (*out).recheck = false;

    leafValue = DatumGetTextPP((*in_).leafDatum);

    /* As above, in->reconstructedValue isn't toasted or short. */
    if !DatumGetPointer((*in_).reconstructedValue).is_null() {
        reconstrValue = DatumGetPointer((*in_).reconstructedValue) as *mut text;
    }

    Assert!(if reconstrValue.is_null() {
        level == 0
    } else {
        VARSIZE_ANY_EXHDR(reconstrValue) == level as Size
    });

    /* Reconstruct the full string represented by this leaf tuple */
    /* computed in size_t, converted to int by the assignment */
    fullLen = (level as Size).wrapping_add(VARSIZE_ANY_EXHDR(leafValue)) as c_int;
    if VARSIZE_ANY_EXHDR(leafValue) == 0 && level > 0 {
        fullValue = VARDATA(reconstrValue);
        (*out).leafValue = PointerGetDatum(reconstrValue);
    } else {
        let fullText: *mut text = palloc(VARHDRSZ.wrapping_add(fullLen) as Size) as *mut text;

        SET_VARSIZE(fullText, VARHDRSZ.wrapping_add(fullLen) as Size);
        fullValue = VARDATA(fullText);
        if level != 0 {
            memcpy(
                fullValue as *mut c_void,
                VARDATA(reconstrValue) as *const c_void,
                level as Size,
            );
        }
        if VARSIZE_ANY_EXHDR(leafValue) > 0 {
            memcpy(
                fullValue.wrapping_offset(level as isize) as *mut c_void,
                VARDATA_ANY(leafValue) as *const c_void,
                VARSIZE_ANY_EXHDR(leafValue),
            );
        }
        (*out).leafValue = PointerGetDatum(fullText);
    }

    /* Perform the required comparison(s) */
    res = true;
    j = 0;
    while j < (*in_).nkeys {
        let mut strategy: StrategyNumber = (*(*in_).scankeys.offset(j as isize)).sk_strategy;
        let query: *mut text = DatumGetTextPP((*(*in_).scankeys.offset(j as isize)).sk_argument);
        let queryLen: c_int = VARSIZE_ANY_EXHDR(query) as c_int;
        let mut r: c_int;

        if strategy as c_int == RTPrefixStrategyNumber {
            /*
             * if level >= length of query then reconstrValue must begin with
             * query (prefix) string, so we don't need to check it again.
             */
            res = (level >= queryLen)
                || DatumGetBool(DirectFunctionCall2Coll(
                    Some(text_starts_with),
                    PG_GET_COLLATION(fcinfo),
                    (*out).leafValue,
                    PointerGetDatum(query),
                ));

            if !res {
                /* no need to consider remaining conditions */
                break;
            }

            j += 1;
            continue;
        }

        if SPG_IS_COLLATION_AWARE_STRATEGY(strategy as c_int) {
            /* Collation-aware comparison */
            /* computed in int, converted back to StrategyNumber */
            strategy = (strategy as c_int - SPG_STRATEGY_ADDITION) as StrategyNumber;

            /* If asserts enabled, verify encoding of reconstructed string */
            Assert!(pg_verifymbstr(fullValue, fullLen, false));

            r = varstr_cmp(
                fullValue,
                fullLen,
                VARDATA_ANY(query),
                queryLen,
                PG_GET_COLLATION(fcinfo),
            );
        } else {
            /* Non-collation-aware comparison */
            r = memcmp(
                fullValue as *const c_void,
                VARDATA_ANY(query) as *const c_void,
                Min(queryLen, fullLen) as Size,
            );

            if r == 0 {
                if queryLen > fullLen {
                    r = -1;
                } else if queryLen < fullLen {
                    r = 1;
                }
            }
        }

        match strategy as c_int {
            BTLessStrategyNumber => {
                res = r < 0;
            }
            BTLessEqualStrategyNumber => {
                res = r <= 0;
            }
            BTEqualStrategyNumber => {
                res = r == 0;
            }
            BTGreaterEqualStrategyNumber => {
                res = r >= 0;
            }
            BTGreaterStrategyNumber => {
                res = r > 0;
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized strategy number: %d",
                    (*(*in_).scankeys.offset(j as isize)).sk_strategy as c_int
                );
                /* res = false; elog(ERROR) does not return */
            }
        }

        if !res {
            break; /* no need to consider remaining conditions */
        }
        j += 1;
    }

    BoolGetDatum(res)
}
