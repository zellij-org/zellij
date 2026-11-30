# SSH sucked until I did this one thing

## Before the first take

Copy the setup script to a permanent place, because `/tmp` can be cleared:

```bash
cp /tmp/opencode/zellij-ssh-demo.sh ~/zellij-ssh-demo.sh
~/zellij-ssh-demo.sh up --include-ssh-config
```

## Phase 1: Hook (0:00–0:08)

**Off camera** (about 5 minutes before recording, so the counter is already high):

```bash
~/zellij-ssh-demo.sh hook
clear
```

**Do:** `ssh prod-box`

> "Running long jobs over SSH? Keep them running, even when the connection drops."

**Do:** when the menu appears, type `db` and press Enter. The migration counter is ticking.

> "And get a menu of your sessions every time you log in."

## Phase 2: The problem (0:08–1:00)

**Off camera:**

```bash
~/zellij-ssh-demo.sh reset
clear
```

**Do:** `ssh prod-box`, then `./migrate.sh`. Let it run for a few seconds.

> "Here's a database migration, running on a server over SSH."

**Do:** press Enter, then type `~.` (nothing shows on screen while typing it). The connection drops.

> "Your Wi-Fi blinks, your laptop sleeps, your VPN reconnects..."

**Do:** `ssh prod-box`, then `ps aux | grep migrate`

> "...and your migration died halfway."

**Do:** `zellij ls`, then type `zellij attach db-mig…` slowly, as if trying to remember the name.

> "Tools like tmux and Zellij fix that, but now you have to remember what you called every session."

## Phase 3: The solution (1:00–1:20)

**Do:** `exit`, then `clear`.

> "One change: every time you SSH in, Zellij shows you a menu of your sessions. Pick one and you're right back where you left off. Here are three ways to set it up, from quickest to most permanent."

## Phase 4: Setup (1:20–4:00)

### 4a. One-off command

**Do:** `ssh -t prod-box zellij -l welcome`

> "`-t` asks SSH for a real terminal. Without it, Zellij has nothing to draw on. `-l welcome` starts Zellij's built-in welcome screen."

**Do:** pick `logs` in the menu.

> "Pick a session, and you're in."

**Do:** detach with `Ctrl o`, then `d`.

### 4b. Per-host, in your own SSH settings

**Do:** `nano ~/.ssh/config`, then add this block **below** the `Include` line:

```
Host prod-box
    RequestTTY yes
    RemoteCommand zellij -l welcome
```

> "To avoid typing that every time, tell SSH to do it for this one host."

**Do:** save, then `ssh prod-box`. The menu appears. Detach.

> "Now plain `ssh prod-box` opens the menu. Nothing changes on the server, and only this host is affected."

**Do:** `ssh -o RemoteCommand=none prod-box`, then `exit`.

> "You can still get a plain shell when you need one. The downside: this only works from this laptop."

**Off camera:** delete that block from `~/.ssh/config`.

### 4c. On the server (works from any computer)

**Off camera:** copy the snippet below to your clipboard.

**Do:** `ssh prod-box`, then `nano ~/.bashrc`

> "To make it work from any computer, set it up on the server itself."

**Do:** paste at the end of the file:

```bash
if [[ -n "$SSH_TTY" && -z "$ZELLIJ" && $- == *i* && -z "$BASH_EXECUTION_STRING" ]]; then
    exec zellij -l welcome
fi
```

> "Only over SSH, with a real terminal."
>
> "Not if we're already inside Zellij, so it never opens Zellij inside itself."
>
> "Only for interactive logins, so scripts and file copies still work."
>
> "`exec` means that when you leave Zellij, the SSH connection closes too. You don't get dropped into a bare shell."

**Do:** save, `exit`, then `ssh prod-box`. The menu appears.

> "And that's it."

## Phase 5: Payoff (4:00–4:40)

**Do:** pick `db-migration` in the menu, then run `./migrate.sh`.

> "Same migration as before."

**Do:** press Enter, then type `~.`

> "Same Wi-Fi drop."

**Do:** `ssh prod-box`, type `db`, press Enter. The migration is still running and the numbers have gone up.

> "This time, the migration doesn't care."

## Between takes

```bash
~/zellij-ssh-demo.sh reset
```

Also check that the 4b block is gone from `~/.ssh/config`, because `reset` doesn't touch that file.
