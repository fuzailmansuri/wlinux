#!/bin/sh
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Shreya Deshannavar
# remote: lets your computer log in to this Linux from anywhere, until "remote stop".
# dumbpipe (https://github.com/n0-computer/dumbpipe, MIT or Apache-2.0) reaches a relay on
# the internet with a connection that Linux makes itself, so the phone opens nothing to its
# network. Its key stays, so the ticket is the same each time; the password is new each time.
SSHD=/run/remote-sshd.pid PIPE=/tmp/remote-pipe.pid LOG=/tmp/remote-pipe.log PORT=2222
KEY=$HOME/.config/remote/key DP=/usr/local/bin/dumbpipe
# Linux here runs 64-bit ARM programs, whatever the phone's processor.
DP_URL=https://github.com/n0-computer/dumbpipe/releases/download/v0.40.4/dumbpipe-v0.40.4-linux-aarch64.tar.gz
DP_SUM=71da64f13fec9f429626ea42df36d91fbed3b3b8e8dedd4038f41661d0eed9d7
me=$(id -un)

stop() {
	sudo passwd -l "$me" > /dev/null 2>&1
	[ -f $SSHD ] && sudo kill "$(cat $SSHD)" 2>/dev/null
	pipe=$(cat $PIPE 2>/dev/null)
	sudo rm -f $PIPE $SSHD $LOG
	# -9, as it would wait for whoever is logged in. Last, as that may be who typed this.
	[ -n "$pipe" ] && kill -9 "$pipe" 2>/dev/null
}

fail() {
	stop
	echo "$1"
	exit 1
}

case "$1" in
"") ;;
stop) stop; echo "Nobody can log in from outside any more."; exit ;;
*) echo "usage: remote, or: remote stop"; exit 2 ;;
esac

stop
if ! apk info -e openssh tmux > /dev/null || [ ! -x $DP ]; then
	echo "Installing what this needs..."
	tmp=$(mktemp -d)
	sudo apk add -q --no-progress openssh tmux &&
		wget -qO "$tmp/dp.tar.gz" $DP_URL &&
		echo "$DP_SUM  $tmp/dp.tar.gz" | sha256sum -c -s &&
		tar -xzf "$tmp/dp.tar.gz" -C "$tmp" &&
		sudo install -m 755 "$tmp/dumbpipe" $DP
	ok=$?
	rm -rf "$tmp"
	[ $ok = 0 ] || fail "That did not work. Is there internet?"
fi

# The key makes the ticket. A new one (rm the key) gives a new ticket.
if [ ! -s "$KEY" ]; then
	mkdir -p "${KEY%/*}"
	(umask 077 && LC_ALL=C tr -dc 0-9a-f < /dev/urandom | head -c 64 > "$KEY")
fi
ticket=$(IROH_SECRET=$(cat "$KEY") $DP generate-ticket 2>/dev/null)
[ -n "$ticket" ] || fail "Could not make the ticket."

password=$(LC_ALL=C tr -dc 'a-hjkmnp-z2-9' < /dev/urandom | head -c 16 | sed 's/..../&-/g; s/-$//')
echo "$me:$password" | sudo chpasswd > /dev/null 2>&1 || fail "Could not set a password."
sudo ssh-keygen -A > /dev/null
sudo /usr/sbin/sshd -p $PORT -o ListenAddress=127.0.0.1 -o PidFile=$SSHD -o AllowUsers="$me" \
	-o PasswordAuthentication=yes -o MaxAuthTries=3
sleep 1 # it says only with this file that it has the port
[ -f $SSHD ] || fail "Could not start the SSH server. Is something else using port $PORT?"

echo "Connecting..."
IROH_SECRET=$(cat "$KEY") setsid $DP listen-tcp --host 127.0.0.1:$PORT > $LOG 2>&1 < /dev/null &
echo $! > $PIPE
for _ in $(seq 60); do
	grep -q 'Forwarding' $LOG && break
	sleep 1
done
grep -q 'Forwarding' $LOG || fail "dumbpipe did not start. Try again later."

cat <<END

Your ticket, the same each time:

  $ticket

On your computer, which needs "dumbpipe" once
(https://github.com/n0-computer/dumbpipe/releases), leave this running:

  dumbpipe connect-tcp --addr 127.0.0.1:$PORT $ticket

Then, in another window:

  ssh -p $PORT $me@127.0.0.1

Password: $password
It first shows this fingerprint: $(ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub | cut -d' ' -f2)

To share one screen, type on both:  tmux new -A -s work
Whoever has the ticket and the password can use this Linux. To end it:  remote stop
END
