# Packaging

The package is called `mlem`. It conflicts with `plymouth` and provides it, because it answers to Plymouth's name in every way that others use. It is planned for M7; this is what it is to install.

| Path | Contents |
| --- | --- |
| `/usr/bin/mlem` | The command |
| `/usr/bin/plymouth` | A link to `mlem` |
| `/usr/lib/mlem/` | `mlemd`, `mlem-renderer`, and `mlem.toml` with every setting |
| `/usr/share/mlem/themes/` | Bundled themes |
| `/usr/lib/systemd/system/` | `mlem.service`, `mlem-shutdown.service`, `mlem-save.service`, and `plymouth-quit.service` and `plymouth-quit-wait.service` for others to name |
| `/usr/lib/initcpio/` | The mkinitcpio hook `mlem`: `install/mlem` |
| `/usr/lib/dracut/modules.d/90mlem/` | The dracut module |
| `/usr/lib/tmpfiles.d/mlem.conf` | `d /var/lib/mlem 0755 root root` |
| `/usr/share/man/` | `mlem(1)`, `mlem.toml(5)`, `mlem-theme(5)`, `mlemd(8)` |

`mlem-preview` is a separate package, because it needs a desktop's libraries. On Arch, the dependencies of `mlem` are `systemd` and `libxkbcommon`.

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
Conflicts=shutdown.target
Before=shutdown.target
# Not stopped when the initramfs isolates initrd-switch-root.target.
IgnoreOnIsolate=yes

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

`plymouth-quit.service`, for display managers to conflict with and order after:

```ini
[Unit]
Description=End the boot splash
After=rc-local.service mlem.service systemd-user-sessions.service

[Service]
Type=oneshot
ExecStart=-/usr/bin/mlem quit
RemainAfterExit=yes
TimeoutSec=20
```

It is wanted by `multi-user.target`, as Plymouth's is. A display manager that conflicts with it replaces it with its own `plymouth quit`.

## The mkinitcpio hook

```bash
#!/bin/bash
# /usr/lib/initcpio/install/mlem

build() {
    if ! command -v add_systemd_unit >/dev/null; then
        error "mlem needs the 'systemd' hook before it in HOOKS"
        return 0
    fi
    local bundle
    bundle=$(mktemp -d) || return 0
    # Never fails: on any mistake it bundles the defaults and says why.
    /usr/bin/mlem bundle --out "$bundle"
    add_file "$bundle/bundle" /usr/lib/mlem/bundle
    add_binary /usr/lib/mlem/mlemd
    add_file /usr/lib/mlem/mlem-renderer
    add_systemd_unit mlem.service
    add_symlink /usr/lib/systemd/system/sysinit.target.wants/mlem.service ../mlem.service
    rm -rf "$bundle"
}

help() {
    cat <<HELPEOF
Mlem, the boot splash: draws from the initramfs and asks for the passphrases of
encrypted disks. Put it after 'systemd' in HOOKS. Settings and the theme are
read from /etc/mlem when the image is built; 'mlem apply' rebuilds it.
HELPEOF
}
```

`mlem-renderer` is static, so it needs no `add_binary` and no libraries. The DRM and keyboard drivers come from the `kms` and `keyboard` hooks, as with Plymouth.

## For other distributions

The dracut module does the same as the hook, in `module-setup.sh`: `check()` returns 0 when `mlem` is installed, so dracut includes it as it would Plymouth, and `install()` runs `mlem bundle` and installs the same four files. For `ukify` and mkosi-initrd, `mlem bundle --cpio FILE` writes the same files as an extra cpio archive.

`cargo xtask dist --for fedora` (or `debian`, `opensuse`) lays out the files for that one's packagers, from M8.
