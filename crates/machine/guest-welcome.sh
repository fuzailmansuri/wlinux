#!/run/kw-lower/bin/busybox sh
# SPDX-License-Identifier: MIT
# The terminal's first lines. scripts/kernel puts this in place of unkernel's
# /usr/lib/kw/welcome.
PATH=/run/kw-lower/bin
echo "Welcome to wlinux ($(. /etc/os-release; echo "$PRETTY_NAME"))"
# What the start has to say about the disk with the user's changes, if anything.
for file in /run/kw-overlay.msg /run/kw-overlay.note; do
	[ ! -s $file ] || echo "$(cat $file)"
done
