# The handoff

Mlem has two handoffs: it takes a picture over from the boot loader, and it gives one to the display manager. Both have to happen without a black frame, a flash of console text, or a mode-set. Between them lies a stretch where Mlem holds nothing, from the moment Catnip starts the kernel until `mlemd` runs, and the picture has to survive that too.

## The chain

| From | To | Who holds the picture | What can break it |
| --- | --- | --- | --- |
| Power-on | Catnip | The firmware, through GOP | Nothing Mlem can change |
| Catnip's menu, or its hidden fast path | The kernel's EFI stub | Catnip leaves its [handoff frame](#what-catnip-hands-over) | A Catnip from before M3, which clears the screen to black |
| The EFI stub | `simpledrm` | The firmware's framebuffer, untouched | Messages of the stub without `quiet`; a UKI's `.splash` section |
| `simpledrm` | `mlemd` | Still the same memory | The console taking over on the first line of text |
| `mlemd` on `simpledrm` | `mlemd` on the real driver | Whatever the driver does when it takes over | A driver that sets a mode when it loads; the kernel's fbdev client, which commits a black frame of its own when the driver arrives *(VM)* |
| `mlemd` | Mrrp's greeter | Mlem's last frame | A greeter that sets a mode, or a splash that lets go too early |

Only the last three are Mlem's own work. The others are settled by the kernel's command line, the kernel's configuration and Catnip, and `mlem doctor` checks what can be checked from a running system.

## The bridge frame

The bridge frame is what is on the screen when Mlem starts, described precisely enough to be drawn again pixel for pixel. It is always the same simple thing: one colour, and at most one picture at a rectangle, unscaled.

Mlem takes it from the first of these that it finds and believes:

1. **Catnip's handoff variable**, if its mode is the one that is lit. It gives the colour, which picture, and where.
2. **The firmware's logo**, from `/sys/firmware/acpi/bgrt`, if its status says it is on screen. Black, with the logo at its offsets.
3. **The theme's background colour**, if neither is there. This is the only case in which the screen can visibly change when Mlem starts, and the theme's entry then starts from that colour.

A picture is drawn only if Mlem has the same file: one with the same SHA-256 in its [bundle](configuration.md#the-bundle), or the BGRT's own. Otherwise the bridge frame is the colour alone, and the theme comes in over it.

The picture is drawn with one formula, the same in Catnip and in Mlem, on 8-bit sRGB values that are not premultiplied:

```text
out = (picture × alpha + colour × (255 − alpha) + 127) / 255      for each of red, green and blue
```

No scaling, no gamma, no dithering: nothing that two implementations could do differently. A test draws the same handoff in `catnip-preview` and in `mlem-preview` and compares every pixel.

The bridge frame is rarely drawn. While nothing new has to be shown, Mlem leaves the screen as it is. It draws the bridge frame only when it has to put a buffer of its own on an output before the theme is ready, for instance when a new driver has taken over and shows nothing.

## What Catnip hands over

Catnip writes a volatile EFI variable just before it starts the kernel. Volatile variables live until the next reset, are never written to flash, and can be set by nothing but the boot loader and, later, root.

`CatnipHandoff-fc5bb4a2-d358-4229-b701-c4f8d1c51ee2`, under Catnip's own vendor GUID, with the attributes `BOOTSERVICE_ACCESS | RUNTIME_ACCESS`. Little-endian, 72 bytes:

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 4 | Version, 1 |
| 4 | 4 | Flags. Bit 0: Catnip drew this frame (otherwise it left the firmware's picture alone). Bit 1: there is a picture |
| 8 | 8 | Width and height of the mode Catnip left |
| 16 | 4 | The colour, as `0x00RRGGBB` |
| 20 | 4 | Where the picture came from: 0 none, 1 the firmware's logo, 2 Catnip's theme |
| 24 | 16 | The picture's rectangle: x, y, width, height, in pixels of that mode |
| 40 | 32 | SHA-256 of the picture's file, or of the BGRT's image |

Mlem reads it once, through `efivarfs`. It ignores it if the size or version is not exactly this, if the rectangle is not inside the mode, or if the mode is not the one it finds lit. A wrong variable can cost the bridge frame, never more.

Catnip chooses what to leave with a new setting, `display.handoff`:

| Value | Catnip's last frame |
| --- | --- |
| `"firmware"` | Black, with the firmware's logo where the firmware put it, or centred if the mode has changed. Mlem draws the same from the BGRT, so no file has to be shared |
| `"color"` | The theme's background colour |
| `"image"` | The theme's background colour and one picture of the theme, unscaled. `mlem bundle` copies the same file into the initramfs, after `catnipctl handoff` has said which one |
| `"black"` | What Catnip does today: the screen cleared to black. The variable then says so, and Mlem starts from black |

`"firmware"` is the right default for most people: the boot looks like the machine's own, and nothing has to be kept in step. `"image"` is for a look of one's own, and the picture should be the size it is to have on that screen. A theme may give one for each scale, `logo.png` and `logo@2x.png`, and Catnip takes the one that fits its scale; both go into the bundle.

On the laptop *(laptop)*, the BGRT says status 0 and offsets 0, 0. Without the variable, Mlem could not know that the logo is still there, or where. With it, Catnip says what it drew, and the firmware's table does not have to be right.

## From the kernel to Mlem

Between Catnip's `StartImage` and `mlemd`'s start, nobody draws, and the picture stays only if nobody writes to the screen. These have to hold:

- **`quiet` on the command line.** It also silences the EFI stub, which otherwise prints to the firmware's console.
- **The console takes over late.** With `CONFIG_FRAMEBUFFER_CONSOLE_DEFERRED_TAKEOVER`, the framebuffer console binds to the screen only at the first line of text. Arch's kernel has it *(laptop)*. `fbcon=nodefer` undoes it.
- **No splash in a UKI.** systemd-stub draws a UKI's `.splash` section over Catnip's frame. Leave it out, or make it Catnip's handoff picture.
- **Mlem is ready before anybody asks.** `mlem.service` is ordered before `systemd-ask-password-console.service` and `cryptsetup-pre.target`, and tells systemd it is ready only once the VT is in graphics mode. A console prompt that comes later writes to a VT that shows nothing.

`mlem doctor` checks the first three, and the kernel's configuration where `/proc/config.gz` or the installed kernel's config tells it.

### simpledrm and the real driver

At first, the only DRM device is usually `simpledrm`, which shows the firmware's framebuffer. Mlem uses it at once, because it is what is lit, but draws there only if it has to: for a prompt, or a theme that must move before the real driver is there. Pictures that only animate wait for the real driver, up to `display.gpu_wait` seconds.

When the real driver loads, `simpledrm` goes away, and its card with it. For Mlem this is an event like any other: the old card's descriptors fail with `ENODEV`, a new card appears, and Mlem finds its lit outputs, commits the current frame there without a mode-set, and goes on. Nothing of the splash's state lives in the card, so a prompt that is half typed stays.

What the screen shows during the takeover is up to the driver. What is expected, until the laptop has checked it, and what M0 saw in the VM:

| Driver | When it takes over |
| --- | --- |
| `i915`, `xe` | Reads the firmware's configuration and goes on showing the same memory. The picture stays, but the first frame of anybody else may need a mode-set: [What the laptop found](#what-the-laptop-found) |
| `amdgpu` | Keeps the picture on newer display hardware, otherwise sets a mode |
| `virtio-gpu`, `bochs`, `qxl` (the test VM) | Keep the picture themselves. The kernel's fbdev client then shows its own black framebuffer, at the monitor's preferred mode *(VM)* |
| `nouveau`, `nvidia-drm` | Set a mode. One black moment, which Mlem cannot prevent |

### What M0 found

`cargo xtask probe takeover` draws on `simpledrm`, loads the real driver itself, and draws again, while the camera films. Each driver is tried twice, with the kernel's fbdev emulation and without it (`drm_kms_helper.fbdev_emulation=0`). In the VM *(VM)*:

- **`simpledrm`'s CRTC is off** in the DRM state, with no mode, although the firmware's picture is on the screen. A commit without a mode-set is refused (`EINVAL`), and one with a mode-set shows the new picture with no black frame, since `simpledrm` cannot change the mode. Sometimes the fbdev client has committed its framebuffer to `simpledrm` before user space starts, which lights the CRTC and does not change the screen.
- **The fbdev client commits when a driver arrives.** As `virtio-gpu`, `bochs` or `qxl` registers, the client commits its own framebuffer at the monitor's preferred mode, black, before user space can open the card. The console's takeover is still deferred at that moment, so this is not the console drawing. Without fbdev emulation the three drivers keep the picture, and their CRTC stays off until Mlem commits.
- **A first commit on a dark CRTC** is a mode-set. On `virtio-gpu` it showed no black frame; on `bochs`, QEMU's display showed one odd frame; on `qxl`, QEMU's display showed a narrow black surface until the next commit.
- **`CLOSEFB` keeps the picture** on all four, until something writes to the console, which then takes the screen back.

So "lit" cannot be read from the DRM state on `simpledrm`, and the black frame at the takeover is the fbdev client's, not the driver's. The laptop has still to show what `i915` and its fbdev client do there: `i915` is expected to take the firmware's framebuffer over, which may make the client's frame the same picture.

### What M1 found

In M1's boots `mlemd` holds tty1 in graphics mode on `simpledrm` well before `virtio-gpu` arrives. In every one of them, `virtio-gpu`'s output was dark when `mlemd` opened the card: the fbdev client had not committed its frame. `mlemd`'s first frame there is therefore a mode-set, at the monitor's preferred mode, 1920x1080, where the firmware and Catnip had 1280x800 *(VM)*. The plain look draws nothing before the first request, so nothing of this is seen in M1; for the bridge frame in M3 it matters twice:

- A dark output with no fbdev frame is the best case for the takeover: nothing has been shown since `simpledrm`'s picture. Whether the client holds back because of graphics mode, or for another reason, is for M3's takeover scenarios to settle.
- Mlem has to choose the mode itself on such an output. To keep Catnip's picture the same size, it should be the mode `simpledrm` had, not the preferred one (the `mode-change` scenario).

### What M2 found

With Mlem in Plymouth's place, and this computer's Mrrp as the display manager *(VM)*:

- **Mrrp needs no change.** It says `deactivate`, draws its login screen, and says `quit --retain-splash`, through `/usr/bin/plymouth`. No console text came between Mlem's last frame and Mrrp's first, in any of the boots. Whether the picture stayed the same until then is M3's question, with the bridge frame.
- **The VT is in text mode when `deactivate` comes**, put there by systemd's console agent while `mlemd` held it. Nothing of the console showed while `mlemd` was DRM master, but in text mode the kernel's fbdev client would draw the console over Mlem's last frame at its next scroll, once nobody is master. Rule 7 sets graphics mode again.
- **`deactivate` is answered within 1 ms** now that the keyboards are let go of after it. Before, it took 26 ms, as journald stamps `mlemd`'s lines.

### What M3 found

With Catnip's handoff frame, the bridge frame and the scenarios of M3 *(VM)*:

- **The bridge frame is the same, pixel for pixel**, in every mode of `display.handoff`: the camera's picture of Catnip's frame, Catnip's frame drawn by `mlem-core` from its serial event, and `mlemd`'s frame on the real driver are one picture. Without Catnip, OVMF leaves its logo alone on black, where its BGRT says, and `mlemd` draws exactly that.
- **The monitor's EDID decides whether a mode can be kept.** QEMU's `virtio-gpu` at 1920x1080 offers 25 modes, but not the 1280x800 that OVMF and Catnip use, so its dark output could only be lit at another size. The test VM's monitor now prefers 1280x800, as a laptop's panel prefers the mode its firmware lit. Where the size that is lit is not offered, `mlemd` says so and lights the output at its preferred mode: the picture changes size there, since Mlem does not scale.
- **The fbdev client drew nothing** when `virtio-gpu` arrived, in any boot of M3, with `mlemd` holding tty1 in graphics mode: the monitor saw its CRTC go from off straight to `mlemd`'s framebuffer, also when the driver was loaded seconds later (`late-gpu`). A prompt half typed on `simpledrm` was on the real driver's output a moment later, the same to the pixel.
- **The prompt can follow the real driver's output by a few milliseconds.** The bridge frame `mlemd` draws there is then on screen too briefly for a camera that looks every 20 ms; it is compared once the prompt has gone, when it is on screen again.
- **`deactivate` is answered within 3 ms with the record written.** One 1280x800 frame, 4 MB, takes 2 ms into `/run`.
- **Stopping a process for 2 s costs time, never the picture.** `mlemd` stopped at its start, at the prompt, at `deactivate` and at `quit`, and `mrrpd` and Mrrp's greeter at their start: every boot reached Mrrp's login screen, with Mlem's last frame on screen until the greeter's first.
- **Mrrp waits 2 s for `deactivate`'s answer.** Then it kills `plymouth-start.service`, which Mlem is not, starts its greeter anyway, and never says `quit`. Mlem, which answered a millisecond late, stays deactivated, holding nothing, until `mlem-quit-late.service` ends it (rule 9). Whether Mrrp should say `quit` all the same is Mrrp's to decide.
- **The firmware's logo has colours of the console's palette.** A check for console text has to leave out the pixels of the bridge frame, or it finds text in the logo.

### What the laptop found

Mlem 1.0.0 as the laptop's boot splash, an Intel panel on `i915` and a monitor on `nvidia-drm` *(laptop)*:

- **`i915` keeps the firmware's picture, and refuses the first frame that comes after it without a mode-set** (`EINVAL`), in each of four boots. At shutdown, once Mrrp and the desktop have lit the same panel themselves, it takes the same commit without one. Rule 1 was "never" until then: the panel showed the firmware's logo until the login screen, and would have shown it instead of a prompt. The design had said what to do if the answer was no ([What has to be tried first](README.md#what-has-to-be-tried-first)), and rule 1 now does it.
- **A dark monitor beside a lit panel got the panel's mode**, 1920x1080 on a monitor of 2560x1440, because the size that `simpledrm` had was kept for every dark output. Mrrp then set the monitor's own mode 2 s later. The size is now kept only while no output of a real driver is lit; after that, rule 4 holds.
- **`i915` takes 4 s to load** there, since the firmware's tables name a second panel that is not there. `simpledrm` is gone from the first moment of it, and nobody can draw until its end: what Catnip left is what is seen.

## Rules

Each rule comes from a failure known from Plymouth, Mrrp or Catnip, or from the kernel's code. M3's scenarios test every one of them.

1. **Give a lit output a mode-set only if its driver takes no frame without one.** Every first commit to an output is tried with `TEST_ONLY` and without `ALLOW_MODESET`. If the driver refuses, the same frame is tried with `ALLOW_MODESET`, in the mode that is lit, and shown if the test passes: one black moment, which the log names. The display manager's first frame would have needed it anyway, and a panel that is left alone shows no prompt ([What the laptop found](#what-the-laptop-found)). If that is refused too, the output keeps what it shows, and the log says why. On `simpledrm` a mode-set costs nothing: its CRTC can be off while the firmware's picture is on screen, and nothing changes there ([What M0 found](#what-m0-found)).
2. **Keep the mode that is lit**, even if it is not the monitor's preferred one. The theme's scale adapts to it; the mode stays.
3. **Draw only what changes the picture.** Until there is something new, Mlem commits nothing at all.
4. **A dark output may light up, a lit one never goes dark.** Outputs the firmware left dark are lit with their preferred mode, after the lit ones are steady.
5. **Take the VT before anything can write to it.** `mlemd` puts the VT in graphics mode, and tells systemd it is ready only then.
6. **The keyboard is grabbed, not switched off.** A grab ends with the process. A keyboard mode of `K_OFF` would outlive a crash, and the console fallback could not read a key.
7. **`deactivate` means: finish the flip, give up DRM master, put the VT back in graphics mode, keep the descriptors and the buffers.** Then the answer, then the keyboards, whose grabs take the kernel some 10 ms each to end. Nothing more is drawn, and the VT is not touched again until `reactivate`. Graphics mode is set again because systemd's console agent puts the VT in text mode when it asks, under Mlem too ([What M2 found](#what-m2-found)).
8. **Leave with `CLOSEFB`, never `RMFB`.** `RMFB`, and closing the card, switch off a plane that shows the buffer. `CLOSEFB` lets the buffer go and leaves it on screen.
9. **End on every path.** If nobody says `quit`, the compatibility unit [`plymouth-quit.service`](compatibility.md#units) does at `multi-user.target`, as with Plymouth. If even that does not happen, because a display manager conflicts with it and never says `quit`, `mlem-quit-late.service` does, 30 s after the moment `plymouth-quit.service` would have run. Not after `graphical.target`: `plymouth-quit-wait.service` holds that target until Mlem has gone. An emergency or rescue shell says `plymouth --wait quit` itself.
10. **Give the console back when nobody takes over.** `quit` without `--retain-splash`, or with no display manager, puts the VT back in text mode, so that a text login can be seen.
11. **A splash that hangs loses the display.** systemd's watchdog ends a `mlemd` that has stopped answering, and the unit's `ExecStopPost=` gives the console back. Mrrp kills a splash that has not let go within 2 s; Mlem lets go in well under that.

## To the display manager

Mrrp does today, with Plymouth, what Mlem needs, and does it through the `plymouth` command, which Mlem provides. Mrrp needs no change to work with Mlem.

```mermaid
sequenceDiagram
    participant M as mlemd
    participant D as mrrpd
    participant G as Mrrp's greeter
    participant K as Kernel

    D->>M: plymouth deactivate
    Note over M: last flip done, master given up,<br/>the picture stays
    M->>D: done
    D->>K: VT 1 in graphics mode
    D->>G: start
    G->>K: DRM master, first frame (no mode-set)
    G->>D: first frame on screen
    D->>M: plymouth quit --retain-splash
    Note over M: CLOSEFB on its buffers, exit
```

Two things make this seamless rather than only free of gaps:

- **The greeter keeps the mode.** If the mode Mrrp's greeter wants is the one that is lit, its first commit must not ask for a mode-set. It wants the monitor's preferred mode, and when Catnip has set the native one, which is its default, the two are the same.
- **The handoff record.** When it is deactivated, Mlem writes `/run/mlem/handoff.toml`: for each output, the connector, the mode, the bridge frame, and the file with Mlem's last frame, `frame-N.xrgb`, as raw `XRGB8888` beside it. A Mrrp theme can start from that picture and turn it into the login screen. The frames are drawn again into memory for this, not read back from the screen's buffers, which are slow to read, and a typed answer is never in them. The record is readable by everyone, the frames only by root. Writing them is one copy of about 8 MB per 1080p output into `/run`, a few milliseconds, and it is done before `deactivate` is answered. `reactivate`, `quit` and the next start of `mlemd` delete them; `handoff.record = false` turns them off.

GDM, SDDM and LightDM call the same `plymouth` commands, in the same order or nearly, and work the same way. A getty on tty1 gets the console back at `quit`.

## On the way down

At reboot and power-off, `mlem-shutdown.service` starts `mlemd` in the real root once the display manager has stopped. There is no bridge frame here: the desktop's last frame goes when the compositor closes the card, and Mlem draws the theme's shutdown phase as soon as it can. It stays, with its descriptors open and its `argv[0]` starting with `@`, until the kernel restarts the machine. An offline update shows its progress in the same way, in the theme's update phase.

What M5 built:

- **`mlem-shutdown@.service`**, a template: `mlem-shutdown@reboot`, `@poweroff`, `@halt` and `@kexec`, each wanted by its target, after the display manager, `getty@tty1.service` and `mlem.service` have stopped, and before `systemd-reboot.service` and the others. It runs `mlemd --phase=reboot` and so on.
- **A `mlemd` that is still there is told instead.** The new one connects to Plymouth's socket first; if a `mlemd` answers, as during an offline update, it is sent `change-mode`, `reactivate` and `show-splash`, and the new one ends at once. Otherwise it starts as at boot, without the initramfs: its bundle is the copy the boot left in `/run/mlem`, its outputs show the bridge frame at once, and the theme follows with no wait.
- **Both units say `SurviveFinalKillSignal=yes`**, so that systemd's final kill spares `mlemd` and its renderer, which is not root. `mlem.service` is no longer stopped at shutdown. On systemd before 255, the `@` keeps `mlemd`, and the plain look takes the renderer's place when it is killed.
- **systemd hears that Mlem is ready once the theme is in**, not at once as at boot: when the theme's own frame, after its fade, goes to an output, or after 1 s at most (`LATE_READY`). systemd restarts the machine soon after that, and a splash that is not seen is no use. Without a theme, the plain look is there at once, and so is the answer.

| Decision | Why | Rejected |
| --- | --- | --- |
| At shutdown, ready after the theme's entry, 1 s at most | The machine stops soon after: on a quick one, before a 400 ms fade has ended | Ready at once, as at boot: in the VM the theme only showed because Arch builds its shutdown initramfs at that moment, which takes 3 s |
| `Slice=system.slice` in `mlem-shutdown@.service` | systemd puts a template's instances in a slice of the template's own, made with default dependencies. That slice conflicts with `shutdown.target`, and systemd left the instance out of the reboot's transaction without a word *(VM)* | A unit for each phase, which needs no slice but repeats itself four times |

What M5 found *(VM)*:

- **The theme is on screen about 960 ms after `systemctl reboot`**: `mlem-shutdown@reboot.service` starts once the units before it have stopped, `mlemd` takes the card and the VT, the renderer is ready 30 ms after its start, and the fade takes 400 ms. `mlemd` is ready 520 to 546 ms after its start.
- **It stays until the kernel switches the outputs off**, in `device_shutdown()`, 160 to 190 ms before the kernel says "reboot: Restarting system". QEMU then shows "Display output is not active.". During an update, the update's screen stays as it is: the `mlemd` of `mlem-shutdown@reboot.service` finds the boot's, tells it, and ends.
- **The `mlemd` that survives keeps the root busy.** systemd-shutdown cannot unmount it, remounts it read-only, which is what matters, and leaves its dm-crypt mapping open. Any process that survives the final kill from the real root does this, as Plymouth's `plymouthd`, spared in the same way, would.

## What has to change in Catnip and Mrrp

| Project | Change | Needed for |
| --- | --- | --- |
| Catnip | Draw the handoff frame instead of clearing the screen to black in `start()` (`crates/catnip-efi/src/boot.rs`) | The bridge frame at all |
| Catnip | Write `CatnipHandoff` before `StartImage` | Mlem knowing what is on screen |
| Catnip | `display.handoff`, with `"firmware"` as its default, and `catnipctl handoff` to say which picture it draws | Choosing the look, and `mlem bundle` finding the same file |
| Catnip | Read the BGRT from the ACPI tables, for `"firmware"` | The default |
| Mrrp | Check that the greeter's first commit asks for no mode-set when the lit mode is the one it wants | No black frame at the login screen |
| Mrrp | Optional: `Mrrp.splash` in the theme interface, from Mlem's handoff record | A login screen that grows out of the splash |

Catnip's four are made in its branch `mlem-handoff` (M3), with the preview's `--handoff` that `cargo xtask golden` uses. Mrrp's are still open.

Nothing in this list makes Catnip or Mrrp depend on Mlem. Without Mlem, Catnip's variable is unread and Mrrp's `Mrrp.splash` is empty.

## What Mlem cannot fix

- **Drivers that take no first frame without a mode-set.** `i915` on the laptop's panel *(laptop)*. There is one black moment when Mlem's first frame comes, in the place of the one that the login screen's first frame would bring. A film has still to show it.
- **Drivers that set a mode when they load.** `nouveau` and NVIDIA's own driver do, and so does `amdgpu` on older display hardware. There is one black moment when the driver arrives, whatever the splash does.
- **Firmware that does not light the panel in its native mode.** Catnip's `display.resolution = "native"` sets it, and the change of mode happens in Catnip, behind its menu or its first frame.
- **Laptops with two GPUs** where the firmware lit an output of the other GPU than the one whose driver comes first. Mlem waits for both.
- **What the display manager does after `quit`.** Mlem's last frame is on screen until the next program draws; whether that is seamless is up to it.
