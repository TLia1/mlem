#!/bin/bash
# /usr/lib/dracut/modules.d/90mlem: Mlem in a dracut initramfs
# (docs/development/packaging.md, "For other distributions"). It does what
# the mkinitcpio hook does, and never fails the image either.

# Included whenever Mlem is installed, as dracut does with Plymouth.
check() {
    require_binaries /usr/bin/mlem /usr/lib/mlem/mlemd /usr/lib/mlem/mlem-renderer || return 1
    return 0
}

depends() {
    echo systemd
    return 0
}

install() {
    local bundle

    inst_binary /usr/lib/mlem/mlemd
    # Static, with no libraries: it runs on after the switch to the real root.
    inst_simple /usr/lib/mlem/mlem-renderer
    # mlemd is Plymouth's command when it is called by that name:
    # emergency.service runs `plymouth --wait quit` here.
    ln_r /usr/lib/mlem/mlemd /usr/bin/plymouth
    inst_simple "$systemdsystemunitdir/mlem.service"
    $SYSTEMCTL -q --root "$initdir" add-wants sysinit.target mlem.service

    # Never fails: a wrong setting has its default, and is said.
    if bundle=$(mktemp -d) && /usr/bin/mlem bundle --out "$bundle"; then
        inst_simple "$bundle/bundle" /usr/lib/mlem/bundle
    else
        dwarn "mlem: there is no bundle: Mlem starts with its defaults and a US keyboard"
    fi
    [[ -n "$bundle" ]] && rm -rf -- "$bundle"
    return 0
}
