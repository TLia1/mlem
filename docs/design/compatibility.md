# Compatibility with Plymouth

Mlem takes Plymouth's place without asking anybody else to change. systemd, display managers and distribution scripts talk to Plymouth through its socket and its `plymouth` command, and order their units after Plymouth's. Mlem answers on the same socket, provides the command, and ships the two units that others name.

The package conflicts with `plymouth` and provides it.

## The socket

Plymouth listens on the abstract socket `/org/freedesktop/plymouthd` (`PLY_BOOT_PROTOCOL_TRIMMED_ABSTRACT_SOCKET_PATH` in `ply-boot-protocol.h`), and so does `mlemd`.

- An abstract socket has no file permissions, so Mlem asks the kernel who connected (`SO_PEERCRED`) and talks only to root, as Plymouth does.
- A request is one type byte, and for those with an argument, the byte 2, the argument's length including its end, and the argument with a NUL at the end. PID 1 announces a unit as `U`, 2, the length, then the unit's name. Answers are one byte: ACK (6), NAK (21), or ANSWER (2) with a length and the text.
- M2 records what systemd 262 and Plymouth 26 exchange, byte for byte, and the tests replay it against Mlem. A fuzz target reads requests.

| Request | Byte | From | What Mlem does |
| --- | --- | --- | --- |
| Ping | `P` | `plymouth --ping`, GDM | ACK while it runs |
| Update | `U` | systemd's PID 1, for each unit it starts | Status line, and a step of [progress](themes.md#progress) |
| Change mode | `C` | `plymouth change-mode` | Changes the [phase](themes.md#phases) |
| System update | `u` | Offline updates | `update-progress` |
| System initialized | `S` | Old scripts | ACK |
| Deactivate | `D` | Display managers | Stops drawing, gives up master, keeps the picture |
| Reactivate | `r` | Display managers that fail | Takes master back and draws again |
| Quit | `Q` | `plymouth quit`, with `t` to keep the picture | [Leaves](handoff.md#to-the-display-manager) |
| Reload | `l` | `plymouth reload` | NAK: the bundle is read once |
| Password | `*` | Scripts that ask through Plymouth | A prompt; the answer goes back on this connection |
| Cached password | `c` | Old scripts | NO ANSWER: Mlem keeps no passwords |
| Question | `W` | `plymouth ask-question` | A prompt that shows what is typed |
| Show message, hide message | `M`, `m` | systemd-cryptsetup, systemd-fsck, scripts | `messages` |
| Keystroke, its removal | `K`, `L` | `plymouth watch-keystroke` | NAK: keys belong to the prompt |
| Pause and unpause progress | `A`, `a` | Scripts | Holds `progress` |
| Show splash, hide splash | `$`, `H` | systemd before an emergency shell, scripts | `H` gives the console back, so that the shell can be read |
| New root | `R` | `plymouth update-root-fs` | ACK, see [Architecture](architecture.md#across-the-switch-to-the-real-root) |
| Has active VT | `V` | GDM | ACK if Mlem holds a VT |
| Error | `!` | Scripts | Shows the details view |

Passwords asked through the socket are the old way. systemd's own requests reach Mlem as a [password agent](unlocking.md), with more to show.

## The `plymouth` command

`/usr/bin/plymouth` is a link to `mlem`, which takes Plymouth's options when called by that name: `--ping`, `--wait`, `--has-active-vt`, `quit [--retain-splash]`, `deactivate`, `reactivate`, `display-message --text=`, `hide-message --text=`, `ask-for-password --prompt= --command= --number-of-tries=`, `ask-question --prompt=`, `pause-progress`, `unpause-progress`, `update --status=`, `system-update --progress=`, `change-mode --boot-up|--shutdown|--reboot|--updates|--system-upgrade`, `show-splash`, `hide-splash` and `update-root-fs --new-root-dir=`. Others fail with a message, and so does every option when Mlem is not running, as with Plymouth.

`plymouth-set-default-theme` is not provided; `mlem theme apply` does that job, and says so when somebody calls the other name.

## Units

Mlem's own:

| Unit | Where | What it does |
| --- | --- | --- |
| `mlem.service` | Initramfs and real root | Runs `mlemd`. In the real root it starts Mlem only if the initramfs had none |
| `mlem-shutdown.service` | Real root | Mlem at reboot, power-off, halt and kexec |
| `mlem-save.service` | Real root | After the boot, keeps what Mlem learned about it in `/var/lib/mlem` |

Plymouth's names, because others name them:

| Unit | Who names it | What it does here |
| --- | --- | --- |
| `plymouth-quit.service` | Mrrp, GDM, SDDM, LightDM: `Conflicts=` and `After=` | `mlem quit` at `multi-user.target`, unless a display manager does it first |
| `plymouth-quit-wait.service` | getty and others: `After=` | `mlem --wait` |

Plymouth's other units, and `systemd-ask-password-plymouth.*`, which come with Plymouth's package, are not shipped. Mlem answers password requests itself.

## systemd

What systemd 262 sends to the socket by itself, from `src/shared/plymouth-util.c` and its callers:

- PID 1: each unit it starts, as `U`.
- systemd-fsck: its progress, and the key to cancel it, as `U` and `M`.
- systemd-cryptsetup: messages about FIDO2 and PKCS#11 tokens, such as "touch the token", as `M`.
- Before an emergency shell: `H`, so that the shell can be seen.

This list is read from systemd's source, and the recordings of M2 confirm or correct it.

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
| mkinitcpio | A hook `mlem`, after `systemd` in `HOOKS`. It refuses images without the `systemd` hook, and says why |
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

M2 checks each row in the test VM, with the display manager's own unit file.
