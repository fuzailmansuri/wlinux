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

## Use your laptop's files on your phone

Open, edit and save your laptop's files in the app's Files and Code. It works from anywhere:
the phone and the laptop do not need to be on the same Wi-Fi, and you need no account.

Your files stay on the laptop. The phone opens them there, so what you save on the phone is
saved on the laptop right away.

These steps are for a Linux laptop (tried with Ubuntu).

### Set up once

**On the laptop**, install dumbpipe and an SSH server:

    curl -L https://github.com/n0-computer/dumbpipe/releases/download/v0.40.4/dumbpipe-v0.40.4-linux-x86_64.tar.gz | tar xz
    sudo mv dumbpipe /usr/local/bin/
    sudo apt install openssh-server

This shows the laptop's fingerprint, which the phone shows you the first time:

    ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub

**On the phone**, open Terminal and type:

    remote
    remote stop
    sudo apk add sshfs
    mkdir -p ~/laptop

The first time, `remote` installs dumbpipe, which takes about 2 minutes. Wait until it shows a
ticket, then type `remote stop`.

### Each time

1. **Laptop:** in a terminal window that you leave open:

       dumbpipe listen-tcp --host 127.0.0.1:22

   It shows the laptop's **ticket**, a long word that starts with `endpoint`. It is new each
   time. Copy it and send it to yourself, for example in a chat or an email. Do not type it by
   hand: one wrong letter and it does not work.

2. **Phone:** in Terminal, type this with the ticket in place of `TICKET` (press and hold, then
   **Paste**):

       dumbpipe connect-tcp --addr 127.0.0.1:2200 TICKET > /dev/null 2>&1 &

   Wait about 10 seconds. Then type this, with your user name on the laptop in place of `NAME`:

       sshfs -p 2200 -o dir_cache=no NAME@127.0.0.1: ~/laptop

   The first time, type `yes` if the fingerprint is the laptop's. Then type the laptop's
   password.

3. **Phone:** in the app, open **Files**, then **laptop**. These are all your laptop's files:
   Desktop, Documents, Downloads and the rest. Open one in **Code**, change it and save, and it
   is saved on the laptop.

Tip: to open only one folder, put its name after the colon, for example
`NAME@127.0.0.1:Documents`.

### When you are done

1. **Phone:** save your files in Code. Then in Terminal:

       sudo umount ~/laptop
       pkill dumbpipe

   It is `umount`, without an "n". `pkill dumbpipe` also stops `remote` if it is running.

2. **Laptop:** press Ctrl+C in the first window.

Your files stay on the laptop as you last saved them.

### Good to know

- **A change on either side shows on the other,** because there is only one copy, on the laptop.
- **If the connection drops, saving fails, but what you typed stays in Code.** Connect again and
  save again.
- **The laptop must stay on.** Its screen can be off or locked, but it must not sleep. Closing
  the lid usually puts it to sleep.
- **Keep the ticket to yourself.** While the first window runs, anyone with it can try to log in
  to your laptop. Have a strong password there.

### If something goes wrong

| You see | Do this |
|---|---|
| `Connection reset by peer`, `Connection refused`, or `Done(2)` after the dumbpipe line | dumbpipe is not running on the phone, usually because the ticket is wrong or old. It is new each time the laptop's first window starts. Type `pkill dumbpipe`, then do step 2 again with the ticket the laptop shows now. |
| `Connection closed`, or nothing happens | Check that the laptop's first window is still running. Wait a minute and try again. |
| `Permission denied` | Wrong password. It is your laptop's password. |
| `Transport endpoint is not connected` | The connection dropped. Type `sudo umount ~/laptop`, then do step 2 again. |
| `umount: target is busy` | Terminal is inside `~/laptop`. Type `cd`, then `sudo umount ~/laptop` again. |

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


## Local LLMs, GPU Optimization & Meta Muse Glimmer 1.5

This fork adds an **AI Studio** tab (Home / NavBar / Settings) with:

- **Installable on-device GGUF models** tuned for 8 GB Android phones (such as the **Nothing Phone (3a)** with Snapdragon 7s Gen 3):
  - `Qwen 2.5 1.5B Instruct (Q4_K_M)` (~1.1 GB, default fast choice)
  - `Qwen 2.5 Coder 1.5B / 3B (Q4_K_M)` (shell/Python code audits)
  - `DeepSeek-R1 Distill 1.5B (Q4_K_M)` (reasoning & triage)
  - `Llama 3.2 3B Instruct (Q4_K_M)` & `Qwen 2.5 3B Instruct (Q4_K_M)`
  - `Qwen 2.5 7B (IQ4_XS)` (flagged as tight on 8 GB RAM)
- **8 GB RAM + Adreno / Vulkan GPU optimizer** (`GPU` tab):
  - Detects RAM, CPU cores, ABI, Vulkan version, and Snapdragon/Adreno GPUs.
  - Presets: **8 GB Balanced**, **8 GB Max Speed**, **Battery Saver**, and **Remote Glimmer**.
  - Tunes `--mmap`, Flash Attention (`-fa`), KV-cache quantization (`-ctk`/`-ctv q8_0|q4_0`), GPU layer offload (`-ngl`), context window (`-c`), and performance-core thread count (`-t 4`).
  - Exports a ready-to-run script to `~/Files/llm/start-llm.sh`.
- **Meta Muse Glimmer 1.5 (30B) Remote / LAN mode** (`Models` tab):
  - Because Muse Glimmer 1.5 (30B, ~15.7 GB Q4) needs ~18–24 GB VRAM/RAM, connect over Wi-Fi/LAN to a PC, Mac, or server running `muse-inference`, `llama-server`, or `Ollama`.
  - Includes a reasoning-effort selector (`low` / `medium` / `high` / `xhigh`) and connection tester.
- **Cybersecurity Expert Mode** (`Chat` tab):
  - Built-in defensive personas: *Pocket SecOps Analyst*, *Linux Hardening Auditor*, *Network Defense Tutor*, *Code & Script Reviewer*, and *Cyber Learning Coach*.
