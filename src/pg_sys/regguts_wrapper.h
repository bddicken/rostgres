/*
 * regguts_wrapper.h
 *	  The regex library's internal header, regex/regguts.h, for bindgen.
 *
 * regguts.h (through regex/regcustom.h) declares "typedef pg_wchar chr;",
 * and utils/fmgrprotos.h declares the SQL function chr().  No C file
 * includes both, but wrapper.h does, and clang rejects the second
 * declaration.  So the typedef is given another name here, for the
 * bindings only: bindgen emits it as pg_regex_chr, and every struct field
 * the C declares as chr has that type.  include/regex/regguts.rs defines
 * chr itself as the same type, pg_wchar.  The macro is removed again at
 * once, so the rename reaches nothing outside regcustom.h and regguts.h.
 *
 * The two headers also define about eighty short macros (UP, CAP, WHITE,
 * FREE, MALLOC, VS, CHR, DISCARD, NOTREACHED...) and replace <assert.h>'s
 * assert with Assert.  They are removed again below, and the system's assert
 * restored, so that no header wrapper.h includes after this one can be
 * rewritten by them.  Bindgen records the value of a macro where it is
 * defined, so the bindings do not change (checked: the generated bindings
 * are byte-identical with and without the #undefs).
 *
 * Neither header has an include guard; this is the only place in pg_sys
 * that includes them.  wrapper.h includes this file; build.rs allowlists
 * src/include, which is where every item emitted from here is declared.
 */
#define chr pg_regex_chr
#include "regex/regguts.h"
#undef chr

#undef ARCBATCHSIZE
#undef BACKR
#undef BRUSE
#undef BSET
#undef CAP
#undef CDEND
#undef CHR
#undef CHRBITS
#undef CHR_IS_IN_RANGE
#undef CHR_MAX
#undef CHR_MIN
#undef CMMAGIC
#undef CNFA_NOPROGRESS
#undef COLMARK
#undef COLORLESS
#undef COMBINE
#undef DIGITVAL
#undef DISCARD
#undef DUPINF
#undef DUPMAX
#undef FDEBUG
#undef FIRSTABSIZE
#undef FIRSTSBSIZE
#undef FREE
#undef FREECOL
#undef FREESTATE
#undef FUNCPTR
#undef GETCOLOR
#undef GUTSMAGIC
#undef HASCANTMATCH
#undef HASLACONS
#undef INTERRUPT
#undef INUSE
#undef ISBSET
#undef LATYPE_AHEAD_NEG
#undef LATYPE_AHEAD_POS
#undef LATYPE_BEHIND_NEG
#undef LATYPE_BEHIND_POS
#undef LATYPE_IS_AHEAD
#undef LATYPE_IS_POS
#undef LMIX
#undef LONGER
#undef MALLOC
#undef MALLOC_ARRAY
#undef MATCHALL
#undef MAXABSIZE
#undef MAXSBSIZE
#undef MAX_COLOR
#undef MAX_SIMPLE_CHR
#undef MDEBUG
#undef MESSY
#undef MIXED
#undef NINLINECDS
#undef NOSUB
#undef NOTREACHED
#undef NULLCNFA
#undef NUM_CCLASSES
#undef PREF
#undef PREF2
#undef PSEUDO
#undef RAINBOW
#undef REALLOC
#undef REALLOC_ARRAY
#undef REG_MAX_COMPILE_SPACE
#undef REMAGIC
#undef SHORTER
#undef SMIX
#undef STACK_TOO_DEEP
#undef STATEBATCHSIZE
#undef UBITS
#undef UNUSEDCOLOR
#undef UP
#undef UPPROP
#undef VS
#undef WHITE
#undef ZAPCNFA
#undef assert
#undef freechain
#undef iscalnum
#undef iscalpha
#undef iscdigit
#undef iscspace
#include <assert.h>
