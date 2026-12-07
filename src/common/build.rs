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
//!   (src/common/unicode/mbinterval_to_rust.rs).

use std::env;

include!("unicode/mbinterval_to_rust.rs");

fn main() {
    // The cfgs, as config_cfgs.rs passes them on.  Otherwise Cargo would
    // run this again whenever any file of the crate changes.
    println!("cargo:rerun-if-env-changed=DEP_PG_SYS_CONFIG_CFGS");
    println!("cargo:rerun-if-env-changed=DEP_PG_SYS_CONFIG_CFGS_DEFINED");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=unicode/mbinterval_to_rust.rs");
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
}
