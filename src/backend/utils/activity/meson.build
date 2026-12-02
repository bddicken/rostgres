# Copyright (c) 2022-2026, PostgreSQL Global Development Group

backend_sources += files(
  'backend_status.c',
  'pgstat.c',
  'pgstat_backend.c',
  'pgstat_database.c',
  'pgstat_replslot.c',
  'pgstat_shmem.c',
  'pgstat_xact.c',
)

# this includes a .c file with contents generated in ../../../include/activity,
# seems nicer to not add that as an include path for the whole backend.
waitevent_sources = files(
  'wait_event.c',
)

wait_event = static_library('wait_event_names',
  waitevent_sources,
  dependencies: [backend_code],
  kwargs: internal_lib_args,
)

backend_link_with += wait_event
