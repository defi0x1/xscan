#!/bin/sh
# A database uploaded as /data/seed.db replaces the current one at the next start.
set -e
if [ -f /data/seed.db ]; then
  rm -f /data/xscan.db /data/xscan.db-wal /data/xscan.db-shm
  mv /data/seed.db /data/xscan.db
fi
exec xscan
