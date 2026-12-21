# Installing

Mlem takes Plymouth's place: in the initramfs, as the `plymouth` command, and in the units that systemd and display managers name. It can be tried on a spare VT while Plymouth is still the splash, and only then take its place. So far it has been tried in a virtual machine only, so read [how to boot without it](troubleshooting.md#booting-without-mlem) before you need it.

- [What you need](#what-you-need)
- [Trying it on a spare VT](#trying-it-on-a-spare-vt)
- [Making it the splash](#making-it-the-splash)
- [Updating](#updating)
- [dracut and other distributions](#dracut-and-other-distributions)
- [Going back to Plymouth](#going-back-to-plymouth)

All commands are for a copy of this repository, in its folder.

## What you need

| What | Why |
| --- | --- |
| Linux 6.8 or later | Mlem lets go of the screen without a black frame with a call that came in 6.8 |
| systemd 255 or later, in the initramfs too: mkinitcpio's `systemd` hook, or dracut | systemd asks for the passphrases, and Mlem answers them. A busybox initramfs, with the `base` and `udev` hooks only, has no way to ask |
| Arch Linux, for the package | There is a package for Arch only. Others can [lay out the files](#dracut-and-other-distributions) themselves |

Catnip, the boot manager, is not needed. With it, the splash starts from Catnip's last picture. Without it, from the firmware's logo, or from a colour.

## Trying it on a spare VT

This runs the real `mlemd` with a theme, on the first VT from tty8 that nobody has open, and plays a boot to it. Plymouth stays the splash, and nothing is installed.

1. Build the programs:

    ```bash
    cargo build --release --package mlemd --package mlem-cli --package mlem-renderer
    ```

2. Try it:

    ```bash
    sudo target/release/mlem try themes/default
    ```

The screen shows the splash, then asks for a passphrase. "wrong" is refused, and anything else opens the disk. Ctrl+Alt+Backspace ends it at once, and so does any VT switch. The VT that was in front comes back at the end.

The prompt shows a dot for each character, never the characters. Mlem types with the layout that `/etc/vconsole.conf` names, as the display manager does: [the keyboard](configuration.md#the-keyboard) says how to check that it is the one your disks were set up with.

Any theme can be tried this way: `themes/minimal`, `themes/rise`, or a folder of your own. [Themes](themes.md) has more.

## Making it the splash

1. Let Mlem look at the computer first. It names what would be in the way:

    ```bash
    cargo run --release --package mlem-cli -- doctor
    ```

    Before Mlem is installed, most of what it finds is that Mlem is not there yet. What matters now is "The keyboard": if it finds a problem there, a passphrase typed at systemd's own prompt, after a failure of Mlem, would be another one. Do what it says.

2. In `HOOKS` of `/etc/mkinitcpio.conf`, put `mlem` in the place of `plymouth`, after `systemd`:

    ```bash
    HOOKS=(base systemd mlem autodetect microcode modconf kms keyboard sd-vconsole block filesystems fsck)
    ```

    Nothing is made yet: pacman makes the images in the next step. If `HOOKS` is set in a file of `/etc/mkinitcpio.conf.d`, change it there.

3. Build and install the package `mlem-git` and, for those who write themes, `mlem-preview-git`:

    ```bash
    install -Dm644 -t target/package packaging/PKGBUILD packaging/mlem.install
    ```

    ```bash
    makepkg --dir target/package --syncdeps --install
    ```

    That builds what is on GitHub. To build what is committed in this folder, use this instead of the second command:

    ```bash
    env MLEM_SOURCE="git+file://$PWD" makepkg --dir target/package --syncdeps --install
    ```

    It takes about 7 GB in `target/package`, since the tests are built too, and some minutes. `rm -r target/package/src` gives the room back afterwards.

    `mlem-git` conflicts with `plymouth`, since both have `/usr/bin/plymouth` and its units, so pacman offers to remove it: say yes. Plymouth's package stays in pacman's cache, for [the way back](#going-back-to-plymouth). Then pacman makes every image anew, with Mlem in it.

4. Look again. This has to end with "No problems.":

    ```bash
    mlem doctor
    ```

    "mlemd did not run this boot" is right at this point, and so is anything under "This boot".

The splash is Mlem's from the next boot. Then go through the [checklist](hardware.md#testing-a-machine).

Settings and the theme are read when the initramfs is made, so a change counts from the next image. `sudo mlem apply` makes them all anew, and `sudo mlem theme apply NAME` changes the theme and does the same. [Configuration](configuration.md) has the rest.

## Updating

pacman makes the images anew whenever the package changes, through mkinitcpio's own hook. Nothing else needs doing: the splash of the next boot is the new one.

If an image was made while something was wrong, `mlem doctor` says which one is older than Mlem's files, and `sudo mlem apply` makes it again.

## dracut and other distributions

**Nobody has done this yet.** The dracut module, `packaging/dracut/90mlem`, adds what the mkinitcpio hook adds, but it has never been run.

`cargo xtask dist` lays out what the Arch package installs, in `target/dist/mlem` and `target/dist/mlem-preview`, with the renderer linked statically. From there, the files can be copied to the system, or into another package. Each [release](https://github.com/tlia1/mlem/releases) has the same files, built, as `mlem-VERSION-x86_64.tar.gz` and `mlem-preview-VERSION-x86_64.tar.gz`, from `/`. They have Plymouth's command and units, so they take the place of Plymouth's package, as on Arch. `mlem doctor` knows dracut, and `mlem apply` runs `dracut --regenerate-all --force` where there is no mkinitcpio.

## Going back to Plymouth

1. In `HOOKS`, put `plymouth` back in the place of `mlem`.

2. Install Plymouth again. pacman offers to remove `mlem-git`, and makes the images anew:

    ```bash
    sudo pacman -S plymouth
    ```

    Without a network, the package in pacman's cache does the same:

    ```bash
    sudo pacman -U /var/cache/pacman/pkg/plymouth-*.pkg.tar.zst
    ```

3. Plymouth's theme is the one it had: `/etc/plymouth/plymouthd.conf` was not touched.

If the computer does not start far enough to type that, see [Booting without Mlem](troubleshooting.md#booting-without-mlem).
