/*-------------------------------------------------------------------------
 *
 * config_info.rs
 *		Common code for pg_config output
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/common/config_info.rs
 *
 * Ported from config_info.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 * Meson compiles the C with -DVAL_CC="..." and seven more such definitions
 * (config_info_cflags in src/common/meson.build).  The same values reach
 * this port through config_info_vals.rs, which Meson writes into the build
 * directory from the same variables (src/tools/gen_config_info_vals.py),
 * each as the bytes the C compiler makes of its literal, NUL-terminated.
 * Each `#ifdef VAL_X` is a test of its constant, `Some` where the C has
 * the definition; both arms are compiled.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{CStr, c_char, c_int};
use core::mem::size_of_val;

use pg_sys::libc::strrchr;
use pg_sys::*;

pg_check_decl!(get_configdata(_, _));

/* -DVAL_CC="..." and the rest */
pg_sys::include_from_build_dir!("src/common/config_info_vals.rs");

/* "PostgreSQL " PG_VERSION, written out */
const PostgreSQL_PG_VERSION: &CStr = c"PostgreSQL 19.0";

/* ... and checked against PG_VERSION */
const _: () = {
    let full = PostgreSQL_PG_VERSION.to_bytes();
    let prefix = b"PostgreSQL ";
    let version = PG_VERSION.to_bytes();
    assert!(full.len() == prefix.len() + version.len());
    let mut i = 0;
    while i < prefix.len() {
        assert!(full[i] == prefix[i]);
        i += 1;
    }
    let mut j = 0;
    while j < version.len() {
        assert!(full[prefix.len() + j] == version[j]);
        j += 1;
    }
};

/*
 * #ifdef VAL_x
 *	configdata[i].setting = pstrdup(VAL_x);
 * #else
 *	configdata[i].setting = pstrdup(_("not recorded"));
 * #endif
 */
#[inline(always)]
unsafe fn pstrdup_val(val: Option<&[u8]>) -> *mut c_char {
    match val {
        Some(v) => pstrdup(v.as_ptr() as *const c_char),
        None => pstrdup(gettext(c"not recorded".as_ptr())),
    }
}

/*
 * get_configdata(const char *my_exec_path, size_t *configdata_len)
 *
 * Get configure-time constants. The caller is responsible
 * for pfreeing the result.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_configdata(
    my_exec_path_: *const c_char,
    configdata_len: *mut usize,
) -> *mut ConfigData {
    /* my_exec_path_ is the C's my_exec_path: `my_exec_path` is a static of pg_sys */
    let configdata: *mut ConfigData;
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize]; /* uninitialized in the C */
    let lastsep: *mut c_char;
    let mut i: c_int = 0;

    /* configdata[i] */
    macro_rules! cd {
        () => {
            (*configdata.offset(i as isize))
        };
    }

    /* Adjust this to match the number of items filled below */
    *configdata_len = 23;
    configdata = palloc_array::<ConfigData>(*configdata_len);

    cd!().name = pstrdup(c"BINDIR".as_ptr());
    strlcpy(path.as_mut_ptr(), my_exec_path_, size_of_val(&path) as _);
    lastsep = strrchr(path.as_ptr(), b'/' as c_int);
    if !lastsep.is_null() {
        *lastsep = b'\0' as c_char;
    }
    cleanup_path(path.as_mut_ptr());
    cd!().setting = pstrdup(path.as_ptr());
    i += 1;

    cd!().name = pstrdup(c"DOCDIR".as_ptr());
    get_doc_path(my_exec_path_, path.as_mut_ptr());
    cleanup_path(path.as_mut_ptr());
    cd!().setting = pstrdup(path.as_ptr());
    i += 1;

    cd!().name = pstrdup(c"HTMLDIR".as_ptr());
    get_html_path(my_exec_path_, path.as_mut_ptr());
    cleanup_path(path.as_mut_ptr());
    cd!().setting = pstrdup(path.as_ptr());
    i += 1;

    cd!().name = pstrdup(c"INCLUDEDIR".as_ptr());
    get_include_path(my_exec_path_, path.as_mut_ptr());
    cleanup_path(path.as_mut_ptr());
    cd!().setting = pstrdup(path.as_ptr());
    i += 1;

    cd!().name = pstrdup(c"PKGINCLUDEDIR".as_ptr());
    get_pkginclude_path(my_exec_path_, path.as_mut_ptr());
    cleanup_path(path.as_mut_ptr());
    cd!().setting = pstrdup(path.as_ptr());
    i += 1;

    cd!().name = pstrdup(c"INCLUDEDIR-SERVER".as_ptr());
    get_includeserver_path(my_exec_path_, path.as_mut_ptr());
    cleanup_path(path.as_mut_ptr());
    cd!().setting = pstrdup(path.as_ptr());
    i += 1;

    cd!().name = pstrdup(c"LIBDIR".as_ptr());
    get_lib_path(my_exec_path_, path.as_mut_ptr());
    cleanup_path(path.as_mut_ptr());
    cd!().setting = pstrdup(path.as_ptr());
    i += 1;

    cd!().name = pstrdup(c"PKGLIBDIR".as_ptr());
    get_pkglib_path(my_exec_path_, path.as_mut_ptr());
    cleanup_path(path.as_mut_ptr());
    cd!().setting = pstrdup(path.as_ptr());
    i += 1;

    cd!().name = pstrdup(c"LOCALEDIR".as_ptr());
    get_locale_path(my_exec_path_, path.as_mut_ptr());
    cleanup_path(path.as_mut_ptr());
    cd!().setting = pstrdup(path.as_ptr());
    i += 1;

    cd!().name = pstrdup(c"MANDIR".as_ptr());
    get_man_path(my_exec_path_, path.as_mut_ptr());
    cleanup_path(path.as_mut_ptr());
    cd!().setting = pstrdup(path.as_ptr());
    i += 1;

    cd!().name = pstrdup(c"SHAREDIR".as_ptr());
    get_share_path(my_exec_path_, path.as_mut_ptr());
    cleanup_path(path.as_mut_ptr());
    cd!().setting = pstrdup(path.as_ptr());
    i += 1;

    cd!().name = pstrdup(c"SYSCONFDIR".as_ptr());
    get_etc_path(my_exec_path_, path.as_mut_ptr());
    cleanup_path(path.as_mut_ptr());
    cd!().setting = pstrdup(path.as_ptr());
    i += 1;

    cd!().name = pstrdup(c"PGXS".as_ptr());
    get_pkglib_path(my_exec_path_, path.as_mut_ptr());
    strlcat(
        path.as_mut_ptr(),
        c"/pgxs/src/makefiles/pgxs.mk".as_ptr(),
        size_of_val(&path) as _,
    );
    cleanup_path(path.as_mut_ptr());
    cd!().setting = pstrdup(path.as_ptr());
    i += 1;

    cd!().name = pstrdup(c"CONFIGURE".as_ptr());
    cd!().setting = pstrdup(CONFIGURE_ARGS.as_ptr());
    i += 1;

    cd!().name = pstrdup(c"CC".as_ptr());
    cd!().setting = pstrdup_val(VAL_CC);
    i += 1;

    cd!().name = pstrdup(c"CPPFLAGS".as_ptr());
    cd!().setting = pstrdup_val(VAL_CPPFLAGS);
    i += 1;

    cd!().name = pstrdup(c"CFLAGS".as_ptr());
    cd!().setting = pstrdup_val(VAL_CFLAGS);
    i += 1;

    cd!().name = pstrdup(c"CFLAGS_SL".as_ptr());
    cd!().setting = pstrdup_val(VAL_CFLAGS_SL);
    i += 1;

    cd!().name = pstrdup(c"LDFLAGS".as_ptr());
    cd!().setting = pstrdup_val(VAL_LDFLAGS);
    i += 1;

    cd!().name = pstrdup(c"LDFLAGS_EX".as_ptr());
    cd!().setting = pstrdup_val(VAL_LDFLAGS_EX);
    i += 1;

    cd!().name = pstrdup(c"LDFLAGS_SL".as_ptr());
    cd!().setting = pstrdup_val(VAL_LDFLAGS_SL);
    i += 1;

    cd!().name = pstrdup(c"LIBS".as_ptr());
    cd!().setting = pstrdup_val(VAL_LIBS);
    i += 1;

    cd!().name = pstrdup(c"VERSION".as_ptr());
    cd!().setting = pstrdup(PostgreSQL_PG_VERSION.as_ptr());
    i += 1;

    Assert!(i as usize == *configdata_len);

    configdata
}
