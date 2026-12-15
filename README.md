# wlinux

Linux on your Android phone. wlinux runs Alpine Linux inside a WebAssembly sandbox in one app,
so you can use a terminal and install normal Linux programs with `sudo apk add NAME`. The
Linux terminal needs a 64-bit phone.

## See the phone's files on your laptop

Your laptop can show the phone's Linux as one of its folders. What you save on the phone, in
Terminal or in Code, is there on the laptop at once. Nothing is copied: the files stay on the
phone. The phone and the laptop do not have to be on the same Wi-Fi.

This needs a Linux laptop; it was tried with Ubuntu. Mac and Windows: not tried.

**Once, on the laptop:**

1. Install `cloudflared`: https://github.com/cloudflare/cloudflared
2. Install `sshfs` and make a folder for the phone:

       sudo apt install sshfs
       mkdir -p ~/phone

**Each time:**

1. On the phone, in wlinux's Terminal, type `remote`. The first time it installs what it
   needs, which takes about 2 minutes. It shows a command, a password and a fingerprint. Wait
   a minute.
2. On the laptop, with the `user@ADDRESS` part of the command that `remote` shows:

       sshfs -o ProxyCommand="cloudflared access ssh --hostname %h" -o dir_cache=no user@ADDRESS: ~/phone

   Answer `yes` if the fingerprint is the one on the phone, then type the password.
3. `~/phone` is now Linux's home folder on the phone, and `~/phone/Files` is the Files app's
   folder. Open them with any program, for example `code ~/phone`.
4. When you are done: `fusermount -u ~/phone` on the laptop, then `remote stop` on the phone.

"Connection reset by peer" means Cloudflare does not know the address yet: wait a minute and
try again. If a new address still does not work after a few minutes, Cloudflare may be
refusing new tunnels from your internet for a while, because too many were made: try again
in an hour, and type `remote` only once each time. Whoever has the address and the password
can use your phone's Linux, so give them to nobody. Both are new each time.

More, such as logging in to the phone's Linux from the laptop: [docs/REMOTE.md](docs/REMOTE.md).

## Keep a copy of the phone's files on your laptop

`~/phone` shows the phone's files only while it is connected. To keep a copy on the laptop that
stays, use `rsync`, in one of two ways. Either way, it copies only what changed since the last
time. A file you delete on the phone stays in the copy, and changes you make to the copy do not
go back to the phone.

### From anywhere, through Cloudflare

The phone and the laptop can be on any internet. First connect `~/phone` as above, then on the
laptop:

    rsync -a ~/phone/Files/ ~/phone-files/

To copy every 10 seconds while you work, until the connection ends or you press Ctrl+C:

    while rsync -a ~/phone/Files/ ~/phone-files/; do sleep 10; done

### On the same Wi-Fi, without Cloudflare

Here the phone sends its files straight to the laptop. Both must be on the same Wi-Fi.

**Once:**

1. On the laptop, install an SSH server, so that the phone can log in to it:

       sudo apt install openssh-server

   Find the laptop's address on the Wi-Fi: `hostname -I` on the laptop shows it first, for
   example `192.168.1.20`. Find its fingerprint:
   `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub`
2. On the phone, in wlinux's Settings, turn on **Use the home network**.
3. On the phone, in Terminal: `sudo apk add rsync`

**Each time**, on the phone, with your user name on the laptop and its address:

    rsync -a ~/Files/ NAME@ADDRESS:phone-files/

The first time, answer `yes` if the fingerprint is the laptop's. Then type the laptop's
password. The files are in `~/phone-files` on the laptop.

To undo this: turn **Use the home network** off again, and on the phone type
`ssh-keygen -R ADDRESS` so that it forgets the laptop. To stop other devices on the Wi-Fi from
logging in to the laptop: `sudo systemctl disable --now ssh` on the laptop.

## Licence

MIT, see [LICENSE](LICENSE). The Linux kernel in the app is a separate GPL-2.0 program.
