# Troubleshooting

- [Booting without Mlem](#booting-without-mlem)
- [What you see, and what to do](#what-you-see-and-what-to-do)
- [Finding out more](#finding-out-more)

## Booting without Mlem

There is always a way to unlock the disk, and each needs less of Mlem than the one before:

1. If the splash fails, wait. A theme that fails is replaced by the default one, then by the plain look: a colour and a field, drawn by `mlemd` itself. If `mlemd` fails, the screen goes back to text within a second, and systemd's own prompt is there, asking the same question.
2. systemd's prompt types with `KEYMAP` of `/etc/vconsole.conf`, which may not be the layout of the desktop. `mlem doctor` says whether the two give the same characters: look before you need it.
3. If the splash is in the way, turn it off for one boot. In the boot menu, edit the entry (`e` in Catnip) and add `mlem.enable=0` to the kernel's command line. systemd asks on the console, as with no splash at all. Try this once before you need it.
4. From the desktop or a text login, `mlem doctor` says what is wrong. To go back to Plymouth, see [Installing](install.md#going-back-to-plymouth).

## What you see, and what to do

**At boot**

| What you see | Why | What to do |
| --- | --- | --- |
| No splash: text, as without one | `mlem` is not in `HOOKS`, or the image was made before it was. Or `mlem.enable=0`, `plymouth.enable=0` or `nosplash` is on the command line | `mlem doctor` |
| The default theme instead of yours | Yours is missing, did not compile when the image was made, or crashed at boot | `sudo mlem theme apply NAME` says why it does not compile, and `mlem-preview NAME` shows it with the line. `mlem log` says if it crashed |
| A colour and a field, and nothing else | The plain look: the theme has failed twice in this boot, or `theme = "plain"` | `mlem log` |
| The screen goes back to text, with a prompt | `mlemd` has failed, and systemd's own prompt is there. The passphrase still opens the disk | Type it there. Then `mlem log --boot -1` |
| Black for a few seconds before the splash | No picture to start from, and no screen until the graphics driver comes: the kernel has no `simpledrm`, or the `kms` hook is missing | `mlem doctor` |
| Text between the firmware's logo and the splash | `quiet` is not on the command line, or the kernel's console takes the screen at once | `mlem doctor`, "The kernel's command line" and "The kernel's configuration" |
| A change to the settings or the theme does not show | The image was made before it | `sudo mlem apply` |
| The splash stays on screen after the boot for 30 s, then text | Nobody has told Mlem to leave: there is no display manager, or it does not say `plymouth quit`. `mlem-quit-late.service` ends it | Enable a display manager, or a getty on tty1 |
| The firmware's logo until the splash comes, or for the whole boot | Catnip leaves it on screen, as its `display.handoff = "firmware"` says, which is the default. Until the graphics driver has loaded, nothing else can be shown | In `catnip.toml`, `display.handoff = "image"` leaves the picture of Catnip's theme, and `"color"` its colour. Then `sudo mlem apply`, which puts the same picture into the image |
| A black moment while the splash is on screen | Some graphics drivers set a mode when they load, whatever the splash does: `nouveau` and NVIDIA's own, and `amdgpu` on older hardware. `i915` may take the splash's first frame only with one | [What Mlem cannot fix](design/handoff.md#what-mlem-cannot-fix) |
| A black moment between the splash and the login screen | What the display manager draws after Mlem has left is up to it. Some set a mode of their own | Mrrp starts from Mlem's last picture, with no black frame |

**The passphrase is not accepted**

| What you see | Why | What to do |
| --- | --- | --- |
| It is refused although it is right | Usually another keyboard layout than the one the disk was set up with, or Caps Lock. The prompt says when Caps Lock is on | `mlem doctor` names the layout. `XKBLAYOUT` in `/etc/vconsole.conf` sets it, and `sudo mlem apply` puts it into the image |
| It is refused at Mlem's prompt and accepted at systemd's, or the other way | The two type with different layouts | `mlem doctor`, "The keyboard", names the `KEYMAP` that would make them one |
| Letters such as `ê` cannot be typed | The Compose tables were missing when the image was made | Install `libx11`, then `sudo mlem apply` |
| Nothing shows while typing | `unlock.feedback = "none"` | That is what it is for. Esc clears what was typed |

**At shutdown**

| What you see | Why | What to do |
| --- | --- | --- |
| Text instead of the splash | `shutdown.enable = false`, or one of the `mlem-shutdown@` units is masked | `mlem doctor` |
| The update's splash stays until the machine restarts | That is on purpose: the update is what you wait for | |

## Finding out more

| Command | What it shows |
| --- | --- |
| `mlem doctor` | Anything that Mlem needs and does not find, what this boot started from, and how `mlemd` fared. [What it looks at](commands.md#mlem-doctor) |
| `mlem check` | Every mistake in the settings |
| `mlem log` | This boot, step by step. `--boot -1` is the one before. [More](commands.md#mlem-log) |
| `journalctl --boot --unit=mlem.service` | What systemd and `mlemd` say, word for word |
| `mlem.debug=1` on the command line | Every step of the splash in the journal, never what was typed |
| `mlem.details=1` on the command line, or Esc | The log of the boot on screen |

Reading the system's journal, and so `mlem log`, needs root or the group `wheel`, `adm` or `systemd-journal`.

[Robustness and fallbacks](design/robustness.md) has every failure that Mlem knows and what it does then. [Hardware tests](hardware.md#quirks) collects what certain computers have needed.
