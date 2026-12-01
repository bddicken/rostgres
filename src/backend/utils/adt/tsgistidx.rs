/*-------------------------------------------------------------------------
 *
 * tsgistidx.rs
 *	  GiST support functions for tsvector_ops
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/tsgistidx.rs
 *
 * Ported from tsgistidx.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_double, c_float, c_int, c_uchar, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{abs, memcpy, memset};
use pg_sys::*;

pg_check_decl!(gtsvectorin(_));
pg_check_decl!(gtsvectorout(_));
pg_check_decl!(gtsvector_compress(_));
pg_check_decl!(gtsvector_decompress(_));
pg_check_decl!(gtsvector_consistent(_));
pg_check_decl!(gtsvector_union(_));
pg_check_decl!(gtsvector_same(_));
pg_check_decl!(gtsvector_penalty(_));
pg_check_decl!(gtsvector_picksplit(_));
pg_check_decl!(gtsvector_consistent_oldsig(_));
pg_check_decl!(gtsvector_options(_));

/* tsvector_ops opclass options */
#[repr(C)]
struct GistTsVectorOptions {
    #[allow(dead_code)] /* varlena header (do not touch directly!) */ vl_len_: int32,
    siglen: c_int, /* signature length */
}

/* #define SIGLEN_DEFAULT	(31 * 4) */
const SIGLEN_DEFAULT: c_int = 31 * 4;
/* #define SIGLEN_MAX		GISTMaxIndexKeySize */
const SIGLEN_MAX: usize = GISTMaxIndexKeySize;
/*
 * #define GET_SIGLEN()	(PG_HAS_OPCLASS_OPTIONS() ? \
 *						 ((GistTsVectorOptions *) PG_GET_OPCLASS_OPTIONS())->siglen : \
 *						 SIGLEN_DEFAULT)
 */
#[inline(always)]
unsafe fn GET_SIGLEN(fcinfo: FunctionCallInfo) -> c_int {
    if PG_HAS_OPCLASS_OPTIONS(fcinfo) {
        (*(PG_GET_OPCLASS_OPTIONS(fcinfo) as *mut GistTsVectorOptions)).siglen
    } else {
        SIGLEN_DEFAULT
    }
}

/*
 * The macros below are applied to an int siglen in some places and to the
 * size_t that GETSIGLEN() yields in others, and HASHVAL's result is an
 * unsigned int or a size_t accordingly.  Each width gets the arithmetic the
 * C does in it through this trait.
 */
trait SigLen: Copy {
    /* the type of HASHVAL(val, siglen) */
    type Hash: BitIndex;
    /* #define SIGLENBIT(siglen) ((siglen) * BITS_PER_BYTE) */
    fn siglenbit(self) -> Self;
    /* #define HASHVAL(val, siglen) (((unsigned int)(val)) % SIGLENBIT(siglen)) */
    fn hashval(val: int32, siglen: Self) -> Self::Hash;
}

impl SigLen for c_int {
    type Hash = c_uint;
    #[inline(always)]
    fn siglenbit(self) -> c_int {
        self.wrapping_mul(BITS_PER_BYTE)
    }
    /* SIGLENBIT(siglen), an int, is converted to unsigned int for the % */
    #[inline(always)]
    fn hashval(val: int32, siglen: c_int) -> c_uint {
        (val as c_uint) % (SIGLENBIT(siglen) as c_uint)
    }
}

impl SigLen for usize {
    type Hash = usize;
    /* BITS_PER_BYTE is converted to size_t for the product */
    #[inline(always)]
    fn siglenbit(self) -> usize {
        self.wrapping_mul(BITS_PER_BYTE as usize)
    }
    /* the unsigned int is converted to size_t for the % */
    #[inline(always)]
    fn hashval(val: int32, siglen: usize) -> usize {
        (val as c_uint as usize) % SIGLENBIT(siglen)
    }
}

/* #define SIGLENBIT(siglen) ((siglen) * BITS_PER_BYTE) */
#[inline(always)]
fn SIGLENBIT<T: SigLen>(siglen: T) -> T {
    siglen.siglenbit()
}

/* typedef char *BITVECP; */
#[allow(clippy::upper_case_acronyms)] /* the C's name */
type BITVECP = *mut c_char;

/*
 * #define LOOPBYTE(siglen) \
 *			for (i = 0; i < siglen; i++)
 *
 * Written out as a while loop at each use.
 */

/*
 * The bit index i of GETBYTE, SETBIT and GETBIT is an unsigned int (from
 * HASHVAL with an int siglen) or a size_t (from HASHVAL with GETSIGLEN()).
 * The division and the remainder by BITS_PER_BYTE are computed in that type.
 */
trait BitIndex: Copy {
    /* (int)( (i) / BITS_PER_BYTE ) */
    fn byte_offset(self) -> c_int;
    /* ( (i) % BITS_PER_BYTE ), used only as a shift count */
    fn bit_in_byte(self) -> u32;
}

impl BitIndex for c_uint {
    #[inline(always)]
    fn byte_offset(self) -> c_int {
        (self / BITS_PER_BYTE as c_uint) as c_int
    }
    #[inline(always)]
    fn bit_in_byte(self) -> u32 {
        self % BITS_PER_BYTE as c_uint
    }
}

impl BitIndex for usize {
    #[inline(always)]
    fn byte_offset(self) -> c_int {
        (self / BITS_PER_BYTE as usize) as c_int
    }
    #[inline(always)]
    fn bit_in_byte(self) -> u32 {
        (self % BITS_PER_BYTE as usize) as u32
    }
}

/*
 * #define GETBYTE(x,i) ( *( (BITVECP)(x) + (int)( (i) / BITS_PER_BYTE ) ) )
 *
 * An lvalue: the twin returns its address.
 */
#[inline(always)]
unsafe fn GETBYTE<I: BitIndex>(x: BITVECP, i: I) -> *mut c_char {
    x.offset(i.byte_offset() as isize)
}

/*
 * #define SETBIT(x,i)   GETBYTE(x,i) |=  ( 0x01 << ( (i) % BITS_PER_BYTE ) )
 *
 * The char is promoted to int for the |, and the result truncated back.
 */
#[inline(always)]
unsafe fn SETBIT<I: BitIndex>(x: BITVECP, i: I) {
    *GETBYTE(x, i) = (*GETBYTE(x, i) as c_int | (0x01 << i.bit_in_byte())) as c_char;
}

/*
 * #define GETBIT(x,i) ( (GETBYTE(x,i) >> ( (i) % BITS_PER_BYTE )) & 0x01 )
 *
 * The char is promoted to int for the shift.
 */
#[inline(always)]
unsafe fn GETBIT<I: BitIndex>(x: BITVECP, i: I) -> c_int {
    (*GETBYTE(x, i) as c_int >> i.bit_in_byte()) & 0x01
}

/* #define HASHVAL(val, siglen) (((unsigned int)(val)) % SIGLENBIT(siglen)) */
#[inline(always)]
fn HASHVAL<T: SigLen>(val: int32, siglen: T) -> T::Hash {
    T::hashval(val, siglen)
}

/* #define HASH(sign, val, siglen) SETBIT((sign), HASHVAL(val, siglen)) */
#[inline(always)]
unsafe fn HASH<T: SigLen>(sign: BITVECP, val: int32, siglen: T) {
    SETBIT(sign, HASHVAL(val, siglen));
}

/*
 * #define GETENTRY(vec,pos) ((SignTSVector *) DatumGetPointer((vec)->vector[(pos)].key))
 *
 * The C subscripts with an int in one place and an OffsetNumber in the
 * others.  The twin takes an int; a caller with an OffsetNumber writes the
 * promotion to int that the C applies to it.
 */
#[inline(always)]
unsafe fn GETENTRY(vec: *mut GistEntryVector, pos: c_int) -> *mut SignTSVector {
    DatumGetPointer(
        (*(&raw mut (*vec).vector)
            .cast::<GISTENTRY>()
            .offset(pos as isize))
        .key,
    ) as *mut SignTSVector
}

/*
 * type of GiST index key
 */

#[repr(C)]
struct SignTSVector {
    #[allow(dead_code)] /* varlena header (do not touch directly!) */ vl_len_: int32,
    flag: int32,
    #[allow(dead_code)] /* addressed through GETSIGN() and GETARR() */ data: [c_char; 0],
}

/* #define ARRKEY		0x01 */
const ARRKEY: c_int = 0x01;
/* #define SIGNKEY		0x02 */
const SIGNKEY: c_int = 0x02;
/* #define ALLISTRUE	0x04 */
const ALLISTRUE: c_int = 0x04;

/*
 * #define ISARRKEY(x) ( ((SignTSVector*)(x))->flag & ARRKEY )
 *
 * The C applies these to a SignTSVector * and to the char * of a Datum;
 * the twins take any pointer.  Each yields an int; callers test it with
 * != 0.
 */
#[inline(always)]
unsafe fn ISARRKEY<T>(x: *const T) -> c_int {
    (*(x as *const SignTSVector)).flag & ARRKEY
}

/* #define ISSIGNKEY(x)	( ((SignTSVector*)(x))->flag & SIGNKEY ) */
#[inline(always)]
unsafe fn ISSIGNKEY<T>(x: *const T) -> c_int {
    (*(x as *const SignTSVector)).flag & SIGNKEY
}

/* #define ISALLTRUE(x)	( ((SignTSVector*)(x))->flag & ALLISTRUE ) */
#[inline(always)]
unsafe fn ISALLTRUE<T>(x: *const T) -> c_int {
    (*(x as *const SignTSVector)).flag & ALLISTRUE
}

/*
 * #define GTHDRSIZE	( VARHDRSZ + sizeof(int32) )
 *
 * VARHDRSZ is an int32, converted to size_t for the sum.
 */
const GTHDRSIZE: usize = VARHDRSZ as usize + size_of::<int32>();

/*
 * #define CALCGTSIZE(flag, len) ( GTHDRSIZE + ( ( (flag) & ARRKEY ) ? ((len)*sizeof(int32)) : (((flag) & ALLISTRUE) ? 0 : (len)) ) )
 *
 * flag and len are ints wherever this is used.  The inner conditional is an
 * int; the outer one has a size_t branch, so the int branch is converted to
 * size_t, as is len for the product.
 */
#[inline(always)]
fn CALCGTSIZE(flag: c_int, len: c_int) -> usize {
    GTHDRSIZE.wrapping_add(if (flag & ARRKEY) != 0 {
        (len as usize).wrapping_mul(size_of::<int32>())
    } else {
        (if (flag & ALLISTRUE) != 0 { 0 } else { len }) as usize
    })
}

/* #define GETSIGN(x)	( (BITVECP)( (char*)(x)+GTHDRSIZE ) ) */
#[inline(always)]
unsafe fn GETSIGN<T>(x: *const T) -> BITVECP {
    (x as *mut c_char).add(GTHDRSIZE)
}

/* #define GETSIGLEN(x)( VARSIZE(x) - GTHDRSIZE ) */
#[inline(always)]
unsafe fn GETSIGLEN<T>(x: *const T) -> usize {
    VARSIZE(x).wrapping_sub(GTHDRSIZE)
}

/* #define GETARR(x)	( (int32*)( (char*)(x)+GTHDRSIZE ) ) */
#[inline(always)]
unsafe fn GETARR<T>(x: *const T) -> *mut int32 {
    (x as *mut c_char).add(GTHDRSIZE) as *mut int32
}

/* #define ARRNELEM(x) ( ( VARSIZE(x) - GTHDRSIZE )/sizeof(int32) ) */
#[inline(always)]
unsafe fn ARRNELEM<T>(x: *const T) -> usize {
    VARSIZE(x).wrapping_sub(GTHDRSIZE) / size_of::<int32>()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtsvectorin(_fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(gtsvectorin);
    /* There's no need to support input of gtsvectors */
    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!("cannot accept a value of type %s", c"gtsvector")
    );

    /* PG_RETURN_VOID();			keep compiler quiet */
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtsvectorout(fcinfo: FunctionCallInfo) -> Datum {
    let key: *mut SignTSVector = PG_DETOAST_DATUM(PG_GETARG_DATUM(fcinfo, 0)) as *mut SignTSVector;
    let outbuf: *mut c_char;

    if ISARRKEY(key) != 0 {
        outbuf = psprintf!("%d unique words", ARRNELEM(key) as c_int);
    } else if ISALLTRUE(key) != 0 {
        outbuf = pstrdup(c"all true bits".as_ptr());
    } else {
        /* size_t, truncated to int by the initialization */
        let siglen: c_int = GETSIGLEN(key) as c_int;
        let cnttrue: c_int = sizebitvec(GETSIGN(key), siglen);

        outbuf = psprintf!(
            "%d true bits, %d false bits",
            cnttrue,
            SIGLENBIT(siglen).wrapping_sub(cnttrue)
        );
    }

    PG_FREE_IF_COPY(fcinfo, key, 0);
    PointerGetDatum(outbuf)
}

/* A qsort and qunique comparator, called from C: hence the C ABI. */
unsafe extern "C" fn compareint(va: *const c_void, vb: *const c_void) -> c_int {
    let a: int32 = *(va as *const int32);
    let b: int32 = *(vb as *const int32);

    pg_cmp_s32(a, b)
}

unsafe fn makesign(sign: BITVECP, a: *mut SignTSVector, siglen: c_int) {
    let mut k: int32;
    /* size_t, truncated to int32 by the initialization */
    let len: int32 = ARRNELEM(a) as int32;
    let ptr: *mut int32 = GETARR(a);

    /* siglen is converted to Size by MemSet's initialization of _len */
    MemSet(sign, 0, siglen as Size);
    k = 0;
    while k < len {
        HASH(sign, *ptr.offset(k as isize), siglen);
        k += 1;
    }
}

unsafe fn gtsvector_alloc(flag: c_int, len: c_int, sign: BITVECP) -> *mut SignTSVector {
    /* size_t, truncated to int by the initialization */
    let size: c_int = CALCGTSIZE(flag, len) as c_int;
    let res: *mut SignTSVector = palloc(size as Size) as *mut SignTSVector;

    SET_VARSIZE(res, size as Size);
    (*res).flag = flag;

    if (flag & (SIGNKEY | ALLISTRUE)) == SIGNKEY && !sign.is_null() {
        memcpy(
            GETSIGN(res) as *mut c_void,
            sign as *const c_void,
            len as usize,
        );
    }

    res
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtsvector_compress(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let siglen: c_int = GET_SIGLEN(fcinfo);
    let mut retval: *mut GISTENTRY = entry;

    if (*entry).leafkey {
        /* tsvector */
        let val: TSVector = DatumGetTSVector((*entry).key);
        let mut res: *mut SignTSVector = gtsvector_alloc(ARRKEY, (*val).size, null_mut());
        let mut len: int32;
        let mut arr: *mut int32;
        let mut ptr: *mut WordEntry = ARRPTR(val);
        let words: *mut c_char = STRPTR(val);

        arr = GETARR(res);
        len = (*val).size;
        /* while (len--): len is assigned before it is read again */
        while len != 0 {
            len = len.wrapping_sub(1);
            let mut c: pg_crc32 = 0;

            INIT_LEGACY_CRC32(&raw mut c);
            /*
             * ptr->pos and ptr->len are bit-fields of a uint32, narrower
             * than an int, so each is promoted to int; len is converted to
             * uint32 by COMP_CRC32_REFLECTED_TABLE's initialization of __len.
             */
            COMP_LEGACY_CRC32(
                &raw mut c,
                words.offset(WordEntry::pos_raw(ptr) as c_int as isize),
                WordEntry::len_raw(ptr) as c_int as uint32,
            );
            FIN_LEGACY_CRC32(&raw mut c);

            /* *arr = *(int32 *) &c; */
            *arr = *((&raw const c) as *const int32);
            arr = arr.add(1);
            ptr = ptr.add(1);
        }

        qsort(
            GETARR(res),
            (*val).size as usize,
            size_of::<c_int>(),
            compareint,
        );
        /* size_t, truncated to int32 by the assignment */
        len = qunique(
            GETARR(res),
            (*val).size as usize,
            size_of::<c_int>(),
            compareint,
        ) as int32;
        if len != (*val).size {
            /*
             * there is a collision of hash-function; len is always less than
             * val->size
             */
            len = CALCGTSIZE(ARRKEY, len) as int32;
            res = repalloc(res as *mut c_void, len as Size) as *mut SignTSVector;
            SET_VARSIZE(res, len as Size);
        }

        /* make signature, if array is too long */
        if VARSIZE(res) > TOAST_INDEX_TARGET {
            let ressign: *mut SignTSVector = gtsvector_alloc(SIGNKEY, siglen, null_mut());

            makesign(GETSIGN(ressign), res, siglen);
            res = ressign;
        }

        retval = palloc_object::<GISTENTRY>();
        gistentryinit(
            retval,
            PointerGetDatum(res),
            (*entry).rel,
            (*entry).page,
            (*entry).offset,
            false,
        );
    } else if ISSIGNKEY(DatumGetPointer((*entry).key)) != 0
        && ISALLTRUE(DatumGetPointer((*entry).key)) == 0
    {
        let mut i: int32;
        let res: *mut SignTSVector;
        let sign: BITVECP = GETSIGN(DatumGetPointer((*entry).key));

        /* LOOPBYTE(siglen) */
        i = 0;
        while i < siglen {
            /* the char is promoted to int for the & */
            if (*sign.offset(i as isize) as c_int & 0xff) != 0xff {
                return PointerGetDatum(retval);
            }
            i += 1;
        }

        res = gtsvector_alloc(SIGNKEY | ALLISTRUE, siglen, sign);
        retval = palloc_object::<GISTENTRY>();
        gistentryinit(
            retval,
            PointerGetDatum(res),
            (*entry).rel,
            (*entry).page,
            (*entry).offset,
            false,
        );
    }
    PointerGetDatum(retval)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtsvector_decompress(fcinfo: FunctionCallInfo) -> Datum {
    /*
     * We need to detoast the stored value, because the other gtsvector
     * support functions don't cope with toasted values.
     */
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let key: *mut SignTSVector = PG_DETOAST_DATUM((*entry).key) as *mut SignTSVector;

    if key != DatumGetPointer((*entry).key) as *mut SignTSVector {
        let retval: *mut GISTENTRY = palloc_object::<GISTENTRY>();

        gistentryinit(
            retval,
            PointerGetDatum(key),
            (*entry).rel,
            (*entry).page,
            (*entry).offset,
            false,
        );

        return PointerGetDatum(retval);
    }

    PointerGetDatum(entry)
}

#[repr(C)]
#[allow(clippy::upper_case_acronyms)] /* the C's name */
struct CHKVAL {
    arrb: *mut int32,
    arre: *mut int32,
}

/*
 * TS_execute callback for matching a tsquery operand to GIST leaf-page data
 */
/*
 * Static in the C, but called through a TSExecuteCallback, a C function
 * pointer, so it has the C ABI.  Likewise checkcondition_bit.
 */
#[allow(unused_variables)]
unsafe extern "C" fn checkcondition_arr(
    checkval: *mut c_void,
    val: *mut QueryOperand,
    data: *mut ExecPhraseData,
) -> TSTernaryValue {
    let mut StopLow: *mut int32 = (*(checkval as *mut CHKVAL)).arrb;
    let mut StopHigh: *mut int32 = (*(checkval as *mut CHKVAL)).arre;
    let mut StopMiddle: *mut int32;

    /* Loop invariant: StopLow <= val < StopHigh */

    /*
     * we are not able to find a prefix by hash value
     */
    if (*val).prefix {
        return TS_MAYBE;
    }

    while StopLow < StopHigh {
        StopMiddle = StopLow.offset(StopHigh.offset_from(StopLow) / 2);
        if *StopMiddle == (*val).valcrc {
            return TS_MAYBE;
        } else if *StopMiddle < (*val).valcrc {
            StopLow = StopMiddle.add(1);
        } else {
            StopHigh = StopMiddle;
        }
    }

    TS_NO
}

/*
 * TS_execute callback for matching a tsquery operand to GIST non-leaf data
 */
#[allow(unused_variables)]
unsafe extern "C" fn checkcondition_bit(
    checkval: *mut c_void,
    val: *mut QueryOperand,
    data: *mut ExecPhraseData,
) -> TSTernaryValue {
    let key: *mut c_void = checkval as *mut SignTSVector as *mut c_void;

    /*
     * we are not able to find a prefix in signature tree
     */
    if (*val).prefix {
        return TS_MAYBE;
    }

    /* GETSIGLEN() is a size_t, so HASHVAL computes in size_t here */
    if GETBIT(GETSIGN(key), HASHVAL((*val).valcrc, GETSIGLEN(key))) != 0 {
        TS_MAYBE
    } else {
        TS_NO
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtsvector_consistent(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 1);
    /*
     * #ifdef NOT_USED
     * StrategyNumber strategy = (StrategyNumber) PG_GETARG_UINT16(2);
     * Oid			subtype = PG_GETARG_OID(3);
     * #endif
     */
    let recheck: *mut bool = PG_GETARG_POINTER(fcinfo, 4) as *mut bool;
    let key: *mut SignTSVector = DatumGetPointer((*entry).key) as *mut SignTSVector;

    /* All cases served by this function are inexact */
    *recheck = true;

    if (*query).size == 0 {
        return BoolGetDatum(false);
    }

    if ISSIGNKEY(key) != 0 {
        if ISALLTRUE(key) != 0 {
            return BoolGetDatum(true);
        }

        BoolGetDatum(TS_execute(
            GETQUERY(query),
            key as *mut c_void,
            TS_EXEC_PHRASE_NO_POS as uint32,
            Some(checkcondition_bit),
        ))
    } else {
        /* only leaf pages */
        let mut chkval = MaybeUninit::<CHKVAL>::uninit();

        (*chkval.as_mut_ptr()).arrb = GETARR(key);
        (*chkval.as_mut_ptr()).arre = (*chkval.as_mut_ptr()).arrb.add(ARRNELEM(key));
        BoolGetDatum(TS_execute(
            GETQUERY(query),
            chkval.as_mut_ptr() as *mut c_void,
            TS_EXEC_PHRASE_NO_POS as uint32,
            Some(checkcondition_arr),
        ))
    }
}

unsafe fn unionkey(sbase: BITVECP, add: *mut SignTSVector, siglen: c_int) -> int32 {
    let mut i: int32;

    if ISSIGNKEY(add) != 0 {
        let sadd: BITVECP = GETSIGN(add);

        if ISALLTRUE(add) != 0 {
            return 1;
        }

        /* siglen is converted to size_t for the comparison */
        Assert!(GETSIGLEN(add) == siglen as usize);

        /* LOOPBYTE(siglen) */
        i = 0;
        while i < siglen {
            /* both chars are promoted to int for the | */
            *sbase.offset(i as isize) =
                (*sbase.offset(i as isize) as c_int | *sadd.offset(i as isize) as c_int) as c_char;
            i += 1;
        }
    } else {
        let ptr: *mut int32 = GETARR(add);

        /* i is converted to size_t for the comparison */
        i = 0;
        while (i as usize) < ARRNELEM(add) {
            HASH(sbase, *ptr.offset(i as isize), siglen);
            i += 1;
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtsvector_union(fcinfo: FunctionCallInfo) -> Datum {
    let entryvec: *mut GistEntryVector = PG_GETARG_POINTER(fcinfo, 0) as *mut GistEntryVector;
    let size: *mut c_int = PG_GETARG_POINTER(fcinfo, 1) as *mut c_int;
    let siglen: c_int = GET_SIGLEN(fcinfo);
    let result: *mut SignTSVector = gtsvector_alloc(SIGNKEY, siglen, null_mut());
    let base: BITVECP = GETSIGN(result);
    let mut i: int32;

    memset(base as *mut c_void, 0, siglen as usize);

    i = 0;
    while i < (*entryvec).n {
        if unionkey(base, GETENTRY(entryvec, i), siglen) != 0 {
            (*result).flag |= ALLISTRUE;
            SET_VARSIZE(result, CALCGTSIZE((*result).flag, siglen));
            break;
        }
        i += 1;
    }

    /* Size, truncated to int by the assignment */
    *size = VARSIZE(result) as c_int;

    PointerGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtsvector_same(fcinfo: FunctionCallInfo) -> Datum {
    let a: *mut SignTSVector = PG_GETARG_POINTER(fcinfo, 0) as *mut SignTSVector;
    let b: *mut SignTSVector = PG_GETARG_POINTER(fcinfo, 1) as *mut SignTSVector;
    let result: *mut bool = PG_GETARG_POINTER(fcinfo, 2) as *mut bool;
    let siglen: c_int = GET_SIGLEN(fcinfo);

    if ISSIGNKEY(a) != 0 {
        /* then b also ISSIGNKEY */
        #[allow(clippy::if_same_then_else)] /* as the C has it */
        if ISALLTRUE(a) != 0 && ISALLTRUE(b) != 0 {
            *result = true;
        } else if ISALLTRUE(a) != 0 {
            *result = false;
        } else if ISALLTRUE(b) != 0 {
            *result = false;
        } else {
            let mut i: int32;
            let sa: BITVECP = GETSIGN(a);
            let sb: BITVECP = GETSIGN(b);

            /* siglen is converted to size_t for the comparisons */
            Assert!(GETSIGLEN(a) == siglen as usize && GETSIGLEN(b) == siglen as usize);

            *result = true;
            /* LOOPBYTE(siglen) */
            i = 0;
            while i < siglen {
                if *sa.offset(i as isize) != *sb.offset(i as isize) {
                    *result = false;
                    break;
                }
                i += 1;
            }
        }
    } else {
        /* a and b ISARRKEY */
        /* each size_t is truncated to int32 by the initialization */
        let lena: int32 = ARRNELEM(a) as int32;
        let lenb: int32 = ARRNELEM(b) as int32;

        if lena != lenb {
            *result = false;
        } else {
            let ptra: *mut int32 = GETARR(a);
            let ptrb: *mut int32 = GETARR(b);
            let mut i: int32;

            *result = true;
            i = 0;
            while i < lena {
                if *ptra.offset(i as isize) != *ptrb.offset(i as isize) {
                    *result = false;
                    break;
                }
                i += 1;
            }
        }
    }

    PointerGetDatum(result)
}

unsafe fn sizebitvec(sign: BITVECP, siglen: c_int) -> int32 {
    /* uint64, truncated to int32 by the return */
    pg_popcount(sign, siglen) as int32
}

unsafe fn hemdistsign(a: BITVECP, b: BITVECP, siglen: c_int) -> c_int {
    let mut i: c_int;
    let mut diff: c_int;
    let mut dist: c_int = 0;

    /* LOOPBYTE(siglen) */
    i = 0;
    while i < siglen {
        /* both chars are promoted to int for the ^ */
        diff =
            (*a.offset(i as isize) as c_int ^ *b.offset(i as isize) as c_int) as c_uchar as c_int;
        /* Using the popcount functions here isn't likely to win */
        dist += pg_number_of_ones[diff as usize] as c_int;
        i += 1;
    }
    dist
}

unsafe fn hemdist(a: *mut SignTSVector, b: *mut SignTSVector) -> c_int {
    /* each size_t is truncated to int by the initialization */
    let siglena: c_int = GETSIGLEN(a) as c_int;
    let siglenb: c_int = GETSIGLEN(b) as c_int;

    if ISALLTRUE(a) != 0 {
        if ISALLTRUE(b) != 0 {
            return 0;
        } else {
            return SIGLENBIT(siglenb).wrapping_sub(sizebitvec(GETSIGN(b), siglenb));
        }
    } else if ISALLTRUE(b) != 0 {
        return SIGLENBIT(siglena).wrapping_sub(sizebitvec(GETSIGN(a), siglena));
    }

    Assert!(siglena == siglenb);

    hemdistsign(GETSIGN(a), GETSIGN(b), siglena)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtsvector_penalty(fcinfo: FunctionCallInfo) -> Datum {
    let origentry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY; /* always ISSIGNKEY */
    let newentry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 1) as *mut GISTENTRY;
    let penalty: *mut c_float = PG_GETARG_POINTER(fcinfo, 2) as *mut c_float;
    let siglen: c_int = GET_SIGLEN(fcinfo);
    let origval: *mut SignTSVector = DatumGetPointer((*origentry).key) as *mut SignTSVector;
    let newval: *mut SignTSVector = DatumGetPointer((*newentry).key) as *mut SignTSVector;
    let orig: BITVECP = GETSIGN(origval);

    *penalty = 0.0;

    if ISARRKEY(newval) != 0 {
        let sign: BITVECP = palloc(siglen as Size) as BITVECP;

        makesign(sign, newval, siglen);

        if ISALLTRUE(origval) != 0 {
            let siglenbit: c_int = SIGLENBIT(siglen);

            *penalty = siglenbit.wrapping_sub(sizebitvec(sign, siglen)) as c_float
                / siglenbit.wrapping_add(1) as c_float;
        } else {
            *penalty = hemdistsign(sign, orig, siglen) as c_float;
        }

        pfree(sign as *mut c_void);
    } else {
        *penalty = hemdist(origval, newval) as c_float;
    }
    PointerGetDatum(penalty)
}

#[repr(C)]
#[allow(clippy::upper_case_acronyms)] /* the C's name */
struct CACHESIGN {
    allistrue: bool,
    sign: BITVECP,
}

unsafe fn fillcache(item: *mut CACHESIGN, key: *mut SignTSVector, siglen: c_int) {
    (*item).allistrue = false;
    if ISARRKEY(key) != 0 {
        makesign((*item).sign, key, siglen);
    } else if ISALLTRUE(key) != 0 {
        (*item).allistrue = true;
    } else {
        memcpy(
            (*item).sign as *mut c_void,
            GETSIGN(key) as *const c_void,
            siglen as usize,
        );
    }
}

/*
 * #define WISH_F(a,b,c) (double)( -(double)(((a)-(b))*((a)-(b))*((a)-(b)))*(c) )
 *
 * a and b are ints wherever this is used, and the cube of their difference
 * is computed in int.
 */
#[inline(always)]
fn WISH_F(a: c_int, b: c_int, c: c_double) -> c_double {
    (-(a.wrapping_sub(b)
        .wrapping_mul(a.wrapping_sub(b))
        .wrapping_mul(a.wrapping_sub(b)) as c_double)
        * c) as c_double
}

#[repr(C)]
#[allow(clippy::upper_case_acronyms)] /* the C's name */
struct SPLITCOST {
    pos: OffsetNumber,
    cost: int32,
}

/* A qsort comparator, called from C: hence the C ABI. */
unsafe extern "C" fn comparecost(va: *const c_void, vb: *const c_void) -> c_int {
    let a: *const SPLITCOST = va as *const SPLITCOST;
    let b: *const SPLITCOST = vb as *const SPLITCOST;

    pg_cmp_s32((*a).cost, (*b).cost)
}

unsafe fn hemdistcache(a: *mut CACHESIGN, b: *mut CACHESIGN, siglen: c_int) -> c_int {
    if (*a).allistrue {
        if (*b).allistrue {
            return 0;
        } else {
            return SIGLENBIT(siglen).wrapping_sub(sizebitvec((*b).sign, siglen));
        }
    } else if (*b).allistrue {
        return SIGLENBIT(siglen).wrapping_sub(sizebitvec((*a).sign, siglen));
    }

    hemdistsign((*a).sign, (*b).sign, siglen)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtsvector_picksplit(fcinfo: FunctionCallInfo) -> Datum {
    let entryvec: *mut GistEntryVector = PG_GETARG_POINTER(fcinfo, 0) as *mut GistEntryVector;
    let v: *mut GIST_SPLITVEC = PG_GETARG_POINTER(fcinfo, 1) as *mut GIST_SPLITVEC;
    let siglen: c_int = GET_SIGLEN(fcinfo);
    let mut k: OffsetNumber;
    let mut j: OffsetNumber;
    let datum_l: *mut SignTSVector;
    let datum_r: *mut SignTSVector;
    let union_l: BITVECP;
    let union_r: BITVECP;
    let mut size_alpha: int32;
    let mut size_beta: int32;
    let mut size_waste: int32;
    let mut waste: int32 = -1;
    let nbytes: int32;
    let mut seed_1: OffsetNumber = 0;
    let mut seed_2: OffsetNumber = 0;
    let mut left: *mut OffsetNumber;
    let mut right: *mut OffsetNumber;
    let mut maxoff: OffsetNumber;
    let mut ptr: BITVECP;
    let mut i: c_int;
    let cache: *mut CACHESIGN;
    let cache_sign: *mut c_char;
    let costvector: *mut SPLITCOST;

    /* int32 - int, truncated to OffsetNumber by the assignment */
    maxoff = (*entryvec).n.wrapping_sub(2) as OffsetNumber;
    /*
     * maxoff is promoted to int for the addition; the product with a size_t
     * is computed in size_t and converted to int32 by the assignment.
     */
    nbytes = ((maxoff as c_int + 2) as usize).wrapping_mul(size_of::<OffsetNumber>()) as int32;
    (*v).spl_left = palloc(nbytes as Size) as *mut OffsetNumber;
    (*v).spl_right = palloc(nbytes as Size) as *mut OffsetNumber;

    /* the int count is converted to Size by palloc_array's product */
    cache = palloc_array::<CACHESIGN>((maxoff as c_int + 2) as Size);
    /* the int product is converted to Size by the call */
    cache_sign = palloc(siglen.wrapping_mul(maxoff as c_int + 2) as Size) as *mut c_char;

    /* j is promoted to int for the comparison, the subscript and the product */
    j = 0;
    while (j as c_int) < maxoff as c_int + 2 {
        (*cache.offset(j as isize)).sign =
            cache_sign.offset(siglen.wrapping_mul(j as c_int) as isize);
        j = j.wrapping_add(1);
    }

    fillcache(
        cache.offset(FirstOffsetNumber as isize),
        GETENTRY(entryvec, FirstOffsetNumber as c_int),
        siglen,
    );

    k = FirstOffsetNumber;
    while k < maxoff {
        j = OffsetNumberNext(k);
        while j <= maxoff {
            if k == FirstOffsetNumber {
                fillcache(
                    cache.offset(j as isize),
                    GETENTRY(entryvec, j as c_int),
                    siglen,
                );
            }

            size_waste = hemdistcache(cache.offset(j as isize), cache.offset(k as isize), siglen);
            if size_waste > waste {
                waste = size_waste;
                seed_1 = k;
                seed_2 = j;
            }
            j = OffsetNumberNext(j);
        }
        k = OffsetNumberNext(k);
    }

    left = (*v).spl_left;
    (*v).spl_nleft = 0;
    right = (*v).spl_right;
    (*v).spl_nright = 0;

    if seed_1 == 0 || seed_2 == 0 {
        seed_1 = 1;
        seed_2 = 2;
    }

    /* seed_2 can be the last entry, so fill its cache first */
    maxoff = OffsetNumberNext(maxoff);
    fillcache(
        cache.offset(maxoff as isize),
        GETENTRY(entryvec, maxoff as c_int),
        siglen,
    );

    /* form initial .. */
    datum_l = gtsvector_alloc(
        SIGNKEY
            | (if (*cache.offset(seed_1 as isize)).allistrue {
                ALLISTRUE
            } else {
                0
            }),
        siglen,
        (*cache.offset(seed_1 as isize)).sign,
    );
    datum_r = gtsvector_alloc(
        SIGNKEY
            | (if (*cache.offset(seed_2 as isize)).allistrue {
                ALLISTRUE
            } else {
                0
            }),
        siglen,
        (*cache.offset(seed_2 as isize)).sign,
    );
    union_l = GETSIGN(datum_l);
    union_r = GETSIGN(datum_r);
    /* sort before ... */
    costvector = palloc_array::<SPLITCOST>(maxoff as Size);
    j = FirstOffsetNumber;
    while j <= maxoff {
        (*costvector.offset((j as c_int - 1) as isize)).pos = j;
        size_alpha = hemdistcache(
            cache.offset(seed_1 as isize),
            cache.offset(j as isize),
            siglen,
        );
        size_beta = hemdistcache(
            cache.offset(seed_2 as isize),
            cache.offset(j as isize),
            siglen,
        );
        (*costvector.offset((j as c_int - 1) as isize)).cost =
            abs(size_alpha.wrapping_sub(size_beta));
        j = OffsetNumberNext(j);
    }
    qsort(
        costvector,
        maxoff as usize,
        size_of::<SPLITCOST>(),
        comparecost,
    );

    k = 0;
    while k < maxoff {
        j = (*costvector.offset(k as isize)).pos;
        if j == seed_1 {
            *left = j;
            left = left.add(1);
            (*v).spl_nleft += 1;
            k = k.wrapping_add(1);
            continue;
        } else if j == seed_2 {
            *right = j;
            right = right.add(1);
            (*v).spl_nright += 1;
            k = k.wrapping_add(1);
            continue;
        }

        if ISALLTRUE(datum_l) != 0 || (*cache.offset(j as isize)).allistrue {
            if ISALLTRUE(datum_l) != 0 && (*cache.offset(j as isize)).allistrue {
                size_alpha = 0;
            } else {
                size_alpha = SIGLENBIT(siglen).wrapping_sub(sizebitvec(
                    if (*cache.offset(j as isize)).allistrue {
                        GETSIGN(datum_l)
                    } else {
                        (*cache.offset(j as isize)).sign
                    },
                    siglen,
                ));
            }
        } else {
            size_alpha = hemdistsign((*cache.offset(j as isize)).sign, GETSIGN(datum_l), siglen);
        }

        if ISALLTRUE(datum_r) != 0 || (*cache.offset(j as isize)).allistrue {
            if ISALLTRUE(datum_r) != 0 && (*cache.offset(j as isize)).allistrue {
                size_beta = 0;
            } else {
                size_beta = SIGLENBIT(siglen).wrapping_sub(sizebitvec(
                    if (*cache.offset(j as isize)).allistrue {
                        GETSIGN(datum_r)
                    } else {
                        (*cache.offset(j as isize)).sign
                    },
                    siglen,
                ));
            }
        } else {
            size_beta = hemdistsign((*cache.offset(j as isize)).sign, GETSIGN(datum_r), siglen);
        }

        /* both ints are converted to double for the comparison */
        if (size_alpha as c_double)
            < size_beta as c_double + WISH_F((*v).spl_nleft, (*v).spl_nright, 0.1)
        {
            if ISALLTRUE(datum_l) != 0 || (*cache.offset(j as isize)).allistrue {
                if ISALLTRUE(datum_l) == 0 {
                    memset(GETSIGN(datum_l) as *mut c_void, 0xff, siglen as usize);
                }
            } else {
                ptr = (*cache.offset(j as isize)).sign;
                /* LOOPBYTE(siglen) */
                i = 0;
                while i < siglen {
                    /* both chars are promoted to int for the | */
                    *union_l.offset(i as isize) = (*union_l.offset(i as isize) as c_int
                        | *ptr.offset(i as isize) as c_int)
                        as c_char;
                    i += 1;
                }
            }
            *left = j;
            left = left.add(1);
            (*v).spl_nleft += 1;
        } else {
            if ISALLTRUE(datum_r) != 0 || (*cache.offset(j as isize)).allistrue {
                if ISALLTRUE(datum_r) == 0 {
                    memset(GETSIGN(datum_r) as *mut c_void, 0xff, siglen as usize);
                }
            } else {
                ptr = (*cache.offset(j as isize)).sign;
                /* LOOPBYTE(siglen) */
                i = 0;
                while i < siglen {
                    /* both chars are promoted to int for the | */
                    *union_r.offset(i as isize) = (*union_r.offset(i as isize) as c_int
                        | *ptr.offset(i as isize) as c_int)
                        as c_char;
                    i += 1;
                }
            }
            *right = j;
            right = right.add(1);
            (*v).spl_nright += 1;
        }
        k = k.wrapping_add(1);
    }

    /* *right = *left = FirstOffsetNumber; */
    *left = FirstOffsetNumber;
    *right = *left;
    (*v).spl_ldatum = PointerGetDatum(datum_l);
    (*v).spl_rdatum = PointerGetDatum(datum_r);

    PointerGetDatum(v)
}

/*
 * Formerly, gtsvector_consistent was declared in pg_proc.h with arguments
 * that did not match the documented conventions for GiST support functions.
 * We fixed that, but we still need a pg_proc entry with the old signature
 * to support reloading pre-9.6 contrib/tsearch2 opclass declarations.
 * This compatibility function should go away eventually.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtsvector_consistent_oldsig(fcinfo: FunctionCallInfo) -> Datum {
    gtsvector_consistent(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtsvector_options(fcinfo: FunctionCallInfo) -> Datum {
    let relopts: *mut local_relopts = PG_GETARG_POINTER(fcinfo, 0) as *mut local_relopts;

    init_local_reloptions(relopts, size_of::<GistTsVectorOptions>());
    /* SIGLEN_MAX and the offsetof are size_t, converted to int by the call */
    add_local_int_reloption(
        relopts,
        c"siglen".as_ptr(),
        c"signature length".as_ptr(),
        SIGLEN_DEFAULT,
        1,
        SIGLEN_MAX as c_int,
        offset_of!(GistTsVectorOptions, siglen) as c_int,
    );

    /* PG_RETURN_VOID() */
    0 as Datum
}
