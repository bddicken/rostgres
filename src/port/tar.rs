/*
 * src/port/tar.rs
 *
 * Ported from tar.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 */

use core::ffi::{c_char, c_int, c_void};

use pg_sys::libc::{S_ISDIR, memcmp, memcpy, memset, strcpy, strlen};
use pg_sys::*;

pg_check_decl!(print_tar_number(_, _, _));
pg_check_decl!(read_tar_number(_, _));
pg_check_decl!(tarChecksum(_));
pg_check_decl!(isValidTarHeader(_));
pg_check_decl!(tarCreateHeader(_, _, _, _, _, _, _, _));

/*
 * The enum constants of pgtar.h have type int in C; the bindings give
 * them their enum's unsigned type, so each use converts back to int (an
 * offset, a file type stored in a char).
 *
 * len is 8 or 12 at every call of print_tar_number() and read_tar_number()
 * (pgtar.h's field widths), so the shift (len - 1) * 3 and the decrements
 * of len stay in range, as the C requires.
 */

/*
 * Print a numeric field in a tar header.  The field starts at *s and is of
 * length len; val is the value to be written.
 *
 * Per POSIX, the way to write a number is in octal with leading zeroes and
 * one trailing space (or NUL, but we use space) at the end of the specified
 * field width.
 *
 * However, the given value may not fit in the available space in octal form.
 * If that's true, we use the GNU extension of writing \200 followed by the
 * number in base-256 form (ie, stored in binary MSB-first).  (Note: here we
 * support only non-negative numbers, so we don't worry about the GNU rules
 * for handling negative numbers.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn print_tar_number(s: *mut c_char, mut len: c_int, mut val: uint64) {
    if val < ((1 as uint64) << ((len - 1) * 3)) {
        /* Use octal with trailing space */
        len -= 1;
        *s.offset(len as isize) = b' ' as c_char;
        while len != 0 {
            len -= 1;
            *s.offset(len as isize) = ((val & 7) + b'0' as uint64) as c_char;
            val >>= 3;
        }
    } else {
        /* Use base-256 with leading \200 */
        *s.offset(0) = 0o200u8 as c_char;
        while len > 1 {
            len -= 1;
            *s.offset(len as isize) = (val & 255) as c_char;
            val >>= 8;
        }
    }
}

/*
 * Read a numeric field in a tar header.  The field starts at *s and is of
 * length len.
 *
 * The POSIX-approved format for a number is octal, ending with a space or
 * NUL.  However, for values that don't fit, we recognize the GNU extension
 * of \200 followed by the number in base-256 form (ie, stored in binary
 * MSB-first).  (Note: here we support only non-negative numbers, so we don't
 * worry about the GNU rules for handling negative numbers.)
 */
/*
 * '\200' is an int whose value is the char 0x80 promoted, as *s is: the
 * test is for that byte whether char is signed or not.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn read_tar_number(mut s: *const c_char, mut len: c_int) -> uint64 {
    let mut result: uint64 = 0;

    if *s == 0o200u8 as c_char {
        /* base-256 */
        /* while (--len) */
        loop {
            len -= 1;
            if len == 0 {
                break;
            }
            result <<= 8;
            s = s.add(1);
            result |= *s as u8 as uint64;
        }
    } else {
        /* octal */
        /* while (len-- && ...): len is not read after the loop */
        while {
            let l = len;
            len -= 1;
            l != 0
        } && *s >= b'0' as c_char
            && *s <= b'7' as c_char
        {
            result <<= 3;
            result |= (*s as c_int - b'0' as c_int) as uint64;
            s = s.add(1);
        }
    }
    result
}

/*
 * Calculate the tar checksum for a header. The header is assumed to always
 * be 512 bytes, per the tar standard.
 */
/* sum is at most 8 * ' ' + 504 * 255: the plain additions cannot overflow */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tarChecksum(header: *const c_char) -> c_int {
    let mut i: c_int;
    let mut sum: c_int;

    /*
     * Per POSIX, the checksum is the simple sum of all bytes in the header,
     * treating the bytes as unsigned, and treating the checksum field (at
     * offset TAR_OFFSET_CHECKSUM) as though it contained 8 spaces.
     */
    sum = 8 * b' ' as c_int; /* presumed value for checksum field */
    i = 0;
    while i < TAR_BLOCK_SIZE as c_int {
        if i < TAR_OFFSET_CHECKSUM as c_int || i >= TAR_OFFSET_CHECKSUM as c_int + 8 {
            sum += 0xFF & *header.offset(i as isize) as c_int;
        }
        i += 1;
    }
    sum
}

/*
 * Check validity of a tar header (assumed to be 512 bytes long).
 * We verify the checksum and the magic number / version.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn isValidTarHeader(header: *const c_char) -> bool {
    let sum: c_int;
    let chk: c_int = tarChecksum(header);

    /* the uint64 is converted to int, as in the C */
    sum = read_tar_number(header.offset(TAR_OFFSET_CHECKSUM as c_int as isize), 8) as c_int;

    if sum != chk {
        return false;
    }

    /*
     * The C's literals "ustar\0", "ustar  \0" and "ustar00\0" are compared
     * over 6, 8 and 8 bytes; the c"" literals below hold the same bytes,
     * with their terminating NUL.
     */
    /* POSIX tar format */
    if memcmp(
        header.offset(TAR_OFFSET_MAGIC as c_int as isize) as *const c_void,
        c"ustar".as_ptr() as *const c_void,
        6,
    ) == 0
        && memcmp(
            header.offset(TAR_OFFSET_VERSION as c_int as isize) as *const c_void,
            b"00".as_ptr() as *const c_void,
            2,
        ) == 0
    {
        return true;
    }
    /* GNU tar format */
    if memcmp(
        header.offset(TAR_OFFSET_MAGIC as c_int as isize) as *const c_void,
        c"ustar  ".as_ptr() as *const c_void,
        8,
    ) == 0
    {
        return true;
    }
    /* not-quite-POSIX format written by pre-9.3 pg_dump */
    if memcmp(
        header.offset(TAR_OFFSET_MAGIC as c_int as isize) as *const c_void,
        c"ustar00".as_ptr() as *const c_void,
        8,
    ) == 0
    {
        return true;
    }

    false
}

/*
 * Fill in the buffer pointed to by h with a tar format header. This buffer
 * must always have space for 512 characters, which is a requirement of
 * the tar format.
 */
/*
 * The numbers are converted to print_tar_number()'s uint64 as at the C's
 * calls: mode & 07777 (an int on macOS, where mode_t is promoted; unsigned
 * in glibc), uid and gid, the signed size and mtime, and the checksum.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tarCreateHeader(
    h: *mut c_char,
    filename: *const c_char,
    linktarget: *const c_char,
    size: pgoff_t,
    mode: mode_t,
    uid: uid_t,
    gid: gid_t,
    mtime: time_t,
) -> tarError {
    if strlen(filename) > 99 {
        return TAR_NAME_TOO_LONG;
    }

    if !linktarget.is_null() && strlen(linktarget) > 99 {
        return TAR_SYMLINK_TOO_LONG;
    }

    memset(h as *mut c_void, 0, TAR_BLOCK_SIZE as usize);

    /* Name 100 */
    strlcpy(h.offset(TAR_OFFSET_NAME as c_int as isize), filename, 100);
    if !linktarget.is_null() || S_ISDIR(mode) != 0 {
        /*
         * We only support symbolic links to directories, and this is
         * indicated in the tar format by adding a slash at the end of the
         * name, the same as for regular directories.
         */
        let mut flen: c_int = strlen(filename) as c_int;

        flen = Min(flen, 99);
        *h.offset(flen as isize) = b'/' as c_char;
        *h.offset(flen as isize + 1) = b'\0' as c_char;
    }

    /* Mode 8 - this doesn't include the file type bits (S_IFMT)  */
    print_tar_number(
        h.offset(TAR_OFFSET_MODE as c_int as isize),
        8,
        (mode as c_int & 0o7777) as uint64,
    );

    /* User ID 8 */
    print_tar_number(h.offset(TAR_OFFSET_UID as c_int as isize), 8, uid as uint64);

    /* Group 8 */
    print_tar_number(h.offset(TAR_OFFSET_GID as c_int as isize), 8, gid as uint64);

    /* File size 12 */
    if !linktarget.is_null() || S_ISDIR(mode) != 0 {
        /* Symbolic link or directory has size zero */
        print_tar_number(h.offset(TAR_OFFSET_SIZE as c_int as isize), 12, 0);
    } else {
        print_tar_number(
            h.offset(TAR_OFFSET_SIZE as c_int as isize),
            12,
            size as uint64,
        );
    }

    /* Mod Time 12 */
    print_tar_number(
        h.offset(TAR_OFFSET_MTIME as c_int as isize),
        12,
        mtime as uint64,
    );

    /* Checksum 8 cannot be calculated until we've filled all other fields */

    if !linktarget.is_null() {
        /* Type - Symbolic link */
        *h.offset(TAR_OFFSET_TYPEFLAG as c_int as isize) = TAR_FILETYPE_SYMLINK as c_int as c_char;
        /* Link Name 100 */
        strlcpy(
            h.offset(TAR_OFFSET_LINKNAME as c_int as isize),
            linktarget,
            100,
        );
    } else if S_ISDIR(mode) != 0 {
        /* Type - directory */
        *h.offset(TAR_OFFSET_TYPEFLAG as c_int as isize) =
            TAR_FILETYPE_DIRECTORY as c_int as c_char;
    } else {
        /* Type - regular file */
        *h.offset(TAR_OFFSET_TYPEFLAG as c_int as isize) = TAR_FILETYPE_PLAIN as c_int as c_char;
    }

    /* Magic 6 */
    strcpy(
        h.offset(TAR_OFFSET_MAGIC as c_int as isize),
        c"ustar".as_ptr(),
    );

    /* Version 2 */
    memcpy(
        h.offset(TAR_OFFSET_VERSION as c_int as isize) as *mut c_void,
        c"00".as_ptr() as *const c_void,
        2,
    );

    /* User 32 */
    /* XXX: Do we need to care about setting correct username? */
    strlcpy(
        h.offset(TAR_OFFSET_UNAME as c_int as isize),
        c"postgres".as_ptr(),
        32,
    );

    /* Group 32 */
    /* XXX: Do we need to care about setting correct group name? */
    strlcpy(
        h.offset(TAR_OFFSET_GNAME as c_int as isize),
        c"postgres".as_ptr(),
        32,
    );

    /* Major Dev 8 */
    print_tar_number(h.offset(TAR_OFFSET_DEVMAJOR as c_int as isize), 8, 0);

    /* Minor Dev 8 */
    print_tar_number(h.offset(TAR_OFFSET_DEVMINOR as c_int as isize), 8, 0);

    /* Prefix 155 - not used, leave as nulls */

    /* Finally, compute and insert the checksum */
    print_tar_number(
        h.offset(TAR_OFFSET_CHECKSUM as c_int as isize),
        8,
        tarChecksum(h) as uint64,
    );

    TAR_OK
}
