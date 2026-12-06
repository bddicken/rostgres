//! Translates the conversion maps that utf8_and_win.c includes into Rust, in
//! OUT_DIR (src/backend/utils/mb/Unicode/map_to_rust.rs).

include!("../../Unicode/map_to_rust.rs");

fn main() {
    map_to_rust(&[
        "utf8_to_win1250.map",
        "utf8_to_win1251.map",
        "utf8_to_win1252.map",
        "utf8_to_win1253.map",
        "utf8_to_win1254.map",
        "utf8_to_win1255.map",
        "utf8_to_win1256.map",
        "utf8_to_win1257.map",
        "utf8_to_win1258.map",
        "utf8_to_win866.map",
        "utf8_to_win874.map",
        "win1250_to_utf8.map",
        "win1251_to_utf8.map",
        "win1252_to_utf8.map",
        "win1253_to_utf8.map",
        "win1254_to_utf8.map",
        "win1255_to_utf8.map",
        "win1256_to_utf8.map",
        "win1257_to_utf8.map",
        "win866_to_utf8.map",
        "win874_to_utf8.map",
        "win1258_to_utf8.map",
    ]);
}
