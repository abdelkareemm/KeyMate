#!/bin/bash
# Runs KeyMate.RouterE2E under the shared live-input lock (artifacts/.live-input.lock). Usage: run-locked.sh [args...]
cd "$(dirname "$0")/../.."
LOCK=artifacts/.live-input.lock
for i in $(seq 1 120); do
  if ( set -o noclobber; echo "router-agent $$" > $LOCK ) 2>/dev/null; then break; fi
  echo "lock held by: $(cat $LOCK 2>/dev/null); waiting"; sleep 5
  if [ $i = 120 ]; then echo "gave up waiting for lock"; exit 9; fi
done
trap 'rm -f $LOCK' EXIT
timeout 900 tests/KeyMate.RouterE2E/bin/Debug/net8.0-windows/KeyMate.RouterE2E.exe "$@" 2>&1
echo "exit=$?"
