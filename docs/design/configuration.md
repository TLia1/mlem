# Settings, state and the bundle

What Mlem reads, when it reads it, and what it remembers. At boot, Mlem reads one file, the bundle, which was made when the initramfs was built. Everything else is read before that, by `mlem bundle`.

## Settings

Behaviour is set in `/etc/mlem/mlem.toml`, and every key has a default. Files in `/etc/mlem/mlem.d/*.toml`, in the order of their names, come after it, so that a theme pack or a distribution can add settings without editing the file. The kernel's command line comes last, for the few options it has.

```toml
# /etc/mlem/mlem.toml
version = 1

[splash]
theme = "default"          # a folder in /etc/mlem/themes or /usr/share/mlem/themes
details = false            # start with the log shown
show_after = 0             # seconds of the bridge frame alone before the theme comes in

[theme_options]            # the theme's own options, as its [defaults] names them
accent = "#cba6f7"
logo = "/etc/mlem/logo.png"

[display]
gpu_wait = 3               # seconds to wait for the real GPU before animating on simpledrm
scale = "auto"             # or a number from 0.5 to 8
light_dark_outputs = true  # also show the splash on outputs the firmware left dark

[unlock]
feedback = "dots"          # "dots", or "none": nothing shows how much was typed
layouts = []               # default: the layout of /etc/vconsole.conf
show_layout = "auto"       # when there is more than one

[handoff]
catnip = true              # believe Catnip's handoff variable
firmware_logo = true       # use the BGRT when there is nothing better
record = true              # write /run/mlem/handoff.toml for the display manager

[shutdown]
enable = true              # the splash at reboot and power-off

[plain]                    # the plain look's colours, when the theme gives none
background = "#000000"
text = "#e2e2ea"
```

### Parser

The same as Catnip's and Mrrp's, so that the three behave alike:

- Two passes: text to a table with positions (`toml::de::DeTable`), then typed getters with defaults. The second pass collects every problem instead of stopping at the first.
- An unknown key is a warning, with a did-you-mean suggestion. A key of the wrong type is an error for that key only: its default applies, and so does the rest of the file.
- `mlem check` runs the same code and prints the same messages, with the whole path of each file. It fails if there is an error, not if there are only warnings.

## When settings take effect

Settings, themes and the keymap are read by `mlem bundle`, when the initramfs is built, and by nothing else. The boot then runs from one consistent set of files, also after the switch to the real root, and a half-edited `mlem.toml` cannot change a boot that has already begun.

The price is that a change needs a new initramfs. `mlem apply` checks everything and then rebuilds it with the generator that is installed (`mkinitcpio -P`, `dracut --regenerate-all`, or `kernel-install` for UKIs), and says that it does. `mlem theme apply NAME` changes the theme and does the same. `mlem doctor` warns when `/etc/mlem` is newer than the bundle in the current initramfs.

What M7 built. `mlem apply` refuses to run while a setting has an error, then runs `mkinitcpio -P`, or `dracut --regenerate-all --force` where there is no mkinitcpio, and says so when `mlem` is not in `HOOKS`. `kernel-install` is not run: on Arch, mkinitcpio makes the UKIs too. `mlem theme apply NAME` compiles the theme first, changes only the `theme` line of `mlem.toml`, keeping its comments, and says when a file in `mlem.d` sets another theme over it. `mlem doctor` compares the time of each image in `/boot` and of each UKI with that of the newest file Mlem reads: `/etc/mlem`, `vconsole.conf`, `locale.conf`, `/usr/lib/mlem` and the installed themes. It cannot read the bundle inside an image, which only root may, and a newer image is enough.

## The bundle

One file, `/usr/lib/mlem/bundle` in the initramfs, made by `mlem bundle`. It holds:

- the settings, already checked, as one table;
- the theme and the themes it extends, every file of their folders but hidden ones and `preview.png`, their fonts and translations among them;
- the pictures of `[images]`, already scaled for the outputs of earlier boots;
- the compiled keymap and the Compose table;
- the handoff pictures: Catnip's, as `catnipctl handoff` names them, `logo.png` and `logo@2x.png` and the like, each as `handoff/` and its SHA-256, with `handoff.catnip`. `mlem bundle --catnipctl PATH --esp DIR` asks another `catnipctl`, about another ESP; without Catnip, or with a `catnipctl` that has no `handoff`, the bundle has no picture of Catnip's, and says so;
- `os-release`, and the language of `/etc/locale.conf` for messages, such as `fr_FR.UTF-8`: the renderer has Mlem's own translations, and the theme's are in its folder (M6);
- the [state](#state) of earlier boots.

It is an uncompressed archive with an index, read through one open descriptor: `mlemd` reads the settings and the keymap from it, and gives the renderer the descriptor. The initramfs as a whole is compressed already.

A bundle has a version. `mlemd` refuses one of another version, and draws the plain look with built-in settings: that happens only when the initramfs was built with another version of Mlem than the one in it, which `mlem bundle` makes impossible.

## State

`/var/lib/mlem/state.toml`, written after each boot by `mlem-save.service`, which runs `mlem save`:

```toml
# /var/lib/mlem/state.toml, written by mlem save
version = 1

[[boots]]                       # the last five, newest first
theme = "default"
waiting_ms = 4210               # spent on passphrases, left out of the timings
end_ms = 3150                   # when Mlem was told to leave, less the waiting

[boots.units]                   # when PID 1 started each, less the waiting before
"systemd-udevd.service" = 210
"sysroot.mount" = 1420
"systemd-logind.service" = 2480

[[outputs]]                     # seen at the last boots, to prepare pictures for
connector = "eDP-1"
mode = [2560, 1600]
```

`mlemd` keeps what it learns during a boot in `/run/mlem/boot.toml`, which survives the switch to the real root with `/run`. `mlem save` reads that, keeps the last five boots, and writes the file in one piece: into a temporary file, synced, then renamed. The next `mlem bundle` puts it into the initramfs. The initramfs is rebuilt only now and then, so the timings Mlem knows at boot may be some weeks old, which is good enough for a progress bar.

A state file that cannot be read is treated as empty, and the theme is told that progress is not known.

What M5 built:

- **`mlemd` writes `/run/mlem/boot.toml` once**, when the boot ends: at `deactivate`, after its answer, or at `quit`. A boot in another phase, an update's, is not written. With it goes a copy of the bundle, `/run/mlem/bundle`, which the splash on the way down reads: the real root has no bundle of its own, and the initramfs's has gone by then. Both are written after `deactivate`'s answer; the copy of the VM's 159 KiB bundle takes under 1 ms *(VM)*.
- **`mlem save`** adds that boot to the state, keeps the last five boots and eight outputs, writes the state into `.state.toml.new`, syncs it, renames it and syncs the folder, then deletes `boot.toml`, so that a boot is never counted twice. `--boot` and `--state` name other files, for tests. `mlem-save.service` runs it after `plymouth-quit-wait.service`, only if `boot.toml` is there.
- **`mlem bundle`** puts the state into the bundle as `state.toml`, and says how many of its boots had the bundle's theme.
- **Up to 1,024 units a boot** are kept. The VM's boot announces 40 before Mlem is told to leave *(VM)*.

Planned and built differently:

| Planned | Built | Why |
| --- | --- | --- |
| The times at which systemd reached each target | The times at which PID 1 announced each unit, in `[boots.units]` | PID 1 tells Plymouth's socket of services, mounts and swaps, never of targets, and Mlem has no other way to hear of them while it runs. After the boot, `systemctl show` would have them, but only for the real root's half |
| `targets` as one inline table | A sub-table, `[boots.units]` | Eighty units on one line cannot be read |

## The control socket

`/run/mlem/control.sock`, in a folder only root can enter, serves what is Mlem's own and not Plymouth's: `mlem status` (phase, outputs and their modes, where the bridge frame came from, the theme, the renderer's state, the open requests without their contents) and `mlem details` (show the log). One request, one answer, as in Mrrp. Everything Plymouth's protocol already has goes through Plymouth's socket.
