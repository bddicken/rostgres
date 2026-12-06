//! Translates the conversion maps that utf8_and_gb18030.c includes into Rust, in
//! OUT_DIR (src/backend/utils/mb/Unicode/map_to_rust.rs).

include!("../../Unicode/map_to_rust.rs");

fn main() {
    map_to_rust(&["gb18030_to_utf8.map", "utf8_to_gb18030.map"]);
}
