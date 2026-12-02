//! Build script of the crates that need pg_config.h's symbols as cfgs.
//!
//! pg_sys's build script decides which of the symbols in its CONFIG_CFGS
//! pg_config.h defines, and which of those in its MANUAL_CFGS
//! pg_config_manual.h defines (MEMORY_CONTEXT_CHECKING), and sets them as
//! cfgs of pg_sys.  A cfg reaches only
//! the crate whose build script sets it, so a backend crate whose ported C
//! has an `#ifdef` on one of them (`#ifdef USE_ICU`) names this file as its
//! build script, and gets the same cfgs from pg_sys through Cargo's `links`
//! metadata.  There are two lists, both in src/pg_sys/build.rs.

use std::env;

fn main() {
    // Otherwise Cargo would run this again whenever any file of the crate
    // changes.
    println!("cargo:rerun-if-env-changed=DEP_PG_SYS_CONFIG_CFGS");
    println!("cargo:rerun-if-env-changed=DEP_PG_SYS_CONFIG_CFGS_DEFINED");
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
}
