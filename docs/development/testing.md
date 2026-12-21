# Testing

Decisions are tested as pure functions in milliseconds, pictures as images, and everything that involves the firmware, the initramfs, KMS and systemd in a virtual machine that boots through OVMF and Catnip into an encrypted disk. Real hardware is left with what only it can show: how real drivers take over the display.

| Layer | Runs | Covers | Tools |
| --- | --- | --- | --- |
| Unit tests | Host, every commit | Settings, the bundle, Plymouth's requests, ask files, the handoff variable, BMP, progress | `cargo test` |
| Property tests | Host, every commit | The splash's state machine under events in any order | `proptest` |
| Recordings | Host, every commit | Plymouth's protocol, against what systemd and Plymouth really sent | `tests/recordings` |
| Fuzzing | Host, nightly | Every parser of foreign input: settings, the bundle, ask files, Plymouth's protocol and the `plymouth` command's arguments | `cargo-fuzz`, in `fuzz/` ([README](../../fuzz/README.md)) |
| Golden images | Host, every commit | Bridge frames from each source, pixel for pixel against `catnip-preview`; bundled themes in three sizes and each phase | `mlem-preview --screenshot` |
| VM scenarios | On a machine with KVM, not in CI yet | Real boots: firmware, Catnip, the kernel, systemd, LUKS, Mrrp | `cargo xtask test` |
| Real hardware | Before each release | GPUs and their drivers' takeover, panels, several monitors | A checklist and a phone's camera |

## Seeing a gap

A boot splash fails in moments that no screenshot taken afterwards shows. The scenarios therefore watch the screen for the whole boot, in two ways.

**The camera** runs on the host. Every 20 ms it asks QEMU for the screen (`screendump` over QMP) and compares it with what should be there: the firmware's logo, Catnip's handoff frame, the bridge frame, the theme, Mrrp's login screen. It sees everything from power-on, including the moments before `mlemd` runs, and it fails a scenario at the first frame that is black where a picture was expected, shows console text, or differs from the bridge frame before the theme has begun. It can miss a gap shorter than 20 ms, which is why there is a second way.

**The monitor** runs in the VM, from the initramfs on, as Mrrp's does: a real-time thread that asks the kernel every 0.4 ms which framebuffer each CRTC shows and whether it is active, and logs each change. A sample with no framebuffer, or an inactive CRTC, where Mlem holds a lit output, fails the scenario. It gives up DRM master at once after opening the card, or Mlem could not draw. It cannot see what is in a framebuffer; the camera can.

Together they cover what the eye sees. A phone filming at 240 frames per second does the same on real hardware.

## Scenarios

| Scenario | Passes when |
| --- | --- |
| `unlock` | The passphrase typed in the theme's prompt unlocks the root, and from OVMF's logo to Mrrp's login screen the camera sees no black frame and no text |
| `wrong-passphrase` | The theme says so, `failed` counts, and the right one works |
| `two-disks` | A second disk from `crypttab` in the real root asks after the switch, and is answered; with the same passphrase, nobody asks twice |
| `token` | With `swtpm`, the TPM unlocks without a prompt; with a wrong PCR, the recovery key's prompt appears and works |
| `fido2-message` | A simulated token's "touch it" message is shown, and goes when it is touched |
| `timeout` | A request that expires disappears from the screen, and Mlem leaves for the emergency shell that follows |
| `serial` | With a serial console, the passphrase can be typed there instead, and the screen's prompt goes away |
| `layout` | With `fr:latin9` and a passphrase with a dead key, `pêche`, the disk unlocks; the layout is shown |
| `caps-lock` | The theme is told, and the keyboard's light is right |
| `kill-core` | `kill -9` on `mlemd` during a prompt: the console prompt can be read and typed into within 1 s |
| `hang-core` | `mlemd` stopped during a prompt: the watchdog ends it, and the console prompt follows |
| `kill-renderer`, `hang-renderer` | The plain look takes over within 300 ms, or the new renderer is quicker; then the theme, with the characters typed so far |
| `broken-theme` | The default theme, the bundle's hook saying why, and the boot unchanged otherwise. Its theme is `tests/vm/themes/broken` |
| `switch-root` | Mlem draws and takes keys after the switch, `systemctl status mlem` shows it active, and its renderer can be started again from the deleted initramfs (M4) |
| `late-gpu` | The real driver is loaded seconds after `mlemd` starts: the picture is the same before and after, and a prompt half typed stays |
| `no-gpu` | No graphics card (`--gpu none`, QEMU with `-nodefaults` and no display device): no splash, and the console prompt works |
| `catnip-firmware`, `catnip-color`, `catnip-image` | Catnip's handoff frame and Mlem's bridge frame are the same, pixel for pixel, in each mode |
| `catnip-mismatch` | Catnip's picture is not in the bundle: the bridge frame is its colour, and the theme comes in over it |
| `no-catnip` | OVMF starts the kernel directly: the firmware's logo is the bridge frame |
| `mode-change` | Catnip set another mode than the firmware's: Mlem keeps it, and makes no mode-set |
| `to-mrrp` | `deactivate` is answered within 20 ms; Mlem's last frame stays until the greeter's first; the handoff record is there and then gone. In M2, with the Mrrp installed on the host: `deactivate` within 20 ms, no console text before the login screen, Mlem gone at `quit`, and a login opens the session. From M7, `mlem log` in the VM tells the boot back: the request, its answer at Mlem's prompt, and who said `deactivate` |
| `to-getty` | Without a display manager, the console shows a login prompt after `quit` |
| `to-gdm`, `to-sddm` | As `to-mrrp`, with that display manager, if it is installed on the host |
| `plymouth-command` | Every option of the `plymouth` command does what the [table](../design/compatibility.md#the-plymouth-command) says |
| `emergency` | A root that cannot be mounted: the emergency shell can be read and used |
| `update` | An offline update shows its progress, and the machine restarts behind the splash |
| `reboot`, `poweroff` | The shutdown phase is on screen until QEMU stops |
| `no-quit` | Nobody calls `quit`: Mlem leaves by itself, and a getty can be seen |
| `try` | Once the boot is over, `mlem try rise` asks on tty8 or later, refuses "wrong", takes the next passphrase, and gives tty1 back in text mode; a second one ends at Ctrl+Alt+Backspace at its prompt (M6) |
| `stall` | Each process is stopped for 2 s at each step of both handoffs; every run ends on a login screen with the disk unlocked |
| `hundred-boots` | 100 boots with a passphrase, and never a gap |

## Real hardware

The checklist is in [Hardware tests](../hardware.md). It covers a cold boot with an encrypted root, a wrong passphrase, a second disk, the TPM where there is one, the first boot after a kernel update, two monitors, a rotated panel where there is one, reboot, and a film at 240 frames per second of a boot from power-on to the login screen, in which no frame may be black or show text after the firmware's logo. On machines with two GPUs it is gone through once with the panel alone and once with an external monitor.

1.0 needs at least: the laptop (Intel panel, NVIDIA on HDMI), a desktop with AMD graphics, and one with NVIDIA's own driver, to show how [what Mlem cannot fix](../design/handoff.md#what-mlem-cannot-fix) looks.

## The test VM

The VM boots as a real machine does: OVMF, then Catnip from an ESP image, then the host's own kernel with an initramfs built by `mkinitcpio` from the host's files, as a normal user, with a configuration of its own. The initramfs unlocks a LUKS2 disk image, whose file system holds a small root with the `/etc` skeleton. `/usr` is the host's, read-only over 9p, through `mount.usr=` on the command line, so nothing has to be installed into an image.

- On its first boot, with `--fresh`, or when `tests/vm/etc`, the setup's program or the VM's units have changed, the VM starts without Catnip, in a setup mode like Mrrp's VM: `tests/vm/init` as the init of a small initramfs, with the host's `/usr` over 9p. It formats the disk with the host's `cryptsetup` (passphrase `mlem`, argon2id with 64 MiB so that unlocking is quick), writes the root, and powers off, in about a second. Nothing on the host needs root. From M5 it also formats five small LUKS2 disks, which only their scenario attaches. `two-disks` has three: `same` with the passphrase `mlem`, and `second` and `third` with `chat`. `token` has two, sealed with `systemd-cryptenroll` to a TPM, `swtpm`, that xtask runs beside the setup's QEMU: `tpm` to PCR 15 as it is when the real root opens it, zero, and `moved` to a value PCR 15 never has. Each gets a recovery key, which the setup writes to the serial port and xtask keeps in `target/vm/recovery-keys`, and loses its passphrase. Without `swtpm` on the host, the disks are not sealed and `token` cannot run; the setup runs again once it is installed.
- The real root has no `/etc/crypttab`. The VM's generator gives `systemd-cryptsetup-generator` the scenario's own, `tests/vm/etc/mlem-vm/crypttab.SCENARIO`, through `SYSTEMD_CRYPTTAB`, which systemd reads in place of the path: the disks are opened as `/etc/crypttab` would have them, and every other boot has none.
- A VM with a TPM (`token`) gets a copy of the setup's state, `target/vm/tpm`, and its own `swtpm`, which xtask ends with QEMU: a run changes nothing of the TPM the disks are sealed to.
- The ESP image is a GPT disk made with `sfdisk` and filled with mtools: Catnip's binary from `../catnip` (`cargo xtask build --release` there), its configuration from `tests/vm/esp`, the kernel and the initramfs. Catnip's entry gets the run's command line, and a scenario of M3 its `[display]` settings, with the test theme `mlem-vm` whose handoff picture has soft edges.
- The run's bundle is made as a package's hook makes it, with `mlem bundle`, which asks Catnip's own `catnipctl handoff` about the run's ESP, built in `../catnip`, for the pictures Catnip will draw. `catnip-mismatch` leaves them out.
- OVMF's variables are a copy per scenario, so Catnip's handoff variable and saved entries start clean.
- The screen is `virtio-vga` by default, and the camera reads it through QMP. `--gpu` picks another, to see another driver take over from `simpledrm`. Its monitor prefers 1280x800, the mode OVMF lights, as a laptop's panel prefers the mode its firmware lit.
- Keys are typed through QMP's `send-key` from outside, so that they also reach the initramfs, where nothing of the scenario runs yet. The guest's keyboard layout therefore matters, as in Mrrp's VM.
- Each scenario has an agent in the VM, `tests/vm/scenarios`, started early in the initramfs by a unit of its own when the command line names the scenario. It follows PID 1 into the real root, as `mlemd` does, and talks to xtask through the VM's port `mlem.probe`: it reports the requests as they come and go, and does what xtask asks, such as `kill -9` on `mlemd`, reading the keyboards' lights, `systemctl show mlem`, loading a driver, reading a file, watching `/run/mlem` for the handoff record, or stopping a process for a while when another starts (`stall`). It sends `mlemd`'s journal over the port, from either side of the switch.
- The camera tells Mlem's pictures from the console's by colour: the plain look uses no colour of the console's palette, even at the edges of its letters, and the console uses nothing else. Each scenario checks that no picture from Catnip's hand-over on has more than 40 pixels of that palette where it differs from Catnip's frame, except where the scenario wants the console.
- The scenarios of M3 also check the bridge frame. Catnip says on the serial port what it drew (`CATNIP:EVENT handoff mode=… color=… picture=… rect=…`); xtask draws the same with `mlem-core`, from the test theme's pictures and the BGRT's, which the agent reads, and compares it with the camera's picture, then with every picture until the prompt, and with `mlemd`'s once the prompt has gone. Before Catnip's frame, no picture may be black from the first one that shows the firmware's logo where the BGRT says, unless Catnip changes the mode. QEMU's own screen and OVMF's start are black before that. The monitor runs in them too, and its log maps onto the camera's clock through the agent's `clock` line. `stall` and `hundred-boots` run many boots, each in a folder of its own.
- Mlem comes into the initramfs through its package's hook, `packaging/initcpio`, with the run's programs in the place of the package's. The VM's own hook, `tests/vm/initcpio`, comes after it, with the monitor, the probes, the scenarios' agent, the recorder and their units. Each of those starts only when the command line asks for it (`mlem.vm.monitor`, `mlem.vm.probe=NAME`, `mlem.vm.scenario=NAME`, `mlem.vm.record`), and the same units are in the real root, as a package would put them there.
- In the real root, the VM's generator, `tests/vm/etc/systemd/system-generators/mlem-vm`, makes it look as if Mlem's package were installed and Plymouth's not: Plymouth's units masked, Mlem's from `packaging/systemd` enabled as their `[Install]` says, and the run's `mlem` mounted on `/usr/bin/plymouth`. A scenario holds `plymouth-quit.service` until it says `release-quit`, and leaves `mlem-quit-late.service` out, except `no-quit`. For `to-mrrp`, `stall` and `hundred-boots` it makes the host's Mrrp the display manager; the setup copies Mrrp's PAM files and the fonts' configuration from the host's `/etc` when Mrrp is installed.
- `cargo xtask record` boots with Plymouth instead, and the recorder, `tests/vm/recorder`, stands between Plymouth's socket and everybody who connects to it, and writes down what each side sends: `tests/recordings/plymouth` ([its README](../../tests/recordings/README.md)).
- The probes talk to xtask through a virtio serial port, `mlem.probe`, and the monitor writes to another, `mlem.monitor`. A probe can wait at a step while xtask looks at the screen or types.
- From M4 the VM boots with the default theme, packed into the bundle as `splash.theme` says. `cargo xtask vm --theme NAME` and `cargo xtask test --theme NAME …` take another, from `themes/` or `tests/vm/themes`; with several, each scenario runs once in each, in folders of their own. `plain` is the plain look alone, which `probe` and `record` use, and which the scenarios about the bridge frame (`catnip-*`, `no-catnip`, `mode-change`) have unless `--theme` says otherwise: they compare it with Catnip's frame pixel for pixel, until the prompt and after it, and a theme comes in over it as soon as there is a prompt. With a theme, they compare it until the theme's first frame, as mlemd's journal gives it, less 45 ms. In `to-mrrp`, which has the default theme, Mlem's last frame is the theme as it was when `deactivate` was answered, spinner and all, and it has to stay until the greeter's first frame; in the plain look it is the bridge frame. The camera knows a prompt by the plain look's text colour, which the three themes use for the disk's name.
- From M6, `--theme` may also name a two-step theme of this computer's Plymouth, such as `spinner`: the run converts it with `mlem import-plymouth` into the bundle's `/etc/mlem/themes`, as its user would, and sets its `text` option to the plain look's text colour, so that the camera knows its prompt. Such a theme may draw in the console's colours, as `spinner`'s logo does, so the screen is not checked for console text with it. Scenarios that look for a theme's own colours, such as `update`'s bar, are for the repository's themes.
- The agent's `kill-renderer` and `stop-renderer` send `SIGKILL` or `SIGSTOP` to the renderer, and say its PID.
- From M5 the agent also sends bytes to Plymouth's socket as one packet, as systemd's `plymouth_send_msg()` does (`fido2-message`), and starts `systemctl reboot` or `poweroff`. `update`, `reboot` and `poweroff` then watch the screen until QEMU stops, which `-no-reboot` makes it do at a reboot too: the phase's text, in the plain look's dim colour, has to come and stay to the last picture, with no console text after it. The agent is stopped at shutdown, so `mlemd`'s journal is read before; the splash on the way down writes its own lines to the serial port, through a drop-in the VM's generator adds to `mlem-shutdown@.service`. That unit runs the run's `mlemd` from `/run/mlem-vm/mlem`, where `mlem-vm-programs.service` copies it early in the boot: `/share` is unmounted at shutdown, while a package's `/usr` stays to the end. The last pictures, once the kernel has switched the outputs off, are not checked. `update` boots with `systemd.unit=system-update.target`, as the system-update generator would have it, and says what PackageKit's offline update says.
- `MLEM_VM_APPEND` adds to the kernel's command line of every boot of `cargo xtask test`. `MLEM_VM_APPEND="loglevel=7 systemd.journald.forward_to_kmsg=1 systemd.journald.max_level_kmsg=info"` puts the whole journal on the serial port, into the run's `serial.log`, to the very end of a shutdown.

What M4 measured, with each of the three themes:

- The renderer loads the default theme in 39 to 46 ms, and is ready 54 to 64 ms after its start. Killed, a new one is ready 13 to 29 ms after, which is quicker than the plain look's 300 ms: the screen goes from one theme frame to the next *(VM)*.
- The prompt is on screen 15 ms after the request with `rise`, whose entry is its own, and 390 to 560 ms after with the two that fade: the camera knows the prompt by its exact colours, which come at the end of the 400 ms fade *(VM)*.
- `switch-root` kills the renderer in the real root: a new one, from the program of the initramfs that is gone, is ready 15 ms after *(VM)*.

What M5 measured, with the default theme:

- `two-disks`: `second` and `third` ask 1.2 s after the switch, 420 ms apart; `same` asks nothing. Each needs its passphrase typed, though it is the same *(VM)*.
- `reboot` and `poweroff`: the theme's phase is on screen 960 to 972 ms after `systemctl`, and stays 3.2 s, until QEMU stops. The shutdown's `mlemd` is ready 520 to 546 ms after its start, once the fade is done *(VM)*.
- `update`: the update stays on screen through the reboot, 1.7 to 2.3 s, until the kernel switches the outputs off, 160 to 190 ms before it says "reboot: Restarting system" *(VM)*.
- `switch-root`: 1 s after the switch, PID 1 sometimes does not answer `systemctl` yet, while it starts again in the real root; the scenario asks until it does *(VM)*.
- `token`: `tpm` is open without a request, and `moved` asks "Please enter recovery key for disk moved:" 1.3 to 1.4 s after the switch; its 71 characters, typed, open it. With `swtpm`, Catnip measures its settings and the command line into PCRs 5 and 12 and hands over about 150 ms later, and the root's prompt comes about 450 ms later after the hand-over; the second was not looked into *(VM)*.
- `mlem save` keeps 40 units of the VM's boot, which takes 4.2 to 4.6 s without the 580 to 600 ms of waiting for the passphrase *(VM)*.

**Watch out**

- `/usr` over 9p needs the 9p modules loaded before `sysusr-usr.mount`. The VM's hook adds a drop-in that orders the mount after `systemd-modules-load.service`; without it, the mount sometimes fails.
- The real root's `/usr` is the host's, so whatever the host has installed runs in the VM after the switch. The generator masks Plymouth's units; anything else the host has, a display manager for one, only starts if the VM's `/etc` enables it.
- systemd's debug generator reads only `rd.`-prefixed options in the initramfs: `systemd.mask=` there is `rd.systemd.mask=`.
- Typing in the initramfs's emergency shell needs `systemd.setenv=SYSTEMD_SULOGIN_FORCE=1`: its root account is locked, and sulogin asks for Enter first (`emergency`).
- OVMF picks 1280x800 for `virtio-vga` and `qxl`, but 1920x1080 for `bochs`, whatever `xres` and `yres` say.
- QEMU's EDID offers a fixed list of modes and the preferred one. At 1920x1080 the list has no 1280x800, and a dark output of `virtio-gpu` could not be lit in OVMF's mode: hence `xres=1280,yres=800` *(VM)*.
- OVMF prints `BdsDxe: loading Boot0002…` on the screen, below its logo, when it starts Catnip from the ESP. Catnip's handoff frame covers it. Without Catnip, the logo stays alone.
- The firmware's logo has colours of the console's palette: a check for text that counts the logo's pixels fails at the first picture of the prompt *(VM)*. A theme may move the logo, as `rise` does, so the check over the whole boot leaves out a pixel whose colour the handoff frame had in the same column, up to 240 rows away. Counting each colour beyond what the handoff frame had is not enough: the console's text after `mlemd` ends is white, as most of the logo is, and was not seen at all *(VM)*.
- When a renderer is killed, `mlemd` sees its socket close before the process ends: the journal says `closed its socket`, and maybe never `has ended`.
- Just before the switch to the real root, systemd sends `SIGTERM` and `SIGHUP` to every process, and spares only root's whose `argv[0]` starts with `@`. The renderer runs as its own user, so it ignores both *(VM)*.
- The prompt can come a few milliseconds after `mlemd` has lit the real driver's output, before the camera has seen the bridge frame there. The bridge frame is on screen again once the prompt has gone.
- Mrrp's programs are `mrrpd` and `mrrp-greeter`, in `/usr/lib/mrrp`; `stall` finds them by those names.
- The camera is slower than the monitor: a picture that lasts less than 20 ms can be missed, and a picture still on its way can be taken for the one before. Look at the monitor's log beside the film.
