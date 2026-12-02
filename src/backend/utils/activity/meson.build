# Copyright (c) 2022-2026, PostgreSQL Global Development Group

backend_sources += files(
  'backend_status.c',
  'pgstat_shmem.c',
)

# wait_event.c used to be built here as a static library of its own
# (wait_event_names), because it includes a .c file generated in
# ../../../include/utils.  It is wait_event.rs now, in the be_utils_activity
# crate; build.rs of pg_sys generates the Rust form of the included file.
