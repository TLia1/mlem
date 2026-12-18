# References

Statements about Plymouth, systemd, the kernel and mkinitcpio come from their source code and their files as installed on the laptop on 17 December 2026: Plymouth 26.134.222 (`ply-boot-protocol.h`, its units and its mkinitcpio hook), systemd 262.2 (its units, and `src/shared/plymouth-util.c`), Linux 7.3.8 (`include/uapi/drm/drm.h`, the kernel's configuration in `/proc/config.gz`), mkinitcpio 42.2 and libxkbcommon 1.13.3. What Catnip and Mrrp do is taken from their code and documents of the same day. Measurements quoted from Mrrp are in Mrrp's documents, with how they were made.

What the drivers do when they take the display over is expected behaviour, from the kernel's code and from Fedora's work on a boot without flicker. None of it has been tried with Mlem; [M0](../development/milestones.md#m0--foundations-and-the-questions) does.

**Crates**, planned, at the versions Mrrp uses where it uses them:

| Crate | Version | For |
| --- | --- | --- |
| `slint`, `slint-interpreter` | =1.19.1 | The renderer |
| `drm` | 0.15.0 | KMS, atomic commits |
| `xkbcommon` | 0.9.0 | Keymaps and Compose |
| `rustix`, `libc` | 1.1.6, 0.2.191 | System calls in `mlem-sys` |
| `landlock` | 0.4.8 | The renderer's sandbox |
| `postcard`, `serde` | 1.2.0, 1.0.230 | Messages |
| `toml` | 1.2.3 | Settings, state |
| `zeroize` | 1.9.2 | The passphrase |
| `fontdue` | 0.9.5 | The plain look's text, as in Catnip |
| `image` | 0.25.10 | Pictures, in `mlem bundle` and the renderer |
| `proptest` | 1.12.0 | Property tests of the state machine |
| `clap` | 4.6.10 | `mlem` |

**Specifications and manuals**

- systemd: [password agents](https://systemd.io/PASSWORD_AGENTS/), [storage daemons for the root file system](https://systemd.io/ROOT_STORAGE_DAEMONS/), [the initrd interface](https://systemd.io/INITRD_INTERFACE/), [the boot loader interface](https://systemd.io/BOOT_LOADER_INTERFACE/), [`systemd.service`](https://www.freedesktop.org/software/systemd/man/latest/systemd.service.html) (the `@` prefix of `ExecStart=`, `WatchdogSec=`) and [`systemd-cryptsetup`](https://www.freedesktop.org/software/systemd/man/latest/systemd-cryptsetup.html)
- The kernel: [KMS](https://docs.kernel.org/gpu/drm-kms.html) and its atomic interface, [the input subsystem](https://docs.kernel.org/input/input.html), [landlock](https://docs.kernel.org/userspace-api/landlock.html), [seccomp](https://man7.org/linux/man-pages/man2/seccomp.2.html), [VT ioctls](https://man7.org/linux/man-pages/man2/ioctl_vt.2.html), [efivarfs](https://docs.kernel.org/filesystems/efivarfs.html)
- ACPI: the Boot Graphics Resource Table, in the [ACPI specification](https://uefi.org/specifications), and the kernel's `/sys/firmware/acpi/bgrt`
- UEFI: volatile variables and `GetVariable`/`SetVariable`, in the [UEFI specification](https://uefi.org/specifications)
- [The Linux TPM PCR registry](https://uapi-group.org/specifications/specs/linux_tpm_pcr_registry/)
- [xkbcommon](https://xkbcommon.org/doc/current/)
- [Slint](https://docs.slint.dev/latest/docs/slint/): the language, the [platform API](https://docs.rs/slint/latest/slint/platform/) and the [interpreter](https://docs.rs/slint-interpreter/latest/slint_interpreter/)

**Prior art worth reading** (for ideas; mind the licences before copying)

- [Plymouth](https://gitlab.freedesktop.org/plymouth/plymouth): the protocol, the two-step plugin, how it crosses the switch to the real root, its DRM renderer
- [Fedora's flicker-free boot](https://fedoraproject.org/wiki/Changes/FlickerFreeBoot): the firmware's logo kept through the boot loader, the kernel and Plymouth on Intel graphics
- [GDM](https://gitlab.gnome.org/GNOME/gdm): how a display manager takes over from Plymouth
- systemd-stub's `.splash` section and systemd-boot: what a boot loader shows before the kernel
- [Catnip](https://github.com/tlia1/catnip) and [Mrrp](https://github.com/tlia1/mrrp): the two neighbours, whose conventions Mlem follows
