//! Build script of the crate mod_plpgsql, the Rust part of the loadable
//! module plpgsql.
//!
//! It binds the module's own header, plpgsql.h, and the YYSTYPE union and
//! token codes of pl_gram.h, which bison generates from pl_gram.y in the
//! build directory (src/pl/plpgsql/src/meson.build), in a translation
//! unit that includes what pl_scanner.c includes before them.  Both belong
//! to the module, not to the server, so they are bound here and not in
//! pg_sys (port/RULES.md, section 12).  Only the items of plpgsql.h are
//! emitted, with the YYSTYPE union and the enum yytokentype of pl_gram.h;
//! every type they refer to in src/include (Datum, List, FunctionCallInfo,
//! core_YYSTYPE...) is pg_sys's, which plpgsql.rs brings into scope, so
//! that a Datum is one Rust type in the whole module.  The enum becomes the
//! module `yytokentype`, as the core grammar's does in pg_sys, and the
//! token numbers are bison's: none is written by hand.  The layout tests
//! bindgen writes are compile-time assertions, as in pg_sys.
//!
//! Clang reads src/include with the arguments pg_sys's own runs use, which
//! pg_sys's build script passes on through Cargo's `links` metadata
//! (DEP_PG_SYS_SOURCE_DIR, DEP_PG_SYS_BUILD_DIR, DEP_PG_SYS_CLANG_ARGS).
//!
//! It also passes on pg_sys's pg_config.h cfgs, as src/pg_sys/config_cfgs.rs
//! does for the backend crates, for the files of this module that have an
//! `#ifdef` on one of them.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());

    println!("cargo:rerun-if-env-changed=BINDGEN");
    for var in [
        "DEP_PG_SYS_SOURCE_DIR",
        "DEP_PG_SYS_BUILD_DIR",
        "DEP_PG_SYS_CLANG_ARGS",
        "DEP_PG_SYS_CONFIG_CFGS",
        "DEP_PG_SYS_CONFIG_CFGS_DEFINED",
    ] {
        println!("cargo:rerun-if-env-changed={var}");
    }
    let dep = |var: &str| {
        env::var(var)
            .unwrap_or_else(|_| panic!("{var} is not set: does the crate depend on pg_sys?"))
    };
    let source_dir = PathBuf::from(dep("DEP_PG_SYS_SOURCE_DIR"));
    let build_dir = PathBuf::from(dep("DEP_PG_SYS_BUILD_DIR"));
    let clang_args = dep("DEP_PG_SYS_CLANG_ARGS");

    // The cfgs, as config_cfgs.rs passes them on.
    for name in dep("DEP_PG_SYS_CONFIG_CFGS")
        .split(',')
        .filter(|n| !n.is_empty())
    {
        println!("cargo:rustc-check-cfg=cfg({name})");
    }
    for name in dep("DEP_PG_SYS_CONFIG_CFGS_DEFINED")
        .split(',')
        .filter(|n| !n.is_empty())
    {
        println!("cargo:rustc-cfg={name}");
    }

    // What pl_scanner.c includes, in its order: pl_gram.h needs
    // core_YYSTYPE from parser/scanner.h, and plpgsql.h's `#define YYLTYPE
    // int`, which keeps bison's struct YYLTYPE out of pl_gram.h.
    let wrapper = out_dir.join("plpgsql_wrapper.h");
    fs::write(
        &wrapper,
        "/* plpgsql_wrapper.h: written by src/pl/plpgsql/src/build.rs */\n\
         #include \"postgres.h\"\n\
         \n\
         #include \"mb/pg_wchar.h\"\n\
         #include \"parser/scanner.h\"\n\
         \n\
         #include \"plpgsql.h\"\n\
         #include \"pl_gram.h\"\n",
    )
    .unwrap();

    let bindings = out_dir.join("plpgsql_bindings.rs");
    let depfile = out_dir.join("plpgsql_bindings.d");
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
        .arg("--no-prepend-enum-name")
        .args(["--default-macro-constant-type", "signed"])
        .arg("--merge-extern-blocks")
        .arg("--no-derive-debug")
        .arg("--enable-function-attribute-detection")
        .args(["--allowlist-file", ".*/src/pl/plpgsql/src/plpgsql\\.h"])
        // What they refer to in src/include is pg_sys's.
        .args(["--blocklist-file", ".*/src/include/.*"])
        // From pl_gram.h: the semantic value union, and the token codes.
        .args(["--allowlist-type", "YYSTYPE"])
        .args(["--allowlist-type", "yytokentype"])
        .args(["--constified-enum-module", "yytokentype"])
        // Constants whose definition has a cast, which bindgen would emit
        // as a bare int (port/RULES.md, section 4): twins in plpgsql.rs.
        .args(["--blocklist-item", "PLPGSQL_XCHECK_ALL"])
        // String literals pasted together with a macro: twin in plpgsql.rs.
        .args(["--blocklist-item", "TEXTDOMAIN"])
        // `typedef void *yyscan_t;`, as four headers of src/include also
        // declare it: pg_sys's, so that the name is one type.
        .args(["--blocklist-type", "yyscan_t"])
        .arg("--");
    for a in clang_args.split('\x1f').filter(|a| !a.is_empty()) {
        cmd.arg(a);
    }
    cmd.arg(format!(
        "-I{}",
        source_dir.join("src/pl/plpgsql/src").display()
    ))
    .arg(format!(
        "-I{}",
        build_dir.join("src/pl/plpgsql/src").display()
    ));
    let status = cmd
        .status()
        .unwrap_or_else(|e| panic!("could not run {}: {e}", Path::new(&bindgen).display()));
    assert!(
        status.success(),
        "bindgen failed on plpgsql_wrapper.h: {status}"
    );

    // Rebuild when any header bindgen read changes (plpgsql.h, pl_gram.h,
    // the server's headers), but not for the wrapper, which this script
    // writes itself on every run.
    let deps =
        fs::read_to_string(&depfile).unwrap_or_else(|e| panic!("{}: {e}", depfile.display()));
    for path in depfile_prerequisites(&deps) {
        if !Path::new(&path).starts_with(&out_dir) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
}

/// The prerequisites of a Make-style dependency file (bindgen's
/// `--depfile`), as src/pg_sys/build.rs reads them.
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
