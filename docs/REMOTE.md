# Connect your phone's Linux and your laptop

They do not have to be on the same Wi-Fi. The connection goes over the internet, through
Cloudflare's free tunnel.

**You do not need a Cloudflare account.** Each time, wlinux gets a temporary address of its own.
wlinux contains no Cloudflare account, so nobody shares one.

Install `cloudflared` on the laptop once: https://github.com/cloudflare/cloudflared

## Laptop to phone

1. On the phone, in Terminal, type `remote`. The first time it installs what it needs, which
   takes about 2 minutes.
2. It shows a command, a password and a fingerprint. Wait a minute, then run the command on the
   laptop.
3. The laptop shows a fingerprint and asks whether to go on. If it is the one on the phone, answer
   `yes`, then type the password.
4. When you are done, type `remote stop` on the phone. It cuts off everyone at once.

Whoever has the address and the password can use your phone's Linux, with everything in it and in
the shared folder. Give them to nobody. Both are new each time. Leave wlinux running meanwhile.

To see the same screen on both, type `tmux new -A -s work` on the phone and on the laptop.

To copy a file from the laptop to the shared folder, with the address that `remote` shows:

    scp -o ProxyCommand="cloudflared access ssh --hostname %h" photo.jpg user@ADDRESS:Files/

## See the phone's files on the laptop

The laptop can show the phone's Linux as one of its folders. What you save on the phone, in
Terminal or in Code, is there on the laptop at once. Nothing is copied: the files stay on the
phone. This needs a Linux laptop; it was tried with Ubuntu. Mac and Windows: not tried.

Once, on the laptop:

    sudo apt install sshfs
    mkdir -p ~/phone

Each time:

1. On the phone, type `remote` and wait a minute.
2. On the laptop, with the `user@ADDRESS` part of the command that `remote` shows:

       sshfs -o ProxyCommand="cloudflared access ssh --hostname %h" -o dir_cache=no user@ADDRESS: ~/phone

   Answer `yes` if the fingerprint is the one on the phone, then type the password.
3. `~/phone` is now Linux's home folder on the phone, and `~/phone/Files` is the Files app's
   folder. Open them with any program, for example `code ~/phone`.
4. When you are done: `fusermount -u ~/phone` on the laptop, then `remote stop` on the phone.

`dir_cache=no` makes the laptop ask the phone every time, so a change shows at once.
"Connection reset by peer" means Cloudflare does not know the address yet: wait a minute and
try again.

## Phone to laptop

Here the laptop (Linux or a Mac) has the tunnel. It needs an SSH server; on Ubuntu or Debian:
`sudo apt install openssh-server`.

1. On the laptop: `cloudflared tunnel --url ssh://localhost:22`. It shows an address that ends in
   `.trycloudflare.com`.
2. On the phone, once:

       sudo apk add openssh
       sudo apk add --repository https://dl-cdn.alpinelinux.org/alpine/edge/testing cloudflared

3. On the phone, with your user name on the laptop:

       ssh -o ProxyCommand="cloudflared access ssh --hostname %h" NAME@ADDRESS

4. When you are done, press Ctrl+C on the laptop.

While this runs, anyone who has the address can try to log in to your laptop. Have a strong
password there.
