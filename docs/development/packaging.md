# Packaging

The packages are `mlem-git` and `mlem-preview-git`, made by [`packaging/PKGBUILD`](../../packaging/PKGBUILD) from what `cargo xtask dist` lays out in `target/dist`. `mlem-git` conflicts with `plymouth` and provides it, because it answers to Plymouth's name in every way that others use, and has the same files: `/usr/bin/plymouth` and two units. This is what it installs.

| Path | Contents |
| --- | --- |
| `/usr/bin/mlem` | The command |
| `/usr/bin/plymouth` | A link to `mlem` |
| `/usr/lib/mlem/` | `mlemd`, `mlem-renderer`, and `mlem.toml` with every setting (`packaging/mlem.toml`) |
| `/usr/share/mlem/themes/` | Bundled themes |
| `/usr/lib/systemd/system/` | `mlem.service`, `mlem-quit-late.service`, `mlem-shutdown@.service`, `mlem-save.service`, and `plymouth-quit.service` and `plymouth-quit-wait.service` for others to name; the links in `*.target.wants` that enable them |
| `/usr/lib/initcpio/` | The mkinitcpio hook `mlem`: `install/mlem` |
| `/usr/lib/dracut/modules.d/90mlem/` | The dracut module |
| `/usr/lib/tmpfiles.d/mlem.conf` | `d /var/lib/mlem 0755 root root` |
| `/usr/share/man/` | `mlem(1)`, `mlem.toml(5)`, `mlem-theme(5)`, `mlemd(8)` (`packaging/man`) |
| `/usr/share/licenses/mlem-git/` | The licence of the Inter font, which the programs have built in |

`mlem-preview-git` has `/usr/bin/mlem-preview` and `mlem-preview(1)`. It is a separate package, because it needs a desktop's libraries.

On Arch, `mlem-git` depends on `systemd`, `libxkbcommon` and `xkeyboard-config` for `mlemd` and the keymap, and on `fontconfig` for `mlem`, which compiles themes as the renderer will. `libx11` is optional: its Compose tables are what dead keys need. `mkinitcpio` is optional as well, since dracut can take its place.

## The package

| Decision | Why | Rejected |
| --- | --- | --- |
| `mlem-git`, built from a Git repository, as `mrrp-git` is | It builds what is on `main`. `MLEM_SOURCE` names another repository, such as this checkout. A package of the [releases](#releases) can come beside it | Only a package from a release's tarball |
| The units are enabled by links in the package, in `/usr/lib/systemd/system/*.wants` | Plymouth's own package does the same, so nothing has to be enabled after it is installed, and nothing is left enabled after it is removed. `systemctl is-enabled` calls them `static` | `systemctl enable` in `mlem.install`, or presets |
| `HOOKS` is left to the administrator; `mlem.install` says what to change | `/etc/mkinitcpio.conf` is theirs, and an image without a splash still boots | Editing it from the package |
| No image is made by the package | mkinitcpio's pacman hook makes every image anew when a file in `/usr/lib/initcpio` changes, which installing Mlem does | `mkinitcpio -P` in `mlem.install`, which would run it twice |
| The renderer is built by `cargo xtask dist`, not by `cargo build` in the PKGBUILD | It has to be static, and makepkg's `RUSTFLAGS` would undo that, see below | A static renderer from `.cargo/config.toml` |

`cargo xtask dist` builds `mlemd` and `mlem` as usual, then the renderer with `--target` the host's triple and `+crt-static`, and checks that the result has no `PT_INTERP`: a renderer linked to the initramfs's libraries would not start again after the switch to the real root.

## Releases

Pushing a tag such as `v1.0.0` runs [`release.yml`](../../.github/workflows/release.yml): all of CI, then a check that the tag is the workspace's version, then `cargo xtask dist`. The release on GitHub gets `mlem-VERSION-x86_64.tar.gz`, `mlem-preview-VERSION-x86_64.tar.gz` and `SHA256SUMS`. Each tarball holds the files of `target/dist` as they are installed, from `/`, owned by root and dated by the tagged commit. They are built on Ubuntu 24.04, so `mlemd`, `mlem` and `mlem-preview` need its glibc (2.39) or a newer one; the renderer is static and needs none.

The VM's scenarios are not part of it, as they are not part of CI: run `cargo xtask test` before tagging.

After changing the version in `Cargo.toml`, run `cargo update --workspace`, and `cargo update -p mlem-core` in `fuzz/`, so the lock files have it too: CI builds with `--locked`. The `pkgver` in the PKGBUILD follows it, with the number of commits.

## The unit

`mlem.service`, the same in the initramfs and in the real root:

```ini
[Unit]
Description=Mlem boot splash
DefaultDependencies=no
ConditionKernelCommandLine=!mlem.enable=0
ConditionKernelCommandLine=!plymouth.enable=0
ConditionKernelCommandLine=!nosplash
ConditionVirtualization=!container
# Ready before anybody asks: a console prompt then writes to a VT that shows nothing.
Before=systemd-ask-password-console.service cryptsetup-pre.target sysinit.target
# Not stopped when the initramfs isolates initrd-switch-root.target.
IgnoreOnIsolate=yes
# Nor at shutdown: an offline update's splash stays until the machine
# restarts, and mlem-shutdown@.service tells it the phase. Neither it nor
# the renderer gets the last SIGTERM and SIGKILL (systemd 255 and later).
SurviveFinalKillSignal=yes

[Service]
Type=notify
# argv[0] "@mlemd": systemd does not kill it at the switch to the real root.
ExecStart=@/usr/lib/mlem/mlemd @mlemd
# After a crash, a kill or the watchdog ($SERVICE_RESULT is not "success"): the
# console comes back, and its prompt can be read. After a clean quit it does
# nothing: the VT may belong to the display manager by then.
ExecStopPost=/usr/lib/mlem/mlemd restore-console
WatchdogSec=10s
KillMode=mixed
SendSIGKILL=no

[Install]
WantedBy=sysinit.target
```

In the real root, `systemctl enable mlem` lets it start late on a system whose initramfs has none. When the initramfs had it, systemd knows it as running already and starts nothing.

The other three are in `packaging/systemd`, and each is wanted by `multi-user.target`, as Plymouth's two are:

| Unit | Runs | Why |
| --- | --- | --- |
| `plymouth-quit.service` | `mlem quit`, once, after `systemd-user-sessions.service` | Display managers conflict with it and order after it. A display manager replaces it with its own `plymouth quit` |
| `plymouth-quit-wait.service` | `mlem wait`, with no time limit | getty and others order after it: a text login waits until Mlem has given the console back |
| `mlem-quit-late.service` | `mlem quit --after 30`, `Type=exec` | Mlem ends on every path, also when a display manager conflicts with `plymouth-quit.service` and never says `quit` ([rule 9](../design/handoff.md#rules)) |

The `no-quit` and `to-getty` scenarios boot with them *(VM)*.

Two more, from M5, for the real root:

| Unit | Runs | Enabled as |
| --- | --- | --- |
| `mlem-save.service` | `mlem save`, `Type=oneshot`, after `plymouth-quit-wait.service`, if `/run/mlem/boot.toml` is there | Wanted by `multi-user.target` |
| `mlem-shutdown@.service` | `@/usr/lib/mlem/mlemd @mlemd --phase=%i`, `Type=notify`, `SurviveFinalKillSignal=yes`, `Slice=system.slice`, after the display manager and `getty@tty1.service`, before `systemd-%i.service` | `mlem-shutdown@reboot`, `@poweroff`, `@halt` and `@kexec`, each wanted by its target |

The package links all of them into the `.wants` folders of their targets, as `systemctl enable` would.

The `reboot`, `poweroff` and `update` scenarios boot with them *(VM)*. `/usr/lib/mlem/mlem-renderer` has to be in the real root as well as in the initramfs: the splash on the way down starts it from there.

## The mkinitcpio hook

`packaging/initcpio/install/mlem`, which the test VM's initramfs is built with (`cargo xtask vm`), with the run's programs in the place of the package's. In `build()`:

1. If the `systemd` hook has not put systemd in the image, it says so with `error`, adds nothing, and returns 0.
2. `add_binary /usr/lib/mlem/mlemd`, with its libraries, and `add_file /usr/lib/mlem/mlem-renderer`: the renderer is static, so it needs no `add_binary` and no libraries.
3. `/usr/bin/plymouth` as a link to `mlemd`, for the units that run `plymouth --wait quit` in the initramfs.
4. `mlem.service`, and its link in `sysinit.target.wants`.
5. `mlem bundle` into a folder of `mktemp`, and the bundle as `/usr/lib/mlem/bundle`. If `mlem bundle` fails, the hook says so with `warning`, and `mlemd` starts with its defaults.

It returns 0 on every path: an image that is not written after a kernel update is a machine that does not boot. `mlem bundle` itself never fails on a wrong setting: the setting has its default, and the problem is printed (`mlem check` prints the same).

The DRM and keyboard drivers come from the `kms` and `keyboard` hooks, as with Plymouth.

The theme that `splash.theme` names goes into the bundle with its files, from `/etc/mlem/themes`, or else `/usr/share/mlem/themes`. `mlem bundle` compiles it first, as the renderer would: a theme that does not compile is left out, the bundle's log says why, and the default theme, which is in the renderer, is shown. The dracut module (`packaging/dracut/90mlem`) adds the same files.

The renderer is built for `x86_64-unknown-linux-gnu` with `+crt-static`, and finds no fonts on the system (Slint's `fontconfig-dlopen` finds no `libfontconfig` in a static program). It is 15.8 MB, stripped, from `cargo xtask dist`, and 15.6 MB with makepkg's flags *(laptop)*; `mlemd` is 1.1 MB. [`cargo xtask size`](README.md) says what that costs the initramfs.

## For other distributions

The dracut module, `packaging/dracut/90mlem/module-setup.sh`, does the same as the hook: `check()` returns 0 when `mlem` and `mlemd` are installed, so dracut includes it as it would Plymouth; `depends()` names `systemd`; `install()` adds `mlemd`, the `plymouth` link, the unit and its link, and the bundle, and never fails. It has not been run yet: dracut is not installed on the computer the VM runs on. For `ukify` and mkosi-initrd, `mlem bundle --cpio FILE` will write the same files as an extra cpio archive.

`cargo xtask dist --for fedora` (or `debian`, `opensuse`) lays out the files for that one's packagers, from M8.
