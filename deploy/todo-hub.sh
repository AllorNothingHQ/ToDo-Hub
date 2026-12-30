#!/bin/sh
# The only way to run ToDo-Hub in the container. As root it gives the data folder to PUID:PGID and
# drops to that user, also for `docker exec <container> todo-hub reset-password`.
set -eu
# The database holds the password hash: only its owner reads it.
umask 077
program=/usr/local/lib/todo-hub/todo-hub
if [ "$(id -u)" = 0 ]; then
  if [ "$PUID" = 0 ]; then
    echo "PUID must not be 0: ToDo-Hub does not run as root." >&2
    exit 1
  fi
  chown -R "$PUID:$PGID" /data
  exec setpriv --reuid "$PUID" --regid "$PGID" --clear-groups --no-new-privs "$program" "$@"
fi
exec "$program" "$@"
