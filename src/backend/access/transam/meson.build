# Copyright (c) 2022-2026, PostgreSQL Global Development Group

backend_sources += files(
  'multixact.c',
  'parallel.c',
  'twophase.c',
  'twophase_rmgr.c',
  'xact.c',
  'xlog.c',
  'xlogrecovery.c',
  'xlogstats.c',
)

# used by frontend programs to build a frontend xlogreader
xlogreader_sources = files(
  'xlogreader.c',
)

backend_sources += xlogreader_sources
