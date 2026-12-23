# The design of Mlem

What Mlem is meant to be, the decisions that follow from it, and the questions that have to be answered before the code is written. Each part has a document of its own:

- **Who does what:** [Architecture](architecture.md), [Settings, state and the bundle](configuration.md)
- **From power-on to the login screen:** [The handoff](handoff.md), [Compatibility with Plymouth](compatibility.md)
- **Encrypted disks:** [Unlocking](unlocking.md), [Input](input.md)
- **The splash itself:** [Rendering](rendering.md), [The theme system](themes.md)
- **What it has to keep to:** [Security](security.md), [Robustness](robustness.md)
- **Sources:** [References](references.md)

## Vision and goals

Mlem is a boot splash for Linux, written in Rust, to take Plymouth's place. It runs in the initramfs, draws with KMS, asks for the passphrases of encrypted disks, and hands the screen to the display manager. Its look comes from theme files.

It sits between two programs of the same family. [Catnip](https://github.com/tlia1/catnip), the boot manager, draws before it, and [Mrrp](https://github.com/tlia1/mrrp), the display manager, draws after it. Today the chain is firmware → Catnip → Plymouth → Mrrp, and Plymouth is the link that flickers, is hard to theme, and was not built to take a picture over from the boot loader. Mrrp promises "always a picture" from the boot splash to the desktop. With Mlem that promise holds from power-on.

Three things set it apart from Plymouth. Its first frame is the one that is already on the screen, so starting it changes nothing that can be seen. The passphrase never reaches the theme, so a theme can be anything without being trusted with a secret. And themes are written in the same language as Mrrp's, so one look can run from the splash into the login screen.

**Goals**

- Never show a black frame or console text that Mlem could have avoided, from Catnip's last frame to Mrrp's first one.
- Take over the screen without a mode-set, and leave it to the display manager without one.
- Ask for passphrases, PINs and recovery keys of encrypted disks, with the disk's name, the keyboard layout and Caps Lock in view.
- Theme everything: layout, colours, fonts, pictures, animations, and how the splash appears and leaves. A theme is a folder, and changing it is one line.
- Offer three levels of customisation: options in a TOML file, a theme that changes parts of another, or a theme of your own.
- Never stand between a user and their disk: a broken theme, configuration or driver degrades to something that still asks for the passphrase.
- Be a drop-in for Plymouth: systemd, Mrrp, GDM and SDDM talk to it as they do to Plymouth, unchanged.
- Be testable without rebooting: themes in a window, the whole boot in a virtual machine with Catnip and an encrypted disk.

**Non-goals for 1.0**

- Initramfs images without systemd: mkinitcpio's busybox `encrypt` hook, Debian's initramfs-tools without systemd. Mlem relies on systemd's password agents and its handling of the switch to the real root.
- Drawing without KMS. Without a DRM device, systemd's own console prompt asks for the passphrase, as it does today.
- A GPU renderer. Mesa does not belong in an initramfs.
- Running Plymouth's script themes. Two-step themes, the most common kind, can be converted (see [Porting a Plymouth theme](themes.md#porting-a-plymouth-theme)).
- An on-screen keyboard, touch input, and a screen reader.
- Fixing drivers. A driver that sets a mode when it loads makes a black frame that Mlem cannot prevent; [What Mlem cannot fix](handoff.md#what-mlem-cannot-fix) lists them.

### Where the numbers come from

Nothing of Mlem has been built yet, so every number of Mlem's own is a *target*. A number marked *(Mrrp, laptop)* or *(Mrrp, VM)* was measured by Mrrp, on the HP Victus that the family is developed on or in its test VM, and is quoted because Mlem will use the same code or the same method. One marked *(laptop)* was read on that laptop while this design was written. Memory is in kB as `/proc` reports it.

## Key decisions

Mlem is a small root daemon that holds the display, the keyboard and the passphrase, plus a renderer that runs the theme in a sandbox. Each row below is settled for 1.0 unless one of the [questions](#what-has-to-be-tried-first) says otherwise.

| Area | Decision | Why | Rejected |
| --- | --- | --- | --- |
| Language | Rust, with `unsafe` confined to one small crate | A root process that holds passphrases and reads what the firmware hands it | C, as Plymouth |
| Platform | Linux 6.8 or later, systemd in the initramfs (mkinitcpio's `systemd` hook, dracut); tested on Linux 7.3 and systemd 262 | `DRM_IOCTL_MODE_CLOSEFB` arrived in 6.8; systemd provides password agents and the switch to the real root | busybox initramfs images, initramfs-tools without systemd |
| Processes | `mlemd`, as root, and `mlem-renderer`, which it starts, without rights and in a sandbox | The passphrase and the theme never share a process. A theme that crashes costs a redraw, never the prompt | One process, as Plymouth; a renderer thread |
| Concurrency | One thread and one `epoll` loop per process | Little memory, no ordering surprises; the same as Mrrp | An async runtime |
| Own messages | `SOCK_SEQPACKET` socket pair carrying `postcard`, pictures in shared memory | Whole messages, nothing on disk, no copy of a frame through a socket | A pipe of JSON |
| Theme language | Slint 1.19.1, interpreted at boot, pinned to the version Mrrp uses | Layout, states and animations in a real language that cannot touch files or the network. Mlem and Mrrp themes can share parts and look like one thing | Plymouth's script language; Catnip's TOML widgets, which have no animation; a TOML format of Mlem's own |
| Drawing | Slint's CPU renderer, changed rectangles copied to dumb buffers | No Mesa in the initramfs; 5 to 7 ms for a full 1080p frame *(Mrrp, laptop)* | GPU rendering |
| Mode-setting | Atomic KMS. An output that is lit is given a mode-set only if its driver takes no frame without one; one that is dark may be lit | A mode-set is the black flash, but a panel without a prompt is worse | Legacy `SETCRTC`; choosing the preferred mode, as a login screen does |
| The first picture | The *bridge frame*: what is on the screen already, described by Catnip or the firmware, and redrawn by Mlem pixel for pixel | Nothing changes when Mlem starts, so it never has to hurry to its first frame | Reading the old framebuffer back (needs privileges, depends on the driver); fading in from black |
| From Catnip | A volatile EFI variable of 72 bytes: mode, colour, the image's hash and rectangle | Fixed size, almost nothing to parse, and no file from an unsigned ESP decoded by the process that holds the passphrase | An extra initrd from Catnip, which would put files from the ESP into the initramfs; the picture itself in the variable |
| Passphrases | Mlem is a systemd password agent of its own | It knows which disk asks, until when, and whether a cached passphrase is accepted. systemd's console agent stays as the safety net | Only through Plymouth's protocol, as `systemd-tty-ask-password-agent --plymouth` asks |
| Keyboard | evdev with a grab, xkbcommon with a keymap compiled when the initramfs is built | The same layout as at Mrrp's login screen, Caps Lock and the layout on screen. A crash gives the keyboard back to the kernel by itself | Reading the terminal, as Plymouth did; libinput |
| Compatibility | Plymouth's socket protocol, its `plymouth` command, and two of its unit names | systemd, Mrrp, GDM and SDDM already speak it, and order their units after Plymouth's | A protocol of Mlem's own only |
| Leaving | `deactivate` gives up DRM master and keeps the picture; `quit` ends with `DRM_IOCTL_MODE_CLOSEFB` | The next program takes over a lit screen | `RMFB` or closing the card, which switches the screen off |
| Files at boot | One bundle file, made by `mlem bundle` when the initramfs is built, and kept open | Survives the switch to the real root; the renderer can be started again at any time; the hooks for mkinitcpio and dracut stay a few lines long | Loose files, as Plymouth's hook copies them |
| Config format | TOML, read when the initramfs is built | Readable, has comments, the same as Catnip and Mrrp | Plymouth's INI files |
| Licence | GPL-3.0-or-later | The same as Catnip and Mrrp; Slint is used under its GPL-3.0 option | |
| Names | Command `mlem`, daemon `mlemd`, package `mlem` | | |

## What has to be tried first

Mrrp's design was written after throwaway prototypes had shown that it works. Mlem's had not been tried, and these questions decide whether parts of it hold. [M0](../development/milestones.md#m0--foundations-and-the-questions) answered each one in the test VM with a small prototype, before the code of M1 is written. `cargo xtask probe` asks them again, and its report says what each boot saw (`target/vm/probe/report.txt`). The laptop's answers, for `i915`, `amdgpu` and `nvidia-drm`, are still to come: the probes run only in the VM so far.

| Question | What M0 found | If the answer is no |
| --- | --- | --- |
| Does the picture that Catnip leaves survive until user space: through the kernel's EFI stub, `simpledrm` and the deferred console, with `quiet`? | Yes *(VM)*. The firmware's logo, with OVMF starting the kernel, stayed from the kernel's start to user space on `virtio-vga`, `bochs` and `qxl`, and until the first line on the console. Opening and closing the card does not change it. Through Catnip the picture is black, because Catnip clears the screen today | The bridge frame starts later than Catnip's last frame, and the gap has to be closed in the kernel's configuration or Catnip |
| Does an atomic commit without `ALLOW_MODESET` succeed on an output that `simpledrm`, `virtio-gpu`, `i915`, `amdgpu` and `nvidia-drm` have inherited from the firmware? | Not on `simpledrm` at first *(VM)*: its CRTC is off in the DRM state, although the firmware's picture is on the screen. A mode-set there changes nothing on screen. On `virtio-gpu`, `bochs` and `qxl`, yes, once the kernel's fbdev client has lit the output, which it does when the driver loads. See [What M0 found](handoff.md#what-m0-found). Not on `i915` *(laptop)*, on the panel that the firmware lit: [What the laptop found](handoff.md#what-the-laptop-found) | Mlem must allow a mode-set on that driver, and lists it under [What Mlem cannot fix](handoff.md#what-mlem-cannot-fix) |
| Does the real driver keep the picture when it takes the display over from `simpledrm`? | No on all three in the VM, but not because of the drivers: the kernel's fbdev client commits its own black framebuffer, at the monitor's preferred mode, as soon as the driver is there, before user space can open the card. With `drm_kms_helper.fbdev_emulation=0`, all three keep the picture *(VM)* | The same, for that driver |
| Does `DRM_IOCTL_MODE_CLOSEFB` keep the plane lit after the process has exited, on each of those drivers? | Yes on `simpledrm`, `virtio-gpu`, `bochs` and `qxl` *(VM)*: the picture stayed for the 3 s that the probe waited, and went only when the boot wrote to the console afterwards | Mlem must stay until the display manager has drawn, as Plymouth does with `--retain-splash` |
| Does a process whose `argv[0]` starts with `@`, in a unit with `IgnoreOnIsolate=yes`, survive systemd 262's switch to the real root, with its unit still active there? | Yes *(VM)*, if the real root has the unit file too. The process lives on with the emptied initramfs as its root, and the unit is active there with the same main process. Without a usable unit file in the real root, systemd stops the unit just after the switch | `mlem.service` needs another way across, such as Plymouth's `update-root-fs` step |
| Is `efivarfs` mounted in the initramfs before `mlemd` starts? | Yes *(VM)*, at `/sys/firmware/efi/efivars`, when a unit ordered as `mlem.service` starts | `mlemd` mounts it on a private mount of its own |
| Does a grab on the keyboard (`EVIOCGRAB`) keep Alt+SysRq working? | No *(VM)*. With every keyboard grabbed, Alt+SysRq+H did not reach the kernel, and the process that grabbed read the SysRq key. Without the grab, the kernel answered | Mlem reads SysRq combinations itself and writes them to `/proc/sysrq-trigger`, only for the ones `kernel.sysrq` allows |
| How long does `mlem-renderer` take to its first frame when started from the initramfs, and how much larger does the initramfs get than with Plymouth's hook? | Fast enough, but too large. A prototype with `slint_interpreter` and the software renderer took 41 and 53 ms, in two boots, from its start to a 1080p frame on the screen *(VM)*: about 5 ms for its font and the theme's compilation, 9 ms to draw. It is 15 MB, and adds about 7,300 kB to the compressed initramfs, where Plymouth's hook adds about 3,900 kB *(laptop's configuration)*. `opt-level = "z"` saves only 7 % | If it is far over the [targets](rendering.md#performance-targets), themes are compiled when the initramfs is built instead |
| Does systemd 262's PID 1 send its unit updates to the socket without `/run/plymouth/pid`? | Yes *(VM)*. PID 1 sent its updates with and without the file. With the file there, systemd's console agent does not start, and nobody asked for the passphrase | Mlem creates that file, and takes over the jobs of the console agent that this switches off |

What the answers change, and what is still to decide before M1 and M4:

- **Lit is not what the DRM state says on `simpledrm`.** Its CRTC can be off, with no mode, while the firmware's picture is on the screen. Mlem treats `simpledrm`'s output as lit by the firmware, and may give it a mode-set, which changes nothing there.
- **The fbdev client's frame.** On every driver of the VM, the black frame at the takeover comes from the kernel's fbdev client, not from the driver. Whether to live with it, to ask for `drm_kms_helper.fbdev_emulation=0`, which costs the text console on every DRM driver, or to find another way, is open until the laptop has answered for `i915`.
- **`mlem.service` in both roots** is needed, not only convenient, as [Architecture](architecture.md#across-the-switch-to-the-real-root) already has it: without a usable unit file in the real root, systemd stops the unit just after the switch.
- **The renderer's size.** Time is far under the targets; size is about twice Plymouth's. Half of it is `slint_interpreter`: the same program with its theme compiled in by `slint!` is 7.3 MB, about 4,100 kB compressed, close to Plymouth's hook. But a theme compiled into the program needs a Rust compiler where the initramfs is built. What to do about it is open until M4.

  M4 built it with `slint_interpreter`, as the prototype was, and measured it with `cargo xtask size`: the static renderer is 15.0 MiB, and Mlem's hook adds 7.8 MiB to the laptop's compressed initramfs, where Plymouth's adds 3.8 MiB, 2.07 times as much. The renderer alone is 7.1 MiB of it *(laptop's configuration)*. The [target](rendering.md#performance-targets) is not met, and what to do about it is still open.

One thing is already known *(laptop)*: the laptop's firmware reports its logo in the ACPI BGRT table with status 0 (not on screen) and offsets 0, 0. The firmware's logo can therefore not be found again from the BGRT alone, and Catnip has to say what it left on the screen. That is why the [handoff variable](handoff.md#what-catnip-hands-over) exists.
