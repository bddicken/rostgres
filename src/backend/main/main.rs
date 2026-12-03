/*-------------------------------------------------------------------------
 *
 * main.rs
 *	  Stub main() routine for the postgres executable.
 *
 * This does some essential startup tasks for any incarnation of postgres
 * (postmaster, standalone backend, standalone bootstrap process, or a
 * separately exec'd child of a postmaster) and then dispatches to the
 * proper FooMain() routine for the incarnation.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/main/main.rs
 *
 * Ported from main.c.
 *
 * main() is an exported function like any other: this crate is part of the
 * static library that src/backend/meson.build links into the postgres
 * executable in whole, and rustc adds no main() of its own to a staticlib.
 *
 * #ifdef WIN32 is #[cfg(windows)], #ifdef EXEC_BACKEND and #ifdef USE_SSL
 * are cfgs of the same names (src/pg_sys/config_cfgs.rs), and #ifdef
 * LC_MESSAGES is #[cfg(any(not(windows), ENABLE_NLS))], as in pg_locale.rs.
 * pg_sys has no declarations of the Windows API, so a Windows build fails to
 * compile in the #[cfg(windows)] code until they are added.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int};
use core::ptr::null;

use pg_sys::libc::{abort, getpid, stdout, strcmp};
#[cfg(EXEC_BACKEND)]
use pg_sys::libc::{strlen, strncmp};
use pg_sys::*;

pg_check_decl!(parse_dispatch_option(_));

/* uninitialized in the C: a tentative definition, so NULL */
#[unsafe(no_mangle)]
pub static mut progname: *const c_char = null();

/* progname has the type the C declares for it (port.h: const char *) */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *const c_char; 2] = [&raw mut pg_sys::progname, &raw mut progname];
    }
};

static mut reached_main: bool = false;

/* names of special must-be-first options for dispatching to subprograms */
/*
 * The C's designated initializers: each name sits at the index of its
 * DispatchOption, checked below; the array's length is the highest index
 * plus one, as in C.
 */
static DispatchOptionNames: [&CStr; DISPATCH_SINGLE as usize + 1] = {
    let mut names: [&CStr; DISPATCH_SINGLE as usize + 1] = [c""; DISPATCH_SINGLE as usize + 1];
    names[DISPATCH_CHECK as usize] = c"check";
    names[DISPATCH_BOOT as usize] = c"boot";
    names[DISPATCH_FORKCHILD as usize] = c"forkchild";
    names[DISPATCH_DESCRIBE_CONFIG as usize] = c"describe-config";
    names[DISPATCH_SINGLE as usize] = c"single";
    /* DISPATCH_POSTMASTER has no name */
    names
};

/* every element was given a name, as the C's initializer gives each one */
const _: () = {
    let mut i = 0;
    while i < DispatchOptionNames.len() {
        assert!(!DispatchOptionNames[i].is_empty());
        i += 1;
    }
};

/* StaticAssertDecl(lengthof(DispatchOptionNames) == DISPATCH_POSTMASTER, ...) */
const _: () = assert!(
    DispatchOptionNames.len() == DISPATCH_POSTMASTER as usize,
    "array length mismatch"
);

/* PG_TEXTDOMAIN("postgres"): ("postgres" "-" PG_MAJORVERSION), written out */
const PG_TEXTDOMAIN_postgres: &CStr = c"postgres-19";

/* ... and checked against PG_MAJORVERSION */
const _: () = {
    let full = PG_TEXTDOMAIN_postgres.to_bytes();
    let prefix = b"postgres-";
    let major = PG_MAJORVERSION.to_bytes();
    assert!(full.len() == prefix.len() + major.len());
    let mut i = 0;
    while i < prefix.len() {
        assert!(full[i] == prefix[i]);
        i += 1;
    }
    let mut j = 0;
    while j < major.len() {
        assert!(full[prefix.len() + j] == major[j]);
        j += 1;
    }
};

/*
 * Any Postgres server process begins execution here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn main(argc: c_int, mut argv: *mut *mut c_char) -> c_int {
    pg_func!(main);

    let mut do_check_root: bool = true;
    let mut dispatch_option: DispatchOption = DISPATCH_POSTMASTER;

    reached_main = true;

    /*
     * If supported on the current platform, set up a handler to be called if
     * the backend/postmaster crashes with a fatal signal or exception.
     */
    #[cfg(windows)]
    pgwin32_install_crashdump_handler();

    progname = get_progname(*argv.add(0));

    /*
     * Platform-specific startup hacks
     */
    startup_hacks(progname);

    /*
     * Remember the physical location of the initially given argv[] array for
     * possible use by ps display.  On some platforms, the argv[] storage must
     * be overwritten in order to set the process title for ps. In such cases
     * save_ps_display_args makes and returns a new copy of the argv[] array.
     *
     * save_ps_display_args may also move the environment strings to make
     * extra room. Therefore this should be done as early as possible during
     * startup, to avoid entanglements with code that might save a getenv()
     * result pointer.
     */
    argv = save_ps_display_args(argc, argv);

    /*
     * Fire up essential subsystems: error and memory management
     *
     * Code after this point is allowed to use elog/ereport, though
     * localization of messages may not work right away, and messages won't go
     * anywhere but stderr until GUC settings get loaded.
     */
    MyProcPid = getpid();
    MemoryContextInit();

    /*
     * Set reference point for stack-depth checking.  (There's no point in
     * enabling this before error reporting works.)
     */
    let _ = set_stack_base();

    /*
     * Set up locale information
     */
    /* PG_TEXTDOMAIN("postgres") is ("postgres" "-" PG_MAJORVERSION) */
    set_pglocale_pgservice(*argv.add(0), PG_TEXTDOMAIN_postgres.as_ptr());

    /*
     * In the postmaster, absorb the environment values for LC_COLLATE and
     * LC_CTYPE.  Individual backends will change these later to settings
     * taken from pg_database, but the postmaster cannot do that.  If we leave
     * these set to "C" then message localization might not work well in the
     * postmaster.
     */
    init_locale(c"LC_COLLATE".as_ptr(), LC_COLLATE as c_int, c"".as_ptr());
    init_locale(c"LC_CTYPE".as_ptr(), LC_CTYPE as c_int, c"".as_ptr());

    /*
     * LC_MESSAGES will get set later during GUC option processing, but we set
     * it here to allow startup error messages to be localized.
     */
    #[cfg(any(not(windows), ENABLE_NLS))]
    init_locale(c"LC_MESSAGES".as_ptr(), LC_MESSAGES as c_int, c"".as_ptr());

    /* We keep these set to "C" always.  See pg_locale.c for explanation. */
    init_locale(c"LC_MONETARY".as_ptr(), LC_MONETARY as c_int, c"C".as_ptr());
    init_locale(c"LC_NUMERIC".as_ptr(), LC_NUMERIC as c_int, c"C".as_ptr());
    init_locale(c"LC_TIME".as_ptr(), LC_TIME as c_int, c"C".as_ptr());

    /*
     * Now that we have absorbed as much as we wish to from the locale
     * environment, remove any LC_ALL setting, so that the environment
     * variables installed by pg_perm_setlocale have force.
     */
    unsetenv(c"LC_ALL".as_ptr());

    /*
     * Catch standard options before doing much else, in particular before we
     * insist on not being root.
     */
    if argc > 1 {
        if strcmp(*argv.add(1), c"--help".as_ptr()) == 0
            || strcmp(*argv.add(1), c"-?".as_ptr()) == 0
        {
            help(progname);
            exit(0);
        }
        if strcmp(*argv.add(1), c"--version".as_ptr()) == 0
            || strcmp(*argv.add(1), c"-V".as_ptr()) == 0
        {
            fputs(PG_BACKEND_VERSIONSTR.as_ptr(), stdout);
            exit(0);
        }

        /*
         * In addition to the above, we allow "--describe-config" and "-C var"
         * to be called by root.  This is reasonably safe since these are
         * read-only activities.  The -C case is important because pg_ctl may
         * try to invoke it while still holding administrator privileges on
         * Windows.  Note that while -C can normally be in any argv position,
         * if you want to bypass the root check you must put it first.  This
         * reduces the risk that we might misinterpret some other mode's -C
         * switch as being the postmaster/postgres one.
         */
        /* two tests with the same consequence, as the C writes them */
        #[allow(clippy::if_same_then_else)]
        if strcmp(*argv.add(1), c"--describe-config".as_ptr()) == 0 {
            do_check_root = false;
        } else if argc > 2 && strcmp(*argv.add(1), c"-C".as_ptr()) == 0 {
            do_check_root = false;
        }
    }

    /*
     * Make sure we are not running as root, unless it's safe for the selected
     * option.
     */
    if do_check_root {
        check_root(progname);
    }

    /*
     * Dispatch to one of various subprograms depending on first argument.
     */

    if argc > 1
        && *(*argv.add(1)).add(0) == b'-' as c_char
        && *(*argv.add(1)).add(1) == b'-' as c_char
    {
        dispatch_option = parse_dispatch_option((*argv.add(1)).add(2));
    }

    match dispatch_option {
        DISPATCH_CHECK => {
            BootstrapModeMain(argc, argv, true);
        }
        DISPATCH_BOOT => {
            BootstrapModeMain(argc, argv, false);
        }
        DISPATCH_FORKCHILD => {
            #[cfg(EXEC_BACKEND)]
            SubPostmasterMain(argc, argv);
            #[cfg(not(EXEC_BACKEND))]
            Assert!(false); /* should never happen */
        }
        DISPATCH_DESCRIBE_CONFIG => {
            GucInfoMain();
        }
        DISPATCH_SINGLE => {
            PostgresSingleUserMain(argc, argv, strdup(get_user_name_or_exit(progname)));
        }
        DISPATCH_POSTMASTER => {
            PostmasterMain(argc, argv);
        }
        /* the C's switch has no default */
        _ => {}
    }

    /* the functions above should not return */
    abort();
}

/*
 * Returns the matching DispatchOption value for the given option name.  If no
 * match is found, DISPATCH_POSTMASTER is returned.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_dispatch_option(name: *const c_char) -> DispatchOption {
    let mut i: c_int = 0;
    /* i < lengthof(...): an int compared with a size_t, in size_t */
    while (i as usize) < DispatchOptionNames.len() {
        /*
         * Unlike the other dispatch options, "forkchild" takes an argument,
         * so we just look for the prefix for that one.  For non-EXEC_BACKEND
         * builds, we never want to return DISPATCH_FORKCHILD, so skip over it
         * in that case.
         */
        if i as DispatchOption == DISPATCH_FORKCHILD {
            #[cfg(EXEC_BACKEND)]
            if strncmp(
                DispatchOptionNames[DISPATCH_FORKCHILD as usize].as_ptr(),
                name,
                strlen(DispatchOptionNames[DISPATCH_FORKCHILD as usize].as_ptr()),
            ) == 0
            {
                return DISPATCH_FORKCHILD;
            }
            i += 1;
            continue;
        }

        /* i is below the array's length (the loop's condition) */
        if strcmp(DispatchOptionNames[i as usize].as_ptr(), name) == 0 {
            return i as DispatchOption;
        }
        i += 1;
    }

    /* no match means this is a postmaster */
    return DISPATCH_POSTMASTER;
}

/*
 * Place platform-specific startup hacks here.  This is the right
 * place to put code that must be executed early in the launch of any new
 * server process.  Note that this code will NOT be executed when a backend
 * or sub-bootstrap process is forked, unless we are in a fork/exec
 * environment (ie EXEC_BACKEND is defined).
 *
 * XXX The need for code here is proof that the platform in question
 * is too brain-dead to provide a standard C execution environment
 * without help.  Avoid adding more here, if you can.
 */
#[cfg_attr(not(windows), allow(unused_variables))]
unsafe fn startup_hacks(
    progname_: *const c_char, /* "progname" in the C: a parameter cannot shadow the static */
) {
    /*
     * Windows-specific execution environment hacking.
     */
    #[cfg(windows)]
    {
        /* uninitialized in the C */
        let mut wsaData: WSADATA = core::mem::zeroed();
        let err: c_int;

        /* Make output streams unbuffered by default */
        setvbuf(stdout, core::ptr::null_mut(), _IONBF, 0);
        setvbuf(pg_sys::libc::stderr, core::ptr::null_mut(), _IONBF, 0);

        /* Prepare Winsock */
        err = WSAStartup(MAKEWORD(2, 2), &raw mut wsaData);
        if err != 0 {
            write_stderr!("%s: WSAStartup failed: %d\n", progname_, err);
            exit(1);
        }

        /*
         * By default abort() only generates a crash-dump in *non* debug
         * builds. As our Assert() / ExceptionalCondition() uses abort(),
         * leaving the default in place would make debugging harder.
         *
         * MINGW's own C runtime doesn't have _set_abort_behavior(). When
         * targeting Microsoft's UCRT with mingw, it never links to the debug
         * version of the library and thus doesn't need the call to
         * _set_abort_behavior() either.
         */
        /* #if !defined(__MINGW32__) && !defined(__MINGW64__) */
        #[cfg(target_env = "msvc")]
        _set_abort_behavior(
            _CALL_REPORTFAULT | _WRITE_ABORT_MSG,
            _CALL_REPORTFAULT | _WRITE_ABORT_MSG,
        );
        /* !defined(__MINGW32__) && !defined(__MINGW64__) */

        /*
         * SEM_FAILCRITICALERRORS causes more errors to be reported to
         * callers.
         *
         * We used to also specify SEM_NOGPFAULTERRORBOX, but that prevents
         * windows crash reporting from working. Which includes registered
         * just-in-time debuggers, making it unnecessarily hard to debug
         * problems on windows. Now we try to disable sources of popups
         * separately below (note that SEM_NOGPFAULTERRORBOX did not actually
         * prevent all sources of such popups).
         */
        SetErrorMode(SEM_FAILCRITICALERRORS);

        /*
         * Show errors on stderr instead of popup box (note this doesn't
         * affect errors originating in the C runtime, see below).
         */
        _set_error_mode(_OUT_TO_STDERR);

        /*
         * In DEBUG builds, errors, including assertions, C runtime errors are
         * reported via _CrtDbgReport. By default such errors are displayed
         * with a popup (even with NOGPFAULTERRORBOX), preventing forward
         * progress. Instead report such errors stderr (and the debugger).
         * This is C runtime specific and thus the above incantations aren't
         * sufficient to suppress these popups.
         */
        _CrtSetReportMode(_CRT_ERROR, _CRTDBG_MODE_FILE | _CRTDBG_MODE_DEBUG);
        _CrtSetReportFile(_CRT_ERROR, _CRTDBG_FILE_STDERR);
        _CrtSetReportMode(_CRT_ASSERT, _CRTDBG_MODE_FILE | _CRTDBG_MODE_DEBUG);
        _CrtSetReportFile(_CRT_ASSERT, _CRTDBG_FILE_STDERR);
        _CrtSetReportMode(_CRT_WARN, _CRTDBG_MODE_FILE | _CRTDBG_MODE_DEBUG);
        _CrtSetReportFile(_CRT_WARN, _CRTDBG_FILE_STDERR);
    }
    /* WIN32 */
}

/*
 * Make the initial permanent setting for a locale category.  If that fails,
 * perhaps due to LC_foo=invalid in the environment, use locale C.  If even
 * that fails, perhaps due to out-of-memory, the entire startup fails with it.
 * When this returns, we are guaranteed to have a setting for the given
 * category's environment variable.
 */
unsafe fn init_locale(categoryname: *const c_char, category: c_int, locale: *const c_char) {
    pg_func!(init_locale);

    if pg_perm_setlocale(category, locale).is_null()
        && pg_perm_setlocale(category, c"C".as_ptr()).is_null()
    {
        elog!(
            FATAL,
            "could not adopt \"%s\" locale nor C locale for %s",
            locale,
            categoryname
        );
    }
}

/*
 * Help display should match the options accepted by PostmasterMain()
 * and PostgresMain().
 *
 * XXX On Windows, non-ASCII localizations of these messages only display
 * correctly if the console output code page covers the necessary characters.
 * Messages emitted in write_console() do not exhibit this problem.
 */
unsafe fn help(
    progname_: *const c_char, /* "progname" in the C: a parameter cannot shadow the static */
) {
    printf!(_("%s is the PostgreSQL server.\n\n"), progname_);
    printf!(_("Usage:\n  %s [OPTION]...\n\n"), progname_);
    printf!(_("Options:\n"));
    printf!(_("  -B NBUFFERS        number of shared buffers\n"));
    printf!(_("  -c NAME=VALUE      set run-time parameter\n"));
    printf!(_(
        "  -C NAME            print value of run-time parameter, then exit\n"
    ));
    printf!(_("  -d 1-5             debugging level\n"));
    printf!(_("  -D DATADIR         database directory\n"));
    printf!(_(
        "  -e                 use European date input format (DMY)\n"
    ));
    printf!(_("  -F                 turn fsync off\n"));
    printf!(_(
        "  -h HOSTNAME        host name or IP address to listen on\n"
    ));
    printf!(_(
        "  -i                 enable TCP/IP connections (deprecated)\n"
    ));
    printf!(_("  -k DIRECTORY       Unix-domain socket location\n"));
    #[cfg(USE_SSL)]
    printf!(_("  -l                 enable SSL connections\n"));
    printf!(_(
        "  -N MAX-CONNECT     maximum number of allowed connections\n"
    ));
    printf!(_("  -p PORT            port number to listen on\n"));
    printf!(_("  -s                 show statistics after each query\n"));
    printf!(_(
        "  -S WORK-MEM        set amount of memory for sorts (in kB)\n"
    ));
    printf!(_(
        "  -V, --version      output version information, then exit\n"
    ));
    printf!(_("  --NAME=VALUE       set run-time parameter\n"));
    printf!(_(
        "  --describe-config  describe configuration parameters, then exit\n"
    ));
    printf!(_("  -?, --help         show this help, then exit\n"));

    printf!(_("\nDeveloper options:\n"));
    printf!(_("  -f s|i|o|b|t|n|m|h forbid use of some plan types\n"));
    printf!(_(
        "  -O                 allow system table structure changes\n"
    ));
    printf!(_("  -P                 disable system indexes\n"));
    printf!(_("  -t pa|pl|ex        show timings after each query\n"));
    printf!(_(
        "  -T                 send SIGABRT to all backend processes if one dies\n"
    ));
    printf!(_(
        "  -W NUM             wait NUM seconds to allow attach from a debugger\n"
    ));

    printf!(_("\nOptions for single-user mode:\n"));
    printf!(_(
        "  --single           selects single-user mode (must be first argument)\n"
    ));
    printf!(_(
        "  DBNAME             database name (defaults to user name)\n"
    ));
    printf!(_("  -d 0-5             override debugging level\n"));
    printf!(_("  -E                 echo statement before execution\n"));
    printf!(_(
        "  -j                 do not use newline as interactive query delimiter\n"
    ));
    printf!(_(
        "  -r FILENAME        send stdout and stderr to given file\n"
    ));

    printf!(_("\nOptions for bootstrapping mode:\n"));
    printf!(_(
        "  --boot             selects bootstrapping mode (must be first argument)\n"
    ));
    printf!(_(
        "  --check            selects check mode (must be first argument)\n"
    ));
    printf!(_(
        "  DBNAME             database name (mandatory argument in bootstrapping mode)\n"
    ));
    printf!(_(
        "  -r FILENAME        send stdout and stderr to given file\n"
    ));

    printf!(
        _(
            "\nPlease read the documentation for the complete list of run-time\n\
configuration settings and how to set them on the command line or in\n\
the configuration file.\n\n\
Report bugs to <%s>.\n"
        ),
        PACKAGE_BUGREPORT.as_ptr()
    );
    printf!(
        _("%s home page: <%s>\n"),
        PACKAGE_NAME.as_ptr(),
        PACKAGE_URL.as_ptr()
    );
}

unsafe fn check_root(
    progname_: *const c_char, /* "progname" in the C: a parameter cannot shadow the static */
) {
    #[cfg(not(windows))]
    {
        if geteuid() == 0 {
            write_stderr!(
                "\"root\" execution of the PostgreSQL server is not permitted.\n\
The server must be started under an unprivileged user ID to prevent\n\
possible system security compromise.  See the documentation for\n\
more information on how to properly start the server.\n"
            );
            exit(1);
        }

        /*
         * Also make sure that real and effective uids are the same. Executing as
         * a setuid program from a root shell is a security hole, since on many
         * platforms a nefarious subroutine could setuid back to root if real uid
         * is root.  (Since nobody actually uses postgres as a setuid program,
         * trying to actively fix this situation seems more trouble than it's
         * worth; we'll just expend the effort to check for it.)
         */
        if getuid() != geteuid() {
            write_stderr!("%s: real and effective user IDs must match\n", progname_);
            exit(1);
        }
    }
    #[cfg(windows)]
    {
        /* WIN32 */
        let _ = progname_;
        if pgwin32_is_admin() {
            write_stderr!(
                "Execution of PostgreSQL by a user with administrative permissions is not\n\
permitted.\n\
The server must be started under an unprivileged user ID to prevent\n\
possible system security compromises.  See the documentation for\n\
more information on how to properly start the server.\n"
            );
            exit(1);
        }
    }
    /* WIN32 */
}

/*
 * At least on linux, set_ps_display() breaks /proc/$pid/environ. The
 * sanitizer library uses /proc/$pid/environ to implement getenv() as it wants
 * to work independent of libc. Depending on which sanitizers are enabled,
 * the sanitizer library may not get initialized until after we've called
 * set_ps_display(), preventing the sanitizer from seeing environment-supplied
 * options.
 *
 * We can work around that by defining __ubsan_default_options, a weak symbol
 * libsanitizer uses to get defaults from the application, and return
 * getenv("UBSAN_OPTIONS"). But only if main already was reached, so that we
 * don't end up relying on a not-yet-working getenv().
 *
 * On the other hand, with different sanitizers enabled, libsanitizer can
 * call this so early that it's not fully initialized itself, resulting in
 * recursion and a core dump within libsanitizer.  To prevent that, ensure
 * that this function is built without any sanitizer callbacks in it.
 *
 * As this function won't get called when not running a sanitizer, it doesn't
 * seem necessary to only compile it conditionally.
 */
/*
 * __attribute__((disable_sanitizer_instrumentation)) has no stable Rust
 * form; the Rust crates are never built with a sanitizer, so the function
 * has no sanitizer callbacks in it, which is what the attribute ensures.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __ubsan_default_options() -> *const c_char {
    /* don't call libc before it's guaranteed to be initialized */
    if !reached_main {
        return c"".as_ptr();
    }

    return getenv(c"UBSAN_OPTIONS".as_ptr());
}
