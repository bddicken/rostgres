# Copyright (c) 2022-2026, PostgreSQL Global Development Group

# Built from Rust: src/backend/meson.build lists the module in rust_modules
# and builds its static library (port/RULES.md, section 12).
pgoutput_sources = []

if host_system == 'windows'
  pgoutput_sources += rc_lib_gen.process(win32ver_rc, extra_args: [
    '--NAME', 'pgoutput',
    '--FILEDESC', 'pgoutput - standard logical replication output plugin',])
endif

pgoutput = shared_module('pgoutput',
  pgoutput_sources,
  kwargs: pg_rust_mod_args['pgoutput'],
)

backend_targets += pgoutput
