# Your phone's Linux and your laptop

The [README](../README.md) has the main steps: set up once, then `remote` on the phone,
`dumbpipe` and `sshfs` on the laptop. This page has more.

## How it works

`remote` starts an SSH server that only Linux itself can reach, and
[dumbpipe](https://github.com/n0-computer/dumbpipe), which connects out to a free relay on the
internet. Your laptop's `dumbpipe` finds the phone through that relay by its ticket. So the
phone and the laptop can be on any internet, and the phone opens nothing to its network.

- **The ticket** stays the same each time, so you save it on the laptop once. It comes from a
  key in `~/.config/remote/key` on the phone. For a new ticket: `rm ~/.config/remote/key`,
  then `remote`.
- **The password** is new each time you type `remote`.
- **`remote stop`** cuts off everyone at once and locks the password.

Whoever has the ticket and the password can use your phone's Linux, with everything in it and
in the Files folder, while `remote` is running. Give them to nobody. Leave wlinux running
meanwhile.

The relay is run by dumbpipe's makers, for free, without a promise that it is always up.

## Share one screen

Log in from the laptop with `ssh -p 2222 user@127.0.0.1` (with the first window of the README
running). Then type `tmux new -A -s work` on the phone and on the laptop: both show the same
terminal.

## Copy one file

With the first window of the README running, from the laptop to the phone's Files folder:

    scp -P 2222 photo.jpg user@127.0.0.1:Files/

And back:

    scp -P 2222 user@127.0.0.1:Files/photo.jpg .

## Save a copy on the same Wi-Fi, without the relay

Here the phone sends its files straight to the laptop. Both must be on the same Wi-Fi.

**Once:**

1. On the laptop, install an SSH server, so that the phone can log in to it:

       sudo apt install openssh-server

   `hostname -I` on the laptop shows its address first, for example `192.168.1.20`.
   `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub` shows its fingerprint.
2. On the phone, in wlinux's Settings, turn on **Use the home network**.
3. On the phone, in Terminal: `sudo apk add rsync`

**Each time**, on the phone, with your user name on the laptop and its address:

    rsync -a ~/Files/ NAME@ADDRESS:phone-files/

The first time, answer `yes` if the fingerprint is the laptop's. Then type the laptop's
password. The files are in `~/phone-files` on the laptop.

To undo this: turn **Use the home network** off again, and on the phone type
`ssh-keygen -R ADDRESS`. To stop other devices on the Wi-Fi from logging in to the laptop:
`sudo systemctl disable --now ssh` on the laptop.

## From the phone to the laptop

Here the laptop is the one you log in to. Not tried yet.

1. On the laptop, install an SSH server: `sudo apt install openssh-server`. Then:

       dumbpipe listen-tcp --host 127.0.0.1:22

   It shows a long ticket. Send it to your phone.
2. On the phone, type `remote` once, so that dumbpipe is there, then `remote stop`.
3. On the phone, with the laptop's ticket and your user name on the laptop:

       dumbpipe connect-tcp --addr 127.0.0.1:2200 TICKET > /dev/null 2>&1 &
       ssh -p 2200 NAME@127.0.0.1

4. When you are done: Ctrl+C on the laptop, and `pkill dumbpipe` on the phone.

While the laptop's `dumbpipe` runs, whoever has its ticket can try to log in to your laptop.
Have a strong password there.

## Mac and Windows

dumbpipe has downloads for both on its
[releases page](https://github.com/n0-computer/dumbpipe/releases). Logging in with `ssh` works
there too. Not tried yet; `sshfs` needs more on both.
