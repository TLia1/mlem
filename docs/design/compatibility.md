# Compatibility with Plymouth

Mlem takes Plymouth's place without asking anybody else to change. systemd, display managers and distribution scripts talk to Plymouth through its socket and its `plymouth` command, and order their units after Plymouth's. Mlem answers on the same socket, provides the command, and ships the two units that others name.

The package conflicts with `plymouth` and provides it.

## The socket

Plymouth listens on the abstract socket `/org/freedesktop/plymouthd` (`PLY_BOOT_PROTOCOL_TRIMMED_ABSTRACT_SOCKET_PATH` in `ply-boot-protocol.h`), and so does `mlemd`.

- An abstract socket has no file permissions, so Mlem asks the kernel who connected (`SO_PEERCRED`) and talks only to root, as Plymouth does.
- A request is one type byte, then a NUL, or for those with an argument, the byte 2, the argument's length including its end, and the argument with a NUL at the end. The length is one byte: an argument has at most 254 bytes. PID 1 announces a unit as `U`, 2, the length, then the unit's name. Answers are one byte: ACK (6), NAK (21) or NO ANSWER (5); or ANSWER (2), a length of four bytes, little-endian, and the text; or SEVERAL (9), a length, and texts that each end with a NUL.
- `tests/recordings/plymouth` is what systemd 262 and Plymouth 26 exchanged during one boot of the test VM, byte for byte (`cargo xtask record`). `mlem-core`'s tests read every request and answer in it, send the same bytes from Mlem's `plymouth` command, and replay the boot against Mlem's state machine; the fuzz target `plymouth` reads requests and answers ([What M2 found](#what-m2-found)).

| Request | Byte | From | What Mlem does |
| --- | --- | --- | --- |
| Ping | `P` | `plymouth --ping`, GDM | ACK while it runs |
| Update | `U` | systemd's PID 1, for each service, mount and swap it starts | Status line, a line of the details view, and a step of [progress](themes.md#progress) |
| Change mode | `C` | `plymouth change-mode` | Changes the [phase](themes.md#phases). An update's phase stays until the end, whatever comes after it |
| System update | `u` | Offline updates | `update-progress` |
| System initialized | `S` | Old scripts | ACK |
| Deactivate | `D` | Display managers | Stops drawing, gives up master, puts the VT back in graphics mode, keeps the picture; then answers, then lets go of the keyboards ([rule 7](handoff.md#rules)) |
| Reactivate | `r` | Display managers that fail | Takes master back and draws again |
| Quit | `Q` | `plymouth quit`; with the argument byte 1, `--retain-splash`, to keep the picture | [Leaves](handoff.md#to-the-display-manager), and answers just before it ends |
| Reload | `l` | `plymouth reload` | NAK: the bundle is read once |
| Password | `*` | Scripts that ask through Plymouth | A prompt; the answer goes back on this connection |
| Cached password | `c` | Plymouth's own `plymouth` command and its password agent, before each `*` | NO ANSWER: Mlem keeps no passwords |
| Question | `W` | `plymouth ask-question` | A prompt that shows what is typed |
| Show message, hide message | `M`, `m` | systemd-cryptsetup, systemd-fsck, scripts | `messages`; an empty `M` hides the newest. systemd-cryptsetup's two messages for a FIDO2 token are a [prompt to touch it](unlocking.md#kinds-of-questions) instead |
| Keystroke, its removal | `K`, `L` | `plymouth watch-keystroke` | NAK: keys belong to the prompt |
| Pause and unpause progress | `A`, `a` | Scripts | Holds `progress` |
| Show splash, hide splash | `$`, `H` | systemd before an emergency shell, scripts | `H` gives the console back, so that the shell can be read |
| New root | `R` | `plymouth update-root-fs` | ACK, see [Architecture](architecture.md#across-the-switch-to-the-real-root) |
| Has active VT | `V` | GDM | ACK if Mlem holds a VT; NAK after `deactivate` or `hide-splash` |
| Error | `!` | Scripts | Shows the details view |

Passwords asked through the socket are the old way. systemd's own requests reach Mlem as a [password agent](unlocking.md), with more to show.

### What M2 found

From the recording, and from the scenarios that boot with Mlem in Plymouth's place *(VM)*:

- **`quit`'s argument is a byte, not a letter.** `plymouth quit --retain-splash` sends `Q`, 2, 2, 1, NUL; `plymouth quit` sends `Q`, 2, 1, NUL, an empty argument; agetty sends `Q`, NUL. Mlem reads all three.
- **PID 1 does not wait.** It sends `U` and closes the connection before the ACK. Each unit is announced on a connection of its own: 45 of the 77 connections of the recorded boot.
- **Plymouth's agent asks for the cached password first.** `systemd-tty-ask-password-agent --plymouth` sends `c`, gets NO ANSWER, then sends `*`. Mlem's own `plymouth` command does not send `c`: Mlem answers it the same way.
- **Plymouth 26 dumped core** at `quit --retain-splash` after `deactivate` when it had not been able to open its boot log, because `/var/log` did not exist yet. The VM's root has `/var/log` now, as a real machine does, and the recording was made that way.
- **systemd 262 knows Plymouth only by its socket.** `libsystemd-shared` has no trace of `/run/plymouth/pid`. Only `systemd-ask-password-console.service` reads that file: `ConditionPathExists=!/run/plymouth/pid` keeps the console agent away while Plymouth runs. Mlem does not write it: the console agent is its safety net ([Robustness](robustness.md)).
- **systemd's console agent puts the VT in text mode** when it starts asking, under Mlem too. Nothing shows while `mlemd` is DRM master, but once it is not, the console's next scroll would cover Mlem's last frame. `mlemd` sets graphics mode again when it lets go without giving the console back.
- **Letting go of a keyboard's grab waits for the kernel**, 9 to 13 ms for each keyboard. With two keyboards, `deactivate` took 26 ms before its answer. The keyboards are now let go of after it: `deactivate` is answered in under 1 ms, as journald stamps `mlemd`'s lines.

### What M5 found

From systemd 262's source, `src/core/unit.c`, `src/shared/plymouth-util.c`, `src/shared/libfido2-util.c` and `src/shared/killall.c`:

- **PID 1 announces services, mounts and swaps, never targets**, as each becomes active. [Progress](themes.md#progress) is measured by those units.
- **systemd hides a message with an empty `M`**, not with `m`, which its source says has never worked. `plymouth_send_msg()` sends `M` and `A` (pause the progress) in one packet, and the hiding sends an empty `M` and `a`. Mlem takes an empty `M` as the end of the newest message.
- **A FIDO2 token's "touch it" comes as a message**, "Please confirm presence on security token to unlock." or "Please verify user on security token to unlock.", and is hidden when the token answers. Mlem shows it as a prompt without a field, so that a theme can draw a token, and the plain look says "Touch your security token". Any other message stays a message.
- **The final kill spares a unit's processes** if the unit says `SurviveFinalKillSignal=yes` (systemd 255 and later), whatever their user. An `argv[0]` that starts with `@` spares only root's processes: without the setting, the renderer, which is not root after its sandbox, would die at the end of an update.

## The `plymouth` command

`/usr/bin/plymouth` is a link to `mlem` in the real root, and to `mlemd` in the initramfs: `emergency.service`, `rescue.service` and the `breakpoint-pre-*` units run `plymouth --wait quit` there, so that their shell can be read. Both take Plymouth's options when called by that name, with the same code in `mlem-core`:

- Options: `--ping`, `--wait`, `--has-active-vt`, `--quit`, `--sysinit`, `--show-splash`, `--hide-splash`, `--details`, `--ask-for-password`, `--update=`, `--newroot=`, `--ignore-keystroke=`, `--help`.
- Commands: `quit [--retain-splash]`, `deactivate`, `reactivate`, `reload`, `display-message --text=` (or `message`), `hide-message --text=`, `ask-for-password --prompt= --command= --number-of-tries= --dont-pause-progress`, `ask-question --prompt= --command= --dont-pause-progress`, `watch-keystroke --keys= --command=`, `ignore-keystroke --keys=`, `pause-progress`, `unpause-progress`, `update --status=`, `system-update --progress=`, `change-mode --boot-up|--shutdown|--reboot|--updates|--system-upgrade|--firmware-upgrade|--system-reset`, `show-splash`, `hide-splash`, `update-root-fs --new-root-dir= --read-write`, `report-error`.
- `--debug` and `--get-splash-plugin-path` fail with a message, as do unknown options. Every option fails when Mlem is not running, as with Plymouth, except `--wait`, which has nothing to wait for. `reload` and `watch-keystroke` fail because Mlem answers NAK.

The `plymouth-command` scenario runs each of them in the test VM *(VM)*.

`plymouth-set-default-theme` is not provided; `mlem theme apply` does that job, and says so when somebody calls the other name.

## Units

Mlem's own:

| Unit | Where | What it does |
| --- | --- | --- |
| `mlem.service` | Initramfs and real root | Runs `mlemd`. In the real root it starts Mlem only if the initramfs had none. It is not stopped at shutdown: an update's splash stays until the machine restarts |
| `mlem-shutdown@.service` | Real root | Mlem at reboot, power-off, halt and kexec, one instance for each, wanted by its target. If `mlemd` is still there, that one is told the mode, and the instance ends |
| `mlem-save.service` | Real root | After the boot, `mlem save`: keeps what Mlem learned about it in `/var/lib/mlem` |

Plymouth's names, because others name them:

| Unit | Who names it | What it does here |
| --- | --- | --- |
| `plymouth-quit.service` | Mrrp, GDM, SDDM, LightDM: `Conflicts=` and `After=` | `mlem quit` at `multi-user.target`, unless a display manager does it first |
| `plymouth-quit-wait.service` | getty and others: `After=` | `mlem wait`: holds `multi-user.target`, and a text login, until Mlem has gone |

And one more of Mlem's, `mlem-quit-late.service`: `mlem quit --after 30`, started where `plymouth-quit.service` would run, so that Mlem ends even when a display manager conflicts with that unit and never says `quit` ([rule 9](handoff.md#rules)). It is `Type=exec`: nothing waits the 30 s.

Plymouth's other units, and `systemd-ask-password-plymouth.*`, which come with Plymouth's package, are not shipped. Mlem answers password requests itself.

| Decision | Why | Rejected |
| --- | --- | --- |
| No `plymouth-start.service`, not even as an alias of `mlem.service` | Mrrp ends a splash that does not let go with `systemctl kill --signal=KILL plymouth-start.service`. Under that name `mlemd` would die, and `restore-console` would take the VT back from the login screen. Without it the kill fails, and Mrrp goes on | An alias, so that `After=plymouth-start.service` orders after Mlem: `mlem.service` starts long before any display manager anyway |
| No `/run/plymouth/pid` | Its only reader in systemd 262 is the console agent's condition, and the console agent is Mlem's safety net | Writing it, as Plymouth does: a crash of `mlemd` would leave no prompt |
| `mlem-quit-late.service` after `systemd-user-sessions.service`, not after `graphical.target` | `plymouth-quit-wait.service` holds `multi-user.target`, and so `graphical.target`, until Mlem has gone: a unit after either would wait for itself | 30 s after `graphical.target`, as rule 9 first said |
| `mlem-shutdown@.service`, a template, not `mlem-shutdown.service` | The phase comes from the instance, `--phase=%i`, and each target wants its own: `mlemd` knows at its start whether it restarts or powers off | One unit that asks systemd which target is on its way, or waits for Plymouth's `change-mode`, which nobody sends at shutdown |
| `mlem.service` and `mlem-shutdown@.service` with `SurviveFinalKillSignal=yes`, and no `Conflicts=shutdown.target` | An offline update ends in a reboot with Mlem on screen: `mlemd` has to outlive the units, then the final kill, with its renderer | Starting a new `mlemd` for the reboot: the screen would go back to the console between the two |

## systemd

What systemd 262 sends to the socket by itself, from `src/shared/plymouth-util.c` and its callers:

- PID 1: each unit it starts, as `U`.
- systemd-fsck: its progress, and the key to cancel it, as `U` and `M`.
- systemd-cryptsetup: messages about FIDO2 and PKCS#11 tokens, such as "touch the token", as `M`.
- Before an emergency shell: `H`, so that the shell can be seen.

The recording of M2 has PID 1's `U`, and the password agent's `c` and `*` *(VM)*. The others are read from systemd's source: the recorded boot had no fsck, no token and no emergency shell. The `emergency` and `timeout` scenarios show that Mlem leaves for the emergency shell, which `plymouth --wait quit` in its unit asks for *(VM)*.

## Kernel command line

| Option | Effect |
| --- | --- |
| `mlem.enable=0`, `plymouth.enable=0`, `nosplash` | Mlem does not start. systemd's console agent asks for passphrases |
| `splash` | Accepted and not needed: Mlem draws without it |
| `mlem.theme=NAME` | Another theme from the bundle, for this boot |
| `mlem.details=1` | Starts with the log shown |
| `mlem.debug=1` | Logs every event and action of the state machine |

## Initramfs generators

Every hook does the same thing: run `mlem bundle`, then add the bundle, the two programs, their libraries and the unit. The list of what goes in is made by `mlem bundle` and nowhere else.

| Generator | How |
| --- | --- |
| mkinitcpio | A hook `mlem`, after `systemd` in `HOOKS`. In an image without the `systemd` hook it adds nothing, and says why |
| dracut | A module `90mlem`, which dracut includes when `mlem` is installed, as it does for `plymouth` |
| mkosi-initrd, ukify | `mlem bundle --cpio` writes an extra cpio archive with the same files |

A hook never fails the image. If the configuration or the theme is broken, the bundle gets the defaults and the default theme, and the hook prints why, loudly. An initramfs that is not written after a kernel update is a machine that does not boot.

## Display managers

| Display manager | What it calls | Works |
| --- | --- | --- |
| Mrrp | `plymouth deactivate`, then `plymouth quit --retain-splash` once its login screen is drawn | Unchanged |
| GDM | `--ping`, `--has-active-vt`, `deactivate`, `quit --retain-splash` | Unchanged |
| SDDM | Nothing: its unit conflicts with `plymouth-quit.service` and comes after it, so systemd runs `plymouth quit` first | Unchanged, with the gap SDDM always has between the splash and its own first frame |
| greetd | Nothing: its unit orders after Plymouth's | Unchanged |

The `to-mrrp` scenario checks Mrrp's row in the test VM, with the Mrrp installed on the computer and its own unit file: Mrrp says `deactivate`, draws, says `quit --retain-splash`, and a login there opens the session *(VM)*. GDM, SDDM and greetd are not installed there, and their rows are not checked yet (`to-gdm`, `to-sddm`).
