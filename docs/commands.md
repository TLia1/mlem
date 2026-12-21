# Commands and keys

The `mlem` command looks after an installation, and `mlem-preview` shows themes on the desktop. Both read files with the splash's own code, so they agree with it about what a file means.

- [Keys at the splash](#keys-at-the-splash)
- [mlem](#mlem)
- [mlem doctor](#mlem-doctor)
- [mlem log](#mlem-log)
- [plymouth](#plymouth)
- [mlem-preview](#mlem-preview)

The same is in the manual: `man mlem`, `man mlem-preview`, `man mlemd`, `man mlem.toml` and `man mlem-theme`.

`cargo xtask`, for those who work on Mlem, is in [Development](development/README.md#xtask).

## Keys at the splash

| Key | Does |
| --- | --- |
| Enter | Sends the answer |
| Backspace | Removes the last character |
| Ctrl+U | Removes all of them |
| Esc | Shows the log, or hides it. While something is typed, the first Esc clears the field |
| The layout switch from `XKBOPTIONS`, such as `grp:win_space_toggle` | The next layout |
| Ctrl+Alt+F1 to F12 | Switches the VT, once in the real root |
| Ctrl+Alt+Delete | Left to systemd, as without a splash |

A theme cannot add keys, and receives none: what is typed stays in `mlemd`.

## mlem

| Command | What it does | Who |
| --- | --- | --- |
| `mlem check` | Every mistake in `/etc/mlem/mlem.toml` and `mlem.d`, with the file, the line and the column. Fails for an error, not for a warning | Anyone |
| `mlem doctor` | What is in the way of the splash, and what to do. [Below](#mlem-doctor) | Anyone; root sees more |
| `mlem log` | One boot of Mlem, step by step. [Below](#mlem-log) | Root, or the group `wheel`, `adm` or `systemd-journal` |
| `mlem apply` | Checks the settings, then makes every initramfs anew: `mkinitcpio -P`, or `dracut --regenerate-all --force`. Nothing is made while a setting is wrong | Root |
| `mlem theme list` | The installed themes, with a star at the one in use | Anyone |
| `mlem theme apply NAME` | Checks that the theme compiles, changes the `theme` line of `mlem.toml` and nothing else, then does what `mlem apply` does. `--no-initramfs` leaves the images for later | Root |
| `mlem try [THEME]` | The real `mlemd` with a theme, on the first VT from tty8 that nobody has open, with a boot played to it. "wrong" is refused at its prompt, anything else accepted. Ctrl+Alt+Backspace, or any VT switch, ends it | Root |
| `mlem import-plymouth THEME` | Converts a theme of Plymouth's two-step plugin into `/etc/mlem/themes/THEME`, or `--to FOLDER`, and says what it left out. `--force` writes over one that is there | Root, for `/etc` |
| `mlem bundle --out FOLDER` | Writes the bundle, the one file in the initramfs with the settings, theme, keymap and pictures. The initramfs hooks run it. It never fails on a wrong setting or theme: it takes the default, and says so | Anyone |
| `mlem save` | Adds the boot that `mlemd` left in `/run/mlem` to the timings of earlier boots. `mlem-save.service` runs it | Root |
| `mlem quit`, `mlem wait` | Tell `mlemd` to leave, and wait until it has. `plymouth-quit.service` and `plymouth-quit-wait.service` run them | Root |

Each ends with 0 if all went well, 1 if something failed or `check` or `doctor` found a problem, and 2 if the command line was not understood.

## mlem doctor

It changes nothing, and needs no rights. Some files only root may read, and it says which ones it could not.

| Part | What it looks at |
| --- | --- |
| The kernel's command line | `quiet`, so that nothing writes over the picture, and whether `mlem.enable=0` has turned Mlem off |
| The kernel's configuration | Deferred console takeover, `simpledrm`, the fbdev emulation of the graphics drivers |
| Unified kernel images | Whether one has a `.splash` section, which systemd-stub would draw over Catnip's picture |
| Mlem's place | Its programs; `HOOKS`, with `mlem` after `systemd` and `plymouth` gone; whether each image was made after the last change to Mlem's settings, themes, `vconsole.conf` or `locale.conf`; the units of the real root, and whether Plymouth's are still there |
| Settings and theme | What `mlem check` finds, and whether the theme compiles |
| The keyboard | The console's keymap and Mlem's layout, key by key: if they differ, a passphrase typed at systemd's own prompt after a failure of Mlem is another one. It names the `KEYMAP` that would make them one |
| This boot | What Catnip and the firmware left on screen, whether `mlemd` ran and how it ended, and how many warnings and errors it wrote |

Each line is `ok`, `note` or `problem`. It ends with "No problems." or how many there are, and fails if there is one. A note is worth knowing, and needs nothing done.

```text
Mlem's place
  ok       mlemd, the renderer and /usr/bin/plymouth are Mlem's
  ok       mlem is in HOOKS, after systemd
  problem  /boot/initramfs-linux.img was made before /etc/mlem/mlem.toml changed: it boots with the old settings until `sudo mlem apply` makes it anew
  ok       the 8 units of the real root are there, and wanted

The keyboard
  ok       Mlem's layout fr(latin9) is the console's keymap fr-latin9, as systemd's table has it
```

## mlem log

`mlem log` puts one boot of Mlem together from the journal, as a timeline in seconds since the computer was switched on: the picture it started from, the graphics cards and screens as they came, the theme, each passphrase request and how long it took to answer, the handoff and who asked for it, and every warning and error. Never what was typed: that is not in the journal either.

| Option | What it does |
| --- | --- |
| `--boot N` | Another boot, counted as `journalctl` counts them: `0` is this one, `-1` the one before |
| `--file FILE` | Reads the output of `journalctl --output=json` instead, for example from another computer |

To send somebody a boot to look at:

```bash
sudo journalctl --boot=-1 --unit=mlem.service --unit='mlem-shutdown@*' --output=json > mlem-boot.json
```

and they read it with `mlem log --file mlem-boot.json`.

The times are those of the journal. In the initramfs, journald may write a few lines at once, a little later than they happened: `mlem.debug=1` makes each line of `mlemd` its own.

## plymouth

`/usr/bin/plymouth` is a link to `mlem`, which then takes Plymouth's options and commands, so that systemd and display managers need no change: `--ping`, `--wait`, `--quit`, `--show-splash`, `--hide-splash`, `quit --retain-splash`, `deactivate`, `reactivate`, `display-message`, `ask-for-password`, `change-mode`, `system-update` and the others. `reload` and `watch-keystroke` are refused.

`plymouth-set-default-theme` is not there: `mlem theme apply` does its work.

## mlem-preview

A theme in a window, on the desktop, drawn again whenever one of its files is saved. [Themes](themes.md#previewing) has its options and keys. It is in its own package, `mlem-preview-git`, since it needs a desktop's libraries.

```bash
mlem-preview rise --size 2560x1600 --moment prompt
```
