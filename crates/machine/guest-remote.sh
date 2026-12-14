#!/bin/sh
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Shreya Deshannavar
# remote: lets your computer log in to this Linux from anywhere, until "remote stop".
# Cloudflare's tunnel is a connection that Linux makes itself, so the phone opens nothing
# to its network. Each time has its own address and password.
SSHD=/run/remote-sshd.pid TUNNEL=/tmp/remote-tunnel.pid LOG=/tmp/remote-tunnel.log PORT=2222
me=$(id -un)

stop() {
	sudo passwd -l "$me" > /dev/null 2>&1
	[ -f $SSHD ] && sudo kill "$(cat $SSHD)" 2>/dev/null
	tunnel=$(cat $TUNNEL 2>/dev/null)
	sudo rm -f $TUNNEL $SSHD $LOG
	# -9, as it would wait for whoever is logged in. Last, as that may be who typed this.
	[ -n "$tunnel" ] && kill -9 "$tunnel" 2>/dev/null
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
if ! apk info -e openssh tmux cloudflared > /dev/null; then
	echo "Installing what this needs..."
	# Alpine has cloudflared only among its newest packages.
	sudo apk add -q --no-progress openssh tmux && sudo apk add -q --no-progress \
		--repository https://dl-cdn.alpinelinux.org/alpine/edge/testing cloudflared ||
		fail "That did not work. Is there internet?"
fi

password=$(LC_ALL=C tr -dc 'a-hjkmnp-z2-9' < /dev/urandom | head -c 16 | sed 's/..../&-/g; s/-$//')
echo "$me:$password" | sudo chpasswd > /dev/null 2>&1 || fail "Could not set a password."
sudo ssh-keygen -A > /dev/null
sudo /usr/sbin/sshd -p $PORT -o ListenAddress=127.0.0.1 -o PidFile=$SSHD -o AllowUsers="$me" \
	-o PasswordAuthentication=yes -o MaxAuthTries=3
sleep 1 # it says only with this file that it has the port
[ -f $SSHD ] || fail "Could not start the SSH server. Is something else using port $PORT?"

echo "Connecting to Cloudflare..."
# http2: Linux has no UDP here, which it would try first.
setsid cloudflared tunnel --no-autoupdate --protocol http2 \
	--url ssh://127.0.0.1:$PORT > $LOG 2>&1 < /dev/null &
echo $! > $TUNNEL
for _ in $(seq 60); do
	grep -q 'Registered tunnel' $LOG && break
	sleep 1
done
grep -q 'Registered tunnel' $LOG || fail "Cloudflare does not answer. Try again later."
address=$(grep -o '[a-z0-9-]*\.trycloudflare\.com' $LOG | head -1)

cat <<END

Your computer needs "cloudflared" once: https://github.com/cloudflare/cloudflared
Then, in a minute, type there:

  ssh -o ProxyCommand="cloudflared access ssh --hostname %h" $me@$address

Password: $password
It first shows this fingerprint: $(ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub | cut -d' ' -f2)

To share one screen, type on both:  tmux new -A -s work
Whoever has the address and the password can use this Linux. To end it:  remote stop
END
