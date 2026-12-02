/*--------------------------------------------------------------------
 * ps_status.rs
 *
 * Routines to support changing the ps display of PostgreSQL backends
 * to contain some useful information. Mechanism differs wildly across
 * platforms.
 *
 * src/backend/utils/misc/ps_status.rs
 *
 * Copyright (c) 2000-2026, PostgreSQL Global Development Group
 * various details abducted from various places
 *
 * Ported from ps_status.c.
 *--------------------------------------------------------------------
 */

/*
 * The C chooses one of five ways of updating the ps display with an #if
 * chain (see below).  Each is written here as the cfg that the #if amounts
 * to, spelled out in full wherever the C tests the symbol:
 *
 * PS_USE_SETPROCTITLE_FAST
 *     HAVE_SETPROCTITLE_FAST
 * PS_USE_SETPROCTITLE
 *     all(not(HAVE_SETPROCTITLE_FAST), HAVE_SETPROCTITLE)
 * PS_USE_CLOBBER_ARGV
 *     all(not(HAVE_SETPROCTITLE_FAST), not(HAVE_SETPROCTITLE),
 *         any(<the operating systems below>))
 * PS_USE_WIN32
 *     all(not(HAVE_SETPROCTITLE_FAST), not(HAVE_SETPROCTITLE),
 *         not(any(<the operating systems below>)), windows)
 * PS_USE_NONE
 *     all(not(HAVE_SETPROCTITLE_FAST), not(HAVE_SETPROCTITLE),
 *         not(any(<the operating systems below>)), not(windows))
 *
 * "#ifndef PS_USE_NONE" is the negation of the last, which simplifies to
 * any(HAVE_SETPROCTITLE_FAST, HAVE_SETPROCTITLE, <the operating systems>,
 * windows).
 *
 * The operating systems of "defined(__linux__) || defined(_AIX) ||
 * defined(__sun) || defined(__darwin__) || defined(__GNU__)":
 * target_os = "linux" or "android" (both define __linux__), "aix",
 * "solaris" or "illumos" (both define __sun), "macos" (src/include/port/
 * darwin.h defines __darwin__ for the macOS template) and "hurd" (__GNU__).
 *
 * PS_PADDING is '\0' for "defined(_AIX) || defined(__linux__) ||
 * defined(__darwin__) || defined(__GNU__)", the same list without __sun.
 */

use core::ffi::{c_char, c_int};
#[allow(unused_imports)]
use core::mem::size_of;
#[allow(unused_imports)]
use core::ptr::null_mut;

/* environ is declared only where the C declares it (#if !defined(WIN32)) */
#[cfg(not(windows))]
#[allow(unused_imports)]
use pg_sys::libc::environ;
#[allow(unused_imports)]
use pg_sys::libc::{memcpy, strlen};
use pg_sys::*;

pg_check_decl!(save_ps_display_args(_, _));
pg_check_decl!(init_ps_display(_));
pg_check_decl!(set_ps_display_suffix(_));
pg_check_decl!(set_ps_display_remove_suffix());
pg_check_decl!(set_ps_display_with_len(_, _));
pg_check_decl!(get_ps_display(_));

/*
 * #if !defined(WIN32)
 * extern char **environ;
 * #endif
 *
 * Declared in pg_sys::libc.
 */

/* GUC variable */
#[unsafe(no_mangle)]
pub static mut update_process_title: bool = DEFAULT_UPDATE_PROCESS_TITLE;

/* update_process_title has the type utils/ps_status.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::update_process_title,
            &raw mut update_process_title,
        ];
    }
};

/*
 * #ifdef WIN32
 * #define DEFAULT_UPDATE_PROCESS_TITLE false
 * #else
 * #define DEFAULT_UPDATE_PROCESS_TITLE true
 * #endif
 *
 * (utils/ps_status.h; bindgen sees only the branch of the platform it runs
 * on, and the value is a bare int there, so it has no use here.)
 */
#[cfg(windows)]
const DEFAULT_UPDATE_PROCESS_TITLE: bool = false;
#[cfg(not(windows))]
const DEFAULT_UPDATE_PROCESS_TITLE: bool = true;

/*
 * Alternative ways of updating ps display:
 *
 * PS_USE_SETPROCTITLE_FAST
 *	   use the function setproctitle_fast(const char *, ...)
 *	   (FreeBSD)
 * PS_USE_SETPROCTITLE
 *	   use the function setproctitle(const char *, ...)
 *	   (other BSDs)
 * PS_USE_CLOBBER_ARGV
 *	   write over the argv and environment area
 *	   (Linux and most SysV-like systems)
 * PS_USE_WIN32
 *	   push the string out as the name of a Windows event
 * PS_USE_NONE
 *	   don't update ps display
 *	   (This is the default, as it is safest.)
 */
/*
 * #if defined(HAVE_SETPROCTITLE_FAST)
 * #define PS_USE_SETPROCTITLE_FAST
 * #elif defined(HAVE_SETPROCTITLE)
 * #define PS_USE_SETPROCTITLE
 * #elif defined(__linux__) || defined(_AIX) || defined(__sun) || defined(__darwin__) || defined(__GNU__)
 * #define PS_USE_CLOBBER_ARGV
 * #elif defined(WIN32)
 * #define PS_USE_WIN32
 * #else
 * #define PS_USE_NONE
 * #endif
 *
 * See the comment at the top of the file.
 */

/* Different systems want the buffer padded differently */
#[cfg(any(
    target_os = "aix",
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "hurd"
))]
#[allow(dead_code)]
const PS_PADDING: c_char = b'\0' as c_char;
#[cfg(not(any(
    target_os = "aix",
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "hurd"
)))]
#[allow(dead_code)]
const PS_PADDING: c_char = b' ' as c_char;

/* #ifndef PS_USE_NONE */

/* #ifndef PS_USE_CLOBBER_ARGV */
/* all but one option need a buffer to write their ps line in */
#[cfg(any(
    HAVE_SETPROCTITLE_FAST,
    HAVE_SETPROCTITLE,
    all(
        not(any(
            target_os = "linux",
            target_os = "android",
            target_os = "aix",
            target_os = "solaris",
            target_os = "illumos",
            target_os = "macos",
            target_os = "hurd"
        )),
        windows
    )
))]
const PS_BUFFER_SIZE: usize = 256;
#[cfg(any(
    HAVE_SETPROCTITLE_FAST,
    HAVE_SETPROCTITLE,
    all(
        not(any(
            target_os = "linux",
            target_os = "android",
            target_os = "aix",
            target_os = "solaris",
            target_os = "illumos",
            target_os = "macos",
            target_os = "hurd"
        )),
        windows
    )
))]
static mut ps_buffer: [c_char; PS_BUFFER_SIZE] = [0; PS_BUFFER_SIZE];
#[cfg(any(
    HAVE_SETPROCTITLE_FAST,
    HAVE_SETPROCTITLE,
    all(
        not(any(
            target_os = "linux",
            target_os = "android",
            target_os = "aix",
            target_os = "solaris",
            target_os = "illumos",
            target_os = "macos",
            target_os = "hurd"
        )),
        windows
    )
))]
static ps_buffer_size: usize = PS_BUFFER_SIZE;

/*
 * ps_buffer as an expression: the array decays to a pointer to its first
 * element.
 */
#[cfg(any(
    HAVE_SETPROCTITLE_FAST,
    HAVE_SETPROCTITLE,
    all(
        not(any(
            target_os = "linux",
            target_os = "android",
            target_os = "aix",
            target_os = "solaris",
            target_os = "illumos",
            target_os = "macos",
            target_os = "hurd"
        )),
        windows
    )
))]
#[inline(always)]
unsafe fn ps_buffer_ptr() -> *mut c_char {
    (&raw mut ps_buffer).cast::<c_char>()
}

/* #else  PS_USE_CLOBBER_ARGV */
#[cfg(all(
    not(HAVE_SETPROCTITLE_FAST),
    not(HAVE_SETPROCTITLE),
    any(
        target_os = "linux",
        target_os = "android",
        target_os = "aix",
        target_os = "solaris",
        target_os = "illumos",
        target_os = "macos",
        target_os = "hurd"
    )
))]
static mut ps_buffer: *mut c_char = null_mut(); /* will point to argv area */
#[cfg(all(
    not(HAVE_SETPROCTITLE_FAST),
    not(HAVE_SETPROCTITLE),
    any(
        target_os = "linux",
        target_os = "android",
        target_os = "aix",
        target_os = "solaris",
        target_os = "illumos",
        target_os = "macos",
        target_os = "hurd"
    )
))]
static mut ps_buffer_size: usize = 0; /* space determined at run time */
#[cfg(all(
    not(HAVE_SETPROCTITLE_FAST),
    not(HAVE_SETPROCTITLE),
    any(
        target_os = "linux",
        target_os = "android",
        target_os = "aix",
        target_os = "solaris",
        target_os = "illumos",
        target_os = "macos",
        target_os = "hurd"
    )
))]
static mut last_status_len: usize = 0; /* use to minimize length of clobber */

/*
 * ps_buffer as an expression: the pointer's value.
 */
#[cfg(all(
    not(HAVE_SETPROCTITLE_FAST),
    not(HAVE_SETPROCTITLE),
    any(
        target_os = "linux",
        target_os = "android",
        target_os = "aix",
        target_os = "solaris",
        target_os = "illumos",
        target_os = "macos",
        target_os = "hurd"
    )
))]
#[inline(always)]
unsafe fn ps_buffer_ptr() -> *mut c_char {
    ps_buffer
}
/* #endif  PS_USE_CLOBBER_ARGV */

#[cfg(any(
    HAVE_SETPROCTITLE_FAST,
    HAVE_SETPROCTITLE,
    target_os = "linux",
    target_os = "android",
    target_os = "aix",
    target_os = "solaris",
    target_os = "illumos",
    target_os = "macos",
    target_os = "hurd",
    windows
))]
static mut ps_buffer_cur_len: usize = 0; /* nominal strlen(ps_buffer) */

#[cfg(any(
    HAVE_SETPROCTITLE_FAST,
    HAVE_SETPROCTITLE,
    target_os = "linux",
    target_os = "android",
    target_os = "aix",
    target_os = "solaris",
    target_os = "illumos",
    target_os = "macos",
    target_os = "hurd",
    windows
))]
static mut ps_buffer_fixed_size: usize = 0; /* size of the constant prefix */

/*
 * Length of ps_buffer before the suffix was appended to the end, or 0 if we
 * didn't set a suffix.
 */
#[cfg(any(
    HAVE_SETPROCTITLE_FAST,
    HAVE_SETPROCTITLE,
    target_os = "linux",
    target_os = "android",
    target_os = "aix",
    target_os = "solaris",
    target_os = "illumos",
    target_os = "macos",
    target_os = "hurd",
    windows
))]
static mut ps_buffer_nosuffix_len: usize = 0;

/* static void flush_ps_display(void); (a forward declaration) */

/* #endif  not PS_USE_NONE */

/* save the original argv[] location here */
static mut save_argc: c_int = 0;
static mut save_argv: *mut *mut c_char = null_mut();

/*
 * Valgrind seems not to consider the global "environ" variable as a valid
 * root pointer; so when we allocate a new environment array, it claims that
 * data is leaked.  To fix that, keep our own statically-allocated copy of the
 * pointer.  (Oddly, this doesn't seem to be a problem for "argv".)
 */
#[cfg(all(
    not(HAVE_SETPROCTITLE_FAST),
    not(HAVE_SETPROCTITLE),
    any(
        target_os = "linux",
        target_os = "android",
        target_os = "aix",
        target_os = "solaris",
        target_os = "illumos",
        target_os = "macos",
        target_os = "hurd"
    ),
    USE_VALGRIND
))]
#[unsafe(no_mangle)]
pub static mut ps_status_new_environ: *mut *mut c_char = null_mut();

/*
 * Call this early in startup to save the original argc/argv values.
 * If needed, we make a copy of the original argv[] array to preserve it
 * from being clobbered by subsequent ps_display actions.
 *
 * (The original argv[] will not be overwritten by this routine, but may be
 * overwritten during init_ps_display.  Also, the physical location of the
 * environment strings may be moved, so this should be called before any code
 * that might try to hang onto a getenv() result.  But see hack for musl
 * within.)
 *
 * Note that in case of failure this cannot call elog() as that is not
 * initialized yet.  We rely on write_stderr() instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn save_ps_display_args(
    argc: c_int,
    #[allow(unused_mut)] mut argv: *mut *mut c_char,
) -> *mut *mut c_char {
    save_argc = argc;
    save_argv = argv;

    #[cfg(all(
        not(HAVE_SETPROCTITLE_FAST),
        not(HAVE_SETPROCTITLE),
        any(
            target_os = "linux",
            target_os = "android",
            target_os = "aix",
            target_os = "solaris",
            target_os = "illumos",
            target_os = "macos",
            target_os = "hurd"
        )
    ))]
    {
        /*
         * If we're going to overwrite the argv area, count the available space.
         * Also move the environment strings to make additional room.
         */
        {
            let mut end_of_area: *mut c_char = null_mut();
            let new_environ: *mut *mut c_char;
            let mut i: c_int;

            /*
             * check for contiguous argv strings
             */
            i = 0;
            while i < argc {
                if i == 0 || end_of_area.wrapping_add(1) == *argv.offset(i as isize) {
                    end_of_area =
                        (*argv.offset(i as isize)).wrapping_add(strlen(*argv.offset(i as isize)));
                }
                i += 1;
            }

            if end_of_area.is_null() {
                /* probably can't happen? */
                ps_buffer = null_mut();
                ps_buffer_size = 0;
                return argv;
            }

            /*
             * check for contiguous environ strings following argv
             */
            i = 0;
            while !(*environ.offset(i as isize)).is_null() {
                if end_of_area.wrapping_add(1) == *environ.offset(i as isize) {
                    /*
                     * The musl dynamic linker keeps a static pointer to the
                     * initial value of LD_LIBRARY_PATH, if that is defined in the
                     * process's environment. Therefore, we must not overwrite the
                     * value of that setting and thus cannot advance end_of_area
                     * beyond it.  Musl does not define any identifying compiler
                     * symbol, so we have to do this unless we see a symbol
                     * identifying a Linux libc we know is safe.
                     */
                    /*
                     * #if defined(__linux__) && (!defined(__GLIBC__) && !defined(__UCLIBC__))
                     */
                    #[cfg(all(
                        any(target_os = "linux", target_os = "android"),
                        not(any(target_env = "gnu", target_env = "uclibc"))
                    ))]
                    {
                        if pg_sys::libc::strncmp(
                            *environ.offset(i as isize),
                            c"LD_LIBRARY_PATH=".as_ptr(),
                            16,
                        ) == 0
                        {
                            /*
                             * We can overwrite the name, but stop at the equals sign.
                             * Future loop iterations will not find any more
                             * contiguous space, but we don't break early because we
                             * need to count the total number of environ[] entries.
                             */
                            end_of_area = (*environ.offset(i as isize)).wrapping_add(15);
                        } else {
                            end_of_area = (*environ.offset(i as isize))
                                .wrapping_add(strlen(*environ.offset(i as isize)));
                        }
                    }
                    /* #else: the block alone */
                    #[cfg(not(all(
                        any(target_os = "linux", target_os = "android"),
                        not(any(target_env = "gnu", target_env = "uclibc"))
                    )))]
                    {
                        end_of_area = (*environ.offset(i as isize))
                            .wrapping_add(strlen(*environ.offset(i as isize)));
                    }
                }
                i += 1;
            }

            ps_buffer = *argv.offset(0);
            /* ptrdiff_t, converted to size_t */
            ps_buffer_size = (end_of_area as isize).wrapping_sub(*argv.offset(0) as isize) as usize;
            last_status_len = ps_buffer_size;

            /*
             * move the environment out of the way
             */
            new_environ = malloc(((i + 1) as usize).wrapping_mul(size_of::<*mut c_char>()) as _)
                .cast::<*mut c_char>();
            if new_environ.is_null() {
                write_stderr(c"out of memory\n".as_ptr());
                exit(1);
            }
            i = 0;
            while !(*environ.offset(i as isize)).is_null() {
                *new_environ.offset(i as isize) = strdup(*environ.offset(i as isize));
                if (*new_environ.offset(i as isize)).is_null() {
                    write_stderr(c"out of memory\n".as_ptr());
                    exit(1);
                }
                i += 1;
            }
            *new_environ.offset(i as isize) = null_mut();
            environ = new_environ;

            /* See notes about Valgrind above. */
            #[cfg(USE_VALGRIND)]
            {
                ps_status_new_environ = new_environ;
            }
        }

        /*
         * If we're going to change the original argv[] then make a copy for
         * argument parsing purposes.
         *
         * NB: do NOT think to remove the copying of argv[], even though
         * postmaster.c finishes looking at argv[] long before we ever consider
         * changing the ps display.  On some platforms, getopt() keeps pointers
         * into the argv array, and will get horribly confused when it is
         * re-called to analyze a subprocess' argument string if the argv storage
         * has been clobbered meanwhile.  Other platforms have other dependencies
         * on argv[]. (We use custom pg_getopt_start/next() functions nowadays
         * that don't do that, but those other dependencies might still exist.)
         */
        {
            let new_argv: *mut *mut c_char;
            let mut i: c_int;

            new_argv = malloc(((argc + 1) as usize).wrapping_mul(size_of::<*mut c_char>()) as _)
                .cast::<*mut c_char>();
            if new_argv.is_null() {
                write_stderr(c"out of memory\n".as_ptr());
                exit(1);
            }
            i = 0;
            while i < argc {
                *new_argv.offset(i as isize) = strdup(*argv.offset(i as isize));
                if (*new_argv.offset(i as isize)).is_null() {
                    write_stderr(c"out of memory\n".as_ptr());
                    exit(1);
                }
                i += 1;
            }
            *new_argv.offset(argc as isize) = null_mut();

            #[cfg(target_os = "macos")]
            {
                /*
                 * macOS has a static copy of the argv pointer, which we may fix like
                 * so:
                 */
                *_NSGetArgv() = new_argv;
            }

            argv = new_argv;
        }
    } /* PS_USE_CLOBBER_ARGV */

    argv
}

/*
 * Call this once during subprocess startup to set the identification
 * values.
 *
 * If fixed_part is NULL, a default will be obtained from MyBackendType.
 *
 * At this point, the original argv[] array may be overwritten.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn init_ps_display(mut fixed_part: *const c_char) {
    #[cfg(any(
        HAVE_SETPROCTITLE_FAST,
        HAVE_SETPROCTITLE,
        target_os = "linux",
        target_os = "android",
        target_os = "aix",
        target_os = "solaris",
        target_os = "illumos",
        target_os = "macos",
        target_os = "hurd",
        windows
    ))]
    let save_update_process_title: bool;

    Assert!(!fixed_part.is_null() || MyBackendType != B_INVALID);
    if fixed_part.is_null() {
        fixed_part = GetBackendTypeDesc(MyBackendType);
    }

    #[cfg(any(
        HAVE_SETPROCTITLE_FAST,
        HAVE_SETPROCTITLE,
        target_os = "linux",
        target_os = "android",
        target_os = "aix",
        target_os = "solaris",
        target_os = "illumos",
        target_os = "macos",
        target_os = "hurd",
        windows
    ))]
    {
        /* no ps display for stand-alone backend */
        if !IsUnderPostmaster {
            return;
        }

        /* no ps display if you didn't call save_ps_display_args() */
        if save_argv.is_null() {
            return;
        }

        #[cfg(all(
            not(HAVE_SETPROCTITLE_FAST),
            not(HAVE_SETPROCTITLE),
            any(
                target_os = "linux",
                target_os = "android",
                target_os = "aix",
                target_os = "solaris",
                target_os = "illumos",
                target_os = "macos",
                target_os = "hurd"
            )
        ))]
        {
            /* If ps_buffer is a pointer, it might still be null */
            if ps_buffer.is_null() {
                return;
            }

            /* make extra argv slots point at end_of_area (a NUL) */
            let mut i: c_int = 1;
            while i < save_argc {
                *save_argv.offset(i as isize) = ps_buffer.wrapping_add(ps_buffer_size);
                i += 1;
            }
        } /* PS_USE_CLOBBER_ARGV */

        /*
         * Make fixed prefix of ps display.
         */

        /*
         * #if defined(PS_USE_SETPROCTITLE) || defined(PS_USE_SETPROCTITLE_FAST)
         *
         * apparently setproctitle() already adds a `progname:' prefix to the ps
         * line
         *
         * #define PROGRAM_NAME_PREFIX ""
         * #else
         * #define PROGRAM_NAME_PREFIX "postgres: "
         * #endif
         *
         * The prefix is pasted onto the format strings below, so each is
         * written out twice, once for each value.
         */

        if *cluster_name == b'\0' as c_char {
            #[cfg(any(HAVE_SETPROCTITLE_FAST, HAVE_SETPROCTITLE))]
            snprintf!(ps_buffer_ptr(), ps_buffer_size, "%s ", fixed_part);
            #[cfg(not(any(HAVE_SETPROCTITLE_FAST, HAVE_SETPROCTITLE)))]
            snprintf!(ps_buffer_ptr(), ps_buffer_size, "postgres: %s ", fixed_part);
        } else {
            #[cfg(any(HAVE_SETPROCTITLE_FAST, HAVE_SETPROCTITLE))]
            snprintf!(
                ps_buffer_ptr(),
                ps_buffer_size,
                "%s: %s ",
                cluster_name,
                fixed_part
            );
            #[cfg(not(any(HAVE_SETPROCTITLE_FAST, HAVE_SETPROCTITLE)))]
            snprintf!(
                ps_buffer_ptr(),
                ps_buffer_size,
                "postgres: %s: %s ",
                cluster_name,
                fixed_part
            );
        }

        ps_buffer_fixed_size = strlen(ps_buffer_ptr());
        ps_buffer_cur_len = ps_buffer_fixed_size;

        /*
         * On the first run, force the update.
         */
        save_update_process_title = update_process_title;
        update_process_title = true;
        set_ps_display(c"".as_ptr());
        update_process_title = save_update_process_title;
    } /* not PS_USE_NONE */
}

/*
 * update_ps_display_precheck
 *		Helper function to determine if updating the process title is
 *		something that we need to do.
 */
#[cfg(any(
    HAVE_SETPROCTITLE_FAST,
    HAVE_SETPROCTITLE,
    target_os = "linux",
    target_os = "android",
    target_os = "aix",
    target_os = "solaris",
    target_os = "illumos",
    target_os = "macos",
    target_os = "hurd",
    windows
))]
unsafe fn update_ps_display_precheck() -> bool {
    /* update_process_title=off disables updates */
    if !update_process_title {
        return false;
    }

    /* no ps display for stand-alone backend */
    if !IsUnderPostmaster {
        return false;
    }

    #[cfg(all(
        not(HAVE_SETPROCTITLE_FAST),
        not(HAVE_SETPROCTITLE),
        any(
            target_os = "linux",
            target_os = "android",
            target_os = "aix",
            target_os = "solaris",
            target_os = "illumos",
            target_os = "macos",
            target_os = "hurd"
        )
    ))]
    {
        /* If ps_buffer is a pointer, it might still be null */
        if ps_buffer.is_null() {
            return false;
        }
    }

    true
} /* not PS_USE_NONE */

/*
 * set_ps_display_suffix
 *		Adjust the process title to append 'suffix' onto the end with a space
 *		between it and the current process title.
 */
#[unsafe(no_mangle)]
#[cfg_attr(
    not(any(
        HAVE_SETPROCTITLE_FAST,
        HAVE_SETPROCTITLE,
        target_os = "linux",
        target_os = "android",
        target_os = "aix",
        target_os = "solaris",
        target_os = "illumos",
        target_os = "macos",
        target_os = "hurd",
        windows
    )),
    allow(unused_variables)
)]
pub unsafe extern "C" fn set_ps_display_suffix(suffix: *const c_char) {
    #[cfg(any(
        HAVE_SETPROCTITLE_FAST,
        HAVE_SETPROCTITLE,
        target_os = "linux",
        target_os = "android",
        target_os = "aix",
        target_os = "solaris",
        target_os = "illumos",
        target_os = "macos",
        target_os = "hurd",
        windows
    ))]
    {
        let len: usize;

        /* first, check if we need to update the process title */
        if !update_ps_display_precheck() {
            return;
        }

        /* if there's already a suffix, overwrite it */
        if ps_buffer_nosuffix_len > 0 {
            ps_buffer_cur_len = ps_buffer_nosuffix_len;
        } else {
            ps_buffer_nosuffix_len = ps_buffer_cur_len;
        }

        len = strlen(suffix);

        /* check if we have enough space to append the suffix */
        if ps_buffer_cur_len.wrapping_add(len).wrapping_add(1) >= ps_buffer_size {
            /* not enough space.  Check the buffer isn't full already */
            if ps_buffer_cur_len < ps_buffer_size.wrapping_sub(1) {
                /* append a space before the suffix */
                *ps_buffer_ptr().add(ps_buffer_cur_len) = b' ' as c_char;
                ps_buffer_cur_len += 1;

                /* just add what we can and fill the ps_buffer */
                memcpy(
                    ps_buffer_ptr().add(ps_buffer_cur_len).cast(),
                    suffix.cast(),
                    ps_buffer_size
                        .wrapping_sub(ps_buffer_cur_len)
                        .wrapping_sub(1),
                );
                *ps_buffer_ptr().add(ps_buffer_size.wrapping_sub(1)) = b'\0' as c_char;
                ps_buffer_cur_len = ps_buffer_size.wrapping_sub(1);
            }
        } else {
            *ps_buffer_ptr().add(ps_buffer_cur_len) = b' ' as c_char;
            ps_buffer_cur_len += 1;
            memcpy(
                ps_buffer_ptr().add(ps_buffer_cur_len).cast(),
                suffix.cast(),
                len.wrapping_add(1),
            );
            ps_buffer_cur_len = ps_buffer_cur_len.wrapping_add(len);
        }

        Assert!(strlen(ps_buffer_ptr()) == ps_buffer_cur_len);

        /* and set the new title */
        flush_ps_display();
    } /* not PS_USE_NONE */
}

/*
 * set_ps_display_remove_suffix
 *		Remove the process display suffix added by set_ps_display_suffix
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_ps_display_remove_suffix() {
    #[cfg(any(
        HAVE_SETPROCTITLE_FAST,
        HAVE_SETPROCTITLE,
        target_os = "linux",
        target_os = "android",
        target_os = "aix",
        target_os = "solaris",
        target_os = "illumos",
        target_os = "macos",
        target_os = "hurd",
        windows
    ))]
    {
        /* first, check if we need to update the process title */
        if !update_ps_display_precheck() {
            return;
        }

        /* check we added a suffix */
        if ps_buffer_nosuffix_len == 0 {
            return; /* no suffix */
        }

        /* remove the suffix from ps_buffer */
        *ps_buffer_ptr().add(ps_buffer_nosuffix_len) = b'\0' as c_char;
        ps_buffer_cur_len = ps_buffer_nosuffix_len;
        ps_buffer_nosuffix_len = 0;

        Assert!(ps_buffer_cur_len == strlen(ps_buffer_ptr()));

        /* and set the new title */
        flush_ps_display();
    } /* not PS_USE_NONE */
}

/*
 * Call this to update the ps status display to a fixed prefix plus an
 * indication of what you're currently doing passed in the argument.
 *
 * 'len' must be the same as strlen(activity)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_ps_display_with_len(activity: *const c_char, len: usize) {
    Assert!(strlen(activity) == len);

    #[cfg(any(
        HAVE_SETPROCTITLE_FAST,
        HAVE_SETPROCTITLE,
        target_os = "linux",
        target_os = "android",
        target_os = "aix",
        target_os = "solaris",
        target_os = "illumos",
        target_os = "macos",
        target_os = "hurd",
        windows
    ))]
    {
        /* first, check if we need to update the process title */
        if !update_ps_display_precheck() {
            return;
        }

        /* wipe out any suffix when the title is completely changed */
        ps_buffer_nosuffix_len = 0;

        /* Update ps_buffer to contain both fixed part and activity */
        if ps_buffer_fixed_size.wrapping_add(len) >= ps_buffer_size {
            /* handle the case where ps_buffer doesn't have enough space */
            memcpy(
                ps_buffer_ptr().add(ps_buffer_fixed_size).cast(),
                activity.cast(),
                ps_buffer_size
                    .wrapping_sub(ps_buffer_fixed_size)
                    .wrapping_sub(1),
            );
            *ps_buffer_ptr().add(ps_buffer_size.wrapping_sub(1)) = b'\0' as c_char;
            ps_buffer_cur_len = ps_buffer_size.wrapping_sub(1);
        } else {
            memcpy(
                ps_buffer_ptr().add(ps_buffer_fixed_size).cast(),
                activity.cast(),
                len.wrapping_add(1),
            );
            ps_buffer_cur_len = ps_buffer_fixed_size.wrapping_add(len);
        }
        Assert!(strlen(ps_buffer_ptr()) == ps_buffer_cur_len);

        /* Transmit new setting to kernel, if necessary */
        flush_ps_display();
    } /* not PS_USE_NONE */
}

#[cfg(any(
    HAVE_SETPROCTITLE_FAST,
    HAVE_SETPROCTITLE,
    target_os = "linux",
    target_os = "android",
    target_os = "aix",
    target_os = "solaris",
    target_os = "illumos",
    target_os = "macos",
    target_os = "hurd",
    windows
))]
unsafe fn flush_ps_display() {
    #[cfg(all(not(HAVE_SETPROCTITLE_FAST), HAVE_SETPROCTITLE))]
    {
        setproctitle(c"%s".as_ptr(), ps_buffer_ptr());
    }
    #[cfg(HAVE_SETPROCTITLE_FAST)]
    {
        setproctitle_fast(c"%s".as_ptr(), ps_buffer_ptr());
    }

    #[cfg(all(
        not(HAVE_SETPROCTITLE_FAST),
        not(HAVE_SETPROCTITLE),
        any(
            target_os = "linux",
            target_os = "android",
            target_os = "aix",
            target_os = "solaris",
            target_os = "illumos",
            target_os = "macos",
            target_os = "hurd"
        )
    ))]
    {
        /* pad unused memory; need only clobber remainder of old status string */
        if last_status_len > ps_buffer_cur_len {
            MemSet(
                ps_buffer.add(ps_buffer_cur_len),
                PS_PADDING as c_int,
                last_status_len - ps_buffer_cur_len,
            );
        }
        last_status_len = ps_buffer_cur_len;
    } /* PS_USE_CLOBBER_ARGV */

    #[cfg(all(
        not(HAVE_SETPROCTITLE_FAST),
        not(HAVE_SETPROCTITLE),
        not(any(
            target_os = "linux",
            target_os = "android",
            target_os = "aix",
            target_os = "solaris",
            target_os = "illumos",
            target_os = "macos",
            target_os = "hurd"
        )),
        windows
    ))]
    {
        /*
         * Win32 does not support showing any changed arguments. To make it at
         * all possible to track which backend is doing what, we create a
         * named object that can be viewed with for example Process Explorer.
         */
        static mut ident_handle: HANDLE = pg_sys::libc::INVALID_HANDLE_VALUE;
        /* uninitialized in the C; sprintf() fills it */
        let mut name: [c_char; PS_BUFFER_SIZE + 32] = [0; PS_BUFFER_SIZE + 32];

        if ident_handle != pg_sys::libc::INVALID_HANDLE_VALUE {
            CloseHandle(ident_handle);
        }

        sprintf!(
            name.as_mut_ptr(),
            "pgident(%d): %s",
            MyProcPid,
            ps_buffer_ptr()
        );

        ident_handle = pg_sys::libc::CreateEvent(null_mut(), 1, 0, name.as_ptr());
    } /* PS_USE_WIN32 */
} /* not PS_USE_NONE */

/*
 * Returns what's currently in the ps display, in case someone needs
 * it.  Note that only the activity part is returned.  On some platforms
 * the string will not be null-terminated, so return the effective
 * length into *displen.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_ps_display(displen: *mut c_int) -> *const c_char {
    #[cfg(all(
        not(HAVE_SETPROCTITLE_FAST),
        not(HAVE_SETPROCTITLE),
        any(
            target_os = "linux",
            target_os = "android",
            target_os = "aix",
            target_os = "solaris",
            target_os = "illumos",
            target_os = "macos",
            target_os = "hurd"
        )
    ))]
    {
        /* If ps_buffer is a pointer, it might still be null */
        if ps_buffer.is_null() {
            *displen = 0;
            return c"".as_ptr();
        }
    }

    #[cfg(any(
        HAVE_SETPROCTITLE_FAST,
        HAVE_SETPROCTITLE,
        target_os = "linux",
        target_os = "android",
        target_os = "aix",
        target_os = "solaris",
        target_os = "illumos",
        target_os = "macos",
        target_os = "hurd",
        windows
    ))]
    {
        *displen = ps_buffer_cur_len.wrapping_sub(ps_buffer_fixed_size) as c_int;

        ps_buffer_ptr().add(ps_buffer_fixed_size)
    }
    #[cfg(not(any(
        HAVE_SETPROCTITLE_FAST,
        HAVE_SETPROCTITLE,
        target_os = "linux",
        target_os = "android",
        target_os = "aix",
        target_os = "solaris",
        target_os = "illumos",
        target_os = "macos",
        target_os = "hurd",
        windows
    )))]
    {
        *displen = 0;
        c"".as_ptr()
    }
}
