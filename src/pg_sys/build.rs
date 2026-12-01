//! Generates Rust declarations for the backend's C headers with bindgen.
//!
//! Inputs, all overridable from the environment (Meson sets them):
//!   PG_SOURCE_DIR  top of the source tree       (default: two levels up)
//!   PG_BUILD_DIR   Meson build directory        (default: $PG_SOURCE_DIR/build)
//!   BINDGEN        bindgen executable           (default: "bindgen")
//!
//! The build directory is needed for pg_config.h and the other generated
//! headers, so Meson must have produced those first.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Items bindgen would emit that pg_sys defines by hand instead.
///
/// Bindgen evaluates an object-like macro to a bare integer and loses the C
/// type (`((Oid) 0)` comes out as a signed int).  Any constant whose C
/// definition carries a cast, a suffix, sizeof or offsetof belongs here, with
/// a correctly typed twin under include/.
const BLOCKLIST: &[&str] = &[
    // access/gist.h
    "GISTMaxIndexTupleSize",
    "GISTMaxIndexKeySize",
    // access/heaptoast.h
    "TOAST_INDEX_TARGET",
    // access/htup_details.h
    "MaxHeapTupleSize",
    "SizeofHeapTupleHeader",
    // access/multixact.h
    "FirstMultiXactId",
    "InvalidMultiXactId",
    // access/multixact_internal.h
    "MULTIXACT_MEMBERGROUP_SIZE",
    // access/transam.h
    "InvalidTransactionId",
    "FrozenTransactionId",
    "FirstNormalTransactionId",
    // c.h / postgres_ext.h
    "InvalidOid",
    "PG_UINT32_MAX",
    "SIZE_T_ALIGN_MASK",
    // common/relpath.h
    "InvalidRelFileNumber",
    // datatype/timestamp.h
    "USECS_PER_SEC",
    // storage/block.h
    "InvalidBlockNumber",
    // storage/bufpage.h
    "SizeOfPageHeaderData",
    // storage/off.h
    "InvalidOffsetNumber",
    "FirstOffsetNumber",
    // storage/procnumber.h
    "MAX_BACKENDS",
    // tsearch/ts_type.h
    "DATAHDRSIZE",
    "HDRSIZETQ",
    // tsearch/ts_utils.h
    "TSQS_SIGLEN",
    // utils/array.h
    "MaxArraySize",
    // utils/date.h
    "DATEVAL_NOBEGIN",
    "DATEVAL_NOEND",
    // utils/dsa.h
    "InvalidDsaPointer",
    // utils/geo_decls.h: a double constant that bindgen does not emit.
    "EPSILON",
    // utils/inet.h: defined in terms of AF_INET from <sys/socket.h>, which
    // bindgen evaluates on some platforms and not on others.
    "PGSQL_AF_INET",
    "PGSQL_AF_INET6",
    // utils/memutils.h
    "MaxAllocSize",
    // Each of these expands to three comma-separated arguments.  Bindgen
    // evaluates that as a comma expression and emits the last one as the
    // value.  See AllocSetContextCreate in include/utils/memutils.rs.
    "ALLOCSET_DEFAULT_SIZES",
    "ALLOCSET_SMALL_SIZES",
    "ALLOCSET_START_SMALL_SIZES",
    // varatt.h
    "VARHDRSZ_EXTERNAL",
    "VARHDRSZ_COMPRESSED",
    "VARHDRSZ_SHORT",
    "VARLENA_EXTSIZE_MASK",
];

/// Items of system headers that ported code uses directly and that bindgen
/// would otherwise leave out, since only Postgres's own headers are
/// allowlisted whole.
///
/// These are declarations whose layout or link name differs by platform
/// (struct stat, and stat(), which is `stat$INODE64` on x86-64 macOS), so
/// they come from the system's own headers rather than from libc.rs.  The
/// headers are included by system_headers.h, or already by c.h.  Each name
/// is an anchored pattern and matches a type, function or constant of that
/// name; the types an item uses (off_t, mode_t, struct timespec) are emitted
/// with it.
const SYSTEM_ALLOWLIST: &[&str] = &[
    // <stdio.h>
    "fread", "feof", "ferror", "fseeko", "SEEK_SET", "SEEK_END", // <sys/stat.h>
    "stat", "S_IFMT", "S_IFDIR", "S_IFREG",
];

/// Symbols of pg_config.h that make a header declare something differently,
/// so that the header's twin has to choose the same way the `#if` does.
///
/// Each is passed to the pg_sys crate as a cfg of the same name when
/// pg_config.h defines it: `#if defined(X) || defined(Y)` in the header is
/// `#[cfg(any(X, Y))]` in the twin.
const CONFIG_CFGS: &[&str] = &[
    // common/int.h
    "HAVE__BUILTIN_OP_OVERFLOW",
    // port/pg_bitutils.h
    "HAVE_X86_64_POPCNTQ",
    "USE_SVE_POPCNT_WITH_RUNTIME_CHECK",
];

fn main() {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());

    let source_dir = env::var_os("PG_SOURCE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest_dir.join("../.."));
    let source_dir = fs::canonicalize(&source_dir)
        .unwrap_or_else(|e| panic!("PG_SOURCE_DIR {}: {e}", source_dir.display()));
    let build_dir = env::var_os("PG_BUILD_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| source_dir.join("build"));
    let build_dir = fs::canonicalize(&build_dir).unwrap_or_else(|e| {
        panic!(
            "PG_BUILD_DIR {}: {e} (configure and build Postgres with Meson first)",
            build_dir.display()
        )
    });

    let src_include = source_dir.join("src/include");
    let build_include = build_dir.join("src/include");
    let pg_config_h = build_include.join("pg_config.h");
    let wrapper = manifest_dir.join("wrapper.h");

    println!("cargo:rerun-if-env-changed=PG_SOURCE_DIR");
    println!("cargo:rerun-if-env-changed=PG_BUILD_DIR");
    println!("cargo:rerun-if-env-changed=BINDGEN");
    println!("cargo:rerun-if-changed={}", wrapper.display());

    let bindings = out_dir.join("bindings.rs");
    let depfile = out_dir.join("bindings.d");
    let bindgen = env::var_os("BINDGEN").unwrap_or_else(|| "bindgen".into());

    let mut cmd = Command::new(&bindgen);
    cmd.arg(&wrapper)
        .arg("-o")
        .arg(&bindings)
        .arg("--depfile")
        .arg(&depfile)
        .args(["--rust-target", "1.100", "--rust-edition", "2024"])
        .arg("--use-core")
        .arg("--generate-cstr")
        // C enumerators are referred to by their bare names (T_Query, not
        // NodeTag_T_Query).
        .arg("--no-prepend-enum-name")
        // An unsuffixed C integer literal is an int.
        .args(["--default-macro-constant-type", "signed"])
        .arg("--merge-extern-blocks")
        .arg("--no-derive-debug")
        // Maps _Noreturn / pg_noreturn to "-> !".
        .arg("--enable-function-attribute-detection")
        // Lets clang evaluate macros bindgen cannot parse itself, such as the
        // ERRCODE_* constants built with MAKE_SQLSTATE().
        .arg("--clang-macro-fallback")
        .arg("--clang-macro-fallback-build-dir")
        .arg(&out_dir)
        // Only Postgres's own headers; system declarations come from libc.rs.
        .args(["--allowlist-file", ".*/src/include/.*"])
        // Prototypes copied from headers that wrapper.h leaves out.
        .args(["--allowlist-file", ".*/src/pg_sys/extra_decls\\.h"]);
    for item in SYSTEM_ALLOWLIST {
        cmd.args(["--allowlist-item", item]);
    }
    for item in BLOCKLIST {
        cmd.args(["--blocklist-item", item]);
    }
    cmd.arg("--")
        .arg(format!("-I{}", src_include.display()))
        .arg(format!("-I{}", build_include.display()));
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos")
        && let Some(sdk) = macos_sdk_path()
    {
        cmd.arg("-isysroot").arg(sdk);
    }

    let status = cmd
        .status()
        .unwrap_or_else(|e| panic!("could not run {}: {e}", Path::new(&bindgen).display()));
    assert!(status.success(), "bindgen failed: {status}");

    // Rebuild when any header bindgen actually read changes.  Cargo copies
    // these paths into the dependency file Meson hands to ninja, so editing
    // a C header rebuilds the Rust side too.
    let deps =
        fs::read_to_string(&depfile).unwrap_or_else(|e| panic!("{}: {e}", depfile.display()));
    for path in depfile_prerequisites(&deps) {
        println!("cargo:rerun-if-changed={path}");
    }

    // storage/lwlocknames.h is generated at build time and consists of
    // macros of the form
    //     #define NameLock (&MainLWLockArray[N].lock)
    // which bindgen cannot translate.  Generate the twins from the header
    // itself, so no lock number is ever copied by hand.
    let lwlocknames_h = build_include.join("storage/lwlocknames.h");
    println!("cargo:rerun-if-changed={}", lwlocknames_h.display());
    let text = fs::read_to_string(&lwlocknames_h)
        .unwrap_or_else(|e| panic!("{}: {e}", lwlocknames_h.display()));
    let mut twins = String::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("#define ") else {
            continue;
        };
        let mut words = rest.split_whitespace();
        let (Some(name), Some(value)) = (words.next(), words.next()) else {
            continue;
        };
        let Some(index) = value
            .strip_prefix("(&MainLWLockArray[")
            .and_then(|v| v.strip_suffix("].lock)"))
            .and_then(|v| v.parse::<usize>().ok())
        else {
            continue;
        };
        twins.push_str(&format!(
            "/// `#define {name} (&MainLWLockArray[{index}].lock)`\n\
             #[inline(always)]\n\
             pub unsafe fn {name}() -> *mut LWLock {{\n\
             \x20   &raw mut (*MainLWLockArray.add({index})).lock\n\
             }}\n\n"
        ));
    }
    assert!(
        !twins.is_empty(),
        "{}: no lock definitions found; has the header's format changed?",
        lwlocknames_h.display()
    );
    fs::write(out_dir.join("lwlocknames.rs"), twins).unwrap();

    // Whether the C side was built with assertions.  The Rust Assert! macro
    // must agree with it, independently of the Cargo profile.
    let pg_config = fs::read_to_string(&pg_config_h)
        .unwrap_or_else(|e| panic!("{}: {e}", pg_config_h.display()));
    let cassert = pg_config
        .lines()
        .any(|l| l.trim_start().starts_with("#define USE_ASSERT_CHECKING"));
    fs::write(
        out_dir.join("config.rs"),
        format!(
            "/// True when the C side defines USE_ASSERT_CHECKING.\n\
             pub const ASSERT_CHECKING: bool = {cassert};\n"
        ),
    )
    .unwrap();

    for name in CONFIG_CFGS {
        println!("cargo:rustc-check-cfg=cfg({name})");
        if pg_config_defines(&pg_config, name) {
            println!("cargo:rustc-cfg={name}");
        }
    }
}

/// Whether pg_config.h has a `#define` line for exactly this name.
fn pg_config_defines(pg_config: &str, name: &str) -> bool {
    pg_config.lines().any(|l| {
        let mut words = l.split_whitespace();
        words.next() == Some("#define") && words.next() == Some(name)
    })
}

/// The prerequisites listed in a make-style dependency file
/// ("target: dep dep \\\n dep"), with backslash escapes resolved.
fn depfile_prerequisites(depfile: &str) -> Vec<String> {
    let rest = match depfile.split_once(": ") {
        Some((_target, rest)) => rest,
        None => return Vec::new(),
    };
    let mut deps = Vec::new();
    let mut cur = String::new();
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                // line continuation
                Some('\n') => {}
                Some(escaped) => cur.push(escaped),
                None => {}
            },
            c if c.is_whitespace() => {
                if !cur.is_empty() {
                    deps.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        deps.push(cur);
    }
    deps
}

fn macos_sdk_path() -> Option<String> {
    let out = Command::new("xcrun").arg("--show-sdk-path").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let path = String::from_utf8(out.stdout).ok()?;
    let path = path.trim();
    (!path.is_empty()).then(|| path.to_owned())
}
