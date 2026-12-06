//! Translates the conversion maps that utf8_and_iso8859.c includes into Rust, in
//! OUT_DIR (src/backend/utils/mb/Unicode/map_to_rust.rs).

include!("../../Unicode/map_to_rust.rs");

fn main() {
    map_to_rust(&[
        "iso8859_10_to_utf8.map",
        "iso8859_13_to_utf8.map",
        "iso8859_14_to_utf8.map",
        "iso8859_15_to_utf8.map",
        "iso8859_2_to_utf8.map",
        "iso8859_3_to_utf8.map",
        "iso8859_4_to_utf8.map",
        "iso8859_5_to_utf8.map",
        "iso8859_6_to_utf8.map",
        "iso8859_7_to_utf8.map",
        "iso8859_8_to_utf8.map",
        "iso8859_9_to_utf8.map",
        "utf8_to_iso8859_10.map",
        "utf8_to_iso8859_13.map",
        "utf8_to_iso8859_14.map",
        "utf8_to_iso8859_15.map",
        "utf8_to_iso8859_16.map",
        "utf8_to_iso8859_2.map",
        "utf8_to_iso8859_3.map",
        "utf8_to_iso8859_4.map",
        "utf8_to_iso8859_5.map",
        "utf8_to_iso8859_6.map",
        "utf8_to_iso8859_7.map",
        "utf8_to_iso8859_8.map",
        "utf8_to_iso8859_9.map",
        "iso8859_16_to_utf8.map",
    ]);
}
