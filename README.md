# Mlem

A boot splash for Linux, to take Plymouth's place: it draws from the initramfs, asks for the passphrases of encrypted disks, and hands the screen to the display manager without a black frame. Themes can look like anything.

- **Always a picture, from power-on.** Mlem starts from what is already on the screen, [Catnip](https://github.com/tlia1/catnip)'s last frame or the firmware's logo, and its own last frame stays until [Mrrp](https://github.com/tlia1/mrrp)'s login screen is drawn. No mode-set on the way in or out.
- **The passphrase never reaches the theme.** The theme learns how many characters were typed, and runs in a sandbox with nothing to send them with anyway.
- **Themes are folders**, written in Slint like Mrrp's, so one look can run from the splash into the login screen. Options, a theme on top of another, or one of your own.
- **A broken theme never keeps you from your disk.** It falls back to the default theme, then to a plain look, then to systemd's own console prompt.
- **A drop-in for Plymouth.** systemd, Mrrp, GDM and SDDM talk to it through Plymouth's socket and command, unchanged.

**Status: 1.0.0, tried in the test VM only.** There is a package for Arch, [releases](https://github.com/tlia1/mlem/releases) with the files for other distributions, `mlem doctor` and `mlem log`, and the users' documents. Its two weeks as the laptop's only splash are still to come, and so is the hardening of M8, so keep [the way back](docs/troubleshooting.md#booting-without-mlem) at hand. The [roadmap](docs/development/roadmap.md) says what is left.

## Where it sits

| Stage | Draws | Hands over |
| --- | --- | --- |
| Firmware | Its logo | To Catnip |
| Catnip | Its menu, then a handoff frame | Describes that frame to Mlem in an EFI variable |
| Kernel | Nothing: the picture stays | |
| **Mlem** | **The same frame, then its theme; asks for passphrases** | **Gives the display to Mrrp, its last frame still on screen** |
| Mrrp | The login screen | To the desktop, once it has drawn |

## Documentation

| | |
| --- | --- |
| **Using it** | [Installing](docs/install.md) · [Troubleshooting](docs/troubleshooting.md) · [Configuration](docs/configuration.md) · [Commands and keys](docs/commands.md) · [Themes](docs/themes.md) · [Hardware tests](docs/hardware.md) |
| **Working on it** | [Development](docs/development/README.md) · [Testing](docs/development/testing.md) · [Roadmap](docs/development/roadmap.md) · [Milestones](docs/development/milestones.md) · [Packaging](docs/development/packaging.md) |
| **How it works** | [Design](docs/design/README.md) · [The handoff](docs/design/handoff.md) · [Unlocking](docs/design/unlocking.md) · [Themes](docs/design/themes.md) · [Security](docs/design/security.md) |

[The index](docs/README.md) has all of it.

## Licence

[GPL-3.0-or-later](LICENSE).
