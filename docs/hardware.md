# Hardware tests

The test VM checks every decision that Mlem makes, but only with a virtual graphics card and a firmware that is always the same. How real drivers take over the screen, what real firmware leaves on it, and what a real keyboard types is checked here, on real machines, before each release. 1.0 needs at least three: the laptop (an Intel panel, and NVIDIA on HDMI), a desktop with AMD graphics, and one with NVIDIA's own driver driving the panel, to show how [what Mlem cannot fix](design/handoff.md#what-mlem-cannot-fix) looks.

## Testing a machine

Install the package and make Mlem the splash ([Installing](install.md#making-it-the-splash)). Try [the way to boot without it](troubleshooting.md#booting-without-mlem) once, with `mlem.enable=0`, before you need it. Then `mlem doctor` has to end with "No problems.", and the computer has to be started anew.

If the machine has more than one graphics card, go through the list once for each card with a screen on it. On a laptop, that is once with the panel alone and once with an external monitor.

| | What to do | Passes when |
| --- | --- | --- |
| 1 | Switch the computer on, with an encrypted root | From the firmware's logo to the login screen there is a picture: no black frame, and no text |
| 2 | Type a wrong passphrase, then the right one | It says so at once, and the right one opens the disk |
| 3 | Boot with [a second disk](#a-second-disk) that asks too | Both are asked for, one after the other, and each opens with its own passphrase |
| 4 | Where there is a TPM, enrol the disk in it, with and without a PIN | Without a PIN, nothing is asked. With one, the prompt asks for a PIN |
| 5 | Type a passphrase with a letter that needs a dead key or AltGr, such as `ê` or `€` | It is accepted. `mlem doctor` says "The keyboard" is right |
| 6 | Press Esc during the boot, and again | The log comes, then goes. A prompt stays above it |
| 7 | Update the kernel, and start the computer with it | The same as 1. `mlem doctor` says that every image was made after the last change |
| 8 | Boot with two monitors | The splash is on both, each at its own scale |
| 9 | Where the panel is rotated, boot | The splash is the right way up |
| 10 | Restart, and switch off | The splash is there until the screen goes dark, with no text |
| 11 | `sudo mlem try`, then Ctrl+Alt+Backspace at its prompt | It ends, and the desktop is back as it was |
| 12 | Film 1 and 10 with a phone, at 240 frames per second | No frame is black or shows text after the firmware's logo, and before the login screen or the dark |

After 1, and after a boot with a prompt, look at what Mlem says about it:

```bash
sudo mlem log
```

It has the time of each step since the computer was switched on: when `mlemd` started, when the graphics driver came, how long each prompt waited. Write the first and the last down with the result.

Record the result below, with the version of the package (`pacman -Q mlem-git`). What has failed gets a [scenario](development/testing.md#scenarios) in `tests/vm`, if the VM can show it, before it is corrected.

### A second disk

A computer without an encrypted root can still be asked: a LUKS file in `/etc/crypttab` is unlocked in the real root, while Mlem is on screen, and asks as a disk would. It does not test the prompt in the initramfs, but everything after it: the keyboard, the theme's prompt, a wrong passphrase, and the handoff after a prompt.

```bash
sudo truncate --size=32M /var/lib/mlem-test.luks && sudo cryptsetup luksFormat --type luks2 /var/lib/mlem-test.luks
```

```bash
echo 'mlemtest /var/lib/mlem-test.luks none timeout=120' | sudo tee -a /etc/crypttab
```

At each boot it is asked for, for two minutes, then the boot goes on without it. For 4, `systemd-cryptenroll --tpm2-device=auto` enrols the file in the TPM, `--tpm2-with-pin=yes` with a PIN, and `tpm2-device=auto` goes after `timeout=120` in `/etc/crypttab`. To be rid of it, remove the line from `/etc/crypttab`, and then the file.

## Machines

| Machine | Graphics and monitor | Version | Result |
| --- | --- | --- | --- |
| HP Victus 15-fa1xxx, laptop | Intel Alder Lake-P (i915), panel 1920 × 1080 | | Open |
| The same | NVIDIA RTX 4060 Mobile (nvidia-open 620.85.02), HDMI 2560 × 1440 | | Open |

Add a row for each machine and driver, and keep the old ones when an update changes the result.

The laptop's root is not encrypted, so 1 and 2 are tested there with [a second disk](#a-second-disk) only, and the prompt in the initramfs in the VM. Its NVIDIA driver is in the initramfs (`MODULES` of `/etc/mkinitcpio.conf.d`), so the HDMI monitor shows when that driver loads, and not before.

## Quirks

What a machine has needed, so that the next one like it is quick to diagnose: the machine, what went wrong, and what has helped.

- **HP Victus 15-fa1xxx, Intel panel (`i915`), Mlem 1.0.0**: the panel showed the firmware's logo until the login screen, and no theme. `mlem log` said "no frame: it would need a mode-set, and it is lit". `i915` takes no first frame there without a mode-set, and Mlem now gives it one ([What the laptop found](design/handoff.md#what-the-laptop-found)). `i915` also takes 4 s to load, looking for a second panel that is not there. Until then the screen has what Catnip left, so `display.handoff = "image"` in `catnip.toml` puts the theme's picture there.
