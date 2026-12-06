//! Translates the conversion maps that utf8_and_cyrillic.c includes into Rust, in
//! OUT_DIR (src/backend/utils/mb/Unicode/map_to_rust.rs).

include!("../../Unicode/map_to_rust.rs");

fn main() {
    map_to_rust(&[
        "utf8_to_koi8r.map",
        "koi8r_to_utf8.map",
        "utf8_to_koi8u.map",
        "koi8u_to_utf8.map",
    ]);
}
