# Copyright (c) 2022-2026, PostgreSQL Global Development Group

# numeric.c used to be built here as a static library of its own, with
# vectorize_cflags, because some of its loops benefit from
# auto-vectorization.  It is numeric.rs now, in the be_utils_adt crate.

backend_sources += files(
  'ruleutils.c',
)


jsonpath_scan = custom_target('jsonpath_scan',
  input: 'jsonpath_scan.l',
  output: 'jsonpath_scan.c',
  command: [flex_cmd, '--no-backup', '--', '-CF', '-p', '-p'],
)
generated_sources += jsonpath_scan

jsonpath_gram = custom_target('jsonpath_parse',
  input: 'jsonpath_gram.y',
  kwargs: bison_kw,
)
generated_sources += jsonpath_gram.to_list()

# so we don't need to add . as an include dir for the whole backend
backend_link_with += static_library('jsonpath',
  jsonpath_scan, jsonpath_gram,
  dependencies: [backend_code],
  include_directories: include_directories('.'),
  kwargs: internal_lib_args,
)

#generated_backend_sources += jsonpath_gram.to_list()
