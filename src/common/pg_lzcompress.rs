/* ----------
 * pg_lzcompress.rs -
 *
 *		This is an implementation of LZ compression for PostgreSQL.
 *		It uses a simple history table and generates 2-3 byte tags
 *		capable of backward copy information for 3-273 bytes with
 *		a max offset of 4095.
 *
 *		Entry routines:
 *
 *			int32
 *			pglz_compress(const char *source, int32 slen, char *dest,
 *						  const PGLZ_Strategy *strategy);
 *
 *				source is the input data to be compressed.
 *
 *				slen is the length of the input data.
 *
 *				dest is the output area for the compressed result.
 *					It must be at least as big as PGLZ_MAX_OUTPUT(slen).
 *
 *				strategy is a pointer to some information controlling
 *					the compression algorithm. If NULL, the compiled
 *					in default strategy is used.
 *
 *				The return value is the number of bytes written in the
 *				buffer dest, or -1 if compression fails; in the latter
 *				case the contents of dest are undefined.
 *
 *			int32
 *			pglz_decompress(const char *source, int32 slen, char *dest,
 *							int32 rawsize, bool check_complete)
 *
 *				source is the compressed input.
 *
 *				slen is the length of the compressed input.
 *
 *				dest is the area where the uncompressed data will be
 *					written to. It is the callers responsibility to
 *					provide enough space.
 *
 *					The data is written to buff exactly as it was handed
 *					to pglz_compress(). No terminating zero byte is added.
 *
 *				rawsize is the length of the uncompressed data.
 *
 *				check_complete is a flag to let us know if -1 should be
 *					returned in cases where we don't reach the end of the
 *					source or dest buffers, or not.  This should be false
 *					if the caller is asking for only a partial result and
 *					true otherwise.
 *
 *				The return value is the number of bytes written in the
 *				buffer dest, or -1 if decompression fails.
 *
 *		The decompression algorithm and internal data format:
 *
 *			It is made with the compressed data itself.
 *
 *			The data representation is easiest explained by describing
 *			the process of decompression.
 *
 *			If compressed_size == rawsize, then the data
 *			is stored uncompressed as plain bytes. Thus, the decompressor
 *			simply copies rawsize bytes to the destination.
 *
 *			Otherwise the first byte tells what to do the next 8 times.
 *			We call this the control byte.
 *
 *			An unset bit in the control byte means, that one uncompressed
 *			byte follows, which is copied from input to output.
 *
 *			A set bit in the control byte means, that a tag of 2-3 bytes
 *			follows. A tag contains information to copy some bytes, that
 *			are already in the output buffer, to the current location in
 *			the output. Let's call the three tag bytes T1, T2 and T3. The
 *			position of the data to copy is coded as an offset from the
 *			actual output position.
 *
 *			The offset is in the upper nibble of T1 and in T2.
 *			The length is in the lower nibble of T1.
 *
 *			So the 16 bits of a 2 byte tag are coded as
 *
 *				7---T1--0  7---T2--0
 *				OOOO LLLL  OOOO OOOO
 *
 *			This limits the offset to 1-4095 (12 bits) and the length
 *			to 3-18 (4 bits) because 3 is always added to it. To emit
 *			a tag of 2 bytes with a length of 2 only saves one control
 *			bit. But we lose one byte in the possible length of a tag.
 *
 *			In the actual implementation, the 2 byte tag's length is
 *			limited to 3-17, because the value 0xF in the length nibble
 *			has special meaning. It means, that the next following
 *			byte (T3) has to be added to the length value of 18. That
 *			makes total limits of 1-4095 for offset and 3-273 for length.
 *
 *			Now that we have successfully decoded a tag. We simply copy
 *			the output that occurred <offset> bytes back to the current
 *			output location in the specified <length>. Thus, a
 *			sequence of 200 spaces (think about bpchar fields) could be
 *			coded in 4 bytes. One literal space and a three byte tag to
 *			copy 199 bytes with a -1 offset. Whow - that's a compression
 *			rate of 98%! Well, the implementation needs to save the
 *			original data size too, so we need another 4 bytes for it
 *			and end up with a total compression rate of 96%, what's still
 *			worth a Whow.
 *
 *		The compression algorithm
 *
 *			The following uses numbers used in the default strategy.
 *
 *			The compressor works best for attributes of a size between
 *			1K and 1M. For smaller items there's not that much chance of
 *			redundancy in the character sequence (except for large areas
 *			of identical bytes like trailing spaces) and for bigger ones
 *			our 4K maximum look-back distance is too small.
 *
 *			The compressor creates a table for lists of positions.
 *			For each input position (except the last 3), a hash key is
 *			built from the 4 next input bytes and the position remembered
 *			in the appropriate list. Thus, the table points to linked
 *			lists of likely to be at least in the first 4 characters
 *			matching strings. This is done on the fly while the input
 *			is compressed into the output area.  Table entries are only
 *			kept for the last 4096 input positions, since we cannot use
 *			back-pointers larger than that anyway.  The size of the hash
 *			table is chosen based on the size of the input - a larger table
 *			has a larger startup cost, as it needs to be initialized to
 *			zero, but reduces the number of hash collisions on long inputs.
 *
 *			For each byte in the input, its hash key (built from this
 *			byte and the next 3) is used to find the appropriate list
 *			in the table. The lists remember the positions of all bytes
 *			that had the same hash key in the past in increasing backward
 *			offset order. Now for all entries in the used lists, the
 *			match length is computed by comparing the characters from the
 *			entries position with the characters from the actual input
 *			position.
 *
 *			The compressor starts with a so called "good_match" of 128.
 *			It is a "prefer speed against compression ratio" optimizer.
 *			So if the first entry looked at already has 128 or more
 *			matching characters, the lookup stops and that position is
 *			used for the next tag in the output.
 *
 *			For each subsequent entry in the history list, the "good_match"
 *			is lowered by 10%. So the compressor will be more happy with
 *			short matches the further it has to go back in the history.
 *			Another "speed against ratio" preference characteristic of
 *			the algorithm.
 *
 *			Thus there are 3 stop conditions for the lookup of matches:
 *
 *				- a match >= good_match is found
 *				- there are no more history entries to look at
 *				- the next history entry is already too far back
 *				  to be coded into a tag.
 *
 *			Finally the match algorithm checks that at least a match
 *			of 3 or more bytes has been found, because that is the smallest
 *			amount of copy information to code into a tag. If so, a tag
 *			is omitted and all the input bytes covered by that are just
 *			scanned for the history add's, otherwise a literal character
 *			is omitted and only his history entry added.
 *
 *		Acknowledgments:
 *
 *			Many thanks to Adisak Pochanayon, who's article about SLZ
 *			inspired me to write the PostgreSQL compression this way.
 *
 *			Jan Wieck
 *
 * Copyright (c) 1999-2026, PostgreSQL Global Development Group
 *
 * src/common/pg_lzcompress.rs
 *
 * Ported from pg_lzcompress.c.  The C file stays in the tree for the
 * frontend programs that compile it (port/DECISIONS.md, 3); the server
 * links this port.
 *
 * Port notes.
 *
 * The file's macros (pglz_hist_idx, pglz_hist_add, pglz_out_ctrl,
 * pglz_out_literal, pglz_out_tag) are private functions with the C's
 * expressions; those that assign to their arguments (the history position
 * and recycle flag, the control pointer, byte and bit, the output pointer)
 * take the addresses of the caller's locals.  The C evaluates a macro
 * argument as often as the body names it; every argument passed is a local
 * variable that the body does not change before the last use, so the
 * single evaluation of a function call reads the same values.
 *
 * pglz_hist_idx reads the input as `char`, as the C does: on a platform
 * where char is signed (arm64 macOS, x86-64) a byte of 0x80 or above hashes
 * as a negative int, on one where it is unsigned (arm64 Linux) as a
 * positive one.  The hash only chooses the history list, so the compressed
 * bytes can differ between the two kinds of platform, in C as here.
 *
 * The history tables are file-level statics, as in the C, and keep what
 * earlier calls left in them; nothing reads an entry before this call has
 * written it, except entry 0 (INVALID_ENTRY), whose prev field the C writes
 * and never reads.
 *
 * Pointers one past the end of an argument (source + slen, dest +
 * rawsize, sp + 2) are computed with wrapping arithmetic: for the
 * arguments the C defines the results are the C's, without Rust's
 * in-bounds requirement on the intermediate pointer.
 * ----------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::size_of;
use core::ptr::{null, null_mut};

use pg_sys::libc::{INT_MAX, memcmp, memcpy, memset};
use pg_sys::*;

pg_check_decl!(pglz_compress(_, _, _, _));
pg_check_decl!(pglz_decompress(_, _, _, _, _));
pg_check_decl!(pglz_maximum_compressed_size(_, _));

/* ----------
 * Local definitions
 * ----------
 */
const PGLZ_MAX_HISTORY_LISTS: c_int = 8192; /* must be power of 2 */
const PGLZ_HISTORY_SIZE: c_int = 4096;
const PGLZ_MAX_MATCH: c_int = 273;

/* ----------
 * PGLZ_HistEntry -
 *
 *		Linked list for the backward history lookup
 *
 * All the entries sharing a hash key are linked in a doubly linked list.
 * This makes it easy to remove an entry when it's time to recycle it
 * (because it's more than 4K positions old).
 * ----------
 */
#[repr(C)]
struct PGLZ_HistEntry {
    next: *mut PGLZ_HistEntry, /* links for my hash key's list */
    prev: *mut PGLZ_HistEntry,
    hindex: c_int,      /* my current hash key */
    pos: *const c_char, /* my input position */
}

/* ----------
 * The provided standard strategies
 * ----------
 */
static strategy_default_data: PGLZ_Strategy = PGLZ_Strategy {
    min_input_size: 32, /* Data chunks less than 32 bytes are not
                         * compressed */
    max_input_size: INT_MAX, /* No upper limit on what we'll try to
                              * compress */
    min_comp_rate: 25,      /* Require 25% compression rate, or not worth
                             * it */
    first_success_by: 1024, /* Give up if no compression in the first 1KB */
    match_size_good: 128,   /* Stop history lookup if a match of 128 bytes
                             * is found */
    match_size_drop: 10, /* Lower good match size by 10% at every loop
                          * iteration */
};
/* const PGLZ_Strategy *const: the pointer is the whole object */
#[unsafe(no_mangle)]
pub static PGLZ_strategy_default: StaticConst<*const PGLZ_Strategy> =
    StaticConst(&strategy_default_data as *const PGLZ_Strategy);

static strategy_always_data: PGLZ_Strategy = PGLZ_Strategy {
    min_input_size: 0, /* Chunks of any size are compressed */
    max_input_size: INT_MAX,
    min_comp_rate: 0,          /* It's enough to save one single byte */
    first_success_by: INT_MAX, /* Never give up early */
    match_size_good: 128,      /* Stop history lookup if a match of 128 bytes
                                * is found */
    match_size_drop: 6, /* Look harder for a good match */
};
#[unsafe(no_mangle)]
pub static PGLZ_strategy_always: StaticConst<*const PGLZ_Strategy> =
    StaticConst(&strategy_always_data as *const PGLZ_Strategy);

/* each definition has the type common/pg_lzcompress.h declares */
const _: () = {
    #[allow(dead_code)]
    unsafe fn check() {
        let _: [*const *const PGLZ_Strategy; 2] = [
            &raw const pg_sys::PGLZ_strategy_default,
            &raw const PGLZ_strategy_default.0,
        ];
        let _: [*const *const PGLZ_Strategy; 2] = [
            &raw const pg_sys::PGLZ_strategy_always,
            &raw const PGLZ_strategy_always.0,
        ];
    }
};

/* ----------
 * Statically allocated work arrays for history
 * ----------
 */
static mut hist_start: [int16; PGLZ_MAX_HISTORY_LISTS as usize] =
    [0; PGLZ_MAX_HISTORY_LISTS as usize];
/* a static without an initializer: zero */
const HIST_ENTRY_ZERO: PGLZ_HistEntry = PGLZ_HistEntry {
    next: null_mut(),
    prev: null_mut(),
    hindex: 0,
    pos: null(),
};
static mut hist_entries: [PGLZ_HistEntry; PGLZ_HISTORY_SIZE as usize + 1] =
    [HIST_ENTRY_ZERO; PGLZ_HISTORY_SIZE as usize + 1];

/*
 * Element 0 in hist_entries is unused, and means 'invalid'. Likewise,
 * INVALID_ENTRY_PTR in next/prev pointers mean 'invalid'.
 */
const INVALID_ENTRY: int16 = 0;
/* #define INVALID_ENTRY_PTR (&hist_entries[INVALID_ENTRY]) */
#[inline(always)]
unsafe fn INVALID_ENTRY_PTR() -> *mut PGLZ_HistEntry {
    (&raw mut hist_entries)
        .cast::<PGLZ_HistEntry>()
        .offset(INVALID_ENTRY as isize)
}

/* ----------
 * pglz_hist_idx -
 *
 *		Computes the history table slot for the lookup by the next 4
 *		characters in the input.
 *
 * NB: because we use the next 4 characters, we are not guaranteed to
 * find 3-character matches; they very possibly will be in the wrong
 * hash list.  This seems an acceptable tradeoff for spreading out the
 * hash keys more.
 * ----------
 */
/*
 * The chars are promoted to int (signed or not as char is on the platform)
 * and shifted in int; Rust's << on a negative i32 gives the same bits as
 * the compiled C.  `_e - _s` is a ptrdiff_t compared with the int 4.
 */
#[inline(always)]
unsafe fn pglz_hist_idx(_s: *const c_char, _e: *const c_char, _mask: c_int) -> c_int {
    (if _e.offset_from(_s) < 4 {
        *_s.add(0) as c_int
    } else {
        ((*_s.add(0) as c_int) << 6)
            ^ ((*_s.add(1) as c_int) << 4)
            ^ ((*_s.add(2) as c_int) << 2)
            ^ (*_s.add(3) as c_int)
    }) & _mask
}

/* ----------
 * pglz_hist_add -
 *
 *		Adds a new entry to the history table.
 *
 * If _recycle is true, then we are recycling a previously used entry,
 * and must first delink it from its old hashcode's linked list.
 *
 * NOTE: beware of multiple evaluations of macro's arguments, and note that
 * _hn and _recycle are modified in the macro.
 * ----------
 */
/*
 * `__myhe->next - (_he)` is a ptrdiff_t (an entry number, 0 to 4096)
 * stored into the int16 slot; `*__myhsp = _hn` stores the int (1 to 4096)
 * there.
 */
#[inline(always)]
#[allow(clippy::int_plus_one)] /* the C's ">= PGLZ_HISTORY_SIZE + 1" */
unsafe fn pglz_hist_add(
    _hs: *mut int16,
    _he: *mut PGLZ_HistEntry,
    _hn: *mut c_int,
    _recycle: *mut bool,
    _s: *const c_char,
    _e: *const c_char,
    _mask: c_int,
) {
    let __hindex: c_int = pglz_hist_idx(_s, _e, _mask);
    let __myhsp: *mut int16 = _hs.offset(__hindex as isize);
    let __myhe: *mut PGLZ_HistEntry = _he.offset(*_hn as isize);

    if *_recycle {
        if (*__myhe).prev.is_null() {
            *_hs.offset((*__myhe).hindex as isize) = (*__myhe).next.offset_from(_he) as int16;
        } else {
            (*(*__myhe).prev).next = (*__myhe).next;
        }
        if !(*__myhe).next.is_null() {
            (*(*__myhe).next).prev = (*__myhe).prev;
        }
    }
    (*__myhe).next = _he.offset(*__myhsp as isize);
    (*__myhe).prev = null_mut();
    (*__myhe).hindex = __hindex;
    (*__myhe).pos = _s;
    /* If there was an existing entry in this hash slot, link */
    /* this new entry to it. However, the 0th entry in the */
    /* entries table is unused, so we can freely scribble on it. */
    /* So don't bother checking if the slot was used - we'll */
    /* scribble on the unused entry if it was not, but that's */
    /* harmless. Avoiding the branch in this critical path */
    /* speeds this up a little bit. */
    /* if (*__myhsp != INVALID_ENTRY) */
    (*_he.offset(*__myhsp as isize)).prev = __myhe;
    *__myhsp = *_hn as int16;
    /* ++(_hn): at most PGLZ_HISTORY_SIZE + 1 */
    *_hn += 1;
    if *_hn >= PGLZ_HISTORY_SIZE + 1 {
        *_hn = 1;
        *_recycle = true;
    }
}

/* ----------
 * pglz_out_ctrl -
 *
 *		Outputs the last and allocates a new control byte if needed.
 * ----------
 */
#[inline(always)]
#[allow(clippy::identity_op)] /* the C's "& 0xff" on the unsigned char */
unsafe fn pglz_out_ctrl(
    __ctrlp: *mut *mut c_uchar,
    __ctrlb: *mut c_uchar,
    __ctrl: *mut c_uchar,
    __buf: *mut *mut c_uchar,
) {
    if (*__ctrl & 0xff) == 0 {
        **__ctrlp = *__ctrlb;
        /* __ctrlp = (__buf)++; */
        *__ctrlp = *__buf;
        *__buf = (*__buf).add(1);
        *__ctrlb = 0;
        *__ctrl = 1;
    }
}

/* ----------
 * pglz_out_literal -
 *
 *		Outputs a literal byte to the destination buffer including the
 *		appropriate control bit.
 * ----------
 */
/* `_ctrl <<= 1` drops the high bit, as the C's store into the unsigned char does */
#[inline(always)]
unsafe fn pglz_out_literal(
    _ctrlp: *mut *mut c_uchar,
    _ctrlb: *mut c_uchar,
    _ctrl: *mut c_uchar,
    _buf: *mut *mut c_uchar,
    _byte: c_char,
) {
    pglz_out_ctrl(_ctrlp, _ctrlb, _ctrl, _buf);
    /* *(_buf)++ = (unsigned char)(_byte); */
    **_buf = _byte as c_uchar;
    *_buf = (*_buf).add(1);
    *_ctrl <<= 1;
}

/* ----------
 * pglz_out_tag -
 *
 *		Outputs a backward reference tag of 2-4 bytes (depending on
 *		offset and length) to the destination buffer including the
 *		appropriate control bit.
 * ----------
 */
/* _len is 3 to 273 and _off 1 to 4094 (pglz_find_match); int arithmetic */
#[inline(always)]
unsafe fn pglz_out_tag(
    _ctrlp: *mut *mut c_uchar,
    _ctrlb: *mut c_uchar,
    _ctrl: *mut c_uchar,
    _buf: *mut *mut c_uchar,
    _len: int32,
    _off: int32,
) {
    pglz_out_ctrl(_ctrlp, _ctrlb, _ctrl, _buf);
    *_ctrlb |= *_ctrl;
    *_ctrl <<= 1;
    if _len > 17 {
        *(*_buf).add(0) = (((_off & 0xf00) >> 4) | 0x0f) as c_uchar;
        *(*_buf).add(1) = (_off & 0xff) as c_uchar;
        *(*_buf).add(2) = (_len - 18) as c_uchar;
        *_buf = (*_buf).add(3);
    } else {
        *(*_buf).add(0) = (((_off & 0xf00) >> 4) | (_len - 3)) as c_uchar;
        *(*_buf).add(1) = (_off & 0xff) as c_uchar;
        *_buf = (*_buf).add(2);
    }
}

/* ----------
 * pglz_find_match -
 *
 *		Lookup the history table if the actual input stream matches
 *		another sequence of characters, starting somewhere earlier
 *		in the input buffer.
 * ----------
 */
/*
 * `ip - hp` is a ptrdiff_t stored into the int32 (a history entry is at
 * most 4096 positions back); `len` (at most 273) is converted to size_t for
 * memcmp(); `good_match * good_drop` is at most 273 * 100.
 */
#[inline(always)]
#[allow(clippy::too_many_arguments)]
unsafe fn pglz_find_match(
    hstart: *mut int16,
    input: *const c_char,
    end: *const c_char,
    lenp: *mut c_int,
    offp: *mut c_int,
    mut good_match: c_int,
    good_drop: c_int,
    mask: c_int,
) -> c_int {
    let mut hent: *mut PGLZ_HistEntry;
    let hentno: int16;
    let mut len: int32 = 0;
    let mut off: int32 = 0;

    /*
     * Traverse the linked history list until a good enough match is found.
     */
    hentno = *hstart.offset(pglz_hist_idx(input, end, mask) as isize);
    hent = (&raw mut hist_entries)
        .cast::<PGLZ_HistEntry>()
        .offset(hentno as isize);
    while hent != INVALID_ENTRY_PTR() {
        let mut ip: *const c_char = input;
        let mut hp: *const c_char = (*hent).pos;
        let thisoff: int32;
        let mut thislen: int32;

        /*
         * Stop if the offset does not fit into our tag anymore.
         */
        thisoff = ip.offset_from(hp) as int32;
        if thisoff >= 0x0fff {
            break;
        }

        /*
         * Determine length of match. A better match must be larger than the
         * best so far. And if we already have a match of 16 or more bytes,
         * it's worth the call overhead to use memcmp() to check if this match
         * is equal for the same size. After that we must fallback to
         * character by character comparison to know the exact position where
         * the diff occurred.
         */
        thislen = 0;
        if len >= 16 {
            if memcmp(ip as *const c_void, hp as *const c_void, len as usize) == 0 {
                thislen = len;
                ip = ip.offset(len as isize);
                hp = hp.offset(len as isize);
                while ip < end && *ip == *hp && thislen < PGLZ_MAX_MATCH {
                    thislen += 1;
                    ip = ip.add(1);
                    hp = hp.add(1);
                }
            }
        } else {
            while ip < end && *ip == *hp && thislen < PGLZ_MAX_MATCH {
                thislen += 1;
                ip = ip.add(1);
                hp = hp.add(1);
            }
        }

        /*
         * Remember this match as the best (if it is)
         */
        if thislen > len {
            len = thislen;
            off = thisoff;
        }

        /*
         * Advance to the next history entry
         */
        hent = (*hent).next;

        /*
         * Be happy with lesser good matches the more entries we visited. But
         * no point in doing calculation if we're at end of list.
         */
        if hent != INVALID_ENTRY_PTR() {
            if len >= good_match {
                break;
            }
            good_match -= (good_match * good_drop) / 100;
        }
    }

    /*
     * Return match information only if it results at least in one byte
     * reduction.
     */
    if len > 2 {
        *lenp = len;
        *offp = off;
        return 1;
    }

    0
}

/* ----------
 * pglz_compress -
 *
 *		Compresses source into dest using strategy. Returns the number of
 *		bytes written in buffer dest, or -1 if compression fails.
 * ----------
 */
/*
 * `bp - bstart` is a ptrdiff_t, compared with the int32s in ptrdiff_t and
 * stored into the int32 result_size.  The strategy's fields may hold any
 * int (a caller's own strategy), so the arithmetic on slen and need_rate
 * wraps as the C's does under -fwrapv.
 */
#[unsafe(no_mangle)]
#[allow(clippy::manual_clamp)] /* the C's if/else if limits */
pub unsafe extern "C" fn pglz_compress(
    source: *const c_char,
    slen: int32,
    dest: *mut c_char,
    mut strategy: *const PGLZ_Strategy,
) -> int32 {
    let mut bp: *mut c_uchar = dest as *mut c_uchar;
    let bstart: *mut c_uchar = bp;
    let mut hist_next: c_int = 1;
    let mut hist_recycle: bool = false;
    let mut dp: *const c_char = source;
    let dend: *const c_char = source.wrapping_offset(slen as isize);
    let mut ctrl_dummy: c_uchar = 0;
    let mut ctrlp: *mut c_uchar = &raw mut ctrl_dummy;
    let mut ctrlb: c_uchar = 0;
    let mut ctrl: c_uchar = 0;
    let mut found_match: bool = false;
    /* set by pglz_find_match before every use; uninitialized in the C */
    let mut match_len: int32 = 0;
    let mut match_off: int32 = 0;
    let mut good_match: int32;
    let mut good_drop: int32;
    let result_size: int32;
    let result_max: int32;
    let mut need_rate: int32;
    let hashsz: c_int;
    let mask: c_int;

    /*
     * Our fallback strategy is the default.
     */
    if strategy.is_null() {
        strategy = PGLZ_strategy_default.0;
    }

    /*
     * If the strategy forbids compression (at all or if source chunk size out
     * of range), fail.
     */
    if (*strategy).match_size_good <= 0
        || slen < (*strategy).min_input_size
        || slen > (*strategy).max_input_size
    {
        return -1;
    }

    /*
     * Limit the match parameters to the supported range.
     */
    good_match = (*strategy).match_size_good;
    if good_match > PGLZ_MAX_MATCH {
        good_match = PGLZ_MAX_MATCH;
    } else if good_match < 17 {
        good_match = 17;
    }

    good_drop = (*strategy).match_size_drop;
    if good_drop < 0 {
        good_drop = 0;
    } else if good_drop > 100 {
        good_drop = 100;
    }

    need_rate = (*strategy).min_comp_rate;
    if need_rate < 0 {
        need_rate = 0;
    } else if need_rate > 99 {
        need_rate = 99;
    }

    /*
     * Compute the maximum result size allowed by the strategy, namely the
     * input size minus the minimum wanted compression rate.  This had better
     * be <= slen, else we might overrun the provided output buffer.
     */
    if slen > (INT_MAX / 100) {
        /* Approximate to avoid overflow */
        result_max = (slen / 100).wrapping_mul(100 - need_rate);
    } else {
        result_max = slen.wrapping_mul(100 - need_rate) / 100;
    }

    /*
     * Experiments suggest that these hash sizes work pretty well. A large
     * hash table minimizes collision, but has a higher startup cost. For a
     * small input, the startup cost dominates. The table size must be a power
     * of two.
     */
    if slen < 128 {
        hashsz = 512;
    } else if slen < 256 {
        hashsz = 1024;
    } else if slen < 512 {
        hashsz = 2048;
    } else if slen < 1024 {
        hashsz = 4096;
    } else {
        hashsz = 8192;
    }
    mask = hashsz - 1;

    /*
     * Initialize the history lists to empty.  We do not need to zero the
     * hist_entries[] array; its entries are initialized as they are used.
     */
    memset(
        (&raw mut hist_start) as *mut c_void,
        0,
        (hashsz as usize).wrapping_mul(size_of::<int16>()),
    );

    /*
     * Compress the source directly into the output buffer.
     */
    while dp < dend {
        /*
         * If we already exceeded the maximum result size, fail.
         *
         * We check once per loop; since the loop body could emit as many as 4
         * bytes (a control byte and 3-byte tag), PGLZ_MAX_OUTPUT() had better
         * allow 4 slop bytes.
         */
        if bp.offset_from(bstart) >= result_max as isize {
            return -1;
        }

        /*
         * If we've emitted more than first_success_by bytes without finding
         * anything compressible at all, fail.  This lets us fall out
         * reasonably quickly when looking at incompressible input (such as
         * pre-compressed data).
         */
        if !found_match && bp.offset_from(bstart) >= (*strategy).first_success_by as isize {
            return -1;
        }

        /*
         * Try to find a match in the history
         */
        if pglz_find_match(
            (&raw mut hist_start).cast::<int16>(),
            dp,
            dend,
            &raw mut match_len,
            &raw mut match_off,
            good_match,
            good_drop,
            mask,
        ) != 0
        {
            /*
             * Create the tag and add history entries for all matched
             * characters.
             */
            pglz_out_tag(
                &raw mut ctrlp,
                &raw mut ctrlb,
                &raw mut ctrl,
                &raw mut bp,
                match_len,
                match_off,
            );
            /*
             * while (match_len--): match_len is 3 to 273 here, and is not
             * read after the loop before pglz_find_match sets it again.
             */
            while match_len != 0 {
                match_len -= 1;
                pglz_hist_add(
                    (&raw mut hist_start).cast::<int16>(),
                    (&raw mut hist_entries).cast::<PGLZ_HistEntry>(),
                    &raw mut hist_next,
                    &raw mut hist_recycle,
                    dp,
                    dend,
                    mask,
                );
                dp = dp.add(1); /* Do not do this ++ in the line above! */
                /* The macro would do it four times - Jan.  */
            }
            found_match = true;
        } else {
            /*
             * No match found. Copy one literal byte.
             */
            pglz_out_literal(
                &raw mut ctrlp,
                &raw mut ctrlb,
                &raw mut ctrl,
                &raw mut bp,
                *dp,
            );
            pglz_hist_add(
                (&raw mut hist_start).cast::<int16>(),
                (&raw mut hist_entries).cast::<PGLZ_HistEntry>(),
                &raw mut hist_next,
                &raw mut hist_recycle,
                dp,
                dend,
                mask,
            );
            dp = dp.add(1); /* Do not do this ++ in the line above! */
            /* The macro would do it four times - Jan.  */
        }
    }

    /*
     * Write out the last control byte and check that we haven't overrun the
     * output size allowed by the strategy.
     */
    *ctrlp = ctrlb;
    result_size = bp.offset_from(bstart) as int32;
    if result_size >= result_max {
        return -1;
    }

    /* success */
    result_size
}

/* ----------
 * pglz_decompress -
 *
 *		Decompresses source into dest. Returns the number of bytes
 *		decompressed into the destination buffer, or -1 if the
 *		compressed data is corrupted.
 *
 *		If check_complete is true, the data is considered corrupted
 *		if we don't exactly fill the destination buffer.  Callers that
 *		are extracting a slice typically can't apply this check.
 * ----------
 */
/*
 * The pointer differences are ptrdiff_ts: `off > (dp - dest)` compares in
 * ptrdiff_t, `Min(len, destend - dp)` chooses in ptrdiff_t and stores into
 * the int32, the result is stored into the int32 return.  len is at most
 * 273 + 255 and off at most 4095, so their arithmetic is plain.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pglz_decompress(
    source: *const c_char,
    slen: int32,
    dest: *mut c_char,
    rawsize: int32,
    check_complete: bool,
) -> int32 {
    let mut sp: *const c_uchar;
    let srcend: *const c_uchar;
    let mut dp: *mut c_uchar;
    let destend: *mut c_uchar;

    sp = source as *const c_uchar;
    srcend = (source as *const c_uchar).wrapping_offset(slen as isize);
    dp = dest as *mut c_uchar;
    destend = dp.wrapping_offset(rawsize as isize);

    while sp < srcend && dp < destend {
        /*
         * Read one control byte and process the next 8 items (or as many as
         * remain in the compressed input).
         */
        let mut ctrl: c_uchar = *sp;
        sp = sp.add(1);
        let mut ctrlc: c_int;

        ctrlc = 0;
        while ctrlc < 8 && sp < srcend && dp < destend {
            if ctrl & 1 != 0 {
                /*
                 * Set control bit means we must read a match tag. The match
                 * is coded with two bytes. First byte uses lower nibble to
                 * code length - 3. Higher nibble contains upper 4 bits of the
                 * offset. The next following byte contains the lower 8 bits
                 * of the offset. If the length is coded as 18, another
                 * extension tag byte tells how much longer the match really
                 * was (0-255).
                 */
                let mut len: int32;
                let mut off: int32;

                /*
                 * A match tag is at least 2 bytes; if the length nibble is
                 * 0x0f the tag is 3 bytes (extended length).  Verify we have
                 * enough source data before reading them.
                 */
                if unlikely(sp.wrapping_add(2) > srcend) {
                    return -1;
                }

                len = (*sp.add(0) & 0x0f) as int32 + 3;
                off = (((*sp.add(0) & 0xf0) as int32) << 4) | *sp.add(1) as int32;
                sp = sp.add(2);
                if len == 18 {
                    if unlikely(sp >= srcend) {
                        return -1;
                    }
                    len += *sp as int32;
                    sp = sp.add(1);
                }

                /*
                 * Check for corrupt data: if we obtained off = 0, or if off
                 * is more than the distance back to the buffer start, we have
                 * problems.  (We must check for off = 0, else we risk an
                 * infinite loop below in the face of corrupt data. Likewise,
                 * the upper limit on off prevents accessing outside the
                 * buffer boundaries.)
                 */
                if unlikely(off == 0 || off as isize > dp.offset_from(dest as *mut c_uchar)) {
                    return -1;
                }

                /*
                 * Don't emit more data than requested.
                 */
                /* len = Min(len, destend - dp); */
                len = (if (len as isize) < destend.offset_from(dp) {
                    len as isize
                } else {
                    destend.offset_from(dp)
                }) as int32;

                /*
                 * Now we copy the bytes specified by the tag from OUTPUT to
                 * OUTPUT (copy len bytes from dp - off to dp).  The copied
                 * areas could overlap, so to avoid undefined behavior in
                 * memcpy(), be careful to copy only non-overlapping regions.
                 *
                 * Note that we cannot use memmove() instead, since while its
                 * behavior is well-defined, it's also not what we want.
                 */
                while off < len {
                    /*
                     * We can safely copy "off" bytes since that clearly
                     * results in non-overlapping source and destination.
                     */
                    memcpy(
                        dp as *mut c_void,
                        dp.offset(-(off as isize)) as *const c_void,
                        off as usize,
                    );
                    len -= off;
                    dp = dp.offset(off as isize);

                    /*----------
                     * This bit is less obvious: we can double "off" after
                     * each such step.  Consider this raw input:
                     *		112341234123412341234
                     * This will be encoded as 5 literal bytes "11234" and
                     * then a match tag with length 16 and offset 4.  After
                     * memcpy'ing the first 4 bytes, we will have emitted
                     *		112341234
                     * so we can double "off" to 8, then after the next step
                     * we have emitted
                     *		11234123412341234
                     * Then we can double "off" again, after which it is more
                     * than the remaining "len" so we fall out of this loop
                     * and finish with a non-overlapping copy of the
                     * remainder.  In general, a match tag with off < len
                     * implies that the decoded data has a repeat length of
                     * "off".  We can handle 1, 2, 4, etc repetitions of the
                     * repeated string per memcpy until we get to a situation
                     * where the final copy step is non-overlapping.
                     *
                     * (Another way to understand this is that we are keeping
                     * the copy source point dp - off the same throughout.)
                     *----------
                     */
                    off += off;
                }
                memcpy(
                    dp as *mut c_void,
                    dp.offset(-(off as isize)) as *const c_void,
                    len as usize,
                );
                dp = dp.offset(len as isize);
            } else {
                /*
                 * An unset control bit means LITERAL BYTE. So we just copy
                 * one from INPUT to OUTPUT.
                 */
                *dp = *sp;
                dp = dp.add(1);
                sp = sp.add(1);
            }

            /*
             * Advance the control bit
             */
            ctrl >>= 1;
            ctrlc += 1;
        }
    }

    /*
     * If requested, check we decompressed the right amount.
     */
    if check_complete && (dp != destend || sp != srcend) {
        return -1;
    }

    /*
     * That's it.
     */
    (dp as *mut c_char).offset_from(dest) as int32
}

/* ----------
 * pglz_maximum_compressed_size -
 *
 *		Calculate the maximum compressed size for a given amount of raw data.
 *		Return the maximum size, or total compressed size if maximum size is
 *		larger than total compressed size.
 *
 * We can't use PGLZ_MAX_OUTPUT for this purpose, because that's used to size
 * the compression buffer (and abort the compression). It does not really say
 * what's the maximum compressed size for an input of a given length, and it
 * may happen that while the whole value is compressible (and thus fits into
 * PGLZ_MAX_OUTPUT nicely), the prefix is not compressible at all.
 * ----------
 */
/* int64 arithmetic on an int32: cannot overflow */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pglz_maximum_compressed_size(
    rawsize: int32,
    total_compressed_size: int32,
) -> int32 {
    let mut compressed_size: int64;

    /*
     * pglz uses one control bit per byte, so if the entire desired prefix is
     * represented as literal bytes, we'll need (rawsize * 9) bits.  We care
     * about bytes though, so be sure to round up not down.
     *
     * Use int64 here to prevent overflow during calculation.
     */
    compressed_size = (rawsize as int64 * 9 + 7) / 8;

    /*
     * The above fails to account for a corner case: we could have compressed
     * data that starts with N-1 or N-2 literal bytes and then has a match tag
     * of 2 or 3 bytes.  It's therefore possible that we need to fetch 1 or 2
     * more bytes in order to have the whole match tag.  (Match tags earlier
     * in the compressed data don't cause a problem, since they should
     * represent more decompressed bytes than they occupy themselves.)
     */
    compressed_size += 2;

    /*
     * Maximum compressed size can't be larger than total compressed size.
     * (This also ensures that our result fits in int32.)
     */
    /* Min(compressed_size, total_compressed_size), in int64 */
    compressed_size = if compressed_size < total_compressed_size as int64 {
        compressed_size
    } else {
        total_compressed_size as int64
    };

    compressed_size as int32
}
