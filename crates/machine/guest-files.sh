# SPDX-License-Identifier: MIT
# Connects ~/Files to the Files app's folder (crates/machine/src/files.rs), at
# the first login. scripts/kernel puts this into Linux as
# /etc/profile.d/wlinux-files.sh.
if ! grep -q ' 9p ' /proc/mounts; then
	mkdir -p ~/Files
	/usr/lib/kw/net wait
	sudo mount -t 9p -o trans=tcp,port=564,version=9p2000.L,msize=131096,cache=mmap,access=any,nosuid,nodev 10.0.2.2 ~/Files ||
		echo "The phone's files are not available in ~/Files."
fi
