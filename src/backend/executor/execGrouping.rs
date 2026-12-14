/*-------------------------------------------------------------------------
 *
 * execGrouping.rs
 *	  executor utility routines for grouping, hashing, and aggregation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/execGrouping.rs
 *
 * Ported from execGrouping.c.
 *
 * Port notes.
 *
 * The C instantiates lib/simplehash.h for the tuple hash table (prefix
 * "tuplehash", SH_SCOPE extern).  Its Rust form is the template in pg_sys
 * (include/lib/simplehash.rs), instantiated below on the type `tuplehash`.
 * execnodes.h declares the same table with SH_DECLARE, so the bindings have
 * the C's table type (pg_sys::tuplehash_hash, held in
 * TupleHashTableData.hashtab), its iterator type and the `tuplehash_*`
 * functions; this file defines and exports those functions, each taking the
 * bindings' types and converting the table pointer once to the template's
 * table type, SH_TYPE<tuplehash>, whose layout is checked against the
 * bindings' below.  The element's status member is a uint32, so the
 * instantiation reads and writes it with SH_GET_STATUS and SH_SET_STATUS.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case, non_upper_case_globals, non_camel_case_types)]

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{SIZE_MAX, isnan, memcmp};
use pg_sys::*;

pg_check_decl!(tuplehash_create(_, _, _));
pg_check_decl!(tuplehash_destroy(_));
pg_check_decl!(tuplehash_reset(_));
pg_check_decl!(tuplehash_grow(_, _));
pg_check_decl!(tuplehash_insert(_, _, _));
pg_check_decl!(tuplehash_insert_hash(_, _, _, _));
pg_check_decl!(tuplehash_lookup(_, _));
pg_check_decl!(tuplehash_lookup_hash(_, _, _));
pg_check_decl!(tuplehash_delete(_, _));
pg_check_decl!(tuplehash_delete_item(_, _));
pg_check_decl!(tuplehash_start_iterate(_, _));
pg_check_decl!(tuplehash_start_iterate_at(_, _, _));
pg_check_decl!(tuplehash_iterate(_, _));
pg_check_decl!(tuplehash_estimate_space(_));
pg_check_decl!(tuplehash_stat(_));
pg_check_decl!(execTuplesMatchPrepare(_, _, _, _, _, _));
pg_check_decl!(execTuplesHashPrepare(_, _, _, _));
pg_check_decl!(BuildTupleHashTable(
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _
));
pg_check_decl!(ResetTupleHashTable(_));
pg_check_decl!(EstimateTupleHashTableSpace(_, _, _));
pg_check_decl!(LookupTupleHashEntry(_, _, _, _));
pg_check_decl!(TupleHashTableHash(_, _));
pg_check_decl!(LookupTupleHashEntryHash(_, _, _, _));
pg_check_decl!(FindTupleHashEntry(_, _, _, _));

/*
 * Define parameters for tuple hash table code generation. The interface is
 * *also* declared in execnodes.h (to generate the types, which are externally
 * visible).
 *
 * #define SH_PREFIX tuplehash
 * #define SH_ELEMENT_TYPE TupleHashEntryData
 * #define SH_KEY_TYPE MinimalTuple
 * #define SH_KEY firstTuple
 * #define SH_HASH_KEY(tb, key) TupleHashTableHash_internal(tb, key)
 * #define SH_EQUAL(tb, a, b) TupleHashTableMatch(tb, a, b) == 0
 * #define SH_SCOPE extern
 * #define SH_STORE_HASH
 * #define SH_GET_HASH(tb, a) a->hash
 * #define SH_DEFINE
 * #include "lib/simplehash.h"
 *
 * SH_FILLFACTOR, SH_GROW_MAX_DIB, SH_GROW_MAX_MOVE and
 * SH_GROW_MIN_FILLFACTOR are not defined: the trait's defaults are the
 * header's.
 */
struct tuplehash;

impl SimpleHash for tuplehash {
    type SH_ELEMENT_TYPE = TupleHashEntryData;
    type SH_KEY_TYPE = MinimalTuple;

    const SH_STORE_HASH: bool = true;

    const SH_COMPUTE_SIZE_NAME: &'static CStr = c"tuplehash_compute_size";
    const SH_INSERT_HASH_INTERNAL_NAME: &'static CStr = c"tuplehash_insert_hash_internal";
    const SH_STAT_NAME: &'static CStr = c"tuplehash_stat";

    unsafe fn SH_KEY(a: *mut TupleHashEntryData) -> *mut MinimalTuple {
        &raw mut (*a).firstTuple
    }

    /*
     * The status member is a uint32.  The C compares it with the SH_STATUS
     * constants in unsigned int and assigns them to it; the conversion to
     * int here gives the same result of each comparison for every value.
     */
    unsafe fn SH_GET_STATUS(a: *mut TupleHashEntryData) -> c_int {
        (*a).status as c_int
    }

    unsafe fn SH_SET_STATUS(a: *mut TupleHashEntryData, status: SH_STATUS) {
        (*a).status = status as uint32;
    }

    unsafe fn SH_HASH_KEY(tb: *mut SH_TYPE<tuplehash>, key: MinimalTuple) -> uint32 {
        TupleHashTableHash_internal(tb.cast::<tuplehash_hash>(), key)
    }

    /* PERF: inline into the template's functions, as a C compiler does */
    #[inline(always)]
    unsafe fn SH_EQUAL(tb: *mut SH_TYPE<tuplehash>, a: MinimalTuple, b: MinimalTuple) -> bool {
        TupleHashTableMatch(tb.cast::<tuplehash_hash>(), a, b) == 0
    }

    unsafe fn SH_GET_HASH(_tb: *mut SH_TYPE<tuplehash>, a: *mut TupleHashEntryData) -> *mut uint32 {
        &raw mut (*a).hash
    }
}

/*
 * The template's table and iterator types for this instantiation must have
 * the layout of the C's, as execnodes.h declares them (the bindings'
 * tuplehash_hash and tuplehash_iterator).
 */
const _: () = {
    assert!(size_of::<SH_TYPE<tuplehash>>() == size_of::<tuplehash_hash>());
    assert!(offset_of!(SH_TYPE<tuplehash>, size) == offset_of!(tuplehash_hash, size));
    assert!(offset_of!(SH_TYPE<tuplehash>, members) == offset_of!(tuplehash_hash, members));
    assert!(offset_of!(SH_TYPE<tuplehash>, sizemask) == offset_of!(tuplehash_hash, sizemask));
    assert!(
        offset_of!(SH_TYPE<tuplehash>, grow_threshold)
            == offset_of!(tuplehash_hash, grow_threshold)
    );
    assert!(offset_of!(SH_TYPE<tuplehash>, data) == offset_of!(tuplehash_hash, data));
    assert!(offset_of!(SH_TYPE<tuplehash>, ctx) == offset_of!(tuplehash_hash, ctx));
    assert!(
        offset_of!(SH_TYPE<tuplehash>, private_data) == offset_of!(tuplehash_hash, private_data)
    );
    assert!(size_of::<SH_ITERATOR>() == size_of::<tuplehash_iterator>());
    assert!(offset_of!(SH_ITERATOR, cur) == offset_of!(tuplehash_iterator, cur));
    assert!(offset_of!(SH_ITERATOR, end) == offset_of!(tuplehash_iterator, end));
    assert!(offset_of!(SH_ITERATOR, done) == offset_of!(tuplehash_iterator, done));
};

/*
 * The functions of the template, with SH_SCOPE extern: each takes and
 * returns the bindings' types, as execnodes.h declares them.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_create(
    ctx: MemoryContext,
    nelements: uint32,
    private_data: *mut c_void,
) -> *mut tuplehash_hash {
    SH_CREATE::<tuplehash>(ctx, nelements, private_data).cast::<tuplehash_hash>()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_destroy(tb: *mut tuplehash_hash) {
    SH_DESTROY::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_reset(tb: *mut tuplehash_hash) {
    SH_RESET::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_grow(tb: *mut tuplehash_hash, newsize: uint64) {
    SH_GROW::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>(), newsize)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_insert(
    tb: *mut tuplehash_hash,
    key: MinimalTuple,
    found: *mut bool,
) -> *mut TupleHashEntryData {
    SH_INSERT::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>(), key, found)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_insert_hash(
    tb: *mut tuplehash_hash,
    key: MinimalTuple,
    hash: uint32,
    found: *mut bool,
) -> *mut TupleHashEntryData {
    SH_INSERT_HASH::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>(), key, hash, found)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_lookup(
    tb: *mut tuplehash_hash,
    key: MinimalTuple,
) -> *mut TupleHashEntryData {
    SH_LOOKUP::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>(), key)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_lookup_hash(
    tb: *mut tuplehash_hash,
    key: MinimalTuple,
    hash: uint32,
) -> *mut TupleHashEntryData {
    SH_LOOKUP_HASH::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>(), key, hash)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_delete(tb: *mut tuplehash_hash, key: MinimalTuple) -> bool {
    SH_DELETE::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>(), key)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_delete_item(
    tb: *mut tuplehash_hash,
    entry: *mut TupleHashEntryData,
) {
    SH_DELETE_ITEM::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>(), entry)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_start_iterate(
    tb: *mut tuplehash_hash,
    iter: *mut tuplehash_iterator,
) {
    SH_START_ITERATE::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>(), iter.cast::<SH_ITERATOR>())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_start_iterate_at(
    tb: *mut tuplehash_hash,
    iter: *mut tuplehash_iterator,
    at: uint32,
) {
    SH_START_ITERATE_AT::<tuplehash>(
        tb.cast::<SH_TYPE<tuplehash>>(),
        iter.cast::<SH_ITERATOR>(),
        at,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_iterate(
    tb: *mut tuplehash_hash,
    iter: *mut tuplehash_iterator,
) -> *mut TupleHashEntryData {
    SH_ITERATE::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>(), iter.cast::<SH_ITERATOR>())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_estimate_space(nentries: f64) -> usize {
    SH_ESTIMATE_SPACE::<tuplehash>(nentries)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplehash_stat(tb: *mut tuplehash_hash) {
    SH_STAT::<tuplehash>(tb.cast::<SH_TYPE<tuplehash>>())
}

/*
 * PERF: a fast path for a table keyed on built-in integer columns.
 *
 * 19.0 hashes each input tuple by running tab_hash_expr (fetches, a call of
 * each key type's hash function through fmgr) and compares it with a
 * candidate entry by storing the entry's tuple in tableslot and running
 * tab_eq_func (fetches, a deform of the stored tuple, a call of each
 * equality function through fmgr).  When the table has one to
 * TUPLEHASH_FAST_MAXCOLS key columns, each a by-value attribute whose hash
 * function is hashint2, hashint4, hashoid or hashint8 of its width, the hash
 * value is computed directly; when each one's equality function is int2eq,
 * int4eq, oideq or int8eq of its width and every attribute before the last
 * key has a fixed length, so is the comparison (functions found by OID, never
 * by address):
 *
 * - hash: what ExecBuildHash32FromAttrs's steps compute.  Starting from the
 *   initial value hash_iv (0 without one), each column rotates the value left by one
 *   bit and xors in the column's hash, nothing for a NULL
 *   (EEOP_HASHDATUM_NEXT32; EEOP_HASHDATUM_FIRST, used for the first column
 *   without an initial value, gives the same: 0 rotated is 0); the hash is
 *   fast_int_hash, what the function returns.  Then murmurhash32 as before.
 * - match: per column, NULL and NULL are not distinct, NULL and a value are,
 *   and two values compare as the equality function compares them; the
 *   tuples match when every column does.  The stored keys are read at their
 *   fixed offsets, those slot_deform_heap_tuple computes for a tuple without
 *   NULLs; only such a tuple, with all the key attributes, is compared this
 *   way.  Any other takes 19.0's path.
 *
 * Both only while the table's own expressions are in use (in_hash_expr and
 * cur_eq_func are tab_hash_expr and tab_eq_func); FindTupleHashEntry's
 * cross-type expressions take 19.0's path.  None of these functions
 * allocates, raises an error or has side effects, so skipping the fmgr calls,
 * and the reset of the exprcontext's (empty) per-tuple memory, changes
 * nothing that can be seen.
 *
 * The state lives after TupleHashTableData in the same allocation, which
 * only BuildTupleHashTable makes.  sizeof(TupleHashTableData) is 112; with
 * these 14 bytes the request is 126, in the same 128-byte chunk class as
 * before, with room for the sentinel byte of a MEMORY_CONTEXT_CHECKING
 * build, so the memory a context reports does not change.
 */
const TUPLEHASH_FAST_MAXCOLS: usize = 4;

#[repr(C)]
struct TupleHashTableFast {
    /* hash with fast_int_hash instead of tab_hash_expr */
    hash_fast: bool,
    /* compare the keys read directly instead of running tab_eq_func */
    eq_fast: bool,
    /* per key column: fast_int_hash's width (2, 4 or 8) */
    width: [uint8; TUPLEHASH_FAST_MAXCOLS],
    /* per key column: offset from the start of the tuple's data */
    off: [uint8; TUPLEHASH_FAST_MAXCOLS],
    /* the hash's initial value (hash_iv), in native byte order */
    iv: [uint8; 4],
    /*
     * one text key, see TUPLEHASH_TEXT_*: none, not yet known whether the
     * collation is deterministic, known to be, known not to be (or no
     * collation)
     */
    text: uint8,
}

/*
 * PERF: a fast path for a table keyed on one text column.
 *
 * The table qualifies when its one key column is attribute 1 of the input,
 * a varlena whose equality function is texteq and whose hash function is
 * hashtext (text and varchar), and the table's own expressions are in use,
 * as for the integer keys above.  For a deterministic collation 19.0's
 * hashtext is hash_any() over the bytes of the detoasted value, and texteq
 * is equal lengths and equal bytes; both take their collation from
 * tab_collations[0] (ExecBuildHash32FromAttrs and ExecBuildGroupingEqual
 * pass it as the call's collation).  Whether the collation is deterministic
 * is learnt the first time a non-NULL key is hashed, by the same
 * pg_newlocale_from_collation() call hashtext makes there, after the same
 * test for an invalid collation; an invalid collation (0) takes 19.0's
 * path, which raises its error.  A NULL key is hashed as the integer path
 * does it (nothing xored in, hashtext is not called).  Only values that need
 * no detoasting (an uncompressed 4-byte header, or a 1-byte header that is
 * not an external pointer) are handled here: a compressed or external value,
 * in the input or in the stored tuple, takes 19.0's path, so every value
 * hashed or compared here is the very bytes hashtext and texteq would read.
 * Neither allocates, raises an error or has side effects.
 */
const TUPLEHASH_TEXT_NONE: uint8 = 0;
const TUPLEHASH_TEXT_UNKNOWN: uint8 = 1;
const TUPLEHASH_TEXT_FAST: uint8 = 2;
const TUPLEHASH_TEXT_SLOW: uint8 = 3;

const TUPLEHASH_ALLOC_SIZE: usize =
    size_of::<TupleHashTableData>() + size_of::<TupleHashTableFast>();

const _: () = {
    assert!(size_of::<TupleHashTableData>() == 112);
    assert!(core::mem::align_of::<TupleHashTableFast>() <= 8);
    assert!(TUPLEHASH_ALLOC_SIZE < 128);
};

#[inline(always)]
unsafe fn tuplehash_fast(hashtable: TupleHashTable) -> *mut TupleHashTableFast {
    hashtable
        .cast::<c_char>()
        .add(size_of::<TupleHashTableData>())
        .cast::<TupleHashTableFast>()
}

/*
 * PERF: decide whether the table qualifies for the fast path above; see
 * there.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn tuplehash_fast_init(
    fast: *mut TupleHashTableFast,
    inputDesc: TupleDesc,
    numCols: c_int,
    keyColIdx: *const AttrNumber,
    eqfuncoids: *const Oid,
    hashfunctions: *const FmgrInfo,
    collations: *const Oid,
    hash_iv: uint32,
) {
    let mut eq_fast: bool = true;
    let mut hash_fast: bool = true;
    let mut maxattno: c_int = 0;
    let mut off: usize = 0;
    let mut i: c_int;

    (*fast).hash_fast = false;
    (*fast).eq_fast = false;
    (*fast).width = [0; TUPLEHASH_FAST_MAXCOLS];
    (*fast).off = [0; TUPLEHASH_FAST_MAXCOLS];
    (*fast).iv = hash_iv.to_ne_bytes();
    (*fast).text = TUPLEHASH_TEXT_NONE;

    if numCols < 1 || numCols as usize > TUPLEHASH_FAST_MAXCOLS {
        return;
    }

    /* PERF: one text key in attribute 1; see TUPLEHASH_TEXT_NONE */
    if numCols == 1 && *keyColIdx == 1 && (*inputDesc).natts >= 1 && !collations.is_null() {
        let att: Form_pg_attribute = TupleDescAttr(inputDesc, 0);

        if (*att).attlen == -1
            && !(*att).attisdropped
            && *eqfuncoids == F_TEXTEQ as Oid
            && (*hashfunctions).fn_oid == F_HASHTEXT as Oid
        {
            (*fast).text = TUPLEHASH_TEXT_UNKNOWN;
            return;
        }
    }

    i = 0;
    while i < numCols {
        let attno: c_int = *keyColIdx.offset(i as isize) as c_int;
        let att: Form_pg_attribute;
        let width: uint8;
        let eqfn: Oid = *eqfuncoids.offset(i as isize);
        let hashfn: Oid = (*hashfunctions.offset(i as isize)).fn_oid;

        if attno < 1 || attno > (*inputDesc).natts {
            return;
        }
        att = TupleDescAttr(inputDesc, attno - 1);
        if !(*att).attbyval || (*att).attisdropped {
            return;
        }
        width = match (*att).attlen {
            2 => 2,
            4 => 4,
            8 => 8,
            _ => return,
        };
        eq_fast &= match width {
            2 => eqfn == F_INT2EQ as Oid,
            4 => eqfn == F_INT4EQ as Oid || eqfn == F_OIDEQ as Oid,
            _ => eqfn == F_INT8EQ as Oid,
        };
        hash_fast &= match width {
            2 => hashfn == F_HASHINT2 as Oid,
            4 => hashfn == F_HASHINT4 as Oid || hashfn == F_HASHOID as Oid,
            _ => hashfn == F_HASHINT8 as Oid,
        };
        (*fast).width[i as usize] = width;
        maxattno = Max(maxattno, attno);
        i += 1;
    }
    if !eq_fast && !hash_fast {
        return;
    }

    /*
     * The keys' offsets, as slot_deform_heap_tuple computes them without
     * NULLs.  Only the comparison reads them.
     */
    i = 0;
    while eq_fast && i < maxattno {
        let a: Form_pg_attribute = TupleDescAttr(inputDesc, i);
        let mut k: c_int = 0;

        if (*a).attlen <= 0 || off > 248 {
            eq_fast = false;
            break;
        }
        off = att_align_nominal(off, (*a).attalign);
        while k < numCols {
            if *keyColIdx.offset(k as isize) as c_int == i + 1 {
                (*fast).off[k as usize] = off as uint8;
            }
            k += 1;
        }
        off += (*a).attlen as usize;
        i += 1;
    }

    (*fast).eq_fast = eq_fast;
    (*fast).hash_fast = hash_fast;
}

/*
 * PERF: what hashint2 (width 2), hashint4 or hashoid (width 4) or hashint8
 * (width 8) returns for the non-NULL Datum d, as an uint32: the first three
 * hash the value as an uint32 (an int2 sign-extended first, as hashint2
 * does), hashint8 folds the high half into the low half first.  Also used
 * by nodeHash.rs and nodeHashjoin.rs.
 */
#[inline(always)]
pub(crate) unsafe fn fast_int_hash(width: uint8, d: Datum) -> uint32 {
    if width == 8 {
        let val: int64 = DatumGetInt64(d);
        let mut lohalf: uint32 = val as uint32;
        let hihalf: uint32 = (val >> 32) as uint32;

        lohalf ^= if val >= 0 { hihalf } else { !hihalf };
        hash_bytes_uint32(lohalf)
    } else if width == 2 {
        hash_bytes_uint32(DatumGetInt16(d) as int32 as uint32)
    } else {
        /* DatumGetInt32 and DatumGetObjectId keep the same 32 bits */
        hash_bytes_uint32(DatumGetUInt32(d))
    }
}

/*
 * PERF: whether a text value needs no detoasting: an uncompressed 4-byte
 * header, or a 1-byte header that is not an external pointer.  For these
 * pg_detoast_datum_packed() returns the pointer itself.
 */
#[inline(always)]
unsafe fn tuplehash_text_plain(p: *const varlena) -> bool {
    VARATT_IS_4B_U(p) || (VARATT_IS_1B(p) && !VARATT_IS_1B_E(p))
}

/*
 * PERF: learn whether the text key's collation is deterministic, as
 * hashtext does it on its first call; see TUPLEHASH_TEXT_NONE.
 */
#[cold]
#[inline(never)]
unsafe fn tuplehash_text_resolve(hashtable: TupleHashTable) -> bool {
    let fast: *mut TupleHashTableFast = tuplehash_fast(hashtable);
    let collid: Oid = *(*hashtable).tab_collations;

    if collid == 0 {
        /* 19.0's path raises "could not determine which collation ..." */
        (*fast).text = TUPLEHASH_TEXT_SLOW;
        return false;
    }
    if (*pg_newlocale_from_collation(collid)).deterministic {
        (*fast).text = TUPLEHASH_TEXT_FAST;
        true
    } else {
        (*fast).text = TUPLEHASH_TEXT_SLOW;
        false
    }
}

/*
 * PERF: tab_hash_expr for one text key, computed directly; None when 19.0's
 * path must compute it.  See TUPLEHASH_TEXT_NONE.
 */
#[inline(always)]
unsafe fn tuplehash_text_hash(hashtable: TupleHashTable) -> Option<uint32> {
    let fast: *mut TupleHashTableFast = tuplehash_fast(hashtable);
    let inputslot: *mut TupleTableSlot = (*hashtable).inputslot;
    let mut isnull: bool = false;
    let d: Datum = slot_getattr(inputslot, 1, &raw mut isnull);
    let mut h: uint32 = pg_rotate_left32(uint32::from_ne_bytes((*fast).iv), 1);

    if !isnull {
        let p: *const varlena = DatumGetPointer(d) as *const varlena;

        if !tuplehash_text_plain(p) {
            return None;
        }
        if (*fast).text != TUPLEHASH_TEXT_FAST && !tuplehash_text_resolve(hashtable) {
            return None;
        }
        /* hashtext: hash_any(VARDATA_ANY(key), VARSIZE_ANY_EXHDR(key)) */
        h ^= hash_bytes(
            VARDATA_ANY(p) as *const c_uchar,
            VARSIZE_ANY_EXHDR(p) as c_int,
        );
    }
    (*(*hashtable).exprcontext).ecxt_innertuple = inputslot;
    Some(h)
}

/*
 * PERF: tab_eq_func for one text key, computed directly: Some(1) when the
 * input's key is distinct from the stored tuple's, Some(0) when not, None
 * when 19.0's path must decide.  See TUPLEHASH_TEXT_NONE.
 */
#[inline(always)]
unsafe fn tuplehash_text_match(hashtable: TupleHashTable, tuple1: MinimalTuple) -> Option<c_int> {
    let mut isnull: bool = false;
    let d: Datum;
    let a: *const varlena;
    let b: *const varlena;
    let len: usize;

    /* the stored key is attribute 1, not NULL, at the start of the data */
    if ((*tuple1).t_infomask as c_int & HEAP_HASNULL) != 0
        || ((*tuple1).t_infomask2 as c_int & HEAP_NATTS_MASK) < 1
    {
        return None;
    }
    b = (tuple1 as *const c_char).add((*tuple1).t_hoff as usize - MINIMAL_TUPLE_OFFSET)
        as *const varlena;
    d = slot_getattr((*hashtable).inputslot, 1, &raw mut isnull);
    if isnull {
        /* a NULL key is distinct from the stored value */
        return Some(1);
    }
    a = DatumGetPointer(d) as *const varlena;
    if !tuplehash_text_plain(a) || !tuplehash_text_plain(b) {
        return None;
    }
    /* texteq: equal lengths, then equal bytes */
    len = VARSIZE_ANY_EXHDR(a);
    if len != VARSIZE_ANY_EXHDR(b) {
        return Some(1);
    }
    let pa: *const u8 = VARDATA_ANY(a) as *const u8;
    let pb: *const u8 = VARDATA_ANY(b) as *const u8;
    let mut i: usize = 0;

    if len > 32 {
        return Some((memcmp(pa as *const c_void, pb as *const c_void, len) != 0) as c_int);
    }
    while len - i >= 8 {
        if pa.add(i).cast::<u64>().read_unaligned() != pb.add(i).cast::<u64>().read_unaligned() {
            return Some(1);
        }
        i += 8;
    }
    while i < len {
        if *pa.add(i) != *pb.add(i) {
            return Some(1);
        }
        i += 1;
    }
    Some(0)
}

/*****************************************************************************
 *		Utility routines for grouping tuples together
 *****************************************************************************/

/*
 * execTuplesMatchPrepare
 *		Build expression that can be evaluated using ExecQual(), returning
 *		whether an ExprContext's inner/outer tuples are NOT DISTINCT
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn execTuplesMatchPrepare(
    desc: TupleDesc,
    numCols: c_int,
    keyColIdx: *const AttrNumber,
    eqOperators: *const Oid,
    collations: *const Oid,
    parent: *mut PlanState,
) -> *mut ExprState {
    let eqFunctions: *mut Oid;
    let mut i: c_int;
    let expr: *mut ExprState;

    if numCols == 0 {
        return null_mut();
    }

    eqFunctions = palloc((numCols as Size).wrapping_mul(size_of::<Oid>())).cast::<Oid>();

    /* lookup equality functions */
    i = 0;
    while i < numCols {
        *eqFunctions.add(i as usize) = get_opcode(*eqOperators.add(i as usize));
        i += 1;
    }

    /* build actual expression */
    expr = ExecBuildGroupingEqual(
        desc,
        desc,
        null_mut(),
        null_mut(),
        numCols,
        keyColIdx,
        eqFunctions,
        collations,
        parent,
    );

    expr
}

/*
 * execTuplesHashPrepare
 *		Look up the equality and hashing functions needed for a TupleHashTable.
 *
 * This is similar to execTuplesMatchPrepare, but we also need to find the
 * hash functions associated with the equality operators.  *eqFunctions and
 * *hashFunctions receive the palloc'd result arrays.
 *
 * Note: we expect that the given operators are not cross-type comparisons.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn execTuplesHashPrepare(
    numCols: c_int,
    eqOperators: *const Oid,
    eqFuncOids: *mut *mut Oid,
    hashFunctions: *mut *mut FmgrInfo,
) {
    pg_func!(execTuplesHashPrepare);
    let mut i: c_int;

    *eqFuncOids = palloc((numCols as Size).wrapping_mul(size_of::<Oid>())).cast::<Oid>();
    *hashFunctions =
        palloc((numCols as Size).wrapping_mul(size_of::<FmgrInfo>())).cast::<FmgrInfo>();

    i = 0;
    while i < numCols {
        let eq_opr: Oid = *eqOperators.add(i as usize);
        let eq_function: Oid;
        let mut left_hash_function: Oid = 0;
        let mut right_hash_function: Oid = 0;

        eq_function = get_opcode(eq_opr);
        if !get_op_hash_functions(
            eq_opr,
            &raw mut left_hash_function,
            &raw mut right_hash_function,
        ) {
            elog!(
                ERROR,
                "could not find hash function for hash operator %u",
                eq_opr
            );
        }
        /* We're not supporting cross-type cases here */
        Assert!(left_hash_function == right_hash_function);
        *(*eqFuncOids).add(i as usize) = eq_function;
        fmgr_info(right_hash_function, (*hashFunctions).add(i as usize));
        i += 1;
    }
}

/*****************************************************************************
 *		Utility routines for all-in-memory hash tables
 *
 * These routines build hash tables for grouping tuples together (eg, for
 * hash aggregation).  There is one entry for each not-distinct set of tuples
 * presented.
 *****************************************************************************/

/*
 * Construct an empty TupleHashTable
 *
 *	parent: PlanState node that will own this hash table
 *	inputDesc: tuple descriptor for input tuples
 *	inputOps: slot ops for input tuples, or NULL if unknown or not fixed
 *	numCols: number of columns to be compared (length of next 4 arrays)
 *	keyColIdx: indexes of tuple columns to compare
 *	eqfuncoids: OIDs of equality comparison functions to use
 *	hashfunctions: FmgrInfos of datatype-specific hashing functions to use
 *	collations: collations to use in comparisons
 *	nelements: initial estimate of hashtable size
 *	additionalsize: size of data that may be stored along with the hash entry
 *	metacxt: memory context for long-lived data and the simplehash table
 *	tuplescxt: memory context in which to store the hashed tuples themselves
 *	tempcxt: short-lived context for evaluation hash and comparison functions
 *	use_variable_hash_iv: if true, adjust hash IV per-parallel-worker
 *
 * The hashfunctions array may be made with execTuplesHashPrepare().  Note they
 * are not cross-type functions, but expect to see the table datatype(s)
 * on both sides.
 *
 * Note that the keyColIdx, hashfunctions, and collations arrays must be
 * allocated in storage that will live as long as the hashtable does.
 *
 * The metacxt and tuplescxt are separate because it's usually desirable for
 * tuplescxt to be a BumpContext to avoid memory wastage, while metacxt must
 * support pfree in case the simplehash table needs to be enlarged.  (We could
 * simplify the API of TupleHashTables by managing the tuplescxt internally.
 * But that would be disadvantageous to nodeAgg.c and nodeSubplan.c, which use
 * a single tuplescxt for multiple TupleHashTables that are reset together.)
 *
 * LookupTupleHashEntry, FindTupleHashEntry, and related functions may leak
 * memory in the tempcxt.  It is caller's responsibility to reset that context
 * reasonably often, typically once per tuple.  (We do it that way, rather
 * than managing an extra context within the hashtable, because in many cases
 * the caller can specify a tempcxt that it needs to reset per-tuple anyway.)
 *
 * We don't currently provide DestroyTupleHashTable functionality; the hash
 * table will be cleaned up at destruction of the metacxt.  (Some callers
 * bother to delete the tuplescxt explicitly, though it'd be sufficient to
 * ensure it's a child of the metacxt.)  There's not much point in working
 * harder than this so long as the expression-evaluation infrastructure
 * behaves similarly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BuildTupleHashTable(
    parent: *mut PlanState,
    inputDesc: TupleDesc,
    inputOps: *const TupleTableSlotOps,
    numCols: c_int,
    keyColIdx: *mut AttrNumber,
    eqfuncoids: *const Oid,
    hashfunctions: *mut FmgrInfo,
    collations: *mut Oid,
    nelements: f64,
    mut additionalsize: Size,
    metacxt: MemoryContext,
    tuplescxt: MemoryContext,
    tempcxt: MemoryContext,
    use_variable_hash_iv: bool,
) -> TupleHashTable {
    let hashtable: TupleHashTable;
    let mut nbuckets: uint32;
    let oldcontext: MemoryContext;
    let mut hash_iv: uint32 = 0;

    /*
     * tuplehash_create requires a uint32 element count, so we had better
     * clamp the given nelements to fit in that.  We'd also better do
     * something sane when faced with a zero or NaN estimate.  There are
     * various reasons why the planner might not be able to provide a good
     * estimate here; for example, recursive CTEs don't base their estimate on
     * anything reliable and can yield some rather large estimates.  Here we
     * cap nbuckets to hash_mem to help prevent insane memory allocations. The
     * hash table can still grow when the bucket count is insufficient. That
     * will make the query a little slower, but that's better than outright
     * failing due to OOM if we were to request an insane bucket count.
     * Queries being slightly slower with smaller work_mem values is also
     * aligned to user expectations.  We purposefully don't include the tuple
     * width in this calculation, as that would make the cap depend on planner
     * estimates for the tuple width, which could also be unreliable.
     */
    if isnan(nelements) != 0 || nelements <= 0.0 {
        nbuckets = 1;
    } else {
        let entrysize: usize;
        let hash_mem_limit: usize;

        /* below PG_UINT32_MAX and above zero: in range for the conversion */
        if nelements >= PG_UINT32_MAX as f64 {
            nbuckets = PG_UINT32_MAX;
        } else {
            nbuckets = nelements as uint32;
        }

        entrysize = size_of::<TupleHashEntryData>().wrapping_add(additionalsize);
        /* entrysize is at least sizeof(TupleHashEntryData), never zero */
        hash_mem_limit = get_hash_memory_limit() / entrysize;
        if nbuckets as usize > hash_mem_limit {
            nbuckets = hash_mem_limit as uint32;
        }
    }

    /* tuplescxt must be separate, else ResetTupleHashTable breaks things */
    Assert!(metacxt != tuplescxt);

    /* ensure additionalsize is maxalign'ed */
    additionalsize = MAXALIGN(additionalsize);

    oldcontext = MemoryContextSwitchTo(metacxt);

    /* PERF: with the fast-path state after it; see TupleHashTableFast */
    hashtable = palloc(TUPLEHASH_ALLOC_SIZE).cast::<TupleHashTableData>();

    (*hashtable).numCols = numCols;
    (*hashtable).keyColIdx = keyColIdx;
    (*hashtable).tab_collations = collations;
    (*hashtable).tuplescxt = tuplescxt;
    (*hashtable).tempcxt = tempcxt;
    (*hashtable).additionalsize = additionalsize;
    (*hashtable).tableslot = null_mut(); /* will be made on first lookup */
    (*hashtable).inputslot = null_mut();
    (*hashtable).in_hash_expr = null_mut();
    (*hashtable).cur_eq_func = null_mut();

    /*
     * If parallelism is in use, even if the leader backend is performing the
     * scan itself, we don't want to create the hashtable exactly the same way
     * in all workers. As hashtables are iterated over in keyspace-order,
     * doing so in all processes in the same way is likely to lead to
     * "unbalanced" hashtables when the table size initially is
     * underestimated.
     */
    if use_variable_hash_iv {
        hash_iv = murmurhash32(ParallelWorkerNumber as uint32);
    }

    /* PERF: see TupleHashTableFast */
    tuplehash_fast_init(
        tuplehash_fast(hashtable),
        inputDesc,
        numCols,
        keyColIdx,
        eqfuncoids,
        hashfunctions,
        collations,
        hash_iv,
    );

    (*hashtable).hashtab = tuplehash_create(metacxt, nbuckets, hashtable.cast::<c_void>());

    /*
     * We copy the input tuple descriptor just for safety --- we assume all
     * input tuples will have equivalent descriptors.
     */
    (*hashtable).tableslot = MakeSingleTupleTableSlot(
        CreateTupleDescCopy(inputDesc),
        &raw const TTSOpsMinimalTuple,
    );

    /* build hash ExprState for all columns */
    (*hashtable).tab_hash_expr = ExecBuildHash32FromAttrs(
        inputDesc,
        inputOps,
        hashfunctions,
        collations,
        numCols,
        keyColIdx,
        parent,
        hash_iv,
    );

    /* build comparator for all columns */
    (*hashtable).tab_eq_func = ExecBuildGroupingEqual(
        inputDesc,
        inputDesc,
        inputOps,
        &raw const TTSOpsMinimalTuple,
        numCols,
        keyColIdx,
        eqfuncoids,
        collations,
        parent,
    );

    /*
     * While not pretty, it's ok to not shut down this context, but instead
     * rely on the containing memory context being reset, as
     * ExecBuildGroupingEqual() only builds a very simple expression calling
     * functions (i.e. nothing that'd employ RegisterExprContextCallback()).
     */
    (*hashtable).exprcontext = CreateStandaloneExprContext();

    MemoryContextSwitchTo(oldcontext);

    hashtable
}

/*
 * Reset contents of the hashtable to be empty, preserving all the non-content
 * state.
 *
 * Note: in usages where several TupleHashTables share a tuplescxt, all must
 * be reset together, as the first one's reset call will destroy all their
 * data.  The additional reset calls for the rest will redundantly reset the
 * tuplescxt.  But because of mcxt.c's isReset flag, that's cheap enough that
 * we need not avoid it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetTupleHashTable(hashtable: TupleHashTable) {
    tuplehash_reset((*hashtable).hashtab);
    MemoryContextReset((*hashtable).tuplescxt);
}

/*
 * Estimate the amount of space needed for a TupleHashTable with nentries
 * entries, if the tuples have average data width tupleWidth and the caller
 * requires additionalsize extra space per entry.
 *
 * Return SIZE_MAX if it'd overflow size_t.
 *
 * nentries is "double" because this is meant for use by the planner,
 * which typically works with double rowcount estimates.  So we'd need to
 * clamp to integer somewhere and that might as well be here.  We do expect
 * the value not to be NaN or negative, else the result will be garbage.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EstimateTupleHashTableSpace(
    nentries: f64,
    tupleWidth: Size,
    additionalsize: Size,
) -> Size {
    let sh_space: Size;
    let tuples_space: f64;

    /* First estimate the space needed for the simplehash table */
    sh_space = tuplehash_estimate_space(nentries);

    /* Give up if that's already too big */
    #[allow(clippy::absurd_extreme_comparisons)]
    if sh_space >= SIZE_MAX {
        return sh_space;
    }

    /*
     * Compute space needed for hashed tuples with additional data.  nentries
     * must be somewhat sane, so it should be safe to compute this product.
     *
     * We assume that the hashed tuples will be kept in a BumpContext so that
     * there is not additional per-tuple overhead.
     *
     * (Note that this is only accurate if MEMORY_CONTEXT_CHECKING is off,
     * else bump.c will add a MemoryChunk header to each tuple.  However, it
     * seems undesirable for debug builds to make different planning choices
     * than production builds, so we assume the production behavior always.)
     */
    tuples_space = nentries
        * (MAXALIGN(SizeofMinimalTupleHeader)
            .wrapping_add(MAXALIGN(tupleWidth))
            .wrapping_add(MAXALIGN(additionalsize))) as f64;

    /*
     * Check for size_t overflow.  This coding is trickier than it may appear,
     * because on 64-bit machines SIZE_MAX cannot be represented exactly as a
     * double.  We must cast it explicitly to suppress compiler warnings about
     * an inexact conversion, and we must trust that any double value that
     * compares strictly less than "(double) SIZE_MAX" will cast to a
     * representable size_t value.
     */
    if sh_space as f64 + tuples_space >= SIZE_MAX as f64 {
        return SIZE_MAX;
    }

    /* We don't bother estimating size of the miscellaneous overhead data */
    (sh_space as f64 + tuples_space) as Size
}

/*
 * Find or create a hashtable entry for the tuple group containing the
 * given tuple.  The tuple must be the same type as the hashtable entries.
 *
 * If isnew is NULL, we do not create new entries; we return NULL if no
 * match is found.
 *
 * If hash is not NULL, we set it to the calculated hash value. This allows
 * callers access to the hash value even if no entry is returned.
 *
 * If isnew isn't NULL, then a new entry is created if no existing entry
 * matches.  On return, *isnew is true if the entry is newly created,
 * false if it existed already.  The additional data in the new entry has
 * been zeroed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LookupTupleHashEntry(
    hashtable: TupleHashTable,
    slot: *mut TupleTableSlot,
    isnew: *mut bool,
    hash: *mut uint32,
) -> TupleHashEntry {
    let entry: TupleHashEntry;
    let oldContext: MemoryContext;
    let local_hash: uint32;

    /* Need to run the hash functions in short-lived context */
    oldContext = MemoryContextSwitchTo((*hashtable).tempcxt);

    /* set up data needed by hash and match functions */
    (*hashtable).inputslot = slot;
    (*hashtable).in_hash_expr = (*hashtable).tab_hash_expr;
    (*hashtable).cur_eq_func = (*hashtable).tab_eq_func;

    local_hash = TupleHashTableHash_internal((*hashtable).hashtab, null_mut());
    entry = LookupTupleHashEntry_internal(hashtable, slot, isnew, local_hash);

    if !hash.is_null() {
        *hash = local_hash;
    }

    Assert!(entry.is_null() || (*entry).hash == local_hash);

    MemoryContextSwitchTo(oldContext);

    entry
}

/*
 * Compute the hash value for a tuple
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TupleHashTableHash(
    hashtable: TupleHashTable,
    slot: *mut TupleTableSlot,
) -> uint32 {
    let oldContext: MemoryContext;
    let hash: uint32;

    (*hashtable).inputslot = slot;
    (*hashtable).in_hash_expr = (*hashtable).tab_hash_expr;

    /* Need to run the hash functions in short-lived context */
    oldContext = MemoryContextSwitchTo((*hashtable).tempcxt);

    hash = TupleHashTableHash_internal((*hashtable).hashtab, null_mut());

    MemoryContextSwitchTo(oldContext);

    hash
}

/*
 * A variant of LookupTupleHashEntry for callers that have already computed
 * the hash value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LookupTupleHashEntryHash(
    hashtable: TupleHashTable,
    slot: *mut TupleTableSlot,
    isnew: *mut bool,
    hash: uint32,
) -> TupleHashEntry {
    let entry: TupleHashEntry;
    let oldContext: MemoryContext;

    /* Need to run the hash functions in short-lived context */
    oldContext = MemoryContextSwitchTo((*hashtable).tempcxt);

    /* set up data needed by hash and match functions */
    (*hashtable).inputslot = slot;
    (*hashtable).in_hash_expr = (*hashtable).tab_hash_expr;
    (*hashtable).cur_eq_func = (*hashtable).tab_eq_func;

    entry = LookupTupleHashEntry_internal(hashtable, slot, isnew, hash);
    Assert!(entry.is_null() || (*entry).hash == hash);

    MemoryContextSwitchTo(oldContext);

    entry
}

/*
 * Search for a hashtable entry matching the given tuple.  No entry is
 * created if there's not a match.  This is similar to the non-creating
 * case of LookupTupleHashEntry, except that it supports cross-type
 * comparisons, in which the given tuple is not of the same type as the
 * table entries.  The caller must provide the hash ExprState to use for
 * the input tuple, as well as the equality ExprState, since these may be
 * different from the table's internal functions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FindTupleHashEntry(
    hashtable: TupleHashTable,
    slot: *mut TupleTableSlot,
    eqcomp: *mut ExprState,
    hashexpr: *mut ExprState,
) -> TupleHashEntry {
    let entry: TupleHashEntry;
    let oldContext: MemoryContext;
    let key: MinimalTuple;

    /* Need to run the hash functions in short-lived context */
    oldContext = MemoryContextSwitchTo((*hashtable).tempcxt);

    /* Set up data needed by hash and match functions */
    (*hashtable).inputslot = slot;
    (*hashtable).in_hash_expr = hashexpr;
    (*hashtable).cur_eq_func = eqcomp;

    /* Search the hash table */
    key = null_mut(); /* flag to reference inputslot */
    entry = tuplehash_lookup((*hashtable).hashtab, key);
    MemoryContextSwitchTo(oldContext);

    entry
}

/*
 * If tuple is NULL, use the input slot instead. This convention avoids the
 * need to materialize virtual input tuples unless they actually need to get
 * copied into the table.
 *
 * Also, the caller must select an appropriate memory context for running
 * the hash functions.
 */
/* static inline in the C; PERF: kept inline now that it has the fast path */
#[inline(always)]
unsafe fn TupleHashTableHash_internal(tb: *mut tuplehash_hash, tuple: MinimalTuple) -> uint32 {
    let hashtable: TupleHashTable = (*tb).private_data as TupleHashTable;
    let hashkey: uint32;
    let slot: *mut TupleTableSlot;
    let mut isnull: bool = false;

    if tuple.is_null()
        && (*tuplehash_fast(hashtable)).hash_fast
        && (*hashtable).in_hash_expr == (*hashtable).tab_hash_expr
    {
        /* PERF: tab_hash_expr computed directly; see TupleHashTableFast */
        let fast: *mut TupleHashTableFast = tuplehash_fast(hashtable);
        let inputslot: *mut TupleTableSlot = (*hashtable).inputslot;
        let mut h: uint32 = uint32::from_ne_bytes((*fast).iv);
        let mut i: c_int = 0;

        (*(*hashtable).exprcontext).ecxt_innertuple = inputslot;
        if (*hashtable).numCols == 1 {
            /* the loop below for one column, without the loop */
            let d: Datum =
                slot_getattr(inputslot, *(*hashtable).keyColIdx as c_int, &raw mut isnull);

            h = pg_rotate_left32(h, 1);
            if !isnull {
                h ^= fast_int_hash((*fast).width[0], d);
            }
            i = 1;
        }
        while i < (*hashtable).numCols {
            let d: Datum = slot_getattr(
                inputslot,
                *(*hashtable).keyColIdx.offset(i as isize) as c_int,
                &raw mut isnull,
            );

            h = pg_rotate_left32(h, 1);
            if !isnull {
                h ^= fast_int_hash((*fast).width[i as usize], d);
            }
            i += 1;
        }
        hashkey = h;
    } else if let Some(h) = if tuple.is_null()
        && ((*tuplehash_fast(hashtable)).text == TUPLEHASH_TEXT_FAST
            || (*tuplehash_fast(hashtable)).text == TUPLEHASH_TEXT_UNKNOWN)
        && (*hashtable).in_hash_expr == (*hashtable).tab_hash_expr
    {
        /* PERF: tab_hash_expr computed directly; see TUPLEHASH_TEXT_NONE */
        tuplehash_text_hash(hashtable)
    } else {
        None
    } {
        hashkey = h;
    } else if tuple.is_null() {
        /* Process the current input tuple for the table */
        (*(*hashtable).exprcontext).ecxt_innertuple = (*hashtable).inputslot;
        hashkey = DatumGetUInt32(ExecEvalExpr(
            (*hashtable).in_hash_expr,
            (*hashtable).exprcontext,
            &raw mut isnull,
        ));
    } else {
        /*
         * Process a tuple already stored in the table.
         *
         * (this case never actually occurs due to the way simplehash.h is
         * used, as the hash-value is stored in the entries)
         */
        /* slot = hashtable->exprcontext->ecxt_innertuple = hashtable->tableslot; */
        slot = (*hashtable).tableslot;
        (*(*hashtable).exprcontext).ecxt_innertuple = slot;
        ExecStoreMinimalTuple(tuple, slot, false);
        hashkey = DatumGetUInt32(ExecEvalExpr(
            (*hashtable).tab_hash_expr,
            (*hashtable).exprcontext,
            &raw mut isnull,
        ));
    }

    /*
     * The hashing done above, even with an initial value, doesn't tend to
     * result in good hash perturbation.  Running the value produced above
     * through murmurhash32 leads to near perfect hash perturbation.
     */
    murmurhash32(hashkey)
}

/*
 * Does the work of LookupTupleHashEntry and LookupTupleHashEntryHash. Useful
 * so that we can avoid switching the memory context multiple times for
 * LookupTupleHashEntry.
 *
 * NB: This function may or may not change the memory context. Caller is
 * expected to change it back.
 */
#[inline(always)]
unsafe fn LookupTupleHashEntry_internal(
    hashtable: TupleHashTable,
    slot: *mut TupleTableSlot,
    isnew: *mut bool,
    hash: uint32,
) -> TupleHashEntry {
    let entry: *mut TupleHashEntryData;
    let mut found: bool = false;
    let key: MinimalTuple;

    key = null_mut(); /* flag to reference inputslot */

    if !isnew.is_null() {
        entry = tuplehash_insert_hash((*hashtable).hashtab, key, hash, &raw mut found);

        if found {
            /* found pre-existing entry */
            *isnew = false;
        } else {
            /* created new entry */
            *isnew = true;

            MemoryContextSwitchTo((*hashtable).tuplescxt);

            /*
             * Copy the first tuple into the tuples context, and request
             * additionalsize extra bytes before the allocation.
             *
             * The caller can get a pointer to the additional data with
             * TupleHashEntryGetAdditional(), and store arbitrary data there.
             * Placing both the tuple and additional data in the same
             * allocation avoids the need to store an extra pointer in
             * TupleHashEntryData or allocate an additional chunk.
             */
            (*entry).firstTuple = ExecCopySlotMinimalTupleExtra(slot, (*hashtable).additionalsize);
        }
    } else {
        entry = tuplehash_lookup_hash((*hashtable).hashtab, key, hash);
    }

    entry
}

/*
 * See whether two tuples (presumably of the same hash value) match
 */
/* PERF: inline into the template's functions, as a C compiler does with it */
#[inline(always)]
unsafe fn TupleHashTableMatch(
    tb: *mut tuplehash_hash,
    tuple1: MinimalTuple,
    tuple2: MinimalTuple,
) -> c_int {
    let slot1: *mut TupleTableSlot;
    let slot2: *mut TupleTableSlot;
    let hashtable: TupleHashTable = (*tb).private_data as TupleHashTable;
    let econtext: *mut ExprContext = (*hashtable).exprcontext;

    /*
     * We assume that simplehash.h will only ever call us with the first
     * argument being an actual table entry, and the second argument being
     * LookupTupleHashEntry's dummy TupleHashEntryData.  The other direction
     * could be supported too, but is not currently required.
     */
    Assert!(!tuple1.is_null());

    /*
     * PERF: tab_eq_func computed directly when the stored tuple has the keys
     * at their fixed offsets; see TupleHashTableFast.
     */
    if (*tuplehash_fast(hashtable)).eq_fast
        && (*hashtable).cur_eq_func == (*hashtable).tab_eq_func
        && ((*tuple1).t_infomask as c_int & HEAP_HASNULL) == 0
    {
        let fast: *mut TupleHashTableFast = tuplehash_fast(hashtable);
        /* HeapTupleHeaderGetNatts(tuple1), written out for a MinimalTuple */
        let natts: c_int = (*tuple1).t_infomask2 as c_int & HEAP_NATTS_MASK;
        let data: *const c_char =
            (tuple1 as *const c_char).add((*tuple1).t_hoff as usize - MINIMAL_TUPLE_OFFSET);
        let mut i: c_int = 0;

        Assert!(tuple2.is_null());
        if (*hashtable).numCols == 1 {
            /* the loop below for one column, without the loop */
            let attno: c_int = *(*hashtable).keyColIdx as c_int;
            let mut isnull: bool = false;
            let d: Datum;
            let p: *const c_char = data.add((*fast).off[0] as usize);

            if attno <= natts {
                d = slot_getattr((*hashtable).inputslot, attno, &raw mut isnull);
                if isnull {
                    /* a NULL key is distinct from the stored value */
                    return 1;
                }
                return match (*fast).width[0] {
                    2 => DatumGetInt16(d) != p.cast::<int16>().read(),
                    4 => DatumGetInt32(d) != p.cast::<int32>().read(),
                    _ => DatumGetInt64(d) != p.cast::<int64>().read(),
                } as c_int;
            }
            /* a tuple missing the attribute: 19.0's path */
            i = -1;
        }
        while i >= 0 && i < (*hashtable).numCols {
            let attno: c_int = *(*hashtable).keyColIdx.offset(i as isize) as c_int;
            let mut isnull: bool = false;
            let d: Datum;
            let p: *const c_char;

            if attno > natts {
                /* a tuple missing the attribute: 19.0's path */
                break;
            }
            d = slot_getattr((*hashtable).inputslot, attno, &raw mut isnull);
            if isnull {
                /* a NULL key is distinct from the stored value */
                return 1;
            }
            p = data.add((*fast).off[i as usize] as usize);
            if match (*fast).width[i as usize] {
                2 => DatumGetInt16(d) != p.cast::<int16>().read(),
                4 => DatumGetInt32(d) != p.cast::<int32>().read(),
                _ => DatumGetInt64(d) != p.cast::<int64>().read(),
            } {
                return 1;
            }
            i += 1;
        }
        if i == (*hashtable).numCols {
            return 0;
        }
    }

    /* PERF: tab_eq_func computed directly; see TUPLEHASH_TEXT_NONE */
    if (*tuplehash_fast(hashtable)).text == TUPLEHASH_TEXT_FAST
        && (*hashtable).cur_eq_func == (*hashtable).tab_eq_func
    {
        Assert!(tuple2.is_null());
        if let Some(r) = tuplehash_text_match(hashtable, tuple1) {
            return r;
        }
    }

    slot1 = (*hashtable).tableslot;
    ExecStoreMinimalTuple(tuple1, slot1, false);
    Assert!(tuple2.is_null());
    slot2 = (*hashtable).inputslot;

    /* For crosstype comparisons, the inputslot must be first */
    (*econtext).ecxt_innertuple = slot2;
    (*econtext).ecxt_outertuple = slot1;
    (!ExecQualAndReset((*hashtable).cur_eq_func, econtext)) as c_int
}
