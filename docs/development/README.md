# Development

- [What you need](#what-you-need)
- [Running it](#running-it)
- [Before a commit](#before-a-commit)
- [xtask](#xtask)
- [Fuzzing](#fuzzing)
- [Repository layout](#repository-layout)
- [Build rules](#build-rules)

**M0 to M7 exist so far:** `mlem-sys`, the state machine, the ask files and the bridge frame in `mlem-core`, `mlemd` with the plain look and Plymouth's protocol, the renderer with its sandbox, `mlem-theme`, three themes, `extends` and translations, `mlem-preview`, `mlem bundle` with the keymap, the pictures, the theme and the state of earlier boots, `mlem save`, `mlem import-plymouth`, `mlem try`, `mlem doctor`, `mlem log`, `mlem apply` and `mlem theme`, progress, the details view, the shutdown and update phases, the units, the package and its manual pages, and `cargo xtask vm`, `test`, `record`, `probe`, `golden`, `size`, `dist`, `lint` and `deps`, with the test VM's own programs. The users' documents are in [the index](../README.md). The rest is how the workspace is to be laid out and worked with, written before the code so that it is built this way. Each part is made true as it is built, and the column "From" says when.

[Testing](testing.md) has what is to be tested and how, [Architecture](../design/architecture.md) is the place to start with the code, and the [roadmap](roadmap.md) says what comes in which order.

## What you need

Rust (rustup picks the version), and libxkbcommon with its headers. The keyboard's tests, and `mlem bundle`, also read xkeyboard-config's layouts and X11's Compose tables:

| System | Packages |
| --- | --- |
| Arch | `libxkbcommon`, `xkeyboard-config`, `libx11` |
| Debian, Ubuntu | `libxkbcommon-dev`, `xkb-data`, `libx11-data` |
| Fedora, openSUSE | `pkgconfig(xkbcommon)`, `xkeyboard-config`, `libX11-common` or `libX11-data` |

KMS is spoken through the `drm` crate's ioctls, so there is no libdrm, and uevents come from the kernel's own socket, so there is no libudev. The previewer needs a desktop's libraries, as Mrrp's does.

For the virtual machine, you also need QEMU, OVMF (`edk2-ovmf` on Arch), mtools and `sfdisk` for the ESP's image, `mkinitcpio`, `cryptsetup`, `zstd`, `swtpm` for the TPM scenarios, and access to `/dev/kvm`. The handoff scenarios use a checkout of Catnip and one of Mrrp beside this one (`../catnip`, `../mrrp`), or wherever `MLEM_CATNIP` and `MLEM_MRRP` say; without them, those scenarios are skipped. Nothing here needs root, and nothing is installed.

## Running it

The whole boot in the virtual machine, in a window: OVMF, Catnip, the kernel, Mlem asking for the passphrase of the encrypted root (`mlem`, or `pêche`), and Mrrp's login screen (user `tester`, password `mrrp`). Until M3 the VM has no display manager of its own: Mlem, with only its plain look, is stopped at `multi-user.target` by `plymouth-quit.service`, which runs `mlem quit` as on a machine without one, and a getty asks for a login on the console. Only the `to-mrrp` scenario starts the Mrrp installed on this computer:

```bash
cargo xtask vm
```

With another theme:

```bash
cargo xtask vm --theme aurora
```

Without Catnip, the kernel started by OVMF directly, to see the firmware's logo as the bridge frame:

```bash
cargo xtask vm --no-catnip
```

A root shell in the VM, in this terminal:

```bash
cargo xtask vm --shell
```

The same, with the camera filming the screen into `target/vm/film`, and the prompt on the screen as well as here:

```bash
cargo xtask vm --shell --film
```

The answers to [the design's questions](../design/README.md#what-has-to-be-tried-first), asked again in the VM, with a report in `target/vm/probe/report.txt`:

```bash
cargo xtask probe
```

A theme in a window of this desktop, with a simulated boot, without the VM. It loads the theme again when a file of it is saved, and prints the keys it takes:

```bash
cargo run --release -p mlem-preview -- themes/default
```

A picture of one moment, as `cargo xtask golden` takes them:

```bash
cargo run --release -p mlem-preview -- themes/rise --moment prompt --bridge "#1e1e2e" --screenshot rise.png
```

The real `mlemd` with a simulated boot, on a free VT of this computer:

```bash
sudo target/release/mlem try themes/default
```

## Before a commit

What CI checks:

```bash
cargo xtask lint && cargo test --workspace && cargo xtask golden
```

The last one, from M3, compares the bridge frames, and from M4 the bundled themes, with the pictures in `tests/golden`. If they were meant to change, `cargo xtask golden --update` draws them anew. With a checkout of Catnip in `../catnip`, it also draws each of Catnip's handoff frames with `catnip-preview` and compares them with Mlem's drawing of what Catnip's variable says, pixel for pixel.

The scenarios that run in the VM are not in CI. A name after the command runs only [that one](testing.md#scenarios):

```bash
cargo xtask test
```

```bash
cargo xtask test kill-core hang-core
```

Each boot leaves its files in `target/vm/test/NAME`: the serial console's log, the agent's lines (`probe.log`), `mlemd`'s journal (`mlem.log`), pictures of the moments that matter, the ask files systemd wrote, and, when it failed, the whole journal and the camera's film. `report.txt` beside them has what each found.

Comments in the code name the document that explains more, and its section: `(docs/design/handoff.md, "Rules")`.

## xtask

| Command | From | What it does |
| --- | --- | --- |
| `cargo xtask vm [--shell] [--window] [--film] [--fresh] [--no-catnip] [--gpu DEVICE] [--append ARGUMENTS]` | M0 | Boots the VM with the freshly built Mlem in its initramfs |
| `cargo xtask vm [--no-mrrp] [--theme NAME]` | M3, M4 | The same, without Mrrp, or with another theme |
| `cargo xtask test [SCENARIO…] [--gpu DEVICE]` | M1 | Runs the scenarios in that VM, one boot each, filmed |
| `cargo xtask test [--theme NAME…]` | M4 | The same with another theme, or with each of several |
| `cargo xtask test --theme spinner` | M6 | With a two-step theme of this computer's Plymouth, converted by `mlem import-plymouth` |
| `cargo xtask record` | M2 | Boots the VM with this computer's Plymouth, and writes down what systemd, the `plymouth` command and Plymouth send each other: `tests/recordings/plymouth` |
| `cargo xtask lint` | M0 | Checks the formatting, runs Clippy with warnings denied, then `deps` and the absolute paths in `mlemd` |
| `cargo xtask deps` | M0 | Checks `mlemd`'s dependencies against the allow-list |
| `cargo xtask probe [QUESTION…] [--gpu DEVICE…]` | M0 | Runs the prototypes that answer [the questions](../design/README.md#what-has-to-be-tried-first) in the VM, each on the graphics cards it is about. On this computer's spare VT, with `--here`, it is not written yet |
| `cargo xtask golden [--update]` | M3, M4 | Renders the bridge frames and the bundled themes, and compares them with stored images; and Catnip's handoff frames with Mlem's |
| `cargo xtask size` | M4 | Builds this computer's initramfs without a splash, with Plymouth and with Mlem, as a normal user, and says what each hook adds |
| `cargo xtask dist` | M7 | Builds what the packages install, with the renderer linked statically, and lays it out in `target/dist/mlem` and `target/dist/mlem-preview`. `packaging/PKGBUILD` runs it |
| `cargo xtask dist --for DISTRIBUTION` | M8 | The same, for another distribution's packagers |

- `--gpu` chooses the VM's graphics card: `virtio-vga` (the default), `bochs`, `qxl`, `virtio-vga-gl`, or `none`. Each takes over from `simpledrm` differently, which is what the handoff scenarios want to see. The camera cannot see `virtio-vga-gl`, and `none` has nothing to see: the `no-gpu` scenario uses it.
- Each boot's initramfs gets its own bundle, made by `mlem bundle` from a small root with the scenario's `vconsole.conf` and `locale.conf`, and with the pictures Catnip's branch's `catnipctl handoff` names on the run's ESP, appended to the image as an uncompressed cpio archive. `mkinitcpio` runs only when the hook, the units or `mlemd` have changed.
- `--append` adds to the kernel's command line, for example `--append plymouth.enable=0`.
- The VM formats its encrypted disk itself, on its first boot, so nothing on the host needs root. `cargo xtask vm --fresh` starts again with a new disk.

## Fuzzing

The fuzz targets `config`, `bundle`, `ask_file` and `plymouth` are in `fuzz/`, a workspace of its own; `handoff_var` and `bgrt` come with M3. They need a nightly compiler and `cargo install cargo-fuzz`:

```bash
cargo +nightly fuzz run plymouth corpus/plymouth seeds/plymouth
```

Each starts from its seeds in `fuzz/seeds`: `plymouth`'s are the recording in `tests/recordings`, both ways; `config`'s and `bundle`'s, `packaging/mlem.toml`. `fuzz/README.md` says what each one checks.

## Repository layout

One Cargo workspace with seven small crates, plus `xtask` and the programs that run in the test VM. The crates are separate mainly to keep dependencies apart: what the renderer needs must never end up in `mlemd`.

```text
mlem/
├── Cargo.toml              # workspace, shared lints and profiles
├── rust-toolchain.toml     # pinned toolchain, the same as Catnip's and Mrrp's
├── crates/
│   ├── mlem-core/          # config, bundle, messages, Plymouth protocol, ask files, handoff variable, state machine; no unsafe
│   ├── mlem-sys/           # KMS, evdev, uevents, VTs, efivarfs, memfd, signalfd, mlock
│   ├── mlemd/              # the daemon: event loop, outputs, keyboards, agent, plain look
│   ├── mlem-theme/         # Slint loader, @mlem interface, @mlem-widgets, options, sequences, pictures
│   ├── mlem-renderer/      # the sandboxed process that runs a theme
│   ├── mlem-preview/       # a theme in a desktop window, simulated boots, screenshots
│   └── mlem-cli/           # the `mlem` command, also `plymouth`; bundle, check, doctor, log, apply, theme, try, import-plymouth
├── themes/                 # bundled themes: default, minimal and rise
├── packaging/              # units, mkinitcpio hook, dracut module, tmpfiles.d, PKGBUILD, manual pages
├── fuzz/                   # fuzz targets, a workspace of its own
├── xtask/                  # cargo xtask vm | test | record | lint | deps | probe | golden | size | dist
├── tests/
│   ├── golden/             # pictures of bridge frames and themes
│   ├── recordings/         # what systemd and Plymouth send each other, byte for byte
│   └── vm/
│       ├── esp/            # the ESP's skeleton: Catnip's configuration and themes
│       ├── etc/            # the real root's /etc skeleton, with the scenarios' crypttabs, and the generator that installs Mlem
│       ├── camera/         # watches the screen from the host, through QMP
│       ├── init/           # the setup mode's init: formats the disk and writes the root
│       ├── initcpio/       # the VM's own mkinitcpio hook and units
│       ├── monitor/        # watches the CRTCs from inside the VM
│       ├── probes/         # the prototypes of cargo xtask probe
│       ├── recorder/       # stands between Plymouth and its clients, for cargo xtask record
│       ├── first-frame/    # a throwaway renderer, for the question about its first frame
│       └── scenarios/      # what cargo xtask test runs
├── .github/workflows/      # CI, and the release from a tag
└── docs/                   # what you are reading; docs/README.md has the index
```

| Crate | Main dependencies |
| --- | --- |
| `mlem-core` | `serde`, `toml`, `postcard`, `zeroize`; `proptest` for its tests |
| `mlem-sys` | `libc`, `rustix`, `drm` |
| `mlemd` | `mlem-core`, `mlem-sys`, `xkbcommon`, `fontdue`, and nothing else |
| `mlem-theme` | `mlem-core`, `slint`, `slint-interpreter`, `image` |
| `mlem-renderer` | `mlem-theme`, `mlem-sys`, `landlock` |
| `mlem-preview` | `mlem-theme`, `winit`, `softbuffer`, `clap` |
| `mlem-cli` | `mlem-core`, `mlem-theme`, `xkbcommon`, `clap`, `serde_json` for the journal |

## Build rules

- `mlem-core` has `#![forbid(unsafe_code)]`. In `mlem-sys`, every `unsafe` block carries a `// SAFETY:` comment, enforced by Clippy's `undocumented_unsafe_blocks`, and `unsafe_op_in_unsafe_fn` is denied everywhere. `mlemd` and `mlem-renderer` have none of their own. `cargo xtask lint` turns every warning into an error.
- `cargo xtask deps`, a part of `lint`, reads `cargo tree` for `mlemd` and fails when a crate outside the short allow-list in `xtask/src/deps.rs` appears. Slint in `mlemd` would be the mistake this exists to catch.
- `mlem-renderer` is linked statically (`-C target-feature=+crt-static`), so that it can be started again after the switch to the real root, when the libraries of the initramfs are gone.
- Release profile: `panic = "abort"`, `lto = true`, `opt-level = "s"`, `codegen-units = 1`, `strip = true`. Targets: `mlemd` under 1.5 MB, the renderer under 16 MB with its font and the default theme.
- Slint is pinned to an exact version, the one Mrrp pins. Raising it is one change in both projects, with new golden images in both.
- File descriptors are always `OwnedFd` or `BorrowedFd`, and opened with close-on-exec. The renderer is started with an explicit list of the descriptors it may keep.
- No absolute path in `mlemd` after its start: everything is opened relative to the descriptors for `/dev`, `/sys`, `/run` and `/proc` ([why](../design/architecture.md#across-the-switch-to-the-real-root)). `cargo xtask lint` looks for string literals starting with `/dev/`, `/sys/`, `/run/` or `/proc/` in `mlemd` and `mlem-sys` (`xtask/src/paths.rs`). The start-up code opens the folders themselves, `"/dev"`, which it lets through.
