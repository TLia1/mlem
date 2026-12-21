# Milestones

The steps of each milestone in the [roadmap](roadmap.md). The steps inside a milestone are in working order: each one can be tested before the next begins.

"Watch out" lists what is already known to go wrong, from Plymouth, from Mrrp's and Catnip's prototypes, and from the kernel's and systemd's code. Mrrp's "watch out" lists came from its own prototypes; Mlem's will grow the same way as it is built.

## M0 · Foundations and the questions

An empty project that builds, a VM that boots like a real machine with an encrypted disk, a way to see every frame, and the answers the design is waiting for.

1. Create the workspace and the crates from [Repository layout](README.md#repository-layout), with the root `Cargo.toml` of Catnip and Mrrp: edition 2024, the same toolchain, the same lints, the same release profile, GPL-3.0-or-later. Copy Mrrp's `rustfmt.toml`.
2. Write the VM's setup mode: a static init, as Mrrp's, that formats the LUKS2 disk and writes the root.
3. Write `cargo xtask vm`: the ESP image with mtools, Catnip from `../catnip`, an initramfs from `mkinitcpio` with a configuration in `target/vm`, QEMU with OVMF and a copy of its variables. At first, the initramfs has no Mlem and systemd's console agent asks.
4. Write the camera: QMP's `screendump` every 20 ms, frames compared with expected pictures, a report of the first that differs.
5. Write the monitor that runs in the VM, from Mrrp's, and put it in the initramfs as a unit of its own.
6. Write `cargo xtask probe`, with one small program per question in the [design](../design/README.md#what-has-to-be-tried-first). Run each in the VM with each `--gpu`, and on the laptop's spare VT where that makes sense. Write the answers into the design.
7. Set up CI: `cargo xtask lint` and the unit tests.

**Done when** `cargo xtask vm --shell` gives a root prompt after a passphrase typed at systemd's console, the camera has filmed one boot from OVMF's logo to the prompt, and every question has an answer in the design.

**Watch out**

- OVMF's variable store is a file that QEMU writes. A copy per scenario, or the saved entries and variables of one leak into the next.
- `mkinitcpio` as a normal user cannot read some host files, such as `/etc/shadow`, and warns. Its configuration in `target/vm` must not include hooks that need them.
- Arch compresses kernel modules with zstd, and the VM's 9p modules have to be in the initramfs for `mount.usr=` (Mrrp's VM found the same).
- The camera's `screendump` works with `virtio-vga` and writes nothing with `virtio-vga-gl` *(Mrrp, VM)*.
- A process that survives the switch to the real root keeps the emptied initramfs as its root: `/proc`, `/dev` and `/usr/bin` are gone for it. A probe that looks at the real root does it through a descriptor for `/proc` opened at its start *(VM)*.
- The kernel's fbdev client commits a black frame of its own when a real driver loads, and `fbcon` takes the screen back when anything writes to the console. A probe that films the screen holds the boot at its steps, so that nothing writes meanwhile *(VM)*.
- A DRM driver's name can differ from its module's: `bochs` is `bochs-drm` *(VM)*.
- Slint's fonts link fontconfig, which a static program cannot. `i-slint-common`'s feature `fontconfig-dlopen` avoids it; without system fonts, nothing is loaded *(VM)*.

## M1 · A prompt that unlocks

`mlemd` with the plain look only. Everything about the secret, the keyboard and the switch to the real root is written here, before anything is pretty.

1. Write `mlem-sys`: cards and atomic commits with `TEST_ONLY`, dumb buffers, `CLOSEFB`, evdev with grab, LEDs and repeat, the kernel's uevents, the VT in `VT_PROCESS` and graphics mode, `efivarfs`, `mlock`.
2. Write the state machine in `mlem-core`, and its property tests, with the plain look's events only.
3. Write the password agent: inotify on the folder, the ask file's parser, the answer, and the [rules for the secret](../design/unlocking.md#the-secret).
4. Write the plain look: colour, an embedded font with `fontdue`, the field, the disk's name.
5. Write the keymap: compiled by a first `mlem bundle` (only the keymap for now), read with xkbcommon, Compose included.
6. Write `mlem.service` for the initramfs, with `@mlemd`, `IgnoreOnIsolate=yes`, `Type=notify`, `WatchdogSec=10s` and `ExecStopPost=… restore-console`. Add it to the VM's initramfs by hand.
7. Make `mlemd` cross the switch to the real root, with its directory descriptors.
8. Write the scenarios `unlock`, `wrong-passphrase`, `layout`, `caps-lock`, `serial`, `timeout`, `kill-core`, `hang-core`, `switch-root` and `no-gpu`.

**Done when** the VM's root is unlocked through Mlem with no text on the screen, `kill-core` gives a readable console prompt within 1 s, and the property tests run in CI.

**Watch out**

- A keyboard that is not grabbed sends its keys to the console as well, where the passphrase waits for whoever reads tty1 next.
- `systemd-ask-password-console` reads the console too. If Mlem is not ready before it starts, its question flashes on the screen.
- `simpledrm` may be the only card for seconds. Mlem has to work entirely on it.
- Wipe the passphrase on every path out of a prompt: answered, cancelled, expired, withdrawn, and `mlemd` ending.
- Every descriptor needs close-on-exec, and the renderer, when it comes, needs an explicit list.
- A card's uevent comes before the card can be opened: `virtio-gpu` answers `ENODEV` for a few milliseconds. Opened once, it would be lost, and with it the screen; `mlemd` tries again every 10 ms for 2 s *(VM)*.
- The console's question is drawn on any card that nobody is master of, even with tty1 in graphics mode, as soon as `fbcon` takes the console over, which the console agent's first line makes it do *(VM)*.
- `KD_TEXT` alone does not bring the console back after `mlemd` dies: once `fbcon` has taken the console over, the screen stays black. Text, graphics and text again makes it put its framebuffer back and redraw *(VM)*. `kill-core` then reads the console's question 127 to 145 ms after the kill.
- systemd 262 writes the ask file's socket as `/run/systemd/ask-password//sck.…`, with two slashes *(VM)*.
- The console agent's prompt ends with no newline. A test that reads the serial console line by line does not see it until the line is ended.
- A process that follows PID 1 into the real root finds `/out` and the other mounts of `/etc/fstab` there a moment later. The scenarios' agent sends what it has over the VM's port instead.

## M2 · Plymouth's place

Mlem becomes a drop-in for Plymouth.

1. Record what systemd 262 and Plymouth 26 send each other on the socket during a boot in the VM, and save it in `tests/recordings`.
2. Write the protocol in `mlem-core` and the socket in `mlemd`, with the check for root. Replay the recordings in tests.
3. Write `mlem` with the `plymouth` name, every option of the [table](../design/compatibility.md#the-plymouth-command).
4. Write the settings' parser, `mlem check`, and `mlem bundle` with the settings and the keymap.
5. Write the mkinitcpio hook and the dracut module, both thin, and the units, with `plymouth-quit.service` and `plymouth-quit-wait.service`.
6. Add the fuzz targets `config`, `bundle`, `ask_file` and `plymouth`.
7. Write the scenarios `plymouth-command`, `emergency`, `no-quit`, `to-getty`, and `to-mrrp` without the handoff's finer points.

**Done when** Plymouth is uninstalled in the VM and Mrrp, systemd's status messages, and GDM and SDDM where they are installed, behave as before.

**Watch out**

- An abstract socket can be connected to by anyone; the check for root is on every connection, not once.
- Mrrp's unit conflicts with `plymouth-quit.service`. Without a unit of that name, the ordering silently does nothing.
- A hook that fails leaves a machine with no initramfs after a kernel update. The hook falls back to defaults instead.
- `emergency.service`, `rescue.service` and the breakpoint units run `plymouth --wait quit` in the initramfs. Without `/usr/bin/plymouth` there, Mlem stays in front of the emergency shell, as it did in M1 *(VM)*.
- systemd's console agent puts tty1 in text mode when it starts asking, while `mlemd` holds it. Nothing shows while `mlemd` is DRM master; after `deactivate`, the console's next scroll would. `deactivate` sets graphics mode again *(VM)*.
- Letting go of a keyboard's grab waits for the kernel, 9 to 13 ms each *(VM)*. Done before the answer, it made `deactivate` take 26 ms.
- A unit ordered after `multi-user.target` or `graphical.target` that ends Mlem waits for itself: `plymouth-quit-wait.service` holds `multi-user.target` until Mlem has gone.
- Don't write `/run/plymouth/pid`: it would stop the console agent, which is Mlem's safety net. And don't answer to `plymouth-start.service`: Mrrp sends `SIGKILL` to that name.
- In the initramfs, systemd's debug generator reads only `rd.systemd.mask=` *(VM)*.

## M3 · The handoff chain

The picture, from the firmware to the login screen.

1. Write the bridge frame in `mlem-core`: its sources, the formula, the checks. Golden images of each.
2. In a branch of Catnip: `display.handoff`, the handoff frame drawn with the same formula, `CatnipHandoff`, the BGRT, and `catnipctl handoff`. A test that compares Catnip's frame and Mlem's, pixel for pixel.
3. Read the variable and the BGRT in `mlemd`, and decide the bridge frame.
4. Follow cards that come and go: `simpledrm` to the real driver, with the frame redrawn and the state kept.
5. Write `deactivate`, `reactivate` and `quit` with `CLOSEFB`, and the handoff record.
6. Write `mlem doctor`'s checks of the command line and the kernel's configuration.
7. Write the scenarios `catnip-*`, `no-catnip`, `mode-change`, `late-gpu`, `to-mrrp`, `stall` and `hundred-boots`.

**Done when** `hundred-boots` has no gap from OVMF's logo to Mrrp's login screen, and on the laptop a film at 240 frames per second shows no black frame and no text after the firmware's logo.

**Watch out**

- Closing a card, or `RMFB`, switches off the planes that show its buffers. Only `CLOSEFB` leaves them.
- After `deactivate`, a commit fails with `EACCES` because another process is master. That is not an error (Mrrp's rule 8).
- A splash that touched the VT after it had let go painted the console over the desktop *(Mrrp, VM)*.
- BGRT offsets are for the firmware's mode. When Catnip changed the mode, only the variable says where the logo is.
- A monitor's EDID need not offer the mode the firmware lit: QEMU's at 1920x1080 has no 1280x800. The real driver's output can then only be lit at another size *(VM)*.
- A PNG with 16 bits a channel, or with `tRNS` outside a palette, is read differently by different decoders. Catnip and `mlem bundle` refuse both alike.
- `mlem bundle` needs a `catnipctl` that has `handoff`, Catnip's branch's in the VM, and the ESP Catnip reads.
- The prompt can come a few milliseconds after the real driver's output is lit; the bridge frame there is compared once the prompt has gone *(VM)*.
- Mrrp waits 2 s for `deactivate`'s answer. After that it says no `quit`, and Mlem stays, deactivated, until `mlem-quit-late.service` *(Mrrp, VM)*.

## M4 · Themes

1. Write `mlem-theme`: the loader, the root file with the bridge frame and the entry, `@mlem`, the options, `[images]` and `[sequences]`. Share what can be shared with `mrrp-theme` by copying, not by a dependency between the projects.
2. Write `mlem-renderer`: the static build, the start from a descriptor, the private `tmpfs`, the sandbox, the memory files and `Drawn`/`Shown`.
3. Write the plain look's handover to the theme and back, keeping the prompt.
4. Write `@mlem-widgets` and the default theme with them, then two more: a minimal one, and one that starts from the bridge frame with `entry = "own"`.
5. Write `mlem-preview`, with the simulated boot, `--bridge` and `--screenshot`, and `cargo xtask golden`.
6. Write `cargo xtask size`, and compare with Plymouth.
7. Write the scenarios `kill-renderer`, `hang-renderer` and `broken-theme`.

**Done when** three themes run, `kill-renderer` passes in each, a theme can be written with the previewer alone, and the initramfs is no larger than with Plymouth.

**Watch out**

- Slint 1.19.1 panics at the first text on a system without any font, even if the theme imports one *(Mrrp)*. Add the built-in font to the collection first.
- Slint's CPU renderer scales pictures without smoothing *(Mrrp)*.
- A wrapper component that inherits from the theme hides its options *(Mrrp)*; re-export instead.
- landlock rules did not match files on a 9p share in Mrrp's VM. The renderer's folder is a `tmpfs` of its own, so this does not arise.
- An output that comes after the renderer has started has to be given to it. The VM's `virtio-gpu` output comes 40 ms after `Ready`, and the theme never showed until it was *(VM)*.
- Just before the switch to the real root, systemd sends `SIGTERM` and `SIGHUP` to every process but root's `@`-named ones. The renderer is not root after its sandbox, so it ignores both *(VM)*.
- A killed renderer's socket closes before `mlemd` learns that the process has ended: either can come first.
- An output that comes after the entry, as the real driver's does in `late-gpu`, must not play the entry again: the prompt went back to the bridge frame and faded in once more *(VM)*.
- The entry's last frame has to say that it is the theme's own. Otherwise an output that declined the entry's frames never shows the theme.
- Slint does not animate what `init` sets: it is the starting value. A theme that moves at its start sets the property from a `Timer` after the first frame, as `rise` does.
- A `VerticalLayout` placed in the window without a height is as high as the window, and its text takes what is left.
- `color` on a `Window` does not exist (`background` does), and `color` and `background` are taken by Slint's own elements: the parts call their colour `ink`.
- Any change to `Mlem.prompt` redraws everything that reads it: the whole card, at each key.
- The test firmware's logo is mostly `#ffffff`, a colour of the console's palette. A theme that moves it looks like console text to the camera. Counting colours instead of changed pixels hid the console's own white text in `kill-core`, `hang-core`, `no-quit` and `to-getty`; what works is to leave out pixels that the logo, moved up or down, explains *(VM)*.

## M5 · The whole boot

1. Progress: the targets of earlier boots, `mlem save`, `mlem-save.service`, the state in the bundle.
2. Messages, the details view with `/dev/kmsg`, Esc.
3. A second disk from `crypttab` in the real root, and several requests at once.
4. The shutdown and update phases, `mlem-shutdown.service`, the change of phase from Plymouth's requests.
5. The scenarios `two-disks`, `token`, `fido2-message`, `update`, `reboot` and `poweroff`.

**Done when** those scenarios pass, and a reboot shows the theme's shutdown phase until the machine restarts.

**Watch out**

- PID 1 announces services, mounts and swaps on Plymouth's socket, never targets. Progress is measured by units, not by targets as first planned.
- systemd hides its messages with an empty `M`, not with `m`, and sends `M` and `A` in one packet.
- A FIDO2 token's "touch it" comes as a Plymouth message, not as a password request.
- `systemd.unit=` is read only by the real root's systemd; the initramfs's reads `rd.systemd.unit=`. `update` boots into `system-update.target` this way.
- A request that is already open does not take a passphrase that systemd keeps in its keyring meanwhile: two disks with the same passphrase, asking at once, both need it typed *(VM)*.
- The `@` of `argv[0]` spares only root's processes from the final kill. The renderer is not root after its sandbox: `SurviveFinalKillSignal=yes` spares both.
- An instance of a template unit goes into a slice of the template's own, which conflicts with `shutdown.target`. The instance was left out of the reboot without a word, until `Slice=system.slice` *(VM)*.
- Ready at once is too soon at shutdown: the machine may stop before the fade has ended. Arch builds its shutdown initramfs at that moment, which hid this in the VM.
- The surviving `mlemd` keeps the root busy at the very end: systemd-shutdown remounts it read-only and leaves the dm-crypt mapping open *(VM)*.
- The kernel switches the outputs off just before it restarts the machine, and QEMU shows "Display output is not active." *(VM)*.
- In the VM, `/share` is unmounted at shutdown: the splash on the way down runs from a copy in `/run` *(VM)*.
- 1 s after the switch to the real root, PID 1 may still not answer `systemctl`: `switch-root` asks again until it does *(VM)*.
- `mlemd` may not hold an absolute path, even in a log line: `cargo xtask lint` refuses it.
- `token` came last, once `swtpm` was installed. The setup seals its disks with `systemd-cryptenroll` and names `/dev/tpmrm0`, since there is no udev to find it, and gives the PCR's value itself (`15:sha256=…`), so that no boot has to move a PCR.
- The VM has no `/etc/crypttab`: the generator hands each scenario's to `systemd-cryptsetup-generator` through `SYSTEMD_CRYPTTAB`, in place of `luks.crypttab=no` on every other boot.

## M6 · Customisation

1. `extends`, with the same rules as Catnip's `extends`.
2. `mlem import-plymouth` for two-step themes, tested on every two-step theme in Arch's repositories.
3. Translations, as Mrrp's.
4. `mlem try` on a spare VT.
5. `Mrrp.splash` in Mrrp: a login screen can start from Mlem's last picture.

**Done when** a two-step theme from Arch's repositories converts and runs in the VM, and `try` passes.

Penumbra's pack, its themes for Catnip, Mlem and Mrrp made to hand over to each other, is left for later: Penumbra installs its themes with its own installer, and the pack will be made there. What it needs is built: Catnip's handoff picture, `entry = "own"`, and `Mrrp.splash`.

**Watch out**

- A theme's `init` runs before its options are set. A colour copied from an option into `Style` in `init` was always the default: `default` and `minimal` had this since M4, and `minimal`'s accent never reached its parts. An option is bound to `Style` with `<=>` instead, and has to be `in-out`, since Slint refuses to link an `in` property.
- In a theme that extends another, `entry` stays the other's unless the nearest theme sets its own.
- A converted theme draws in its own colours, which the camera does not know: the run sets its `text`, `alarm` and `warning` options to the plain look's. `spinner`'s logo is the console's white, and its Caps Lock warning is a picture, so the console-text check and `caps-lock`'s look at the screen are left out for converted themes *(VM)*.
- `breeze-plymouth`, in Arch's repositories, was not tried: it is not installed here, and would have had to be downloaded. The four two-step themes of Arch's `plymouth` package and Penumbra's were.
- `mlem try`'s line at the bottom has the plain look's text colour: the scenario took it for the prompt and typed too soon. It looks above that line now *(VM)*.
- The console's text has that colour too: the keys for a second `mlem try` went to tty1 before `mlemd` had taken tty8 *(VM)*.
- systemd's `kbd-model-map` gives the console's `us` the option `terminate:ctrl_alt_bksp`. Backspace with Ctrl and Alt is then `Terminate_Server`, and xkb counts Ctrl and Alt as used by the key: `mlem try` never saw Ctrl+Alt+Backspace until it took `Terminate_Server` by itself *(VM)*.
- Mrrp's greeter reads nothing outside its theme's folder once it is in its sandbox. A Mrrp theme cannot import another one from beside it: a pack's Mrrp theme has to be a whole theme.

## M7 · Daily driver

1. The package, `cargo xtask dist`, and the PKGBUILD.
2. `mlem doctor` and `mlem log`.
3. The hardware checklist in `docs/hardware.md`, and the users' documents: installing, configuration, themes, troubleshooting.
4. Install it on the laptop, with Plymouth still installed but out of the initramfs.

**Done when** Mlem is the laptop's only boot splash for two weeks.

What M7 built:

- **The packages.** `cargo xtask dist` lays out `mlem-git` and `mlem-preview-git` in `target/dist`, with the renderer static, and `packaging/PKGBUILD` makes packages of them, as Mrrp's does. The units are enabled by links in the package. [Packaging](packaging.md#the-package) has the decisions.
- **`mlem doctor`** looks at Mlem's place as well as at the picture: its programs, `HOOKS`, whether each image was made after the last change, the units and what is left of Plymouth's; then the settings, the theme, the keyboard, and how `mlemd` fared in this boot. It ends with "No problems." or how many.
- **`mlem log`**, from the journal. `mlemd` now names who asked for each step of the handoff, and which request each answer was for.
- **`mlem apply`, `mlem theme list` and `mlem theme apply`**, which the design had and nobody had built.
- **The manual pages**, `mlem(1)`, `mlem.toml(5)`, `mlem-theme(5)`, `mlemd(8)` and `mlem-preview(1)`, and tests that every command and setting is in them.
- **The users' documents**: [installing](../install.md), [configuration](../configuration.md), [themes](../themes.md), [commands and keys](../commands.md), [troubleshooting](../troubleshooting.md) and [the hardware checklist](../hardware.md).

Step 4, and the two weeks, are on the laptop, with root: [Installing](../install.md#making-it-the-splash) has the steps.

**Watch out**

- makepkg sets `RUSTFLAGS`, from `/etc/makepkg.conf.d/rust.conf`, and Cargo then ignores the flags of `[target]` and `CARGO_TARGET_…_RUSTFLAGS`: built as the VM builds it, the renderer would come out linked to the libraries of the initramfs. `cargo xtask dist` passes makepkg's flags and `+crt-static` together in `CARGO_ENCODED_RUSTFLAGS`, and refuses a renderer with an interpreter.
- "Plymouth still installed" cannot be: the package has Plymouth's `/usr/bin/plymouth` and its two units, so pacman removes one for the other. `mlem try` is the way to try Mlem while Plymouth is the splash, and Plymouth's package stays in pacman's cache for the way back.
- Plymouth's Arch package enables its units by links in `/usr/lib/systemd/system`, which `systemctl is-enabled` calls `static`. Mlem's does the same.
- Installing the package makes every image anew, through mkinitcpio's pacman hook, since it adds a file to `/usr/lib/initcpio`. `HOOKS` has to be changed before, or the images are made without a splash; they still boot.
- The laptop's root is not encrypted. The prompt in the initramfs is tested in the VM only, and on the laptop with a LUKS file in `/etc/crypttab`, which asks in the real root *(laptop)*.
- The laptop's console keymap is `fr`, and its XKB layout `fr(latin9)`: they differ on the key left of 1, where Mlem types `œ` and the console `²` *(laptop)*. `mlem doctor` finds it, and `KEYMAP=fr-latin9` makes them one.
- `display.light_dark_outputs`, `unlock.layouts` and `unlock.show_layout` are read, checked, and not used: the manual and [Configuration](../configuration.md) say so.
- A package build takes 7.1 GB under its folder, since `check()` builds every test as well *(laptop)*. In the scratch folder it ran out of room in the middle of the tests.
- `mlem log` needs the right to read the system's journal. A normal user sees nothing of Mlem's, and is told why.

## M8 · Hardening and 1.0

1. seccomp for the renderer, completed; a review of what `mlemd` can be made to do.
2. Fuzzing of every parser, for days.
3. Notes for a security review of `mlemd`, and the review.
4. dracut on Fedora, aarch64 in the VM.

**Done when** 1.0 is released, and every machine in the test list passes the checklist.

So far: the workspace's version is 1.0.0, and a tag such as `v1.0.0` makes a release on GitHub, after all of CI, with the files of both packages as tarballs ([Packaging](packaging.md#releases)). Steps 1 to 4, and the checklist on any real machine, are still to do.
