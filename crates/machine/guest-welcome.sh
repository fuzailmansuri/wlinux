#!/run/kw-lower/bin/busybox sh
# SPDX-License-Identifier: MIT
# The terminal's first lines. scripts/kernel puts this in place of unkernel's
# /usr/lib/kw/welcome.
PATH=/run/kw-lower/bin
printf '\033[1mwlinux\033[0m\033[90m · Linux on your phone\033[0m\n'
printf '\033[90m%-8s\033[0m%s\n' System "$(. /etc/os-release; echo "$PRETTY_NAME")" Files '~/Files' Apps 'sudo apk add NAME'
echo
# What the start has to say about the disk with the user's changes, if anything.
for file in /run/kw-overlay.msg /run/kw-overlay.note; do
	[ ! -s $file ] || echo "$(cat $file)"
done
