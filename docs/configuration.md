# Configuration

Behaviour is set in `/etc/mlem/mlem.toml`. Looks come from a [theme](themes.md), and what can be changed about it without touching it is set in the same file. Nothing has to be there: every setting has a default.

- [Changing a setting](#changing-a-setting)
- [When a change counts](#when-a-change-counts)
- [Every setting](#every-setting): [splash](#splash), [theme_options](#theme_options), [display](#display), [unlock](#unlock), [handoff](#handoff), [shutdown](#shutdown), [plain](#plain)
- [For one boot](#for-one-boot)
- [The keyboard](#the-keyboard)
- [Files](#files)
- [When there is a mistake](#when-there-is-a-mistake)

## Changing a setting

Write only what should differ from the defaults. This uses another theme with a colour of its own, shows nothing while a passphrase is typed, and leaves the splash out at shutdown:

```toml
# /etc/mlem/mlem.toml
version = 1

[splash]
theme = "rise"

[theme_options]
accent = "#cba6f7"

[unlock]
feedback = "none"

[shutdown]
enable = false
```

Look for mistakes:

```bash
mlem check
```

Make the initramfs anew, with the settings in it:

```bash
sudo mlem apply
```

## When a change counts

Mlem reads its settings, its theme and the keyboard layout when the initramfs is made, and at no other time. A boot then runs from one set of files that were checked together, from the initramfs to the login screen and on the way down, and a file half edited cannot change it.

So a change counts from the next image. `mlem apply` checks the settings and makes every image anew with the generator that is installed: `mkinitcpio -P`, or `dracut --regenerate-all --force`. Nothing is made while a setting is wrong. `mlem theme apply NAME` changes the theme and does the same.

`mlem doctor` says when an image is older than `/etc/mlem`, `/etc/vconsole.conf`, `/etc/locale.conf` or a theme, and so does not have the change yet.

| Decision | Why | Rejected |
| --- | --- | --- |
| Settings are read when the image is made | The splash starts before the real root is there, and runs on after it, from the same files | Reading `/etc/mlem` at boot: it is on the disk that the splash asks to unlock |
| `mlem apply` makes every image | Each kernel has its own, and the next boot may be from any of them | Making only the image of the running kernel |

## Every setting

[`packaging/mlem.toml`](../packaging/mlem.toml) has the same as one file, to read and copy from. It is installed as `/usr/lib/mlem/mlem.toml`, and Mlem does not read it: the defaults are built in, and a test compares the two. `man mlem.toml` has it too.

The only setting outside a section is `version = 1`, the format of the file.

### splash

| Setting | Default | What it does |
| --- | --- | --- |
| `theme` | `"default"` | The theme: a folder in `/etc/mlem/themes` or `/usr/share/mlem/themes`. `"default"` is built into the renderer, and `"plain"` is no theme at all: a colour and the prompt, drawn by `mlemd` itself. `mlem theme list` shows them, and `mlem theme apply NAME` changes this line |
| `details` | `false` | Start with the log shown, as Esc does |
| `show_after` | `0` | Seconds of the picture that was there before, alone, until the theme comes in. A prompt brings the theme at once |

### theme_options

The theme's own options, as its `[defaults]` names them: a colour, a picture, a size. None by default. [Themes](themes.md#options) says which each theme has.

```toml
[theme_options]
accent = "#89b4fa"
mark = "/etc/mlem/logo.png"
```

A picture's file goes into the image with the theme. `mlem check` cannot know a theme's options, so a name the theme does not have is said only when the splash shows it, in the journal, and in `mlem-preview`.

### display

| Setting | Default | What it does |
| --- | --- | --- |
| `gpu_wait` | `3` | Seconds to wait for the real graphics driver before the theme animates on `simpledrm`, the firmware's framebuffer. Until then, it shows its first frame |
| `scale` | `"auto"` | How many pixels are one of the theme's: `"auto"` takes it from the height of the screen, as Catnip does, or a number from 0.5 to 8 |
| `light_dark_outputs` | `true` | Also show the splash on screens that the firmware left dark. **Read, but not used yet:** they are always lit |

### unlock

| Setting | Default | What it does |
| --- | --- | --- |
| `feedback` | `"dots"` | What shows while a passphrase is typed: a dot for each character, or `"none"` for nothing. The theme never learns more than how many characters there are |
| `layouts` | `[]` | The keyboard layouts to type with. **Read, but not used yet:** they are those of `XKBLAYOUT` in `/etc/vconsole.conf`, see [the keyboard](#the-keyboard) |
| `show_layout` | `"auto"` | When the prompt names the layout: `"auto"` when there is more than one, `"always"` or `"never"`. **Read, but not used yet:** it is always `"auto"` |

### handoff

| Setting | Default | What it does |
| --- | --- | --- |
| `catnip` | `true` | Believe the handoff variable of the Catnip boot manager, which says what its last picture was, so that the splash starts from the same one |
| `firmware_logo` | `true` | Use the firmware's logo, from ACPI's BGRT table, when Catnip has said nothing |
| `record` | `true` | Write `/run/mlem/handoff.toml` for the display manager: what is on each screen when Mlem lets go. Mrrp starts from it |

### shutdown

| Setting | Default | What it does |
| --- | --- | --- |
| `enable` | `true` | The splash at reboot and power-off |

### plain

The plain look is what `mlemd` draws by itself: before the theme is there, when the theme has failed, or when `theme = "plain"`.

| Setting | Default | What it does |
| --- | --- | --- |
| `background` | `"#000000"` | Its colour |
| `text` | `"#e2e2ea"` | The colour of its words and of the field |

## For one boot

In Catnip's editor (`e`), or in an entry's options, these change one boot:

| Option | What it does |
| --- | --- |
| `mlem.enable=0`, `plymouth.enable=0` or `nosplash` | No splash. systemd asks for passphrases on the console |
| `mlem.theme=NAME` | Another theme, if it is in the image: the one of `mlem.toml`, `default` or `plain` |
| `mlem.details=1` | Start with the log shown |
| `mlem.debug=1` | Write every step of the splash to the journal, never what was typed |

`splash` on the command line is not needed: Mlem shows itself unless it is told not to, as Plymouth does with `splash`.

## The keyboard

Mlem types passphrases with the layout of `XKBLAYOUT`, `XKBVARIANT`, `XKBMODEL` and `XKBOPTIONS` in `/etc/vconsole.conf`, as the display manager types passwords. Without `XKBLAYOUT`, it takes what systemd's table makes of `KEYMAP`, as `localectl` would, and without that US English. If `XKBLAYOUT` names several, all of them are there: the switch that `XKBOPTIONS` sets, such as `grp:win_space_toggle`, goes to the next, and the prompt names the one in use. Dead keys and Compose work if `libx11` is installed, since the Compose tables come from there.

systemd's own prompt, on the console, types with `KEYMAP` of the same file. It is what is left when Mlem fails, so the two have to give the same characters. `mlem doctor` compares them key by key, and says which `KEYMAP` gives the same characters as Mlem's layout:

```bash
mlem doctor
```

`localectl set-x11-keymap fr pc105 latin9` sets both at once, and `sd-vconsole` in `HOOKS` puts them into the image.

## Files

| File | What it is | Who writes it |
| --- | --- | --- |
| `/etc/mlem/mlem.toml` | The settings | You |
| `/etc/mlem/mlem.d/*.toml` | More settings, read after `mlem.toml` in the order of their names. Each changes only what it names | Theme packs, other packages |
| `/etc/mlem/themes/` | Themes of your own, and those that `mlem import-plymouth` makes. A name here hides the same name in `/usr/share/mlem/themes` | You |
| `/usr/share/mlem/themes/` | The installed themes | Packages |
| `/usr/lib/mlem/mlem.toml` | Every setting with its default, to copy from | The package |
| `/var/lib/mlem/state.toml` | How long the last five boots took, which the progress bar is measured against | `mlem save`, after each boot |
| `/run/mlem/handoff.toml` | What was on each screen when Mlem let go | `mlemd` |

`mlem.toml` itself is not installed, so pacman never replaces it.

## When there is a mistake

A mistake never keeps the image from being made, nor the disk from being unlocked. A setting with a wrong value has its default and the rest of the file counts. A file that is not TOML is left out. A theme that is missing or does not compile is replaced by the default one.

`mlem check` shows every mistake, with the file, the line and the column:

```text
/etc/mlem/mlem.toml:4:12: error: unlock.feedback: expected "dots" or "none", not "stars"
/etc/mlem/mlem.toml:6:2: warning: there is no setting called handof, did you mean handoff?
1 error, 1 warning.
```

It fails for an error, not for a warning. `mlem apply` refuses to make the images while there is an error, and the initramfs hook makes them anyway, with the defaults, and says so: a kernel update must never leave a computer without an image.
