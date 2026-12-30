#!/bin/sh
# Starts as root only to give the data folder to PUID:PGID, then drops root.
set -eu
if [ "$(id -u)" = 0 ]; then
  if [ "$PUID" = 0 ]; then
    echo "PUID must not be 0: ToDo-Hub does not run as root." >&2
    exit 1
  fi
  chown -R "$PUID:$PGID" /data
  exec setpriv --reuid "$PUID" --regid "$PGID" --clear-groups --no-new-privs todo-hub "$@"
fi
exec todo-hub "$@"
