<h1 align="center"><img src="docs/header.png" width="516" alt="wlinux: a penguin in a box, and the name in pixel letters"></h1>

Linux on your Android phone. Open the app, tap **Terminal**, and you have Alpine Linux:
install programs with `sudo apk add NAME`. It runs in a sandbox, so it cannot touch the rest
of your phone. It needs a 64-bit phone.

**Download it and read the docs at [wlinux.vercel.app](https://wlinux.vercel.app).**

<p align="center">
  <img src="docs/screenshots/home.png" width="23%" alt="wlinux's home screen: Linux is ready, with Open Terminal and quick actions for Get apps, Code, Files and Settings">
  <img src="docs/screenshots/terminal.png" width="23%" alt="Terminal with a second terminal open in a tab: the welcome text, then python3 dice.py rolls five dice">
  <img src="docs/screenshots/apps.png" width="23%" alt="Get apps: Python, Node.js and Ruby installed; C and C++, Java and PHP ready to install">
  <img src="docs/screenshots/code.png" width="23%" alt="Code, the editor: dice.py with its Python in colour">
</p>
<p align="center"><sub>Home · Terminal, with a second one in a tab · Get apps · Code</sub></p>

Built on [unkernel](https://github.com/pithings/unkernel) by [Pooya Parsa](https://github.com/pi0):
the Linux kernel compiled to WebAssembly. wlinux takes the kernel and the Alpine Linux disk from an
unkernel release (v0.3.0).

## How it works

**It runs on wasmtime.** The Linux kernel is a WebAssembly program, and wlinux runs it right on
the phone with [wasmtime](https://wasmtime.dev) (version 51). Linux programs are normal Alpine
Linux programs for 64-bit Arm. The kernel runs them, and turns the parts that run often into
WebAssembly so they run faster.

**It is sandboxed.** Linux is kept away from the rest of your phone in three ways:

1. **WebAssembly:** Linux can only use its own memory. It reaches the app only through a few
   fixed connections: a console, its disk, a virtual network cable, a clock and random numbers.
   The app checks everything that comes through them.
2. **An isolated Android process:** Linux runs in a separate process that Android gives no
   permissions, no files and no network of its own.
3. **The app decides what Linux gets:** its own disk, the app's Files folder (`~/Files` in
   Linux), and the internet. Devices on your Wi-Fi, such as your router, are blocked unless you
   turn on **Settings → Use the home network**.

So Linux cannot see your photos, contacts, messages or other apps. It only sees the files you
put in the Files folder.

## Use your phone's Linux from your laptop

See and edit your phone's files on your laptop, or use its terminal there. It works from
anywhere: the phone and the laptop do not need to be on the same Wi-Fi, and you need no
account.

Your files stay on the phone. You can save a copy on your laptop whenever you like.

These steps are for a Linux laptop (tried with Ubuntu).

### Set up once

**On the laptop**, install dumbpipe and sshfs:

    curl -L https://github.com/n0-computer/dumbpipe/releases/download/v0.40.4/dumbpipe-v0.40.4-linux-x86_64.tar.gz | tar xz
    sudo mv dumbpipe /usr/local/bin/
    sudo apt install sshfs
    mkdir -p ~/phone

**On the phone**, open Terminal and type `remote`. The first time, it installs what it needs,
which takes about 2 minutes. It shows your phone's **ticket**, a long word that starts with
`endpoint`. The ticket never changes, so save it on the laptop once:

    echo YOUR-TICKET > ~/.wlinux-ticket

Tip: on the phone, press and hold the ticket to select it, then copy it and send it to yourself.

### Each time

1. **Phone:** type `remote`. Note the password it shows. It is new each time.
2. **Laptop:** in a terminal window that you leave open:

       dumbpipe connect-tcp --addr 127.0.0.1:2222 $(cat ~/.wlinux-ticket)

3. **Laptop:** in a second window:

       sshfs -p 2222 -o dir_cache=no user@127.0.0.1: ~/phone

   The first time, type `yes` if the fingerprint is the one on the phone. Then type the
   password.

That's it: `~/phone` is now your phone's Linux, and `~/phone/Files` is the app's Files folder.
Open them with any program, for example `code ~/phone`. What you save on the phone shows up
there right away.

To use the phone's terminal on the laptop instead: `ssh -p 2222 user@127.0.0.1`

**When you are done:** on the laptop, type `fusermount -u ~/phone` and close the first window.
On the phone, type `remote stop`. If `fusermount` says "not found", `~/phone` was already
closed: that happens when the first window stops first, and it is fine.

### Save a copy on your laptop

While you are connected:

    rsync -a ~/phone/Files/ ~/phone-files/

It copies only what changed, and the copy stays when you disconnect. Files that you delete on
the phone stay in the copy.

### If something goes wrong

| You see | Do this |
|---|---|
| `Connection refused` | The first window is not running. Do step 2 again. |
| `Connection closed`, or nothing happens | Check that `remote` is running on the phone. If it has just started, wait a minute and try again. |
| `Permission denied` | Wrong password. It is new each time you type `remote`. |
| `REMOTE HOST IDENTIFICATION HAS CHANGED` | Linux on the phone was reset. Type `ssh-keygen -R "[127.0.0.1]:2222"` on the laptop and try again. |

**Keep your ticket and password to yourself.** Anyone with both can use your phone's Linux
while `remote` is running. For a new ticket, type `rm ~/.config/remote/key` on the phone, then
`remote` again.

More, such as sharing one screen or copying files: [docs/REMOTE.md](docs/REMOTE.md).

## Licence

MIT, see [LICENSE](LICENSE). The Linux kernel in the app is a separate GPL-2.0 program.
`remote` downloads [dumbpipe](https://github.com/n0-computer/dumbpipe) (MIT or Apache-2.0)
the first time you use it.
