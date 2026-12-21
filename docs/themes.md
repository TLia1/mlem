# Themes

A theme is a folder with a `.slint` file, a short `theme.toml` and its pictures. Slint describes layout, colours, states and animations, so a theme can place anything anywhere and move it any way. What it cannot do is see what is typed, read files outside its folder, start programs or reach the network.

- [Choosing a theme](#choosing-a-theme)
- [Options](#options)
- [A theme on top of another](#a-theme-on-top-of-another)
- [Writing a theme](#writing-a-theme)
- [Previewing](#previewing)
- [Translations](#translations)
- [Bringing a theme over from Plymouth](#bringing-a-theme-over-from-plymouth)
- [When a theme fails](#when-a-theme-fails)

Most people need only the first two. [The theme system](design/themes.md) has the whole design, with everything that a theme can know.

## Choosing a theme

| Theme | What it shows | How it comes in |
| --- | --- | --- |
| `default` | The picture that was there before, a spinner or a ring of progress below it, and the prompt below that. It is built into the renderer | It fades in |
| `minimal` | A colour, a line of progress along the bottom, and a field in the middle | It fades in |
| `rise` | The picture that was there before rises, and a pulse appears below it | From that picture, with no fade |
| `plain` | No theme: a colour and the prompt, drawn by `mlemd` itself. It is what shows while a theme starts, or when it has failed | |

`mlem theme list` shows the installed ones, with a star at the one in use. Look at one in a window, on the desktop:

```bash
mlem-preview rise
```

Then on the real screen, with a passphrase prompt, before it is the splash:

```bash
sudo mlem try rise
```

And use it from the next boot on. This checks that it compiles, changes the `theme` line of `/etc/mlem/mlem.toml`, and makes the initramfs anew:

```bash
sudo mlem theme apply rise
```

For one boot only, `mlem.theme=default` or `mlem.theme=plain` on the kernel's command line, in Catnip's editor, picks one of the others that are always in the image.

## Options

A theme's options are what it lets you change without touching it: a colour, a picture, a size. `[defaults]` in its `theme.toml` lists them with their values, and `[theme_options]` in `mlem.toml` changes them:

```toml
# /etc/mlem/mlem.toml
[splash]
theme = "rise"

[theme_options]
mark = "/etc/mlem/logo.png"
```

| Theme | Options |
| --- | --- |
| `default` | `backdrop`, a colour (that of the picture before); `accent`, a colour; `show-spinner`, `true` or `false`; `spinner-size`, such as `"32px"` |
| `minimal` | `backdrop`, a colour (`"#101018"`); `accent`, a colour (`"#89b4fa"`) |
| `rise` | `mark`, a picture, shown when there was no picture before (`mark.png`); `rise`, how far it rises (`"72px"`); `time`, how long it takes (`"700ms"`) |

Every theme also has `details-background`, `details-text` and `details-accent`, the colours of the log that Esc shows.

Try options in the window before you apply them: `mlem-preview rise --option mark=/etc/mlem/logo.png`. A name the theme does not have is said there, and in the journal at boot, but not by `mlem check`, which cannot know them.

## A theme on top of another

To change more than the options let you, without copying a whole theme, make a folder in `/etc/mlem/themes` that names the other one in `extends`, and holds only what differs:

```text
/etc/mlem/themes/my-rise/
├── theme.toml
└── mark.png
```

```toml
[theme]
name = "My rise"
api = 1
extends = "rise"

[defaults]
mark = "mark.png"
```

Everything that `theme.toml` does not set comes from the theme it extends, key by key and table by table. A list, such as `[fonts] files`, is replaced whole. A file named in this `theme.toml` is in this folder. A theme can extend one that extends another, up to eight in a row, and a `.slint` file reaches the files of the theme it extends as `@NAME`: `import { Pulse } from "@rise/rise.slint";`.

Then `sudo mlem theme apply my-rise`.

## Writing a theme

Start from one that is close, and change it in `mlem-preview` until it is right. Copy it first, so that the package's stays as it is:

```bash
cp -r /usr/share/mlem/themes/minimal ~/my-theme
```

```bash
mlem-preview ~/my-theme
```

The window draws it again each time a file is saved. A theme folder:

```text
my-theme/
├── theme.toml
├── theme.slint
├── logo.png
├── spinner/0001.png … 0060.png
├── fonts/Inter-Medium.ttf
├── lang/fr.po
└── preview.png              # for a gallery; Mlem does not read it
```

`theme.toml` says what Mlem has to know before it compiles the theme:

```toml
[theme]
name = "My theme"
api = 1                       # the version of the @mlem interface
slint = "1.19"                # the version of Slint it was written for
entry = "theme.slint"
phases = ["boot", "shutdown", "update"]   # the others are drawn by the default theme

[defaults]                    # its options
accent = "#89b4fa"
logo = "logo.png"

[images]                      # scaled for each screen before the boot, with a good filter
logo = { size = 128 }         # in the theme's own pixels

[sequences]                   # pictures shown one after another
spinner = { files = "spinner/*.png", fps = 30, loop = true }

[fonts]
files = ["fonts/Inter-Medium.ttf"]

[transitions]
entry = "fade 400ms"          # or "own": it starts from the picture that was there itself
```

The `.slint` file exports a component `Splash`, which inherits `Window`. Mlem makes one for each screen. Its `in` properties are the theme's options, set from `[defaults]` and `[theme_options]`. What it can know is in the global `Mlem`, from `"@mlem"`, and it can change none of it:

| Property | What it is |
| --- | --- |
| `phase` | `boot`, `shutdown`, `reboot`, `update` or `firmware-update` |
| `progress`, `progress-known` | How far this boot has come, from 0 to 1, compared with the last ones. `progress-known` is false until there are earlier boots of this theme |
| `status` | The unit that systemd started last |
| `messages` | What `plymouth display-message` has asked to show |
| `prompt` | The question: its kind (`none` when nothing is asked), the disk, how many characters are typed, the wrong tries so far, whether it is being checked, Caps Lock, the layout |
| `bridge` | The picture that was on screen when Mlem started, with its colour and its place |
| `monitor` | The screen's size, scale and rotation |
| `details`, `log` | Whether Esc has shown the log, and its lines |
| `os` | `/etc/os-release`: `NAME`, `PRETTY_NAME`, `ANSI_COLOR`, `VERSION_ID` |
| `snapshot` | Catnip has booted a read-only snapshot |
| `leaving` | The display manager is about to take over |
| `update-progress` | How far an offline update has come |

A theme receives no keys. Everything that typing changes reaches it as a change of `prompt`: a theme that wants to bounce at each key bounces when `prompt.length` changes.

`"@mlem-widgets"` has the parts that every splash needs, so that a theme does not have to draw a field from nothing: `BridgeLogo`, `Logo`, `Spinner`, `Sequence`, `ProgressBar`, `PassphraseField`, `PromptCard`, `Messages`, `Details`, `CapsLockHint` and `LayoutBadge`. They take their colours from the global `Style`, which a theme sets in `init` or binds an option to:

```slint
import { Mlem, PromptKind } from "@mlem";
import { PromptCard, Spinner, Style } from "@mlem-widgets";

export component Splash inherits Window {
    in-out property <color> accent <=> Style.accent;   // the option `accent`
    background: Mlem.bridge.color;

    if Mlem.prompt.kind == PromptKind.none: Spinner {
        x: (root.width - self.width) / 2;
        y: root.height * 0.7;
        size: 32px;
    }
    if Mlem.prompt.kind != PromptKind.none: PromptCard {
        x: (root.width - self.width) / 2;
        y: root.height * 0.6;
    }
}
```

The three themes in `/usr/share/mlem/themes`, and `themes/default` in this repository, are complete examples. [The @mlem interface](design/themes.md#the-mlem-interface) has every type and every part.

When it is right, install it and use it:

```bash
sudo cp -r ~/my-theme /etc/mlem/themes/
```

```bash
sudo mlem theme apply my-theme
```

All the files of its folder go into the initramfs, but hidden ones and `preview.png`, with those of the themes it extends: 16 MB at most. Keep pictures at the size they are shown.

## Previewing

`mlem-preview` draws a theme with the renderer's own code, and with only the fonts that the renderer has at boot. It plays the entry over the picture that was there, and then a moment of the boot:

| Option, or key | What it does |
| --- | --- |
| `--size 2560x1600`, F2 | The size of the screen |
| `--scale 2`, F3 | How many pixels are one of the theme's. By default, as Catnip counts them, from the height |
| `--bridge firmware`, `--bridge FILE`, `--bridge "#1e1e2e"` | What was on screen before: the firmware's logo (only root may read it), a picture in the middle, such as a Catnip theme's handoff picture, or a colour |
| `--moment prompt`, F6 | The boot, a prompt, a wrong passphrase, the check, two messages, an update, a shutdown, a reboot |
| `--option NAME=VALUE` | An option, as in `[theme_options]` |
| `--language fr` | Another language, as far as it is translated |
| F7 | The entry again |
| F9, F10 | Caps Lock, and a second layout |
| `--screenshot FILE --at MS` | Writes the screen MS after the entry began, and ends. For `preview.png` |

In a prompt, keys type, Enter tries the passphrase, and "wrong" is refused.

Not in the window yet: several screens, the progress of a boot, the log, and the farewell. `sudo mlem try my-theme` shows what only a real screen shows: its real size and scale, the real fonts and the keyboard. Ctrl+Alt+Backspace ends it.

## Translations

The splash speaks the language of `/etc/locale.conf`, as far as it is translated. Mlem's own texts, and systemd's questions such as "Please enter passphrase for disk root:", are in German, Spanish and French.

A theme's own texts are translated if they are inside `@tr()`, from one `.po` file for each language in its folder: `lang/fr.po`, or `lang/pt_BR.po` for one country's. What the theme does not translate is looked up in the themes it extends, then among Mlem's own texts. `mlem-preview ~/my-theme --language fr` shows it, and says what is wrong in a `.po` file.

## Bringing a theme over from Plymouth

Themes of Plymouth's two-step plugin, the most common kind, can be converted: their colours, logo, throbber, progress, prompt pictures and fonts become a `theme.toml` and a `.slint` file that use the parts above.

```bash
sudo mlem import-plymouth spinner
```

This reads `/usr/share/plymouth/themes/spinner/spinner.plymouth`, so the theme has to be installed, and writes `/etc/mlem/themes/spinner`. It says what it could not carry over, and writes the same at the top of the `.slint` file. Then `mlem-preview spinner`, and `sudo mlem theme apply spinner`.

`bgrt`, `glow`, `spinfinity` and `spinner`, from Arch's `plymouth` package, convert and draw a boot, a prompt and an update. The end animation, `Transition`, and the console's colours are left out. Script themes are programs in Plymouth's own language, and have to be written again by hand.

## When a theme fails

| What happens | What Mlem does | What to do |
| --- | --- | --- |
| It does not compile when the initramfs is made | The default theme goes into the image, and the hook says why | `mlem-preview` shows the error with its line, and so does `sudo mlem theme apply` |
| It is missing | The same | `mlem theme list` |
| It crashes or hangs at boot | It is started once more, without its entry. Then the plain look, until the end of the boot. Nothing typed is lost | `mlem log` says when and why |
| An option has a wrong name or value | The option keeps its default | `mlem-preview` says which, and so does the journal |

The next boot tries the theme again.
