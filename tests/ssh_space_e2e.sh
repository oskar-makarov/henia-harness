#!/usr/bin/env bash
# The full circle of Henia on a server over ssh (crates/henia-core/tests/ssh_space.rs)
# against an sshd of an ordinary user with keys made for this run. Nothing is installed and
# no setting of the system or of ~/.ssh is changed. Linux only, as root (for a private
# /etc/passwd with the test's user) or as any user who has an sshd.
#
#   apt-get download openssh-server libwrap0; dpkg-deb -x each of them into DIR
#   tests/ssh_space_e2e.sh start DIR LINUX_CORE   starts the server, prints the settings
#   tests/ssh_space_e2e.sh stop                   ends it and looks for what was left behind
#
# Then run `cargo test -p henia-core --test ssh_space` with the printed variables, on this
# system or on Windows with its own ssh.exe.
set -euo pipefail
HERE=$(cd "$(dirname "$0")/.." && pwd)
RUN=${HENIA_SSH_E2E:-/var/tmp/henia-ssh-e2e}
ID=47001
PORT=${HENIA_SSH_E2E_PORT:-28722}
MODEL=$((PORT + 1))

case "${1:-}" in
start)
  DIR=$(realpath "$2") CORE=$(realpath "$3")
  if getent passwd $ID >/dev/null; then echo "The user id $ID is taken here." >&2; exit 1; fi
  if [ -e "$RUN" ]; then echo "$RUN is there already: stop the last run first." >&2; exit 1; fi
  mkdir -p "$RUN/home/tester/shop/.git" "$RUN/etc" "$RUN/ssh"
  echo "a shop" > "$RUN/home/tester/shop/readme.txt"
  # A shell that talks must not disturb the protocol.
  echo 'echo "Welcome to @@henia-box"; echo "last login: never" >&2' > "$RUN/home/tester/.bashrc"
  ssh-keygen -q -t ed25519 -N '' -f "$RUN/ssh/host"
  ssh-keygen -q -t ed25519 -N '' -f "$RUN/ssh/key"
  # In the home folder: sshd wants every folder above the file safe, up to the home one.
  mkdir -m 700 "$RUN/home/tester/.ssh"
  cp "$RUN/ssh/key.pub" "$RUN/home/tester/.ssh/authorized_keys"
  cp "$HERE/crates/henia-core/tests/support/mock_model.py" "$RUN/model.py"
  { cat /etc/passwd; echo "tester:x:$ID:$ID::$RUN/home/tester:/bin/bash"; } > "$RUN/etc/passwd"
  { cat /etc/group; echo "tester:x:$ID:"; } > "$RUN/etc/group"
  cat > "$RUN/ssh/config" <<END
Port $PORT
ListenAddress 127.0.0.1
HostKey $RUN/ssh/host
PidFile none
UsePAM no
PasswordAuthentication no
KbdInteractiveAuthentication no
END
  cat > "$RUN/serve.sh" <<END
export LD_LIBRARY_PATH="$DIR/usr/lib/x86_64-linux-gnu"
"$DIR/usr/sbin/sshd" -D -f "$RUN/ssh/config" -E "$RUN/ssh/log" &
env -u LD_LIBRARY_PATH python3 "$RUN/model.py" $MODEL &
wait
END
  chown -R $ID:$ID "$RUN"; chmod 755 "$RUN"; chmod 700 "$RUN/home/tester" "$RUN/ssh"
  setsid unshare -m bash -c "mount --bind '$RUN/etc/passwd' /etc/passwd && mount --bind '$RUN/etc/group' /etc/group && exec setpriv --reuid $ID --regid $ID --clear-groups env -i HOME='$RUN/home/tester' PATH=/usr/local/bin:/usr/bin:/bin bash '$RUN/serve.sh'" > "$RUN.log" 2>&1 < /dev/null &
  for _ in $(seq 50); do
    if (exec 3<>/dev/tcp/127.0.0.1/$PORT) 2>/dev/null && (exec 3<>/dev/tcp/127.0.0.1/$MODEL) 2>/dev/null; then break; fi
    sleep 0.1
  done
  (exec 3<>/dev/tcp/127.0.0.1/$PORT) || { cat "$RUN.log" "$RUN/ssh/log" >&2; exit 1; }
  echo "export HENIA_TEST_SSHD_PORT=$PORT"
  echo "export HENIA_TEST_MODEL_URL=http://127.0.0.1:$MODEL/v1"
  echo "export HENIA_TEST_SSH_KEY=$RUN/ssh/key"
  echo "export HENIA_TEST_SSH_HOST_KEY='$(cut -d' ' -f1,2 "$RUN/ssh/host.pub")'"
  echo "export HENIA_TEST_LINUX_CORE=$CORE"
  echo "export HENIA_TEST_SSH=ssh"
  ;;
stop)
  left=0
  if pgrep -u $ID -f '\.henia-server' >/dev/null; then echo "LEFT: processes of Henia"; pgrep -u $ID -af '\.henia-server'; left=1; fi
  if ls -d "$RUN"/home/tester/.henia-server* 2>/dev/null; then echo "LEFT: the folder of Henia"; left=1; fi
  if [ ! -f "$RUN/home/tester/shop/readme.txt" ]; then echo "GONE: the project"; left=1; fi
  pkill -u $ID || true
  sleep 1
  pkill -KILL -u $ID || true
  rm -rf "$RUN" "$RUN.log"
  if [ $left = 0 ]; then echo "clean"; fi
  exit $left
  ;;
*) sed -n '2,15p' "$0"; exit 2 ;;
esac
