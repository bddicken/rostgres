//! Build script of be_common.
//!
//! It passes on pg_sys's pg_config.h cfgs, as src/pg_sys/config_cfgs.rs
//! does for the backend crates, for the files of this directory that have
//! an `#ifdef` on one of them.
//!
//! It translates the generated tables that the ported files include from
//! src/include/common into Rust, in OUT_DIR; nothing generated is checked
//! in (port/DECISIONS.md, 7):
//!
//! * the interval tables of wchar.c's ucs_wcwidth()
//!   (src/common/unicode/mbinterval_to_rust.rs);
//! * the tables of unicode_norm.c, unicode_case.c and unicode_category.c
//!   (src/common/unicode/tables_to_rust.rs);
//! * the Ryu tables of d2s.c and f2s.c, d2s_full_table.h and digit_table.h,
//!   which are in src/common itself (src/common/ryu_tables_to_rust.rs;
//!   added by c4).

use std::env;

include!("unicode/mbinterval_to_rust.rs");

/* in a module of its own: its imports and items stay out of the way of the
 * other translators included here */
mod tables_to_rust {
    include!("unicode/tables_to_rust.rs");
}

/* in a module of its own, as tables_to_rust: its `use std::path::{Path,
 * PathBuf}` would clash with mbinterval_to_rust.rs's `use std::path::PathBuf` */
mod ryu_tables_to_rust {
    include!("ryu_tables_to_rust.rs");
}

fn main() {
    // The cfgs, as config_cfgs.rs passes them on.  Otherwise Cargo would
    // run this again whenever any file of the crate changes.
    println!("cargo:rerun-if-env-changed=DEP_PG_SYS_CONFIG_CFGS");
    println!("cargo:rerun-if-env-changed=DEP_PG_SYS_CONFIG_CFGS_DEFINED");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=unicode/mbinterval_to_rust.rs");
    println!("cargo:rerun-if-changed=unicode/tables_to_rust.rs");
    println!("cargo:rerun-if-changed=ryu_tables_to_rust.rs");
    let all = env::var("DEP_PG_SYS_CONFIG_CFGS")
        .expect("DEP_PG_SYS_CONFIG_CFGS is not set: does the crate depend on pg_sys?");
    let defined = env::var("DEP_PG_SYS_CONFIG_CFGS_DEFINED")
        .expect("DEP_PG_SYS_CONFIG_CFGS_DEFINED is not set: does the crate depend on pg_sys?");
    for name in all.split(',').filter(|n| !n.is_empty()) {
        println!("cargo:rustc-check-cfg=cfg({name})");
    }
    for name in defined.split(',').filter(|n| !n.is_empty()) {
        println!("cargo:rustc-cfg={name}");
    }

    // wchar.c: ucs_wcwidth()
    mbinterval_to_rust(&[
        "unicode_nonspacing_table.h",
        "unicode_east_asian_fw_table.h",
    ]);

    // unicode_norm.c (the server's #includes), unicode_case.c,
    // unicode_category.c
    tables_to_rust::unicode_tables_to_rust(
        &std::path::Path::new(&env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"))
            .join("../include/common")
            .canonicalize()
            .expect("src/include/common"),
        &[
            "unicode_norm_hashfunc.h",
            "unicode_normprops_table.h",
            "unicode_case_table.h",
            "unicode_category_table.h",
        ],
    );

    // d2s.c and f2s.c: the Ryu tables (added by c4)
    ryu_tables_to_rust::ryu_tables_to_rust(&["d2s_full_table.h", "digit_table.h"]);
}
