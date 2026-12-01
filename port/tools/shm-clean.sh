#!/bin/sh
# Remove System V shared memory segments left behind by Postgres servers that
# were killed.  macOS allows 32 segments in all (kern.sysv.shmmni), and each
# test server needs one, so a dozen leaked ones make the test suites fail
# with "could not create shared memory segment: No space left on device".
#
# Only a segment that is this user's, has nothing attached, has the size of
# Postgres's shmem stub, and whose creating process is gone is removed.
[ "$(uname)" = Darwin ] || exit 0
ipcs -m -a | awk -v u="$(id -un)" '/^m/ && $5 == u && $9 == 0 && $10 <= 56 {print $2, $11}' |
while read -r id pid; do
	kill -0 "$pid" 2>/dev/null && continue
	ipcrm -m "$id" && echo "shm-clean: removed orphaned segment $id"
done
exit 0
