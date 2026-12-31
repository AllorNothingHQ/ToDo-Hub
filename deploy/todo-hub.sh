#!/bin/sh
# The only way to run ToDo-Hub in the container. As root it gives the data folder to PUID:PGID and
# drops to that user, also for `docker exec <container> todo-hub reset-password`.
set -eu
# The database holds the password hash: only its owner reads it.
umask 077
program=/usr/local/lib/todo-hub/todo-hub
if [ "$(id -u)" = 0 ]; then
  # Digits only, and compared as numbers: "00" is root too.
  for id in "$PUID" "$PGID"; do
    case "$id" in
      '' | *[!0-9]*)
        echo "PUID and PGID must be numbers." >&2
        exit 1
        ;;
    esac
    if [ "$id" -eq 0 ]; then
      echo "PUID and PGID must not be 0: ToDo-Hub does not run as root." >&2
      exit 1
    fi
  done
  chown -R "$PUID:$PGID" /data
  exec setpriv --reuid "$PUID" --regid "$PGID" --clear-groups --no-new-privs "$program" "$@"
fi
exec "$program" "$@"
