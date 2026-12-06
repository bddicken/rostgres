# Copyright (c) 2022-2026, PostgreSQL Global Development Group

backend_sources += files(
)

# copyfuncs.c, equalfuncs.c, queryjumblefuncs.c, outfuncs.c and readfuncs.c,
# which include .c files generated in ../../include/nodes, were compiled
# into a static library of their own, nodefuncs, for that include path.
# They are Rust now, and include the generated .rs files beside those
# (src/include/nodes/meson.build), so the library is gone.
