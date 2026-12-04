# Copyright (c) 2022-2026, PostgreSQL Global Development Group

backend_sources += files(
  'clog.c',
  'multixact.c',
  'parallel.c',
  'slru.c',
  'twophase.c',
  'twophase_rmgr.c',
  'xact.c',
  'xlog.c',
  'xloginsert.c',
  'xlogprefetcher.c',
  'xlogrecovery.c',
  'xlogstats.c',
)

# used by frontend programs to build a frontend xlogreader
xlogreader_sources = files(
  'xlogreader.c',
)

backend_sources += xlogreader_sources
