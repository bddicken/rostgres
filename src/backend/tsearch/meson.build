# Copyright (c) 2022-2026, PostgreSQL Global Development Group

backend_sources += files(
  'dict_thesaurus.c',
  'spell.c',
  'to_tsany.c',
  'ts_parse.c',
  'wparser_def.c',
)

install_subdir('dicts',
  install_dir: dir_data / 'tsearch_data',
  strip_directory: true)
