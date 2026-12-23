# Robustness and fallbacks

The rule is that there is always a way to unlock the disk. Each layer has a simpler one below it, and the last one is systemd's own console prompt, which is there without Mlem.

| What fails | What happens |
| --- | --- |
| `mlem.toml` broken when the initramfs is built | `mlem bundle` uses the defaults for the broken keys, or for the file, and the hook says so. The initramfs is always written |
| The theme does not compile when the initramfs is built | The default theme goes into the bundle, and the hook says why |
| The theme fails at boot | The default theme, which is always in the bundle |
| The renderer crashes | Started again at once, from the descriptor `mlemd` keeps, also after the switch to the real root. The plain look covers the prompt meanwhile |
| The renderer hangs | `mlemd` pings it every second while it should be drawing, kills it after 2 s without an answer, and starts it again |
| The renderer fails twice | The plain look until the end of the boot |
| A password request and no renderer within 300 ms | The plain look shows it |
| No DRM device at all | No splash. systemd's console agent asks, on the console |
| The real GPU never comes | Mlem stays on `simpledrm`. After `gpu_wait`, it animates there too |
| A lit output refuses Mlem's commit without a mode-set | It gets one, in the same mode: a black moment, then the splash. If it refuses that too, it keeps what it shows, the others go on, the journal says why |
| `CatnipHandoff` is missing, wrong or about another mode | The BGRT, then the theme's colour |
| `mlemd` crashes | The keyboard grab ends with it. `ExecStopPost=` puts the VT back in text mode, and systemd's console agent is there |
| `mlemd` hangs | systemd's watchdog kills it after 10 s, and the same follows |
| Nobody ever says `quit` | `plymouth-quit.service` does at `multi-user.target`, and Mlem quits by itself 30 s after `graphical.target` |
| A display manager deactivates Mlem and then fails | `reactivate` from it, or Mrrp's text greeter, or a getty after `quit` |

## How a crash keeps the disk reachable

The worst moment for Mlem to fail is during a prompt, with the screen in graphics mode and the keyboard grabbed. Three things make that harmless:

1. **The grab is the only thing that keeps keys from the console**, and the kernel ends it with the process. The keyboard's mode in the console is never changed.
2. **systemd's console agent is already waiting** with the same question. Both agents watch the same request, and Mlem never switched the other one off.
3. **`ExecStopPost=/usr/lib/mlem/mlemd restore-console`** runs after any end of `mlemd`. After a crash or a kill by the watchdog, which systemd tells it in `$SERVICE_RESULT`, it puts the VT back in text mode and lets the console show itself. After a clean `quit` it does nothing, because the VT may belong to a display manager by then. In the initramfs the program comes from the initramfs, in the real root from the real root.

Text mode alone is not enough. When `mlemd` dies, the kernel removes its framebuffer and the screen goes black; `fbcon` puts its own back, and redraws, only when the VT leaves graphics mode while the screen is blanked for it, and `fbcon`'s takeover of the console ends that blank. So `restore-console`, and `mlemd` itself when it lets go, switch to text, to graphics and to text again *(VM)*.

From the crash to a readable console prompt should take well under a second; the `kill-core` scenario holds that to 1 s. In the VM it takes 127 to 145 ms after `kill -9`. After `SIGSTOP`, systemd's watchdog gives up on `mlemd` 10 s after its last ping, and `restore-console` has given the console back 136 ms later *(VM)*.

## Settling for less, once

Each step down lasts until the end of the boot. A theme that hangs costs 2 s once, not at every prompt. The next boot tries the theme again, and the journal and `mlem log` say what happened.

## Logging

- `mlemd` and the renderer write to standard error, which systemd sends to the journal. In the initramfs, journald keeps it in `/run`, and the real root's journald takes it over.
- The first commit to each output, with its framebuffer and whether it needed a mode-set, is logged, as is every commit that fails, every change of DRM master and of the VT's mode. Black frames cannot be explained without that, as Mrrp found. The commits after the first are not: one per key would tell the journal how long the passphrase is.
- Where the bridge frame came from, and why the other sources were not believed, is logged once.
- `mlem log` puts the last boot together from the journal: the bridge frame, the cards and when each arrived, the prompts and how long each took to answer (never what was typed), the handoff and who called it.

What M7 built. `mlemd` names who asked for each step of the handoff, by PID and by the name in `/proc/PID/comm`, and which request each answer was for, by its file. The `plymouth` command is what display managers run, so for it the name of the process that ran it follows: `plymouth: deactivate from PID 366 (plymouth, run by mrrpd)` *(VM)*. `mlem log` reads `journalctl --output=json` for `mlem.service` and `mlem-shutdown@*.service`, and keeps the lines worth a timeline: the bridge frame, the cards, the outputs, the theme, the prompts with how long each waited, the handoff, and every warning and error. `--file` reads a journal from another machine. Its times are journald's, which in the initramfs may stamp a few lines at once.
- `mlem.debug=1` logs every event and action of the state machine, except the keys, the frames and the flips, for the same reason. A request is logged by its file and `Id`, an answer by its socket, never with what was typed.
