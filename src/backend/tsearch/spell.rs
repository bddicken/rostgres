/*-------------------------------------------------------------------------
 *
 * spell.rs
 *		Normalizing word with ISpell
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 * Ispell dictionary
 * -----------------
 *
 * Rules of dictionaries are defined in two files with .affix and .dict
 * extensions. They are used by spell checker programs Ispell and Hunspell.
 *
 * An .affix file declares morphological rules to get a basic form of words.
 * The format of an .affix file has different structure for Ispell and Hunspell
 * dictionaries. The Hunspell format is more complicated. But when an .affix
 * file is imported and compiled, it is stored in the same structure AffixNode.
 *
 * A .dict file stores a list of basic forms of words with references to
 * affix rules. The format of a .dict file has the same structure for Ispell
 * and Hunspell dictionaries.
 *
 * Compilation of a dictionary
 * ---------------------------
 *
 * A compiled dictionary is stored in the IspellDict structure. Compilation of
 * a dictionary is divided into the several steps:
 *	- NIImportDictionary() - stores each word of a .dict file in the
 *	  temporary Spell field.
 *	- NIImportAffixes() - stores affix rules of an .affix file in the
 *	  Affix field (not temporary) if an .affix file has the Ispell format.
 *	  -> NIImportOOAffixes() - stores affix rules if an .affix file has the
 *		 Hunspell format. The AffixData field is initialized if AF parameter
 *		 is defined.
 *	- NISortDictionary() - builds a prefix tree (Trie) from the words list
 *	  and stores it in the Dictionary field. The words list is got from the
 *	  Spell field. The AffixData field is initialized if AF parameter is not
 *	  defined.
 *	- NISortAffixes():
 *	  - builds a list of compound affixes from the affix list and stores it
 *		in the CompoundAffix.
 *	  - builds prefix trees (Trie) from the affix list for prefixes and suffixes
 *		and stores them in Suffix and Prefix fields.
 *	  The affix list is got from the Affix field.
 *
 * Memory management
 * -----------------
 *
 * The IspellDict structure has the Spell field which is used only in compile
 * time. The Spell field stores a words list. It can take a lot of memory.
 * Therefore when a dictionary is compiled this field is cleared by
 * NIFinishBuild().
 *
 * All resources which should cleared by NIFinishBuild() is initialized using
 * tmpalloc() and tmpalloc0().
 *
 * IDENTIFICATION
 *	  src/backend/tsearch/spell.rs
 *
 * Ported from spell.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_long, c_uchar, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{
    ERANGE, atoi, bsearch, errno, isdigit, isprint, isspace, memcpy, memset, strchr, strcmp,
    strcpy, strlen, strncmp, strstr, strtol,
};
use pg_sys::*;

pg_check_decl!(NINormalizeWord(_, _));
pg_check_decl!(NIStartBuild(_));
pg_check_decl!(NIImportAffixes(_, _));
pg_check_decl!(NIImportDictionary(_, _));
pg_check_decl!(NISortDictionary(_));
pg_check_decl!(NISortAffixes(_));
pg_check_decl!(NIFinishBuild(_));

/*
 * The bit-fields of SPNodeData, AFFIX, AffixNodeData and AffixNode are read
 * and written through bindgen's accessors (SPNodeData::isword_raw and
 * set_isword_raw, and so on), which take a pointer to the struct.  Every one
 * of them is a uint32 bit-field narrower than an int, so where the C reads
 * one it is promoted to int: the port writes "as c_int" there.  Assigning to
 * one keeps the low bits of the value, as the setters do.
 *
 * The flexible array members (SPNode.data, AffixNode.data, SPELL.word) are
 * addressed as "(&raw mut (*p).data).cast::<T>()".
 */

/* BUFSIZ from <stdio.h>, an int, as an array length */
const BUFSIZ_LEN: usize = BUFSIZ as usize;

/*
 * Initialization requires a lot of memory that's not needed
 * after the initialization is done.  During initialization,
 * CurrentMemoryContext is the long-lived memory context associated
 * with the dictionary cache entry.  We keep the short-lived stuff
 * in the Conf->buildCxt context.
 */
/* #define tmpalloc(sz)  MemoryContextAlloc(Conf->buildCxt, (sz)) */
#[inline(always)]
unsafe fn tmpalloc(Conf: *mut IspellDict, sz: Size) -> *mut c_void {
    MemoryContextAlloc((*Conf).buildCxt, sz)
}

/*
 * #define tmpalloc0(sz)  MemoryContextAllocZero(Conf->buildCxt, (sz))
 *
 * Not used in this file, as in the C.
 */

/*
 * Prepare for constructing an ISpell dictionary.
 *
 * The IspellDict struct is assumed to be zeroed when allocated.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn NIStartBuild(Conf: *mut IspellDict) {
    /*
     * The temp context is a child of CurTransactionContext, so that it will
     * go away automatically on error.
     */
    (*Conf).buildCxt = AllocSetContextCreate(
        CurTransactionContext,
        c"Ispell dictionary init context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
}

/*
 * Clean up when dictionary construction is complete.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn NIFinishBuild(Conf: *mut IspellDict) {
    /* Release no-longer-needed temp memory */
    MemoryContextDelete((*Conf).buildCxt);
    /* Just for cleanliness, zero the now-dangling pointers */
    (*Conf).buildCxt = null_mut();
    (*Conf).Spell = null_mut();
    (*Conf).firstfree = null_mut();
    (*Conf).CompoundAffixFlags = null_mut();
}

/*
 * "Compact" palloc: allocate without extra palloc overhead.
 *
 * Since we have no need to free the ispell data items individually, there's
 * not much value in the per-chunk overhead normally consumed by palloc.
 * Getting rid of it is helpful since ispell can allocate a lot of small nodes.
 *
 * We currently pre-zero all data allocated this way, even though some of it
 * doesn't need that.  The cpalloc and cpalloc0 macros are just documentation
 * to indicate which allocations actually require zeroing.
 */
const COMPACT_ALLOC_CHUNK: c_int = 8192; /* amount to get from palloc at once */
const COMPACT_MAX_REQ: c_int = 1024; /* must be < COMPACT_ALLOC_CHUNK */

unsafe fn compact_palloc0(Conf: *mut IspellDict, mut size: usize) -> *mut c_void {
    let result: *mut c_void;

    /* Should only be called during init */
    Assert!(!(*Conf).buildCxt.is_null());

    /* No point in this for large chunks */
    /* the int constant is converted to size_t */
    if size > COMPACT_MAX_REQ as usize {
        return palloc0(size);
    }

    /* Keep everything maxaligned */
    size = MAXALIGN(size);

    /* Need more space? */
    if size > (*Conf).avail {
        (*Conf).firstfree = palloc0(COMPACT_ALLOC_CHUNK as Size) as *mut c_char;
        (*Conf).avail = COMPACT_ALLOC_CHUNK as usize;
    }

    result = (*Conf).firstfree as *mut c_void;
    (*Conf).firstfree = (*Conf).firstfree.add(size);
    (*Conf).avail -= size;

    result
}

/* #define cpalloc(size) compact_palloc0(Conf, size) */
#[inline(always)]
unsafe fn cpalloc(Conf: *mut IspellDict, size: usize) -> *mut c_void {
    compact_palloc0(Conf, size)
}

/* #define cpalloc0(size) compact_palloc0(Conf, size) */
#[inline(always)]
unsafe fn cpalloc0(Conf: *mut IspellDict, size: usize) -> *mut c_void {
    compact_palloc0(Conf, size)
}

unsafe fn cpstrdup(Conf: *mut IspellDict, str: *const c_char) -> *mut c_char {
    let res: *mut c_char = cpalloc(Conf, strlen(str).wrapping_add(1)) as *mut c_char;

    strcpy(res, str);
    res
}

/*
 * Apply str_tolower(), producing a temporary result (in the buildCxt).
 */
unsafe fn lowerstr_ctx(Conf: *mut IspellDict, src: *const c_char) -> *mut c_char {
    let saveCtx: MemoryContext;
    let dst: *mut c_char;

    saveCtx = MemoryContextSwitchTo((*Conf).buildCxt);
    dst = str_tolower(src, strlen(src), DEFAULT_COLLATION_OID as Oid);
    MemoryContextSwitchTo(saveCtx);

    dst
}

const MAX_NORM: c_int = 1024;
const MAXNORMLEN: c_int = 256;

/* #define STRNCMP(s,p)	strncmp( (s), (p), strlen(p) ) */
#[inline(always)]
unsafe fn STRNCMP(s: *const c_char, p: &CStr) -> c_int {
    strncmp(s, p.as_ptr(), strlen(p.as_ptr()))
}

/*
 * #define GETWCHAR(W,L,N,T) ( ((const uint8*)(W))[ ((T)==FF_PREFIX) ? (N) : ( (L) - 1 - (N) ) ] )
 *
 * Every use in the C has int operands (a promoted bit-field or an int), so
 * the index is an int.
 */
#[inline(always)]
unsafe fn GETWCHAR(W: *const c_char, L: c_int, N: c_int, T: c_int) -> uint8 {
    *(W as *const uint8).offset(if T == FF_PREFIX { N } else { L - 1 - N } as isize)
}

/* #define GETCHAR(A,N,T)	  GETWCHAR( (A)->repl, (A)->replen, N, T ) */
#[inline(always)]
unsafe fn GETCHAR(A: *const AFFIX, N: c_int, T: c_int) -> uint8 {
    GETWCHAR((*A).repl, AFFIX::replen_raw(A) as c_int, N, T)
}

/* static const char *VoidString = ""; */
static VoidString_: &CStr = c"";

#[inline(always)]
fn VoidString() -> *const c_char {
    VoidString_.as_ptr()
}

/* Static in the C, but passed to qsort as a C function pointer: C ABI. */
unsafe extern "C" fn cmpspell(s1: *const c_void, s2: *const c_void) -> c_int {
    strcmp(
        (&raw const (**(s1 as *const *const SPELL)).word).cast::<c_char>(),
        (&raw const (**(s2 as *const *const SPELL)).word).cast::<c_char>(),
    )
}

/* Static in the C, but passed to qsort as a C function pointer: C ABI. */
unsafe extern "C" fn cmpspellaffix(s1: *const c_void, s2: *const c_void) -> c_int {
    strcmp(
        (**(s1 as *const *const SPELL)).p.flag,
        (**(s2 as *const *const SPELL)).p.flag,
    )
}

/* Static in the C, but passed to qsort and bsearch: C ABI. */
unsafe extern "C" fn cmpcmdflag(f1: *const c_void, f2: *const c_void) -> c_int {
    let fv1: *const CompoundAffixFlag = f1 as *const CompoundAffixFlag;
    let fv2: *const CompoundAffixFlag = f2 as *const CompoundAffixFlag;

    Assert!((*fv1).flagMode == (*fv2).flagMode);

    if (*fv1).flagMode == FM_NUM {
        if (*fv1).flag.i == (*fv2).flag.i {
            return 0;
        }

        return if (*fv1).flag.i > (*fv2).flag.i { 1 } else { -1 };
    }

    strcmp((*fv1).flag.s, (*fv2).flag.s)
}

unsafe fn findchar(mut str: *mut c_char, c: c_int) -> *mut c_char {
    while *str != 0 {
        if t_iseq(str, c as c_uchar) {
            return str;
        }
        str = str.offset(pg_mblen_cstr(str) as isize);
    }

    null_mut()
}

unsafe fn findchar2(mut str: *mut c_char, c1: c_int, c2: c_int) -> *mut c_char {
    while *str != 0 {
        if t_iseq(str, c1 as c_uchar) || t_iseq(str, c2 as c_uchar) {
            return str;
        }
        str = str.offset(pg_mblen_cstr(str) as isize);
    }

    null_mut()
}

/* backward string compare for suffix tree operations */
unsafe fn strbcmp(s1: *const c_uchar, s2: *const c_uchar) -> c_int {
    /* the size_t difference is converted to int */
    let mut l1: c_int = strlen(s1 as *const c_char).wrapping_sub(1) as c_int;
    let mut l2: c_int = strlen(s2 as *const c_char).wrapping_sub(1) as c_int;

    while l1 >= 0 && l2 >= 0 {
        if *s1.offset(l1 as isize) < *s2.offset(l2 as isize) {
            return -1;
        }
        if *s1.offset(l1 as isize) > *s2.offset(l2 as isize) {
            return 1;
        }
        l1 -= 1;
        l2 -= 1;
    }
    if l1 < l2 {
        return -1;
    }
    if l1 > l2 {
        return 1;
    }

    0
}

unsafe fn strbncmp(s1: *const c_uchar, s2: *const c_uchar, count: usize) -> c_int {
    /* the size_t values are converted to int */
    let mut l1: c_int = strlen(s1 as *const c_char).wrapping_sub(1) as c_int;
    let mut l2: c_int = strlen(s2 as *const c_char).wrapping_sub(1) as c_int;
    let mut l: c_int = count as c_int;

    while l1 >= 0 && l2 >= 0 && l > 0 {
        if *s1.offset(l1 as isize) < *s2.offset(l2 as isize) {
            return -1;
        }
        if *s1.offset(l1 as isize) > *s2.offset(l2 as isize) {
            return 1;
        }
        l1 -= 1;
        l2 -= 1;
        l -= 1;
    }
    if l == 0 {
        return 0;
    }
    if l1 < l2 {
        return -1;
    }
    if l1 > l2 {
        return 1;
    }
    0
}

/*
 * Compares affixes.
 * First compares the type of an affix. Prefixes should go before affixes.
 * If types are equal then compares replaceable string.
 *
 * Static in the C, but passed to qsort as a C function pointer: C ABI.
 */
unsafe extern "C" fn cmpaffix(s1: *const c_void, s2: *const c_void) -> c_int {
    let a1: *const AFFIX = s1 as *const AFFIX;
    let a2: *const AFFIX = s2 as *const AFFIX;

    if (AFFIX::type__raw(a1) as c_int) < AFFIX::type__raw(a2) as c_int {
        return -1;
    }
    if AFFIX::type__raw(a1) as c_int > AFFIX::type__raw(a2) as c_int {
        return 1;
    }
    if AFFIX::type__raw(a1) as c_int == FF_PREFIX {
        strcmp((*a1).repl, (*a2).repl)
    } else {
        strbcmp((*a1).repl as *const c_uchar, (*a2).repl as *const c_uchar)
    }
}

/*
 * Gets an affix flag from the set of affix flags (sflagset).
 *
 * Several flags can be stored in a single string. Flags can be represented by:
 * - 1 character (FM_CHAR). A character may be Unicode.
 * - 2 characters (FM_LONG). A character may be Unicode.
 * - numbers from 1 to 65000 (FM_NUM).
 *
 * Depending on the flagMode an affix string can have the following format:
 * - FM_CHAR: ABCD
 *	 Here we have 4 flags: A, B, C and D
 * - FM_LONG: ABCDE*
 *	 Here we have 3 flags: AB, CD and E*
 * - FM_NUM: 200,205,50
 *	 Here we have 3 flags: 200, 205 and 50
 *
 * Conf: current dictionary.
 * sflagset: the set of affix flags. Returns a reference to the start of a next
 *			 affix flag.
 * sflag: returns an affix flag from sflagset.
 */
unsafe fn getNextFlagFromString(
    Conf: *mut IspellDict,
    sflagset: *mut *const c_char,
    mut sflag: *mut c_char,
) {
    pg_func!(getNextFlagFromString);
    let mut sval: c_long;
    let mut next: *mut c_char = null_mut();
    let sbuf: *const c_char = *sflagset;
    let mut maxstep: c_int;
    let mut clen: c_int;
    let mut stop: bool; /* = false in the C; always assigned before it is read */
    let mut met_comma: bool = false;

    maxstep = if (*Conf).flagMode == FM_LONG { 2 } else { 1 };

    while **sflagset != 0 {
        match (*Conf).flagMode {
            FM_LONG | FM_CHAR => {
                clen = ts_copychar_cstr(sflag, *sflagset);
                sflag = sflag.offset(clen as isize);

                /* Go to start of the next flag */
                *sflagset = (*sflagset).offset(clen as isize);

                /* Check if we get all characters of flag */
                maxstep -= 1;
                stop = maxstep == 0;
            }
            FM_NUM => {
                *errno() = 0;
                sval = strtol(*sflagset, &raw mut next, 10);
                if core::ptr::eq(*sflagset, next) || *errno() == ERANGE {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_CONFIG_FILE_ERROR),
                        errmsg!("invalid affix flag \"%s\"", *sflagset)
                    );
                }
                if sval < 0 || sval > FLAGNUM_MAXSIZE as c_long {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_CONFIG_FILE_ERROR),
                        errmsg!("affix flag \"%s\" is out of range", *sflagset)
                    );
                }
                sflag = sflag.offset(sprintf!(sflag, "%0d", sval as c_int) as isize);

                /* Go to start of the next flag */
                *sflagset = next;
                while **sflagset != 0 {
                    if isdigit(**sflagset as u8 as c_int) != 0 {
                        if !met_comma {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_CONFIG_FILE_ERROR),
                                errmsg!("invalid affix flag \"%s\"", *sflagset)
                            );
                        }
                        break;
                    } else if t_iseq(*sflagset, b',') {
                        if met_comma {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_CONFIG_FILE_ERROR),
                                errmsg!("invalid affix flag \"%s\"", *sflagset)
                            );
                        }
                        met_comma = true;
                    } else if isspace(**sflagset as u8 as c_int) == 0 {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_CONFIG_FILE_ERROR),
                            errmsg!("invalid character in affix flag \"%s\"", *sflagset)
                        );
                    }

                    *sflagset = (*sflagset).offset(pg_mblen_cstr(*sflagset) as isize);
                }
                stop = true;
            }
            _ => {
                /* the enum is passed to the varargs as an int */
                elog!(
                    ERROR,
                    "unrecognized type of Conf->flagMode: %d",
                    (*Conf).flagMode as c_int
                );
            }
        }

        if stop {
            break;
        }
    }

    if (*Conf).flagMode == FM_LONG && maxstep > 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("invalid affix flag \"%s\" with \"long\" flag value", sbuf)
        );
    }

    *sflag = 0;
}

/*
 * Checks if the affix set Conf->AffixData[affix] contains affixflag.
 * Conf->AffixData[affix] does not contain affixflag if this flag is not used
 * actually by the .dict file.
 *
 * Conf: current dictionary.
 * affix: index of the Conf->AffixData array.
 * affixflag: the affix flag.
 *
 * Returns true if the string Conf->AffixData[affix] contains affixflag,
 * otherwise returns false.
 */
unsafe fn IsAffixFlagInUse(Conf: *mut IspellDict, affix: c_int, affixflag: *const c_char) -> bool {
    let mut flagcur: *const c_char;
    let mut flag: [c_char; BUFSIZ_LEN] = [0; BUFSIZ_LEN]; /* uninitialized in the C */

    if *affixflag == 0 {
        return true;
    }

    Assert!(affix < (*Conf).nAffixData);

    flagcur = *(*Conf).AffixData.offset(affix as isize);

    while *flagcur != 0 {
        getNextFlagFromString(Conf, &raw mut flagcur, flag.as_mut_ptr());
        /* Compare first affix flag in flagcur with affixflag */
        if strcmp(flag.as_ptr(), affixflag) == 0 {
            return true;
        }
    }

    /* Could not find affixflag */
    false
}

/*
 * Adds the new word into the temporary array Spell.
 *
 * Conf: current dictionary.
 * word: new word.
 * flag: set of affix flags. Single flag can be get by getNextFlagFromString().
 */
unsafe fn NIAddSpell(Conf: *mut IspellDict, word: *const c_char, flag: *const c_char) {
    if (*Conf).nspell >= (*Conf).mspell {
        if (*Conf).mspell != 0 {
            (*Conf).mspell = (*Conf).mspell.wrapping_mul(2);
            /* the int count is converted to size_t */
            (*Conf).Spell = repalloc(
                (*Conf).Spell as *mut c_void,
                ((*Conf).mspell as usize).wrapping_mul(size_of::<*mut SPELL>()),
            ) as *mut *mut SPELL;
        } else {
            (*Conf).mspell = 1024 * 20;
            (*Conf).Spell = tmpalloc(
                Conf,
                ((*Conf).mspell as usize).wrapping_mul(size_of::<*mut SPELL>()),
            ) as *mut *mut SPELL;
        }
    }
    *(*Conf).Spell.offset((*Conf).nspell as isize) =
        tmpalloc(Conf, SPELLHDRSZ.wrapping_add(strlen(word)).wrapping_add(1)) as *mut SPELL;
    strcpy(
        (&raw mut (**(*Conf).Spell.offset((*Conf).nspell as isize)).word).cast::<c_char>(),
        word,
    );
    (**(*Conf).Spell.offset((*Conf).nspell as isize)).p.flag = if *flag != 0 {
        cpstrdup(Conf, flag)
    } else {
        VoidString()
    };
    (*Conf).nspell += 1;
}

/*
 * Imports dictionary into the temporary array Spell.
 *
 * Note caller must already have applied get_tsearch_config_filename.
 *
 * Conf: current dictionary.
 * filename: path to the .dict file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn NIImportDictionary(Conf: *mut IspellDict, filename: *const c_char) {
    pg_func!(NIImportDictionary);
    let mut trst: MaybeUninit<tsearch_readline_state> = MaybeUninit::uninit();
    let mut line: *mut c_char;

    if !tsearch_readline_begin(trst.as_mut_ptr(), filename) {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("could not open dictionary file \"%s\": %m", filename)
        );
    }

    loop {
        line = tsearch_readline(trst.as_mut_ptr());
        if line.is_null() {
            break;
        }

        let mut s: *mut c_char;
        let pstr: *mut c_char;

        /* Set of affix flags */
        let flag: *const c_char;

        /* Extract flag from the line */
        /* flag = NULL; (always assigned below) */
        s = findchar(line, b'/' as c_int);
        if !s.is_null() {
            *s = 0;
            s = s.add(1);
            flag = s;
            while *s != 0 {
                /* we allow only single encoded flags for faster works */
                if pg_mblen_cstr(s) == 1
                    && isprint(*s as u8 as c_int) != 0
                    && isspace(*s as u8 as c_int) == 0
                {
                    s = s.add(1);
                } else {
                    *s = 0;
                    break;
                }
            }
        } else {
            flag = c"".as_ptr();
        }

        /* Remove trailing spaces */
        s = line;
        while *s != 0 {
            if isspace(*s as u8 as c_int) != 0 {
                *s = 0;
                break;
            }
            s = s.offset(pg_mblen_cstr(s) as isize);
        }
        pstr = lowerstr_ctx(Conf, line);

        NIAddSpell(Conf, pstr, flag);
        pfree(pstr as *mut c_void);

        pfree(line as *mut c_void);
    }
    tsearch_readline_end(trst.as_mut_ptr());
}

/*
 * Searches a basic form of word in the prefix tree. This word was generated
 * using an affix rule. This rule may not be presented in an affix set of
 * a basic form of word.
 *
 * For example, we have the entry in the .dict file:
 * meter/GMD
 *
 * The affix rule with the flag S:
 * SFX S   y	 ies		[^aeiou]y
 * is not presented here.
 *
 * The affix rule with the flag M:
 * SFX M   0	 's         .
 * is presented here.
 *
 * Conf: current dictionary.
 * word: basic form of word.
 * affixflag: affix flag, by which a basic form of word was generated.
 * flag: compound flag used to compare with StopMiddle->compoundflag.
 *
 * Returns 1 if the word was found in the prefix tree, else returns 0.
 */
unsafe fn FindWord(
    Conf: *mut IspellDict,
    word: *const c_char,
    affixflag: *const c_char,
    mut flag: c_int,
) -> c_int {
    let mut node: *mut SPNode = (*Conf).Dictionary;
    let mut StopLow: *mut SPNodeData;
    let mut StopHigh: *mut SPNodeData;
    let mut StopMiddle: *mut SPNodeData;
    let mut ptr: *const uint8 = word as *const uint8;

    flag &= FF_COMPOUNDFLAGMASK;

    while !node.is_null() && *ptr != 0 {
        StopLow = (&raw mut (*node).data).cast::<SPNodeData>();
        StopHigh = StopLow.add((*node).length as usize);
        while StopLow < StopHigh {
            StopMiddle = StopLow.offset(StopHigh.offset_from(StopLow) >> 1);
            if SPNodeData::val_raw(StopMiddle) as c_int == *ptr as c_int {
                if *ptr.add(1) == 0 && SPNodeData::isword_raw(StopMiddle) != 0 {
                    if flag == 0 {
                        /*
                         * The word can be formed only with another word. And
                         * in the flag parameter there is not a sign that we
                         * search compound words.
                         */
                        if SPNodeData::compoundflag_raw(StopMiddle) as c_int & FF_COMPOUNDONLY != 0
                        {
                            return 0;
                        }
                    } else if (flag & SPNodeData::compoundflag_raw(StopMiddle) as c_int) == 0 {
                        return 0;
                    }

                    /*
                     * Check if this affix rule is presented in the affix set
                     * with index StopMiddle->affix.
                     */
                    if IsAffixFlagInUse(Conf, SPNodeData::affix_raw(StopMiddle) as c_int, affixflag)
                    {
                        return 1;
                    }
                }
                node = (*StopMiddle).node;
                ptr = ptr.add(1);
                break;
            } else if (SPNodeData::val_raw(StopMiddle) as c_int) < *ptr as c_int {
                StopLow = StopMiddle.add(1);
            } else {
                StopHigh = StopMiddle;
            }
        }
        if StopLow >= StopHigh {
            break;
        }
    }
    0
}

/*
 * Adds a new affix rule to the Affix field.
 *
 * Conf: current dictionary.
 * flag: affix flag ('\' in the below example).
 * flagflags: set of flags from the flagval field for this affix rule. This set
 *			  is listed after '/' character in the added string (repl).
 *
 *			  For example L flag in the hunspell_sample.affix:
 *			  SFX \   0 Y/L [^Y]
 *
 * mask: condition for search ('[^Y]' in the above example).
 * find: stripping characters from beginning (at prefix) or end (at suffix)
 *		 of the word ('0' in the above example, 0 means that there is not
 *		 stripping character).
 * repl: adding string after stripping ('Y' in the above example).
 * type: FF_SUFFIX or FF_PREFIX.
 */
unsafe fn NIAddAffix(
    Conf: *mut IspellDict,
    flag: *const c_char,
    flagflags: c_char,
    mask: *const c_char,
    find: *const c_char,
    repl: *const c_char,
    type_: c_int,
) {
    pg_func!(NIAddAffix);
    let Affix: *mut AFFIX;

    if (*Conf).naffixes >= (*Conf).maffixes {
        if (*Conf).maffixes != 0 {
            (*Conf).maffixes = (*Conf).maffixes.wrapping_mul(2);
            /* the int count is converted to size_t */
            (*Conf).Affix = repalloc(
                (*Conf).Affix as *mut c_void,
                ((*Conf).maffixes as usize).wrapping_mul(size_of::<AFFIX>()),
            ) as *mut AFFIX;
        } else {
            (*Conf).maffixes = 16;
            (*Conf).Affix = palloc_array::<AFFIX>((*Conf).maffixes as Size);
        }
    }

    Affix = (*Conf).Affix.offset((*Conf).naffixes as isize);

    /* This affix rule can be applied for words with any ending */
    if strcmp(mask, c".".as_ptr()) == 0 || *mask == 0 {
        AFFIX::set_issimple_raw(Affix, 1);
        AFFIX::set_isregis_raw(Affix, 0);
    }
    /* This affix rule will use regis to search word ending */
    else if RS_isRegis(mask) {
        AFFIX::set_issimple_raw(Affix, 0);
        AFFIX::set_isregis_raw(Affix, 1);
        RS_compile(
            &raw mut (*Affix).reg.regis,
            type_ == FF_SUFFIX,
            if *mask != 0 { mask } else { VoidString() },
        );
    }
    /* This affix rule will use regex_t to search word ending */
    else {
        let masklen: c_int;
        let wmasklen: c_int;
        let err: c_int;
        let wmask: *mut pg_wchar;
        let tmask: *mut c_char;

        AFFIX::set_issimple_raw(Affix, 0);
        AFFIX::set_isregis_raw(Affix, 0);
        tmask = tmpalloc(Conf, strlen(mask).wrapping_add(3)) as *mut c_char;
        if type_ == FF_SUFFIX {
            sprintf!(tmask, "%s$", mask);
        } else {
            sprintf!(tmask, "^%s", mask);
        }

        masklen = strlen(tmask) as c_int;
        /* the int sum is converted to size_t */
        wmask = tmpalloc(
            Conf,
            (masklen.wrapping_add(1) as usize).wrapping_mul(size_of::<pg_wchar>()),
        ) as *mut pg_wchar;
        wmasklen = pg_mb2wchar_with_len(tmask, wmask, masklen);

        /*
         * The regex and all internal state created by pg_regcomp are
         * allocated in the dictionary's memory context, and will be freed
         * automatically when it is destroyed.
         */
        (*Affix).reg.pregex = palloc_object::<regex_t>();
        err = pg_regcomp(
            (*Affix).reg.pregex,
            wmask,
            wmasklen as usize,
            REG_ADVANCED | REG_NOSUB,
            DEFAULT_COLLATION_OID as Oid,
        );
        if err != 0 {
            let mut errstr: [c_char; 100] = [0; 100]; /* uninitialized in the C */

            pg_regerror(
                err,
                (*Affix).reg.pregex,
                errstr.as_mut_ptr(),
                size_of::<[c_char; 100]>(),
            );
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_REGULAR_EXPRESSION),
                errmsg!("invalid regular expression: %s", errstr.as_ptr())
            );
        }
    }

    /* the char is converted to the uint32 bit-field, keeping 7 bits */
    AFFIX::set_flagflags_raw(Affix, flagflags as uint32);
    if (AFFIX::flagflags_raw(Affix) as c_int & FF_COMPOUNDONLY) != 0
        || (AFFIX::flagflags_raw(Affix) as c_int & FF_COMPOUNDPERMITFLAG) != 0
    {
        if (AFFIX::flagflags_raw(Affix) as c_int & FF_COMPOUNDFLAG) == 0 {
            AFFIX::set_flagflags_raw(
                Affix,
                (AFFIX::flagflags_raw(Affix) as c_int | FF_COMPOUNDFLAG) as uint32,
            );
        }
    }
    (*Affix).flag = cpstrdup(Conf, flag);
    AFFIX::set_type_raw(Affix, type_ as uint32);

    (*Affix).find = if !find.is_null() && *find != 0 {
        cpstrdup(Conf, find)
    } else {
        VoidString()
    };
    /*
     * The value of the assignment is the bit-field's new value: the size_t
     * truncated to its 14 bits.
     */
    AFFIX::set_replen_raw(Affix, strlen(repl) as uint32);
    if AFFIX::replen_raw(Affix) as c_int > 0 {
        (*Affix).repl = cpstrdup(Conf, repl);
    } else {
        (*Affix).repl = VoidString();
    }
    (*Conf).naffixes += 1;
}

/* Parsing states for parse_affentry() and friends */
const PAE_WAIT_MASK: c_int = 0;
const PAE_INMASK: c_int = 1;
const PAE_WAIT_FIND: c_int = 2;
const PAE_INFIND: c_int = 3;
const PAE_WAIT_REPL: c_int = 4;
const PAE_INREPL: c_int = 5;
const PAE_WAIT_TYPE: c_int = 6;
const PAE_WAIT_FLAG: c_int = 7;

/*
 * Parse next space-separated field of an .affix file line.
 *
 * *str is the input pointer (will be advanced past field)
 * next is where to copy the field value to, with null termination
 *
 * The buffer at "next" must be of size BUFSIZ; we truncate the input to fit.
 *
 * Returns true if we found a field, false if not.
 */
unsafe fn get_nextfield(str: *mut *mut c_char, mut next: *mut c_char) -> bool {
    let mut state: c_int = PAE_WAIT_MASK;
    let mut avail: c_int = BUFSIZ;

    while **str != 0 {
        let clen: c_int = pg_mblen_cstr(*str);

        if state == PAE_WAIT_MASK {
            if t_iseq(*str, b'#') {
                return false;
            } else if isspace(**str as u8 as c_int) == 0 {
                if clen < avail {
                    ts_copychar_with_len(next, *str, clen);
                    next = next.offset(clen as isize);
                    avail -= clen;
                }
                state = PAE_INMASK;
            }
        } else {
            /* state == PAE_INMASK */
            if isspace(**str as u8 as c_int) != 0 {
                *next = 0;
                return true;
            } else if clen < avail {
                ts_copychar_with_len(next, *str, clen);
                next = next.offset(clen as isize);
                avail -= clen;
            }
        }
        *str = (*str).offset(clen as isize);
    }

    *next = 0;

    state == PAE_INMASK /* OK if we got a nonempty field */
}

/*
 * Parses entry of an .affix file of MySpell or Hunspell format.
 *
 * An .affix file entry has the following format:
 * - header
 *	 <type>  <flag>  <cross_flag>  <flag_count>
 * - fields after header:
 *	 <type>  <flag>  <find>  <replace>	<mask>
 *
 * str is the input line
 * field values are returned to type etc, which must be buffers of size BUFSIZ.
 *
 * Returns number of fields found; any omitted fields are set to empty strings.
 */
unsafe fn parse_ooaffentry(
    mut str: *mut c_char,
    type_: *mut c_char,
    flag: *mut c_char,
    find: *mut c_char,
    repl: *mut c_char,
    mask: *mut c_char,
) -> c_int {
    pg_func!(parse_ooaffentry);
    let mut state: c_int = PAE_WAIT_TYPE;
    let mut fields_read: c_int = 0;
    let mut valid: bool; /* = false in the C; always assigned before it is read */

    *mask = 0;
    *repl = 0;
    *find = 0;
    *flag = 0;
    *type_ = 0;

    while *str != 0 {
        match state {
            PAE_WAIT_TYPE => {
                valid = get_nextfield(&raw mut str, type_);
                state = PAE_WAIT_FLAG;
            }
            PAE_WAIT_FLAG => {
                valid = get_nextfield(&raw mut str, flag);
                state = PAE_WAIT_FIND;
            }
            PAE_WAIT_FIND => {
                valid = get_nextfield(&raw mut str, find);
                state = PAE_WAIT_REPL;
            }
            PAE_WAIT_REPL => {
                valid = get_nextfield(&raw mut str, repl);
                state = PAE_WAIT_MASK;
            }
            PAE_WAIT_MASK => {
                valid = get_nextfield(&raw mut str, mask);
                state = -1; /* force loop exit */
            }
            _ => {
                elog!(ERROR, "unrecognized state in parse_ooaffentry: %d", state);
            }
        }
        if valid {
            fields_read += 1;
        } else {
            break; /* early EOL */
        }
        if state < 0 {
            break; /* got all fields */
        }
    }

    fields_read
}

/*
 * Parses entry of an .affix file of Ispell format
 *
 * An .affix file entry has the following format:
 * <mask>  >  [-<find>,]<replace>
 *
 * Output buffers mask, find, repl must be of length BUFSIZ;
 * we truncate the input to fit.
 */
unsafe fn parse_affentry(
    mut str: *const c_char,
    mask: *mut c_char,
    find: *mut c_char,
    repl: *mut c_char,
) -> bool {
    pg_func!(parse_affentry);
    let mut state: c_int = PAE_WAIT_MASK;
    let mut pmask: *mut c_char = mask;
    let mut pfind: *mut c_char = find;
    let mut prepl: *mut c_char = repl;
    let emask: *mut c_char = mask.add(BUFSIZ_LEN);
    let efind: *mut c_char = find.add(BUFSIZ_LEN);
    let erepl: *mut c_char = repl.add(BUFSIZ_LEN);

    *repl = 0;
    *find = 0;
    *mask = 0;

    while *str != 0 {
        let clen: c_int = pg_mblen_cstr(str);

        if state == PAE_WAIT_MASK {
            if t_iseq(str, b'#') {
                return false;
            } else if isspace(*str as u8 as c_int) == 0 {
                if pmask < emask.offset(-(clen as isize)) {
                    pmask = pmask.offset(ts_copychar_with_len(pmask, str, clen) as isize);
                }
                state = PAE_INMASK;
            }
        } else if state == PAE_INMASK {
            if t_iseq(str, b'>') {
                *pmask = 0;
                state = PAE_WAIT_FIND;
            } else if isspace(*str as u8 as c_int) == 0 {
                if pmask < emask.offset(-(clen as isize)) {
                    pmask = pmask.offset(ts_copychar_with_len(pmask, str, clen) as isize);
                }
            }
        } else if state == PAE_WAIT_FIND {
            if t_iseq(str, b'-') {
                state = PAE_INFIND;
            } else if t_isalpha_cstr(str) != 0 || t_iseq(str, b'\'')
            /* english 's */
            {
                if prepl < erepl.offset(-(clen as isize)) {
                    prepl = prepl.offset(ts_copychar_with_len(prepl, str, clen) as isize);
                }
                state = PAE_INREPL;
            } else if isspace(*str as u8 as c_int) == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!("syntax error")
                );
            }
        } else if state == PAE_INFIND {
            if t_iseq(str, b',') {
                *pfind = 0;
                state = PAE_WAIT_REPL;
            } else if t_isalpha_cstr(str) != 0 {
                if pfind < efind.offset(-(clen as isize)) {
                    pfind = pfind.offset(ts_copychar_with_len(pfind, str, clen) as isize);
                }
            } else if isspace(*str as u8 as c_int) == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!("syntax error")
                );
            }
        } else if state == PAE_WAIT_REPL {
            if t_iseq(str, b'-') {
                break; /* void repl */
            } else if t_isalpha_cstr(str) != 0 {
                if prepl < erepl.offset(-(clen as isize)) {
                    prepl = prepl.offset(ts_copychar_with_len(prepl, str, clen) as isize);
                }
                state = PAE_INREPL;
            } else if isspace(*str as u8 as c_int) == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!("syntax error")
                );
            }
        } else if state == PAE_INREPL {
            if t_iseq(str, b'#') {
                *prepl = 0;
                break;
            } else if t_isalpha_cstr(str) != 0 {
                if prepl < erepl.offset(-(clen as isize)) {
                    prepl = prepl.offset(ts_copychar_with_len(prepl, str, clen) as isize);
                }
            } else if isspace(*str as u8 as c_int) == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!("syntax error")
                );
            }
        } else {
            elog!(ERROR, "unrecognized state in parse_affentry: %d", state);
        }

        str = str.offset(clen as isize);
    }

    *prepl = 0;
    *pfind = 0;
    *pmask = 0;

    *mask != 0 && (*find != 0 || *repl != 0)
}

/*
 * Parse an affix flag written in the "num" flag mode.
 */
unsafe fn parseNumericAffixFlag(s: *const c_char) -> uint32 {
    pg_func!(parseNumericAffixFlag);
    let mut next: *mut c_char = null_mut();
    let i: c_long;

    *errno() = 0;
    i = strtol(s, &raw mut next, 10);
    if core::ptr::eq(s, next) || *errno() == ERANGE {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("invalid affix flag \"%s\"", s)
        );
    }
    if i < 0 || i > FLAGNUM_MAXSIZE as c_long {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("affix flag \"%s\" is out of range", s)
        );
    }

    i as uint32
}

/*
 * Sets a Hunspell options depending on flag type.
 *
 * Conf->flagMode must already have its final value, since it decides which
 * member of the entry's union is written.  See finalizeCompoundAffixFlags().
 */
unsafe fn setCompoundAffixFlagValue(
    Conf: *mut IspellDict,
    entry: *mut CompoundAffixFlag,
    s: *const c_char,
    val: uint32,
) {
    if (*Conf).flagMode == FM_NUM {
        (*entry).flag.i = parseNumericAffixFlag(s);
    } else {
        (*entry).flag.s = cpstrdup(Conf, s);
    }

    (*entry).flagMode = (*Conf).flagMode;
    (*entry).value = val;
}

/*
 * Sets up a correspondence for the affix parameter with the affix flag.
 *
 * Conf: current dictionary.
 * s: affix flag in string.
 * val: affix parameter.
 */
unsafe fn addCompoundAffixFlagValue(Conf: *mut IspellDict, mut s: *const c_char, val: uint32) {
    pg_func!(addCompoundAffixFlagValue);
    let newValue: *mut CompoundAffixFlag;
    let mut sbuf: [c_char; BUFSIZ_LEN] = [0; BUFSIZ_LEN]; /* uninitialized in the C */
    let mut sflag: *mut c_char;

    while *s != 0 && isspace(*s as u8 as c_int) != 0 {
        s = s.offset(pg_mblen_cstr(s) as isize);
    }

    if *s == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("syntax error")
        );
    }

    /* Get flag without \n */
    let sbufp: *mut c_char = sbuf.as_mut_ptr();
    sflag = sbufp;
    while *s != 0 && isspace(*s as u8 as c_int) == 0 && *s != b'\n' as c_char {
        let clen: c_int = pg_mblen_cstr(s);

        /* Truncate the input to fit in BUFSIZ */
        if sflag < sbufp.add(BUFSIZ_LEN).offset(-(clen as isize)) {
            sflag = sflag.offset(ts_copychar_with_len(sflag, s, clen) as isize);
        }
        s = s.offset(clen as isize);
    }
    *sflag = 0;

    /* Resize array or allocate memory for array CompoundAffixFlag */
    if (*Conf).nCompoundAffixFlag >= (*Conf).mCompoundAffixFlag {
        if (*Conf).mCompoundAffixFlag != 0 {
            (*Conf).mCompoundAffixFlag = (*Conf).mCompoundAffixFlag.wrapping_mul(2);
            /* the int count is converted to size_t */
            (*Conf).CompoundAffixFlags = repalloc(
                (*Conf).CompoundAffixFlags as *mut c_void,
                ((*Conf).mCompoundAffixFlag as usize).wrapping_mul(size_of::<CompoundAffixFlag>()),
            ) as *mut CompoundAffixFlag;
        } else {
            (*Conf).mCompoundAffixFlag = 10;
            (*Conf).CompoundAffixFlags = tmpalloc(
                Conf,
                ((*Conf).mCompoundAffixFlag as usize).wrapping_mul(size_of::<CompoundAffixFlag>()),
            ) as *mut CompoundAffixFlag;
        }
    }

    newValue = (*Conf)
        .CompoundAffixFlags
        .offset((*Conf).nCompoundAffixFlag as isize);

    /*
     * Only remember the flag as a string for now.  The FLAG option that says
     * how flags are spelled may appear anywhere in the affix file, including
     * after the compound flags themselves, so the final representation cannot
     * be chosen until the whole file has been read.  See
     * finalizeCompoundAffixFlags(), which fills in flagMode as well.
     *
     * The interim copy goes in the short-lived build context, since the final
     * representation may well not be a string at all.
     */
    (*newValue).flag.s = MemoryContextStrdup((*Conf).buildCxt, sbufp);
    (*newValue).value = val;

    (*Conf).usecompound = true;
    (*Conf).nCompoundAffixFlag += 1;
}

/*
 * Convert the compound flags collected by addCompoundAffixFlagValue() to the
 * representation implied by the flag mode the affix file ended up declaring.
 *
 * This must run before the flags are sorted or searched.  Doing the conversion
 * here rather than while reading the file makes the position of the FLAG line
 * irrelevant, which is how the flags on AF, SFX and PFX lines are already
 * treated: those are parsed in a second pass over the file, and so always use
 * the final flag mode.
 */
unsafe fn finalizeCompoundAffixFlags(Conf: *mut IspellDict) {
    let mut i: c_int = 0;
    while i < (*Conf).nCompoundAffixFlag {
        let entry: *mut CompoundAffixFlag = (*Conf).CompoundAffixFlags.offset(i as isize);

        /*
         * Replace the interim string with the representation the flag mode
         * calls for.  In both cases the old value is read before the new one
         * is stored, so overwriting the union in place is safe.
         */
        if (*Conf).flagMode == FM_NUM {
            (*entry).flag.i = parseNumericAffixFlag((*entry).flag.s);
        } else {
            (*entry).flag.s = cpstrdup(Conf, (*entry).flag.s);
        }

        (*entry).flagMode = (*Conf).flagMode;
        i += 1;
    }
}

/*
 * Returns a set of affix parameters which correspondence to the set of affix
 * flags s.
 */
unsafe fn getCompoundAffixFlagValue(Conf: *mut IspellDict, s: *const c_char) -> c_int {
    let mut flag: uint32 = 0;
    let mut found: *mut CompoundAffixFlag;
    let mut key: MaybeUninit<CompoundAffixFlag> = MaybeUninit::uninit();
    let mut sflag: [c_char; BUFSIZ_LEN] = [0; BUFSIZ_LEN]; /* uninitialized in the C */
    let mut flagcur: *const c_char;

    if (*Conf).nCompoundAffixFlag == 0 {
        return 0;
    }

    flagcur = s;
    while *flagcur != 0 {
        getNextFlagFromString(Conf, &raw mut flagcur, sflag.as_mut_ptr());
        setCompoundAffixFlagValue(Conf, key.as_mut_ptr(), sflag.as_ptr(), 0);

        /* the int count is converted to size_t */
        found = bsearch(
            key.as_ptr() as *const c_void,
            (*Conf).CompoundAffixFlags as *const c_void,
            (*Conf).nCompoundAffixFlag as usize,
            size_of::<CompoundAffixFlag>(),
            Some(cmpcmdflag),
        ) as *mut CompoundAffixFlag;
        if !found.is_null() {
            flag |= (*found).value;
        }
    }

    /* the uint32 is converted to the int result */
    flag as c_int
}

/*
 * Returns a flag set using the s parameter.
 *
 * If Conf->useFlagAliases is true then the s parameter is index of the
 * Conf->AffixData array and function returns its entry.
 * Else function returns the s parameter.
 */
unsafe fn getAffixFlagSet(Conf: *mut IspellDict, s: *mut c_char) -> *const c_char {
    pg_func!(getAffixFlagSet);
    if (*Conf).useFlagAliases && *s != 0 {
        let curaffix: c_long;
        let mut end: *mut c_char = null_mut();

        *errno() = 0;
        curaffix = strtol(s, &raw mut end, 10);
        if s == end || *errno() == ERANGE {
            ereport!(
                ERROR,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("invalid affix alias \"%s\"", s)
            );
        }

        if curaffix > 0 && curaffix < (*Conf).nAffixData as c_long {
            if (*(*Conf).AffixData.offset(curaffix as isize)).is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!("invalid affix alias \"%s\"", s)
                );
            }

            /*
             * Do not subtract 1 from curaffix because empty string was added
             * in NIImportOOAffixes
             */
            return *(*Conf).AffixData.offset(curaffix as isize);
        } else if curaffix > (*Conf).nAffixData as c_long {
            ereport!(
                ERROR,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("invalid affix alias \"%s\"", s)
            );
        }
        VoidString()
    } else {
        s
    }
}

/*
 * Import an affix file that follows MySpell or Hunspell format.
 *
 * Conf: current dictionary.
 * filename: path to the .affix file.
 */
unsafe fn NIImportOOAffixes(Conf: *mut IspellDict, filename: *const c_char) {
    pg_func!(NIImportOOAffixes);
    let mut type_: [c_char; BUFSIZ_LEN] = [0; BUFSIZ_LEN]; /* uninitialized in the C */
    let mut ptype: *mut c_char = null_mut();
    let mut sflag: [c_char; BUFSIZ_LEN] = [0; BUFSIZ_LEN]; /* uninitialized in the C */
    let mut mask: [c_char; BUFSIZ_LEN] = [0; BUFSIZ_LEN]; /* uninitialized in the C */
    let mut pmask: *mut c_char;
    let mut find: [c_char; BUFSIZ_LEN] = [0; BUFSIZ_LEN]; /* uninitialized in the C */
    let mut pfind: *mut c_char;
    let mut repl: [c_char; BUFSIZ_LEN] = [0; BUFSIZ_LEN]; /* uninitialized in the C */
    let mut prepl: *mut c_char;
    let mut isSuffix: bool = false;
    let mut naffix: c_int = 0;
    let mut curaffix: c_int = 0;
    let mut sflaglen: c_int;
    let mut flagflags: c_char = 0;
    let mut trst: MaybeUninit<tsearch_readline_state> = MaybeUninit::uninit();
    let mut recoded: *mut c_char;

    /* read file to find any flag */
    (*Conf).usecompound = false;
    (*Conf).useFlagAliases = false;
    (*Conf).flagMode = FM_CHAR;

    if !tsearch_readline_begin(trst.as_mut_ptr(), filename) {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("could not open affix file \"%s\": %m", filename)
        );
    }

    loop {
        recoded = tsearch_readline(trst.as_mut_ptr());
        if recoded.is_null() {
            break;
        }
        if *recoded == 0 || isspace(*recoded as u8 as c_int) != 0 || t_iseq(recoded, b'#') {
            pfree(recoded as *mut c_void);
            continue;
        }

        if STRNCMP(recoded, c"COMPOUNDFLAG") == 0 {
            addCompoundAffixFlagValue(
                Conf,
                recoded.add(strlen(c"COMPOUNDFLAG".as_ptr())),
                FF_COMPOUNDFLAG as uint32,
            );
        } else if STRNCMP(recoded, c"COMPOUNDBEGIN") == 0 {
            addCompoundAffixFlagValue(
                Conf,
                recoded.add(strlen(c"COMPOUNDBEGIN".as_ptr())),
                FF_COMPOUNDBEGIN as uint32,
            );
        } else if STRNCMP(recoded, c"COMPOUNDLAST") == 0 {
            addCompoundAffixFlagValue(
                Conf,
                recoded.add(strlen(c"COMPOUNDLAST".as_ptr())),
                FF_COMPOUNDLAST as uint32,
            );
        }
        /* COMPOUNDLAST and COMPOUNDEND are synonyms */
        else if STRNCMP(recoded, c"COMPOUNDEND") == 0 {
            addCompoundAffixFlagValue(
                Conf,
                recoded.add(strlen(c"COMPOUNDEND".as_ptr())),
                FF_COMPOUNDLAST as uint32,
            );
        } else if STRNCMP(recoded, c"COMPOUNDMIDDLE") == 0 {
            addCompoundAffixFlagValue(
                Conf,
                recoded.add(strlen(c"COMPOUNDMIDDLE".as_ptr())),
                FF_COMPOUNDMIDDLE as uint32,
            );
        } else if STRNCMP(recoded, c"ONLYINCOMPOUND") == 0 {
            addCompoundAffixFlagValue(
                Conf,
                recoded.add(strlen(c"ONLYINCOMPOUND".as_ptr())),
                FF_COMPOUNDONLY as uint32,
            );
        } else if STRNCMP(recoded, c"COMPOUNDPERMITFLAG") == 0 {
            addCompoundAffixFlagValue(
                Conf,
                recoded.add(strlen(c"COMPOUNDPERMITFLAG".as_ptr())),
                FF_COMPOUNDPERMITFLAG as uint32,
            );
        } else if STRNCMP(recoded, c"COMPOUNDFORBIDFLAG") == 0 {
            addCompoundAffixFlagValue(
                Conf,
                recoded.add(strlen(c"COMPOUNDFORBIDFLAG".as_ptr())),
                FF_COMPOUNDFORBIDFLAG as uint32,
            );
        } else if STRNCMP(recoded, c"FLAG") == 0 {
            let mut s: *mut c_char = recoded.add(strlen(c"FLAG".as_ptr()));

            while *s != 0 && isspace(*s as u8 as c_int) != 0 {
                s = s.offset(pg_mblen_cstr(s) as isize);
            }

            if *s != 0 {
                if STRNCMP(s, c"long") == 0 {
                    (*Conf).flagMode = FM_LONG;
                } else if STRNCMP(s, c"num") == 0 {
                    (*Conf).flagMode = FM_NUM;
                } else if STRNCMP(s, c"default") != 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_CONFIG_FILE_ERROR),
                        errmsg!(
                            "Ispell dictionary supports only \"default\", \"long\", and \"num\" flag values"
                        )
                    );
                }
            }
        }

        pfree(recoded as *mut c_void);
    }
    tsearch_readline_end(trst.as_mut_ptr());

    /* Conf->flagMode is final now, so the compound flags can be converted */
    finalizeCompoundAffixFlags(Conf);

    if (*Conf).nCompoundAffixFlag > 1 {
        /* the int count is converted to size_t */
        qsort(
            (*Conf).CompoundAffixFlags,
            (*Conf).nCompoundAffixFlag as usize,
            size_of::<CompoundAffixFlag>(),
            cmpcmdflag,
        );
    }

    if !tsearch_readline_begin(trst.as_mut_ptr(), filename) {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("could not open affix file \"%s\": %m", filename)
        );
    }

    loop {
        recoded = tsearch_readline(trst.as_mut_ptr());
        if recoded.is_null() {
            break;
        }

        /* the C's "goto nextline" is "break 'nextline" */
        'nextline: {
            let fields_read: c_int;

            if *recoded == 0 || isspace(*recoded as u8 as c_int) != 0 || t_iseq(recoded, b'#') {
                break 'nextline;
            }

            fields_read = parse_ooaffentry(
                recoded,
                type_.as_mut_ptr(),
                sflag.as_mut_ptr(),
                find.as_mut_ptr(),
                repl.as_mut_ptr(),
                mask.as_mut_ptr(),
            );

            if !ptype.is_null() {
                pfree(ptype as *mut c_void);
            }
            ptype = lowerstr_ctx(Conf, type_.as_ptr());

            /* First try to parse AF parameter (alias compression) */
            if STRNCMP(ptype, c"af") == 0 {
                /* First line is the number of aliases */
                if !(*Conf).useFlagAliases {
                    (*Conf).useFlagAliases = true;
                    naffix = atoi(sflag.as_ptr());
                    if naffix <= 0 {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_CONFIG_FILE_ERROR),
                            errmsg!("invalid number of flag vector aliases")
                        );
                    }

                    /* Also reserve place for empty flag set */
                    naffix += 1;

                    (*Conf).AffixData = palloc0_array::<*const c_char>(naffix as Size);
                    (*Conf).nAffixData = naffix;
                    (*Conf).lenAffixData = (*Conf).nAffixData;

                    /* Add empty flag set into AffixData */
                    *(*Conf).AffixData.offset(curaffix as isize) = VoidString();
                    curaffix += 1;
                }
                /* Other lines are aliases */
                else if curaffix < naffix {
                    *(*Conf).AffixData.offset(curaffix as isize) = cpstrdup(Conf, sflag.as_ptr());
                    curaffix += 1;
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_CONFIG_FILE_ERROR),
                        errmsg!("number of aliases exceeds specified number %d", naffix - 1)
                    );
                }
                break 'nextline;
            }
            /* Else try to parse prefixes and suffixes */
            if fields_read < 4 || (STRNCMP(ptype, c"sfx") != 0 && STRNCMP(ptype, c"pfx") != 0) {
                break 'nextline;
            }

            sflaglen = strlen(sflag.as_ptr()) as c_int;
            if sflaglen == 0
                || (sflaglen > 1 && (*Conf).flagMode == FM_CHAR)
                || (sflaglen > 2 && (*Conf).flagMode == FM_LONG)
            {
                break 'nextline;
            }

            /*--------
             * Affix header. For example:
             * SFX \ N 1
             *--------
             */
            if fields_read == 4 {
                isSuffix = STRNCMP(ptype, c"sfx") == 0;
                if t_iseq(find.as_ptr(), b'y') || t_iseq(find.as_ptr(), b'Y') {
                    flagflags = FF_CROSSPRODUCT as c_char;
                } else {
                    flagflags = 0;
                }
            }
            /*--------
             * Affix fields. For example:
             * SFX \   0	Y/L [^Y]
             *--------
             */
            else {
                let mut ptr: *mut c_char;
                let mut aflg: c_int = 0;

                /* Get flags after '/' (flags are case sensitive) */
                ptr = strchr(repl.as_ptr(), b'/' as c_int);
                if !ptr.is_null() {
                    aflg |= getCompoundAffixFlagValue(Conf, getAffixFlagSet(Conf, ptr.add(1)));
                }
                /* Get lowercased version of string before '/' */
                prepl = lowerstr_ctx(Conf, repl.as_ptr());
                ptr = strchr(prepl, b'/' as c_int);
                if !ptr.is_null() {
                    *ptr = 0;
                }
                pfind = lowerstr_ctx(Conf, find.as_ptr());
                pmask = lowerstr_ctx(Conf, mask.as_ptr());
                if t_iseq(find.as_ptr(), b'0') {
                    *pfind = 0;
                }
                if t_iseq(repl.as_ptr(), b'0') {
                    *prepl = 0;
                }

                /* the char is promoted to int, and the int result converted back */
                NIAddAffix(
                    Conf,
                    sflag.as_ptr(),
                    (flagflags as c_int | aflg) as c_char,
                    pmask,
                    pfind,
                    prepl,
                    if isSuffix { FF_SUFFIX } else { FF_PREFIX },
                );
                pfree(prepl as *mut c_void);
                pfree(pfind as *mut c_void);
                pfree(pmask as *mut c_void);
            }
        }

        /* nextline: */
        pfree(recoded as *mut c_void);
    }

    tsearch_readline_end(trst.as_mut_ptr());
    if !ptype.is_null() {
        pfree(ptype as *mut c_void);
    }

    /* Reject incomplete AF alias table. */
    if (*Conf).useFlagAliases && curaffix != naffix {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!(
                "number of aliases is less than specified number %d",
                naffix - 1
            )
        );
    }
}

/*
 * import affixes
 *
 * Note caller must already have applied get_tsearch_config_filename
 *
 * This function is responsible for parsing ispell ("old format") affix files.
 * If we realize that the file contains new-format commands, we pass off the
 * work to NIImportOOAffixes(), which will re-read the whole file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn NIImportAffixes(Conf: *mut IspellDict, filename: *const c_char) {
    pg_func!(NIImportAffixes);
    let mut pstr: *mut c_char;
    let mut flag: [c_char; BUFSIZ_LEN] = [0; BUFSIZ_LEN]; /* uninitialized in the C */
    let mut mask: [c_char; BUFSIZ_LEN] = [0; BUFSIZ_LEN]; /* uninitialized in the C */
    let mut find: [c_char; BUFSIZ_LEN] = [0; BUFSIZ_LEN]; /* uninitialized in the C */
    let mut repl: [c_char; BUFSIZ_LEN] = [0; BUFSIZ_LEN]; /* uninitialized in the C */
    let mut s: *mut c_char;
    let mut suffixes: bool = false;
    let mut prefixes: bool = false;
    let mut flagflags: c_char = 0;
    let mut trst: MaybeUninit<tsearch_readline_state> = MaybeUninit::uninit();
    let mut oldformat: bool = false;
    let mut recoded: *mut c_char;
    /* set where the C jumps to isnewformat */
    let mut isnewformat: bool = false;

    flag[0] = 0; /* no flag seen yet */

    if !tsearch_readline_begin(trst.as_mut_ptr(), filename) {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("could not open affix file \"%s\": %m", filename)
        );
    }

    (*Conf).usecompound = false;
    (*Conf).useFlagAliases = false;
    (*Conf).flagMode = FM_CHAR;

    'lines: loop {
        recoded = tsearch_readline(trst.as_mut_ptr());
        if recoded.is_null() {
            break;
        }

        pstr = str_tolower(recoded, strlen(recoded), DEFAULT_COLLATION_OID as Oid);

        /* the C's "goto nextline" is "break 'nextline" */
        'nextline: {
            /* Skip comments and empty lines */
            if *pstr == b'#' as c_char || *pstr == b'\n' as c_char {
                break 'nextline;
            }

            if STRNCMP(pstr, c"compoundwords") == 0 {
                /* Find case-insensitive L flag in non-lowercased string */
                s = findchar2(recoded, b'l' as c_int, b'L' as c_int);
                if !s.is_null() {
                    while *s != 0 && isspace(*s as u8 as c_int) == 0 {
                        s = s.offset(pg_mblen_cstr(s) as isize);
                    }
                    while *s != 0 && isspace(*s as u8 as c_int) != 0 {
                        s = s.offset(pg_mblen_cstr(s) as isize);
                    }

                    if *s != 0 && pg_mblen_cstr(s) == 1 {
                        addCompoundAffixFlagValue(Conf, s, FF_COMPOUNDFLAG as uint32);
                        (*Conf).usecompound = true;
                    }
                    oldformat = true;
                    break 'nextline;
                }
            }
            if STRNCMP(pstr, c"suffixes") == 0 {
                suffixes = true;
                prefixes = false;
                oldformat = true;
                break 'nextline;
            }
            if STRNCMP(pstr, c"prefixes") == 0 {
                suffixes = false;
                prefixes = true;
                oldformat = true;
                break 'nextline;
            }
            if STRNCMP(pstr, c"flag") == 0 {
                s = recoded.add(4); /* we need non-lowercased string */
                flagflags = 0;

                while *s != 0 && isspace(*s as u8 as c_int) != 0 {
                    s = s.offset(pg_mblen_cstr(s) as isize);
                }

                if *s == b'*' as c_char {
                    flagflags = (flagflags as c_int | FF_CROSSPRODUCT) as c_char;
                    s = s.add(1);
                } else if *s == b'~' as c_char {
                    flagflags = (flagflags as c_int | FF_COMPOUNDONLY) as c_char;
                    s = s.add(1);
                }

                if *s == b'\\' as c_char {
                    s = s.add(1);
                }

                /*
                 * An old-format flag is a single ASCII character; we expect it to
                 * be followed by EOL, whitespace, or ':'.  Otherwise this is a
                 * new-format flag command.
                 */
                if *s != 0 && pg_mblen_cstr(s) == 1 {
                    flag[0] = *s;
                    s = s.add(1);
                    flag[1] = 0;

                    if *s == 0
                        || *s == b'#' as c_char
                        || *s == b'\n' as c_char
                        || *s == b':' as c_char
                        || isspace(*s as u8 as c_int) != 0
                    {
                        oldformat = true;
                        break 'nextline;
                    }
                }
                /* goto isnewformat */
                isnewformat = true;
                break 'lines;
            }
            if STRNCMP(recoded, c"COMPOUNDFLAG") == 0
                || STRNCMP(recoded, c"COMPOUNDMIN") == 0
                || STRNCMP(recoded, c"PFX") == 0
                || STRNCMP(recoded, c"SFX") == 0
            {
                /* goto isnewformat */
                isnewformat = true;
                break 'lines;
            }

            if !suffixes && !prefixes {
                break 'nextline;
            }

            if !parse_affentry(
                pstr,
                mask.as_mut_ptr(),
                find.as_mut_ptr(),
                repl.as_mut_ptr(),
            ) {
                break 'nextline;
            }

            NIAddAffix(
                Conf,
                flag.as_ptr(),
                flagflags,
                mask.as_ptr(),
                find.as_ptr(),
                repl.as_ptr(),
                if suffixes { FF_SUFFIX } else { FF_PREFIX },
            );
        }

        /* nextline: */
        pfree(recoded as *mut c_void);
        pfree(pstr as *mut c_void);
    }

    if !isnewformat {
        tsearch_readline_end(trst.as_mut_ptr());

        /*
         * The old file format has no FLAG command, so the mode is still FM_CHAR
         * here, but the flags collected above must be converted all the same.
         */
        finalizeCompoundAffixFlags(Conf);
        return;
    }

    /* isnewformat: */
    if oldformat {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("affix file contains both old-style and new-style commands")
        );
    }
    tsearch_readline_end(trst.as_mut_ptr());

    NIImportOOAffixes(Conf, filename);
}

/*
 * Merges two affix flag sets and stores a new affix flag set into
 * Conf->AffixData.
 *
 * Returns index of a new affix flag set.
 */
unsafe fn MergeAffix(Conf: *mut IspellDict, a1: c_int, a2: c_int) -> c_int {
    let mut ptr: *mut *const c_char;

    Assert!(a1 < (*Conf).nAffixData && a2 < (*Conf).nAffixData);

    /* Do not merge affix flags if one of affix flags is empty */
    if **(*Conf).AffixData.offset(a1 as isize) == 0 {
        return a2;
    } else if **(*Conf).AffixData.offset(a2 as isize) == 0 {
        return a1;
    }

    /* Double the size of AffixData if there's not enough space */
    if (*Conf).nAffixData + 1 >= (*Conf).lenAffixData {
        (*Conf).lenAffixData = (*Conf).lenAffixData.wrapping_mul(2);
        /* the int count is converted to size_t */
        (*Conf).AffixData = repalloc(
            (*Conf).AffixData as *mut c_void,
            size_of::<*mut c_char>().wrapping_mul((*Conf).lenAffixData as usize),
        ) as *mut *const c_char;
    }

    ptr = (*Conf).AffixData.offset((*Conf).nAffixData as isize);
    if (*Conf).flagMode == FM_NUM {
        let p: *mut c_char = cpalloc(
            Conf,
            strlen(*(*Conf).AffixData.offset(a1 as isize))
                .wrapping_add(strlen(*(*Conf).AffixData.offset(a2 as isize)))
                .wrapping_add(1 /* comma */)
                .wrapping_add(1 /* \0 */),
        ) as *mut c_char;

        sprintf!(
            p,
            "%s,%s",
            *(*Conf).AffixData.offset(a1 as isize),
            *(*Conf).AffixData.offset(a2 as isize)
        );
        *ptr = p;
    } else {
        let p: *mut c_char = cpalloc(
            Conf,
            strlen(*(*Conf).AffixData.offset(a1 as isize))
                .wrapping_add(strlen(*(*Conf).AffixData.offset(a2 as isize)))
                .wrapping_add(1 /* \0 */),
        ) as *mut c_char;

        sprintf!(
            p,
            "%s%s",
            *(*Conf).AffixData.offset(a1 as isize),
            *(*Conf).AffixData.offset(a2 as isize)
        );
        *ptr = p;
    }
    ptr = ptr.add(1);
    *ptr = core::ptr::null();
    (*Conf).nAffixData += 1;

    (*Conf).nAffixData - 1
}

/*
 * Returns a set of affix parameters which correspondence to the set of affix
 * flags with the given index.
 */
unsafe fn makeCompoundFlags(Conf: *mut IspellDict, affix: c_int) -> uint32 {
    Assert!(affix < (*Conf).nAffixData);

    /* the int result is converted to uint32 */
    (getCompoundAffixFlagValue(Conf, *(*Conf).AffixData.offset(affix as isize))
        & FF_COMPOUNDFLAGMASK) as uint32
}

/* Conf->Spell[i] */
#[inline(always)]
unsafe fn spell_at(Conf: *mut IspellDict, i: c_int) -> *mut SPELL {
    *(*Conf).Spell.offset(i as isize)
}

/* Conf->Spell[i]->word[level] */
#[inline(always)]
unsafe fn spell_word_at(Conf: *mut IspellDict, i: c_int, level: c_int) -> c_char {
    *(&raw const (*spell_at(Conf, i)).word)
        .cast::<c_char>()
        .offset(level as isize)
}

/*
 * Makes a prefix tree for the given level.
 *
 * Conf: current dictionary.
 * low: lower index of the Conf->Spell array.
 * high: upper index of the Conf->Spell array.
 * level: current prefix tree level.
 */
unsafe fn mkSPNode(Conf: *mut IspellDict, low: c_int, high: c_int, level: c_int) -> *mut SPNode {
    let mut i: c_int;
    let mut nchar: c_int = 0;
    let mut lastchar: c_char = 0;
    let rs: *mut SPNode;
    let mut data: *mut SPNodeData;
    let mut lownew: c_int = low;

    i = low;
    while i < high {
        if (*spell_at(Conf, i)).p.d.len > level && lastchar != spell_word_at(Conf, i, level) {
            nchar += 1;
            lastchar = spell_word_at(Conf, i, level);
        }
        i += 1;
    }

    if nchar == 0 {
        return null_mut();
    }

    /* the int count is converted to size_t */
    rs = cpalloc0(
        Conf,
        SPNHDRSZ.wrapping_add((nchar as usize).wrapping_mul(size_of::<SPNodeData>())),
    ) as *mut SPNode;
    (*rs).length = nchar as uint32;
    data = (&raw mut (*rs).data).cast::<SPNodeData>();

    lastchar = 0;
    i = low;
    while i < high {
        if (*spell_at(Conf, i)).p.d.len > level {
            if lastchar != spell_word_at(Conf, i, level) {
                if lastchar != 0 {
                    /* Next level of the prefix tree */
                    (*data).node = mkSPNode(Conf, lownew, i, level + 1);
                    lownew = i;
                    data = data.add(1);
                }
                lastchar = spell_word_at(Conf, i, level);
            }
            SPNodeData::set_val_raw(data, spell_word_at(Conf, i, level) as uint8 as uint32);
            if (*spell_at(Conf, i)).p.d.len == level + 1 {
                let mut clearCompoundOnly: bool = false;

                if SPNodeData::isword_raw(data) != 0
                    && SPNodeData::affix_raw(data) as c_int != (*spell_at(Conf, i)).p.d.affix
                {
                    /*
                     * MergeAffix called a few times. If one of word is
                     * allowed to be in compound word and another isn't, then
                     * clear FF_COMPOUNDONLY flag.
                     */

                    /* computed in uint32, as makeCompoundFlags returns one */
                    clearCompoundOnly = (FF_COMPOUNDONLY as uint32
                        & SPNodeData::compoundflag_raw(data) as c_int as uint32
                        & makeCompoundFlags(Conf, (*spell_at(Conf, i)).p.d.affix))
                        == 0;
                    SPNodeData::set_affix_raw(
                        data,
                        MergeAffix(
                            Conf,
                            SPNodeData::affix_raw(data) as c_int,
                            (*spell_at(Conf, i)).p.d.affix,
                        ) as uint32,
                    );
                } else {
                    SPNodeData::set_affix_raw(data, (*spell_at(Conf, i)).p.d.affix as uint32);
                }
                SPNodeData::set_isword_raw(data, 1);

                SPNodeData::set_compoundflag_raw(
                    data,
                    makeCompoundFlags(Conf, SPNodeData::affix_raw(data) as c_int),
                );

                if (SPNodeData::compoundflag_raw(data) as c_int & FF_COMPOUNDONLY) != 0
                    && (SPNodeData::compoundflag_raw(data) as c_int & FF_COMPOUNDFLAG) == 0
                {
                    SPNodeData::set_compoundflag_raw(
                        data,
                        (SPNodeData::compoundflag_raw(data) as c_int | FF_COMPOUNDFLAG) as uint32,
                    );
                }

                if clearCompoundOnly {
                    SPNodeData::set_compoundflag_raw(
                        data,
                        (SPNodeData::compoundflag_raw(data) as c_int & !FF_COMPOUNDONLY) as uint32,
                    );
                }
            }
        }
        i += 1;
    }

    /* Next level of the prefix tree */
    (*data).node = mkSPNode(Conf, lownew, high, level + 1);

    rs
}

/*
 * Builds the Conf->Dictionary tree and AffixData from the imported dictionary
 * and affixes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn NISortDictionary(Conf: *mut IspellDict) {
    pg_func!(NISortDictionary);
    let mut i: c_int;
    let mut naffix: c_int;
    let mut curaffix: c_long;

    /* compress affixes */

    /*
     * If we use flag aliases then we need to use Conf->AffixData filled in
     * the NIImportOOAffixes().
     */
    if (*Conf).useFlagAliases {
        i = 0;
        while i < (*Conf).nspell {
            let mut end: *mut c_char = null_mut();

            if *(*spell_at(Conf, i)).p.flag != 0 {
                *errno() = 0;
                curaffix = strtol((*spell_at(Conf, i)).p.flag, &raw mut end, 10);
                if core::ptr::eq((*spell_at(Conf, i)).p.flag, end) || *errno() == ERANGE {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_CONFIG_FILE_ERROR),
                        errmsg!("invalid affix alias \"%s\"", (*spell_at(Conf, i)).p.flag)
                    );
                }
                if curaffix < 0 || curaffix >= (*Conf).nAffixData as c_long {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_CONFIG_FILE_ERROR),
                        errmsg!("invalid affix alias \"%s\"", (*spell_at(Conf, i)).p.flag)
                    );
                }
                if *end != 0
                    && isdigit(*end as u8 as c_int) == 0
                    && isspace(*end as u8 as c_int) == 0
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_CONFIG_FILE_ERROR),
                        errmsg!("invalid affix alias \"%s\"", (*spell_at(Conf, i)).p.flag)
                    );
                }
            } else {
                /*
                 * If Conf->Spell[i]->p.flag is empty, then get empty value of
                 * Conf->AffixData (0 index).
                 */
                curaffix = 0;
            }

            (*spell_at(Conf, i)).p.d.affix = curaffix as c_int;
            (*spell_at(Conf, i)).p.d.len =
                strlen((&raw const (*spell_at(Conf, i)).word).cast::<c_char>()) as c_int;
            i += 1;
        }
    }
    /* Otherwise fill Conf->AffixData here */
    else {
        /* Count the number of different flags used in the dictionary */
        /* the int count is converted to size_t */
        qsort(
            (*Conf).Spell,
            (*Conf).nspell as usize,
            size_of::<*mut SPELL>(),
            cmpspellaffix,
        );

        naffix = 0;
        i = 0;
        while i < (*Conf).nspell {
            if i == 0 || strcmp((*spell_at(Conf, i)).p.flag, (*spell_at(Conf, i - 1)).p.flag) != 0 {
                naffix += 1;
            }
            i += 1;
        }

        /*
         * Fill in Conf->AffixData with the affixes that were used in the
         * dictionary. Replace textual flag-field of Conf->Spell entries with
         * indexes into Conf->AffixData array.
         */
        (*Conf).AffixData = palloc0_array::<*const c_char>(naffix as Size);

        curaffix = -1;
        i = 0;
        while i < (*Conf).nspell {
            if i == 0
                || strcmp(
                    (*spell_at(Conf, i)).p.flag,
                    *(*Conf).AffixData.offset(curaffix as isize),
                ) != 0
            {
                curaffix += 1;
                Assert!(curaffix < naffix as c_long);
                *(*Conf).AffixData.offset(curaffix as isize) =
                    cpstrdup(Conf, (*spell_at(Conf, i)).p.flag);
            }

            (*spell_at(Conf, i)).p.d.affix = curaffix as c_int;
            (*spell_at(Conf, i)).p.d.len =
                strlen((&raw const (*spell_at(Conf, i)).word).cast::<c_char>()) as c_int;
            i += 1;
        }

        (*Conf).nAffixData = naffix;
        (*Conf).lenAffixData = (*Conf).nAffixData;
    }

    /* Start build a prefix tree */
    qsort(
        (*Conf).Spell,
        (*Conf).nspell as usize,
        size_of::<*mut SPELL>(),
        cmpspell,
    );
    (*Conf).Dictionary = mkSPNode(Conf, 0, (*Conf).nspell, 0);
}

/* Conf->Affix + i */
#[inline(always)]
unsafe fn affix_at(Conf: *mut IspellDict, i: c_int) -> *mut AFFIX {
    (*Conf).Affix.offset(i as isize)
}

/*
 * Makes a prefix tree for the given level using the repl string of an affix
 * rule. Affixes with empty replace string do not include in the prefix tree.
 * This affixes are included by mkVoidAffix().
 *
 * Conf: current dictionary.
 * low: lower index of the Conf->Affix array.
 * high: upper index of the Conf->Affix array.
 * level: current prefix tree level.
 * type: FF_SUFFIX or FF_PREFIX.
 */
unsafe fn mkANode(
    Conf: *mut IspellDict,
    low: c_int,
    high: c_int,
    level: c_int,
    type_: c_int,
) -> *mut AffixNode {
    let mut i: c_int;
    let mut nchar: c_int = 0;
    let mut lastchar: uint8 = 0;
    let rs: *mut AffixNode;
    let mut data: *mut AffixNodeData;
    let mut lownew: c_int = low;
    let mut naff: c_int;
    let aff: *mut *mut AFFIX;

    i = low;
    while i < high {
        if AFFIX::replen_raw(affix_at(Conf, i)) as c_int > level
            && lastchar != GETCHAR(affix_at(Conf, i), level, type_)
        {
            nchar += 1;
            lastchar = GETCHAR(affix_at(Conf, i), level, type_);
        }
        i += 1;
    }

    if nchar == 0 {
        return null_mut();
    }

    /* the int count is converted to size_t */
    aff = tmpalloc(
        Conf,
        size_of::<*mut AFFIX>().wrapping_mul((high - low + 1) as usize),
    ) as *mut *mut AFFIX;
    naff = 0;

    rs = cpalloc0(
        Conf,
        ANHRDSZ.wrapping_add((nchar as usize).wrapping_mul(size_of::<AffixNodeData>())),
    ) as *mut AffixNode;
    AffixNode::set_length_raw(rs, nchar as uint32);
    data = (&raw mut (*rs).data).cast::<AffixNodeData>();

    lastchar = 0;
    i = low;
    while i < high {
        if AFFIX::replen_raw(affix_at(Conf, i)) as c_int > level {
            if lastchar != GETCHAR(affix_at(Conf, i), level, type_) {
                if lastchar != 0 {
                    /* Next level of the prefix tree */
                    (*data).node = mkANode(Conf, lownew, i, level + 1, type_);
                    if naff != 0 {
                        AffixNodeData::set_naff_raw(data, naff as uint32);
                        (*data).aff =
                            cpalloc(Conf, size_of::<*mut AFFIX>().wrapping_mul(naff as usize))
                                as *mut *mut AFFIX;
                        memcpy(
                            (*data).aff as *mut c_void,
                            aff as *const c_void,
                            size_of::<*mut AFFIX>().wrapping_mul(naff as usize),
                        );
                        naff = 0;
                    }
                    data = data.add(1);
                    lownew = i;
                }
                lastchar = GETCHAR(affix_at(Conf, i), level, type_);
            }
            AffixNodeData::set_val_raw(data, GETCHAR(affix_at(Conf, i), level, type_) as uint32);
            if AFFIX::replen_raw(affix_at(Conf, i)) as c_int == level + 1 {
                /* affix stopped */
                *aff.offset(naff as isize) = affix_at(Conf, i);
                naff += 1;
            }
        }
        i += 1;
    }

    /* Next level of the prefix tree */
    (*data).node = mkANode(Conf, lownew, high, level + 1, type_);
    if naff != 0 {
        AffixNodeData::set_naff_raw(data, naff as uint32);
        (*data).aff =
            cpalloc(Conf, size_of::<*mut AFFIX>().wrapping_mul(naff as usize)) as *mut *mut AFFIX;
        memcpy(
            (*data).aff as *mut c_void,
            aff as *const c_void,
            size_of::<*mut AFFIX>().wrapping_mul(naff as usize),
        );
        /* naff = 0; (a dead store in the C) */
    }

    pfree(aff as *mut c_void);

    rs
}

/*
 * Makes the root void node in the prefix tree. The root void node is created
 * for affixes which have empty replace string ("repl" field).
 */
unsafe fn mkVoidAffix(Conf: *mut IspellDict, issuffix: bool, startsuffix: c_int) {
    let mut i: c_int;
    let mut cnt: c_int = 0;
    let start: c_int = if issuffix { startsuffix } else { 0 };
    let end: c_int = if issuffix {
        (*Conf).naffixes
    } else {
        startsuffix
    };
    let Affix: *mut AffixNode =
        palloc0(ANHRDSZ.wrapping_add(size_of::<AffixNodeData>())) as *mut AffixNode;
    /* Affix->data */
    let data: *mut AffixNodeData = (&raw mut (*Affix).data).cast::<AffixNodeData>();

    AffixNode::set_length_raw(Affix, 1);
    AffixNode::set_isvoid_raw(Affix, 1);

    if issuffix {
        (*data).node = (*Conf).Suffix;
        (*Conf).Suffix = Affix;
    } else {
        (*data).node = (*Conf).Prefix;
        (*Conf).Prefix = Affix;
    }

    /* Count affixes with empty replace string */
    i = start;
    while i < end {
        if AFFIX::replen_raw((*Conf).Affix.offset(i as isize)) as c_int == 0 {
            cnt += 1;
        }
        i += 1;
    }

    /* There is not affixes with empty replace string */
    if cnt == 0 {
        return;
    }

    /* the int count is converted to size_t */
    (*data).aff =
        cpalloc(Conf, size_of::<*mut AFFIX>().wrapping_mul(cnt as usize)) as *mut *mut AFFIX;
    AffixNodeData::set_naff_raw(data, cnt as uint32);

    cnt = 0;
    i = start;
    while i < end {
        if AFFIX::replen_raw((*Conf).Affix.offset(i as isize)) as c_int == 0 {
            *(*data).aff.offset(cnt as isize) = (*Conf).Affix.offset(i as isize);
            cnt += 1;
        }
        i += 1;
    }
}

/*
 * Checks if the affixflag is used by dictionary. Conf->AffixData does not
 * contain affixflag if this flag is not used actually by the .dict file.
 *
 * Conf: current dictionary.
 * affixflag: affix flag.
 *
 * Returns true if the Conf->AffixData array contains affixflag, otherwise
 * returns false.
 */
unsafe fn isAffixInUse(Conf: *mut IspellDict, affixflag: *const c_char) -> bool {
    let mut i: c_int;

    i = 0;
    while i < (*Conf).nAffixData {
        if IsAffixFlagInUse(Conf, i, affixflag) {
            return true;
        }
        i += 1;
    }

    false
}

/*
 * Builds Conf->Prefix and Conf->Suffix trees from the imported affixes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn NISortAffixes(Conf: *mut IspellDict) {
    let mut Affix: *mut AFFIX;
    let mut i: usize;
    let mut ptr: *mut CMPDAffix;
    let mut firstsuffix: c_int = (*Conf).naffixes;

    if (*Conf).naffixes == 0 {
        return;
    }

    /* Store compound affixes in the Conf->CompoundAffix array */
    if (*Conf).naffixes > 1 {
        /* the int count is converted to size_t */
        qsort(
            (*Conf).Affix,
            (*Conf).naffixes as usize,
            size_of::<AFFIX>(),
            cmpaffix,
        );
    }
    /* +1 for terminator */
    ptr = palloc_array::<CMPDAffix>(((*Conf).naffixes + 1) as Size);
    (*Conf).CompoundAffix = ptr;
    (*ptr).affix = core::ptr::null();

    i = 0;
    /* the int is converted to size_t for the comparisons */
    while i < (*Conf).naffixes as usize {
        Affix = (*Conf).Affix.add(i);
        if AFFIX::type__raw(Affix) as c_int == FF_SUFFIX && i < firstsuffix as usize {
            firstsuffix = i as c_int;
        }

        if (AFFIX::flagflags_raw(Affix) as c_int & FF_COMPOUNDFLAG) != 0
            && AFFIX::replen_raw(Affix) as c_int > 0
            && isAffixInUse(Conf, (*Affix).flag)
        {
            let issuffix: bool = AFFIX::type__raw(Affix) as c_int == FF_SUFFIX;

            if ptr == (*Conf).CompoundAffix
                || issuffix != (*ptr.sub(1)).issuffix
                || strbncmp(
                    (*ptr.sub(1)).affix as *const c_uchar,
                    (*Affix).repl as *const c_uchar,
                    (*ptr.sub(1)).len as usize,
                ) != 0
            {
                /* leave only unique and minimal suffixes */
                (*ptr).affix = (*Affix).repl;
                (*ptr).len = AFFIX::replen_raw(Affix) as c_int;
                (*ptr).issuffix = issuffix;
                ptr = ptr.add(1);
            }
        }
        i += 1;
    }
    (*ptr).affix = core::ptr::null();
    /* the ptrdiff_t count is converted to size_t */
    (*Conf).CompoundAffix = repalloc(
        (*Conf).CompoundAffix as *mut c_void,
        size_of::<CMPDAffix>().wrapping_mul((ptr.offset_from((*Conf).CompoundAffix) + 1) as usize),
    ) as *mut CMPDAffix;

    /* Start build a prefix tree */
    (*Conf).Prefix = mkANode(Conf, 0, firstsuffix, 0, FF_PREFIX);
    (*Conf).Suffix = mkANode(Conf, firstsuffix, (*Conf).naffixes, 0, FF_SUFFIX);
    mkVoidAffix(Conf, true, firstsuffix);
    mkVoidAffix(Conf, false, firstsuffix);
}

unsafe fn FindAffixes(
    mut node: *mut AffixNode,
    word: *const c_char,
    wrdlen: c_int,
    level: *mut c_int,
    type_: c_int,
) -> *mut AffixNodeData {
    let mut StopLow: *mut AffixNodeData;
    let mut StopHigh: *mut AffixNodeData;
    let mut StopMiddle: *mut AffixNodeData;
    let mut symbol: uint8;

    if AffixNode::isvoid_raw(node) != 0 {
        /* search void affixes */
        /* node->data */
        let data: *mut AffixNodeData = (&raw mut (*node).data).cast::<AffixNodeData>();

        if AffixNodeData::naff_raw(data) != 0 {
            return data;
        }
        node = (*data).node;
    }

    while !node.is_null() && *level < wrdlen {
        StopLow = (&raw mut (*node).data).cast::<AffixNodeData>();
        StopHigh = StopLow.add(AffixNode::length_raw(node) as c_int as usize);
        while StopLow < StopHigh {
            StopMiddle = StopLow.offset(StopHigh.offset_from(StopLow) >> 1);
            symbol = GETWCHAR(word, wrdlen, *level, type_);

            if AffixNodeData::val_raw(StopMiddle) as c_int == symbol as c_int {
                *level += 1;
                if AffixNodeData::naff_raw(StopMiddle) != 0 {
                    return StopMiddle;
                }
                node = (*StopMiddle).node;
                break;
            } else if (AffixNodeData::val_raw(StopMiddle) as c_int) < symbol as c_int {
                StopLow = StopMiddle.add(1);
            } else {
                StopHigh = StopMiddle;
            }
        }
        if StopLow >= StopHigh {
            break;
        }
    }
    null_mut()
}

/*
 * Checks to see if affix applies to word, transforms word if so.
 * The transformation consists of replacing Affix->replen leading or
 * trailing bytes with the Affix->find string.
 *
 * word: input word
 * len: length of input word
 * Affix: affix to consider
 * flagflags: context flags showing whether we are handling a compound word
 * newword: output buffer (MUST be of length 2 * MAXNORMLEN)
 * baselen: input/output argument
 *
 * If baselen isn't NULL, then *baselen is used to return the length of
 * the non-changed part of the word when applying a suffix, and is used
 * to detect whether the input contained only a prefix and suffix when
 * later applying a prefix.
 *
 * Returns newword on success, or NULL if the affix can't be applied.
 * On success, the modified word is stored into newword.
 */
unsafe fn CheckAffix(
    word: *const c_char,
    len: usize,
    Affix: *mut AFFIX,
    flagflags: c_int,
    newword: *mut c_char,
    baselen: *mut c_int,
) -> *mut c_char {
    let keeplen: usize;
    let findlen: usize;
    /* Affix->flagflags, promoted to int */
    let aflagflags = || -> c_int { AFFIX::flagflags_raw(Affix) as c_int };

    /*
     * Check compound allow flags
     */

    if flagflags == 0 {
        if aflagflags() & FF_COMPOUNDONLY != 0 {
            return null_mut();
        }
    } else if flagflags & FF_COMPOUNDBEGIN != 0 {
        if aflagflags() & FF_COMPOUNDFORBIDFLAG != 0 {
            return null_mut();
        }
        if (aflagflags() & FF_COMPOUNDBEGIN) == 0 && AFFIX::type__raw(Affix) as c_int == FF_SUFFIX {
            return null_mut();
        }
    } else if flagflags & FF_COMPOUNDMIDDLE != 0 {
        if (aflagflags() & FF_COMPOUNDMIDDLE) == 0 || (aflagflags() & FF_COMPOUNDFORBIDFLAG) != 0 {
            return null_mut();
        }
    } else if flagflags & FF_COMPOUNDLAST != 0 {
        if aflagflags() & FF_COMPOUNDFORBIDFLAG != 0 {
            return null_mut();
        }
        if (aflagflags() & FF_COMPOUNDLAST) == 0 && AFFIX::type__raw(Affix) as c_int == FF_PREFIX {
            return null_mut();
        }
    }

    /*
     * Protect against output buffer overrun (len < Affix->replen would be
     * caller error, but check anyway)
     */
    Assert!(len == strlen(word));
    /* the promoted bit-field is converted to size_t */
    if len < AFFIX::replen_raw(Affix) as c_int as usize {
        return null_mut();
    }
    keeplen = len - AFFIX::replen_raw(Affix) as c_int as usize; /* how much of word we will keep */
    findlen = strlen((*Affix).find);
    if keeplen.wrapping_add(findlen) >= (2 * MAXNORMLEN) as usize {
        return null_mut();
    }

    /*
     * make replace pattern of affix
     */
    if AFFIX::type__raw(Affix) as c_int == FF_SUFFIX {
        memcpy(newword as *mut c_void, word as *const c_void, keeplen);
        strcpy(newword.add(keeplen), (*Affix).find);
        if !baselen.is_null() {
            /* store length of non-changed part of word */
            *baselen = keeplen as c_int;
        }
    } else {
        /*
         * if prefix is an all non-changed part's length then all word
         * contains only prefix and suffix, so out
         */
        /* int + size_t is computed in size_t */
        if !baselen.is_null()
            && (*baselen as usize).wrapping_add(findlen)
                <= AFFIX::replen_raw(Affix) as c_int as usize
        {
            return null_mut();
        }
        memcpy(
            newword as *mut c_void,
            (*Affix).find as *const c_void,
            findlen,
        );
        strcpy(
            newword.add(findlen),
            word.offset(AFFIX::replen_raw(Affix) as c_int as isize),
        );
    }

    /*
     * check resulting word
     */
    if AFFIX::issimple_raw(Affix) != 0 {
        return newword;
    } else if AFFIX::isregis_raw(Affix) != 0 {
        if RS_execute(&raw mut (*Affix).reg.regis, newword) {
            return newword;
        }
    } else {
        let data: *mut pg_wchar;
        let data_len: usize;
        let newword_len: c_int;

        /* Convert data string to wide characters */
        newword_len = strlen(newword) as c_int;
        data = palloc_array::<pg_wchar>(newword_len.wrapping_add(1) as Size);
        data_len = pg_mb2wchar_with_len(newword, data, newword_len) as usize;

        if pg_regexec(
            (*Affix).reg.pregex,
            data,
            data_len,
            0,
            null_mut(),
            0,
            null_mut(),
            0,
        ) == REG_OKAY
        {
            pfree(data as *mut c_void);
            return newword;
        }
        pfree(data as *mut c_void);
    }

    null_mut()
}

unsafe fn addToResult(forms: *mut *mut c_char, cur: *mut *mut c_char, word: *mut c_char) -> c_int {
    if cur.offset_from(forms) >= (MAX_NORM - 1) as isize {
        return 0;
    }
    if forms == cur || strcmp(word, *cur.sub(1)) != 0 {
        *cur = pstrdup(word);
        *cur.add(1) = null_mut();
        return 1;
    }

    0
}

unsafe fn NormalizeSubWord(
    Conf: *mut IspellDict,
    word: *const c_char,
    flag: c_int,
) -> *mut *mut c_char {
    let mut suffix: *mut AffixNodeData;
    let mut prefix: *mut AffixNodeData;
    let mut slevel: c_int = 0;
    let mut plevel: c_int;
    let wrdlen: c_int = strlen(word) as c_int;
    let mut swrdlen: c_int;
    let forms: *mut *mut c_char;
    let mut cur: *mut *mut c_char;
    let mut newword: [c_char; (2 * MAXNORMLEN) as usize] = [0; (2 * MAXNORMLEN) as usize];
    let mut pnewword: [c_char; (2 * MAXNORMLEN) as usize] = [0; (2 * MAXNORMLEN) as usize];
    let mut snode: *mut AffixNode = (*Conf).Suffix;
    let mut pnode: *mut AffixNode;
    let mut i: c_int;
    let mut j: c_int;

    if wrdlen > MAXNORMLEN {
        return null_mut();
    }
    forms = palloc_array::<*mut c_char>(MAX_NORM as Size);
    cur = forms;
    *cur = null_mut();

    /* Check that the word itself is normal form */
    if FindWord(Conf, word, VoidString(), flag) != 0 {
        *cur = pstrdup(word);
        cur = cur.add(1);
        *cur = null_mut();
    }

    /* Find all other NORMAL forms of the 'word' (check only prefix) */
    pnode = (*Conf).Prefix;
    plevel = 0;
    while !pnode.is_null() {
        prefix = FindAffixes(pnode, word, wrdlen, &raw mut plevel, FF_PREFIX);
        if prefix.is_null() {
            break;
        }
        j = 0;
        while j < AffixNodeData::naff_raw(prefix) as c_int {
            /* the int length is converted to size_t */
            if !CheckAffix(
                word,
                wrdlen as usize,
                *(*prefix).aff.offset(j as isize),
                flag,
                newword.as_mut_ptr(),
                null_mut(),
            )
            .is_null()
            {
                /* prefix success */
                if FindWord(
                    Conf,
                    newword.as_ptr(),
                    (**(*prefix).aff.offset(j as isize)).flag,
                    flag,
                ) != 0
                {
                    cur = cur.offset(addToResult(forms, cur, newword.as_mut_ptr()) as isize);
                }
            }
            j += 1;
        }
        pnode = (*prefix).node;
    }

    /*
     * Find all other NORMAL forms of the 'word' (check suffix and then
     * prefix)
     */
    while !snode.is_null() {
        let mut baselen: c_int = 0;

        /* find possible suffix */
        suffix = FindAffixes(snode, word, wrdlen, &raw mut slevel, FF_SUFFIX);
        if suffix.is_null() {
            break;
        }
        /* foreach suffix check affix */
        i = 0;
        while i < AffixNodeData::naff_raw(suffix) as c_int {
            if !CheckAffix(
                word,
                wrdlen as usize,
                *(*suffix).aff.offset(i as isize),
                flag,
                newword.as_mut_ptr(),
                &raw mut baselen,
            )
            .is_null()
            {
                /* suffix success */
                if FindWord(
                    Conf,
                    newword.as_ptr(),
                    (**(*suffix).aff.offset(i as isize)).flag,
                    flag,
                ) != 0
                {
                    cur = cur.offset(addToResult(forms, cur, newword.as_mut_ptr()) as isize);
                }

                /* now we will look changed word with prefixes */
                pnode = (*Conf).Prefix;
                plevel = 0;
                swrdlen = strlen(newword.as_ptr()) as c_int;
                while !pnode.is_null() {
                    prefix =
                        FindAffixes(pnode, newword.as_ptr(), swrdlen, &raw mut plevel, FF_PREFIX);
                    if prefix.is_null() {
                        break;
                    }
                    j = 0;
                    while j < AffixNodeData::naff_raw(prefix) as c_int {
                        if !CheckAffix(
                            newword.as_ptr(),
                            swrdlen as usize,
                            *(*prefix).aff.offset(j as isize),
                            flag,
                            pnewword.as_mut_ptr(),
                            &raw mut baselen,
                        )
                        .is_null()
                        {
                            /* prefix success */
                            let ff: *const c_char =
                                if (AFFIX::flagflags_raw(*(*prefix).aff.offset(j as isize))
                                    as c_int
                                    & AFFIX::flagflags_raw(*(*suffix).aff.offset(i as isize))
                                        as c_int
                                    & FF_CROSSPRODUCT)
                                    != 0
                                {
                                    VoidString()
                                } else {
                                    (**(*prefix).aff.offset(j as isize)).flag
                                };

                            if FindWord(Conf, pnewword.as_ptr(), ff, flag) != 0 {
                                cur =
                                    cur.offset(
                                        addToResult(forms, cur, pnewword.as_mut_ptr()) as isize
                                    );
                            }
                        }
                        j += 1;
                    }
                    pnode = (*prefix).node;
                }
            }
            i += 1;
        }

        snode = (*suffix).node;
    }

    if cur == forms {
        pfree(forms as *mut c_void);
        return null_mut();
    }
    forms
}

#[repr(C)]
struct SplitVar {
    nstem: c_int,
    lenstem: c_int,
    stem: *mut *mut c_char,
    next: *mut SplitVar,
}

unsafe fn CheckCompoundAffixes(
    ptr: *mut *mut CMPDAffix,
    word: *const c_char,
    mut len: c_int,
    CheckInPlace: bool,
) -> c_int {
    let issuffix: bool;

    /* in case CompoundAffix is null: */
    if (*ptr).is_null() {
        return -1;
    }

    if CheckInPlace {
        while !(**ptr).affix.is_null() {
            /* the int length is converted to size_t */
            if len > (**ptr).len && strncmp((**ptr).affix, word, (**ptr).len as usize) == 0 {
                len = (**ptr).len;
                issuffix = (**ptr).issuffix;
                *ptr = (*ptr).add(1);
                return if issuffix { len } else { 0 };
            }
            *ptr = (*ptr).add(1);
        }
    } else {
        let mut affbegin: *const c_char;

        while !(**ptr).affix.is_null() {
            if len > (**ptr).len && {
                affbegin = strstr(word, (**ptr).affix);
                !affbegin.is_null()
            } {
                /* int + ptrdiff_t is computed in ptrdiff_t, then converted to int */
                len = ((**ptr).len as isize).wrapping_add(affbegin.offset_from(word)) as c_int;
                issuffix = (**ptr).issuffix;
                *ptr = (*ptr).add(1);
                return if issuffix { len } else { 0 };
            }
            *ptr = (*ptr).add(1);
        }
    }
    -1
}

unsafe fn CopyVar(s: *mut SplitVar, makedup: c_int) -> *mut SplitVar {
    let v: *mut SplitVar = palloc_object::<SplitVar>();

    (*v).next = null_mut();
    if !s.is_null() {
        let mut i: c_int;

        (*v).lenstem = (*s).lenstem;
        (*v).stem = palloc_array::<*mut c_char>((*v).lenstem as Size);
        (*v).nstem = (*s).nstem;
        i = 0;
        while i < (*s).nstem {
            *(*v).stem.offset(i as isize) = if makedup != 0 {
                pstrdup(*(*s).stem.offset(i as isize))
            } else {
                *(*s).stem.offset(i as isize)
            };
            i += 1;
        }
    } else {
        (*v).lenstem = 16;
        (*v).stem = palloc_array::<*mut c_char>((*v).lenstem as Size);
        (*v).nstem = 0;
    }
    v
}

unsafe fn AddStem(v: *mut SplitVar, word: *mut c_char) {
    if (*v).nstem >= (*v).lenstem {
        (*v).lenstem = (*v).lenstem.wrapping_mul(2);
        /* the int count is converted to size_t */
        (*v).stem = repalloc(
            (*v).stem as *mut c_void,
            size_of::<*mut c_char>().wrapping_mul((*v).lenstem as usize),
        ) as *mut *mut c_char;
    }

    *(*v).stem.offset((*v).nstem as isize) = word;
    (*v).nstem += 1;
}

unsafe fn SplitToVariants(
    Conf: *mut IspellDict,
    snode: *mut SPNode,
    orig: *mut SplitVar,
    word: *const c_char,
    wordlen: c_int,
    mut startpos: c_int,
    minpos: c_int,
) -> *mut SplitVar {
    let var: *mut SplitVar;
    let mut StopLow: *mut SPNodeData;
    let mut StopHigh: *mut SPNodeData;
    let mut StopMiddle: *mut SPNodeData = null_mut();
    let mut node: *mut SPNode = if !snode.is_null() {
        snode
    } else {
        (*Conf).Dictionary
    };
    let mut level: c_int = if !snode.is_null() { minpos } else { startpos }; /* recursive
     * minpos==level */
    let mut lenaff: c_int;
    let mut caff: *mut CMPDAffix;
    let notprobed: *mut c_char;
    let mut compoundflag: c_int;

    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    /* the int length is converted to size_t */
    notprobed = palloc(wordlen as Size) as *mut c_char;
    memset(notprobed as *mut c_void, 1, wordlen as usize);
    var = CopyVar(orig, 1);

    /* word[level], as uint8 */
    let wordbyte = |level: c_int| -> uint8 { *(word as *const uint8).offset(level as isize) };

    while level < wordlen {
        /* find word with epenthetic or/and compound affix */
        caff = (*Conf).CompoundAffix;
        loop {
            if !(level > startpos) {
                break;
            }
            lenaff = CheckCompoundAffixes(
                &raw mut caff,
                word.offset(level as isize),
                wordlen - level,
                !node.is_null(),
            );
            if !(lenaff >= 0) {
                break;
            }

            /*
             * there is one of compound affixes, so check word for existings
             */
            let mut buf: [c_char; MAXNORMLEN as usize] = [0; MAXNORMLEN as usize]; /* uninitialized in the C */
            let subres: *mut *mut c_char;

            /* lenaff = level - startpos + lenaff; */
            lenaff += level - startpos;

            if *notprobed.offset((startpos + lenaff - 1) as isize) == 0 {
                continue;
            }

            if level + lenaff - 1 <= minpos {
                continue;
            }

            if lenaff >= MAXNORMLEN {
                continue; /* skip too big value */
            }
            if lenaff > 0 {
                memcpy(
                    buf.as_mut_ptr() as *mut c_void,
                    word.offset(startpos as isize) as *const c_void,
                    lenaff as usize,
                );
            }
            buf[lenaff as usize] = 0;

            if level == 0 {
                compoundflag = FF_COMPOUNDBEGIN;
            } else if level == wordlen - 1 {
                compoundflag = FF_COMPOUNDLAST;
            } else {
                compoundflag = FF_COMPOUNDMIDDLE;
            }
            subres = NormalizeSubWord(Conf, buf.as_ptr(), compoundflag);
            if !subres.is_null() {
                /* Yes, it was a word from dictionary */
                let new: *mut SplitVar = CopyVar(var, 0);
                let mut ptr: *mut SplitVar = var;
                let mut sptr: *mut *mut c_char = subres;

                *notprobed.offset((startpos + lenaff - 1) as isize) = 0;

                while !(*sptr).is_null() {
                    AddStem(new, *sptr);
                    sptr = sptr.add(1);
                }
                pfree(subres as *mut c_void);

                while !(*ptr).next.is_null() {
                    ptr = (*ptr).next;
                }
                (*ptr).next = SplitToVariants(
                    Conf,
                    null_mut(),
                    new,
                    word,
                    wordlen,
                    startpos + lenaff,
                    startpos + lenaff,
                );

                pfree((*new).stem as *mut c_void);
                pfree(new as *mut c_void);
            }
        }

        if node.is_null() {
            break;
        }

        StopLow = (&raw mut (*node).data).cast::<SPNodeData>();
        StopHigh = StopLow.add((*node).length as usize);
        while StopLow < StopHigh {
            StopMiddle = StopLow.offset(StopHigh.offset_from(StopLow) >> 1);
            if SPNodeData::val_raw(StopMiddle) as c_int == wordbyte(level) as c_int {
                break;
            } else if (SPNodeData::val_raw(StopMiddle) as c_int) < wordbyte(level) as c_int {
                StopLow = StopMiddle.add(1);
            } else {
                StopHigh = StopMiddle;
            }
        }

        if StopLow < StopHigh {
            if startpos == 0 {
                compoundflag = FF_COMPOUNDBEGIN;
            } else if level == wordlen - 1 {
                compoundflag = FF_COMPOUNDLAST;
            } else {
                compoundflag = FF_COMPOUNDMIDDLE;
            }

            /* find infinitive */
            if SPNodeData::isword_raw(StopMiddle) != 0
                && (SPNodeData::compoundflag_raw(StopMiddle) as c_int & compoundflag) != 0
                && *notprobed.offset(level as isize) != 0
            {
                /* ok, we found full compoundallowed word */
                if level > minpos {
                    /* and its length more than minimal */
                    if wordlen == level + 1 {
                        /* well, it was last word */
                        AddStem(
                            var,
                            pnstrdup(word.offset(startpos as isize), (wordlen - startpos) as Size),
                        );
                        pfree(notprobed as *mut c_void);
                        return var;
                    } else {
                        /* then we will search more big word at the same point */
                        let mut ptr: *mut SplitVar = var;

                        while !(*ptr).next.is_null() {
                            ptr = (*ptr).next;
                        }
                        (*ptr).next =
                            SplitToVariants(Conf, node, var, word, wordlen, startpos, level);
                        /* we can find next word */
                        level += 1;
                        AddStem(
                            var,
                            pnstrdup(word.offset(startpos as isize), (level - startpos) as Size),
                        );
                        node = (*Conf).Dictionary;
                        startpos = level;
                        continue;
                    }
                }
            }
            node = (*StopMiddle).node;
        } else {
            node = null_mut();
        }
        level += 1;
    }

    AddStem(
        var,
        pnstrdup(word.offset(startpos as isize), (wordlen - startpos) as Size),
    );
    pfree(notprobed as *mut c_void);
    var
}

unsafe fn addNorm(
    lres: *mut *mut TSLexeme,
    lcur: *mut *mut TSLexeme,
    word: *mut c_char,
    flags: c_int,
    NVariant: uint16,
) {
    if (*lres).is_null() {
        *lres = palloc_array::<TSLexeme>(MAX_NORM as Size);
        *lcur = *lres;
    }

    if (*lcur).offset_from(*lres) < (MAX_NORM - 1) as isize {
        (**lcur).lexeme = word;
        /* the int is converted to the uint16 field */
        (**lcur).flags = flags as uint16;
        (**lcur).nvariant = NVariant;
        *lcur = (*lcur).add(1);
        (**lcur).lexeme = null_mut();
    }
}

/*
 * "lcur - lres" in NINormalizeWord, where both may still be NULL (and the
 * difference is then 0): computed on the addresses, as the C compiles it.
 */
#[inline(always)]
fn lexeme_ptrdiff(a: *const TSLexeme, b: *const TSLexeme) -> isize {
    ((a as isize).wrapping_sub(b as isize)) / size_of::<TSLexeme>() as isize
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn NINormalizeWord(
    Conf: *mut IspellDict,
    word: *const c_char,
) -> *mut TSLexeme {
    let res: *mut *mut c_char;
    let mut lcur: *mut TSLexeme = null_mut();
    let mut lres: *mut TSLexeme = null_mut();
    let mut NVariant: uint16 = 1;

    res = NormalizeSubWord(Conf, word, 0);

    if !res.is_null() {
        let mut ptr: *mut *mut c_char = res;

        while !(*ptr).is_null() && lexeme_ptrdiff(lcur, lres) < MAX_NORM as isize {
            /* NVariant++ */
            let nv: uint16 = NVariant;
            NVariant = NVariant.wrapping_add(1);
            addNorm(&raw mut lres, &raw mut lcur, *ptr, 0, nv);
            ptr = ptr.add(1);
        }
        pfree(res as *mut c_void);
    }

    if (*Conf).usecompound {
        let wordlen: c_int = strlen(word) as c_int;
        let mut ptr: *mut SplitVar;
        let mut var: *mut SplitVar =
            SplitToVariants(Conf, null_mut(), null_mut(), word, wordlen, 0, -1);
        let mut i: c_int;

        while !var.is_null() {
            if (*var).nstem > 1 {
                let subres: *mut *mut c_char = NormalizeSubWord(
                    Conf,
                    *(*var).stem.offset(((*var).nstem - 1) as isize),
                    FF_COMPOUNDLAST,
                );

                if !subres.is_null() {
                    let mut subptr: *mut *mut c_char = subres;

                    while !(*subptr).is_null() {
                        i = 0;
                        while i < (*var).nstem - 1 {
                            addNorm(
                                &raw mut lres,
                                &raw mut lcur,
                                if subptr == subres {
                                    *(*var).stem.offset(i as isize)
                                } else {
                                    pstrdup(*(*var).stem.offset(i as isize))
                                },
                                0,
                                NVariant,
                            );
                            i += 1;
                        }

                        addNorm(&raw mut lres, &raw mut lcur, *subptr, 0, NVariant);
                        subptr = subptr.add(1);
                        NVariant = NVariant.wrapping_add(1);
                    }

                    pfree(subres as *mut c_void);
                    *(*var).stem.offset(0) = null_mut();
                    pfree(*(*var).stem.offset(((*var).nstem - 1) as isize) as *mut c_void);
                }
            }

            i = 0;
            while i < (*var).nstem && !(*(*var).stem.offset(i as isize)).is_null() {
                pfree(*(*var).stem.offset(i as isize) as *mut c_void);
                i += 1;
            }
            ptr = (*var).next;
            pfree((*var).stem as *mut c_void);
            pfree(var as *mut c_void);
            var = ptr;
        }
    }

    lres
}
