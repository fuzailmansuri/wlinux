# SPDX-License-Identifier: MIT
# Connects Linux to the app, at the first login. scripts/kernel puts this into
# Linux as /etc/profile.d/wlinux.sh.
if ! grep -q ' 9p ' /proc/mounts; then
	mkdir -p ~/Files
	/usr/lib/kw/net wait
	# The Files app's folder (crates/machine/src/files.rs).
	sudo mount -t 9p -o trans=tcp,port=564,version=9p2000.L,msize=131096,cache=mmap,access=any,nosuid,nodev 10.0.2.2 ~/Files ||
		echo "The phone's files are not available in ~/Files."
	# All of Alpine's programs, not only the main ones.
	grep -q /community /etc/apk/repositories || sudo sed -i 's|^\(.*\)/main$|&\n\1/community|' /etc/apk/repositories
	# "Get apps" (crates/machine/src/apps.rs): each call carries out one apk command.
	(setsid sudo sh -c 'while :; do
		busybox nc 10.0.2.2 565 -e sh -c "read -r args && apk --wait 30 \$args 2>&1; echo end \$?" || sleep 5
	done' < /dev/null > /dev/null 2>&1 &)
fi
