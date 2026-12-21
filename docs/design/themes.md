# The theme system

A theme is a folder with a `.slint` file, a short `theme.toml` and its assets. Slint describes layout, colours, states and animations, and a theme can place anything anywhere and move it any way. What it cannot do is see what is typed, touch files outside its folder, or reach the network.

This page is the design. Once there is code, a user's guide to themes takes its place in `docs/themes.md`, as in Mrrp.

## Levels of customisation

| Level | You edit | Good for |
| --- | --- | --- |
| Options | `[theme_options]` in `mlem.toml` | Another logo, colour, font or spinner, in a packaged theme |
| A theme on top of another | A `theme.toml` with `extends`, and the parts you change | Your own pictures and colours, one component replaced, the rest kept |
| A theme of your own | A `.slint` file, with ready-made parts or from scratch | Your own layout, animations and behaviour in every phase |

And for one boot only, `mlem.theme=NAME` on the kernel's command line picks another theme from the bundle. Catnip's editor can add it, and an entry in `catnip.toml` can carry it, so that a snapshot boots with a look that says so.

## Theme folder

```text
my-theme/
├── theme.toml
├── theme.slint
├── logo.png
├── logo@2x.png
├── spinner/0001.png … 0060.png
├── fonts/Inter-Medium.ttf
├── lang/fr.po
└── preview.png              # for a gallery; Mlem does not read it
```

```toml
[theme]
name = "My theme"
api = 1                       # version of the @mlem interface
slint = "1.19"                # Slint edition it was written for
entry = "theme.slint"
extends = "default"           # optional: take everything not set here from that theme
phases = ["boot", "shutdown", "update"]   # what it draws; the others fall to the default theme
own_details = false           # true: it draws the details view itself, with Details

[defaults]                    # options, easier to set here than in the .slint file
accent = "#89b4fa"
logo = "logo.png"

[images]                      # prepared with a good filter, once per size of output
logo = { size = 128 }         # logical pixels

[sequences]                   # pictures shown one after another
spinner = { files = "spinner/*.png", fps = 30, loop = true }

[fonts]
files = ["fonts/Inter-Medium.ttf"]

[transitions]
entry = "fade 400ms"          # or "own": the theme starts from the bridge frame itself
farewell = "none"             # what it plays before a display manager takes over
```

Every file of the folder goes into the bundle, but hidden ones and `preview.png`, with those of the themes it extends: 16 MB at most, all of them together. `mlem bundle` compiles the theme as the renderer will, and leaves out one that does not compile.

## The @mlem interface

What a theme can know. Everything is `in`: a theme reads it and cannot change it.

```slint
export enum Phase { boot, shutdown, reboot, update, firmware-update }
export enum PromptKind { none, passphrase, recovery-key, pin, touch, question }

export struct Prompt {
    kind: PromptKind,
    message: string,      // systemd's question
    target: string,       // the disk's name, "root"
    length: int,          // characters typed; never what they are
    shown: string,        // what was typed, only for a question that may be shown
    failed: int,          // wrong answers so far
    checking: bool,       // the answer is being tried
    caps-lock: bool,
    layout: string,       // "fr", when there is more than one layout
    expires: duration,    // until the question expires; 0 for never
    waiting: int,         // further disks behind this one
}

export struct Bridge {
    color: color,
    image: image,         // the bridge frame's picture
    has-image: bool,      // false: there is none
    rect: Area,           // where it is, in this output's logical pixels
}

export global Mlem {
    in property <Phase> phase;
    in property <float> progress;          // 0 to 1, see below
    in property <bool> progress-known;     // false on the first boot after the theme changed
    in property <string> status;           // the unit that started last, as systemd names it
    in property <[string]> messages;       // from display-message, newest last
    in property <Prompt> prompt;
    in property <Bridge> bridge;
    in property <Monitor> monitor;         // size, scale, rotation, primary
    in property <bool> details;            // Esc shows the log
    in property <[string]> log;            // what the details view shows, newest last
    in property <OsRelease> os;            // NAME, PRETTY_NAME, ANSI_COLOR, VERSION_ID
    in property <bool> snapshot;           // Catnip booted a read-only snapshot
    in property <bool> leaving;            // a display manager is about to take over
    in property <float> update-progress;   // offline updates, 0 to 1
}
```

`Area` is a rectangle in logical pixels. `Frames` is a sequence from `[sequences]`: its pictures, `fps` and `looping`. A theme's options are the `in` properties of its exported component, set from `[defaults]` and `[theme_options]`.

A theme has no callbacks into Mlem, and receives no keys. Everything that typing changes reaches it as a change of `prompt`: a theme that wants to bounce at each key bounces when `length` changes.

### Progress

`progress` is how far this boot has come compared with the last ones, not the time that has passed. Mlem notes when systemd started each unit in the last boots, with the time spent waiting for a passphrase left out, and keeps that in its [state](configuration.md#state). It moves only forwards, and slows down instead of stopping when a boot takes longer than expected. Without earlier boots, `progress-known` is false, and a theme should show something that does not promise an end.

What M5 built (`mlem-core`'s `progress`):

- **Units, not targets.** PID 1 tells Plymouth's socket of each service, mount and swap as it becomes active, and of no target ([What M5 found](compatibility.md#what-m5-found)). A unit's place is its time divided by the boot's, averaged over the earlier boots of the same theme that had it. A boot of another theme is left out: a theme that draws more is slower to start.
- **The end of a boot** is when Mlem was told to leave, by `deactivate` or `quit`, less the waiting. A boot that ends in another phase, or with Mlem started late, is not kept.
- **Between two units, time moves it.** From the furthest unit heard of, the boot's average length moves it on; a unit that comes earlier than expected moves it forwards at once, one that comes late never moves it back. Past 80 %, it slows: at twice the expected length it is at 97 %, at ten times at 99.5 %. While a prompt or `pause-progress` holds it, it stands.
- **The theme hears of it every 250 ms**, in steps of 0.1 %, and only while it moves: a still boot redraws nothing.

### Phases

One theme draws every phase, and can draw each differently: a spinner at boot, a farewell at shutdown, a percentage during an update. A phase that the theme does not list in `phases` is drawn by the default theme.

What M5 built. `plymouth change-mode` sets the phase: `--updates`, `--system-upgrade` and `--system-reset` are `update`, `--firmware-upgrade` is `firmware-update`, `--shutdown` and `--reboot` are theirs, and `--boot-up` is `boot`. An update's phase stays until the machine restarts, even when `mlem-shutdown@reboot.service` says `--reboot`: the update is what the user waits for. The renderer compiles the default theme for a phase the theme leaves out the first time it is needed, and keeps it beside the theme. At shutdown, `mlemd` starts in its phase, with no wait before the theme and the bridge frame on every output at once: what was there is the desktop's last frame, or the console's.

## A theme from ready-made parts

`@mlem-widgets` brings what every splash needs. Where a part means the same as one of `@mrrp-widgets`, it has the same name and behaves the same.

| Part | What it is |
| --- | --- |
| `BridgeLogo` | The bridge frame's picture, where it already is. A theme that starts with it has a seamless entry with no fade |
| `Logo` | A picture from the options, sized and placed |
| `Spinner` | A rotating mark drawn with paths, in any colour |
| `Sequence` | A picture sequence from `[sequences]`, played, looped or bound to progress |
| `ProgressBar` | A bar or a ring, bound to `progress` |
| `PassphraseField` | The field: dots, or nothing, a cursor, the disk's name, the error |
| `PromptCard` | The field with its question, Caps Lock, layout and the other disks waiting |
| `Messages` | What units have asked to show |
| `Details` | The log, as Esc shows it |
| `CapsLockHint`, `LayoutBadge` | The two warnings that save most passphrases |

The parts take their colours and sizes from the global `Style`: `accent`, `ink`, `dim`, `alarm`, `warning`, `field`, `radius`, `title-size` and `body-size`. A theme sets its own in `init`, and binds an option to one with `<=>`:

```slint
export component Splash inherits Window {
    in-out property <color> accent <=> Style.accent;   // the option `accent`
    init => { Style.dim = #9a9ab4; }                      // no option: set once
}
```

`init` runs before the options are set, so an option copied in `init` would always be its default. The binding has to be `in-out`: Slint does not link an `in` property. Parts with a colour of their own call it `ink`, since `color` and `background` are names that Slint's own elements already use.

`themes/` has three, which `mlem bundle` packs like any other:

| Theme | What it shows | Entry |
| --- | --- | --- |
| `default` | A spinner or a ring of progress in the middle, the prompt card below; built into the renderer as well | The fade |
| `minimal` | A colour, a line of progress along the bottom, a field in the middle | The fade |
| `rise` | The bridge frame's picture rises, and a pulse appears below it | Its own, from the bridge frame |

## A theme on top of another

`extends = "NAME"` in `[theme]` takes everything that `theme.toml` does not set from that theme, with Catnip's rules:

- The themes are read from the furthest to the nearest, key by key and table by table. A list, such as `[fonts] files`, is replaced whole.
- At most 8 themes above the first. A loop, a theme that is not there, or a name that cannot be one makes the theme unusable: `mlem bundle` says why, and the default theme is shown.
- A file named in a layer is in that layer's folder: `mark = "mine.png"` in the nearest theme's `[defaults]` is its own, and `entry` stays the theme it extends unless the nearest one sets its own.
- The theme it extends is looked for beside it first, then in `/etc/mlem/themes` and `/usr/share/mlem/themes`. `default` without such a folder is the one built into the renderer.

A `.slint` file reaches the files of a theme it extends as `@NAME`: `import { Band } from "@base/theme.slint";`. The bundle has every layer, each as `themes/NAME/…`, and the renderer unpacks them side by side.

| Decision | Why | Rejected |
| --- | --- | --- |
| A theme reuses the parts that the one it extends exports | A component that inherits a theme's `Splash` hides that theme's options from `[defaults]`; one that puts it inside its own `Window` makes Slint warn that a window is in a window | Inheriting the `Splash` of the theme it extends |
| Catnip's rules, word for word | One pack has a Catnip theme and a Mlem theme on top of others; one set of rules is one thing to learn | Mrrp's, which has no `extends` |

What M6 built: all of the above. `mlem-preview` loads the theme again when a file of any of its layers is saved.

## The entry and the farewell

The theme's first frame is the bridge frame. By default Mlem fades the theme in over it, which works for any theme. A theme that says `entry = "own"` starts from the bridge frame itself, using `BridgeLogo` or `Mlem.bridge`, and can, for instance, let the logo rise and a spinner appear under it. `mlem check` draws the first frame of such a theme and warns if it is not the bridge frame.

The farewell plays when `leaving` turns true, which happens when a target that a display manager waits for is reached. Mlem gives it 400 ms at most, and `deactivate` never waits for it. A theme whose last frame matches the first frame of a Mrrp theme of the same pack hands over a picture that does not change at all.

## The details view

Esc, or `mlem.details=1` on the command line, shows the log: systemd's status lines and the kernel's messages from `/dev/kmsg`, in the theme's monospace font. A theme styles it through three options (background, text, accent), or replaces it with its own use of `Details`. Esc again goes back. A prompt stays above the log.

What M5 built:

- **Esc with something typed clears the field first.** Esc in an empty field, or with no prompt, shows the log or hides it. A passphrase typed half wrong is begun again with Esc, as in most fields.
- **The log** is the last 100 lines: the kernel's messages above debug, read from `/dev/kmsg` as they come, and `[  OK  ] Started …` for each unit PID 1 announces. A line has at most 240 bytes. The renderer is sent the log only while the view is shown.
- **Mlem's details view is a theme of its own**, `ui/details.slint` in `mlem-theme`, built into the renderer: `Details` over the whole output, and the prompt card below it. The renderer compiles it the first time Esc is pressed, and shows it in the theme's place. Its options are `details-background`, `details-text` and `details-accent`, which a theme sets in its `[defaults]` and a user in `[theme_options]`; a theme that does not have them as properties of its own is not told that they are unknown. A theme with `own_details = true` keeps the output, and draws `Details` itself when `Mlem.details` is true.
- **Not built:** the plain look has no details view. With no theme, Esc only clears the field.

## Translations

The splash speaks the system's language, the one of `LC_MESSAGES`, or of `LANG`, in `/etc/locale.conf`, as far as somebody has translated it. Mlem's own texts are in German, Spanish and French: the [ready-made parts](#a-theme-from-ready-made-parts), the default theme's, those of `mlem import-plymouth`'s themes, and what systemd-cryptsetup asks and says, such as "Please enter passphrase for disk root:". English stays for everybody else.

A theme's own texts are translated if they are inside of `@tr()`, as in Mrrp, from one `.po` file for each language in its folder: `lang/fr.po`, or `lang/pt_BR.po` for one country's. What the theme does not translate is looked up in the themes it extends, then among Mlem's own texts, and what is not there either stays as it is.

```bash
mlem-preview ./my-theme --language fr
```

- `mlem bundle` reads the language and puts its name in the bundle; the renderer puts the translations into the `.slint` files as it reads them. Nothing has to be compiled.
- A theme that compares a text of Mlem's compares the translated one: `Mlem.prompt.message` arrives translated.
- `@tr("context" => "text")` tells two meanings of a text apart. There are no plurals.
- Entries marked as `fuzzy` are not used. A translation with other places for values than its text, or a line that makes no sense, is reported when the theme is compiled: by `mlem bundle` for the system's language, by `mlem-preview --language` for another.
- The plain look and the journal are in English only: the first has to work with the kernel's font, the second is what one looks up.

For another language in Mlem itself, copy `crates/mlem-theme/lang/fr.po`, translate it, and add it to the list at the top of `words.rs`. A unit test says what is missing.

What M6 built: all of the above, with Mrrp's `words.rs`, and the texts of systemd 262's `systemd-cryptsetup`.

## What a theme cannot do

- See what is typed, or any key. It sees the number of characters.
- Read files outside its folder, start programs, or reach the network. Slint offers themes none of that, and the renderer's [sandbox](security.md#the-renderers-sandbox) forbids it to the whole process.
- Hold up the boot or the handoff. A theme that hangs is replaced, and the farewell has its limit.
- Change the mode of a screen.

## Shared with Catnip and Mrrp

A theme pack can bring all three looks:

```text
penumbra/
├── catnip/     # theme.toml in Catnip's format; display.handoff = "image" with logo.png
├── mlem/       # its entry starts from that logo; its farewell ends on the login screen's first frame
└── mrrp/       # starts from Mrrp.splash, the picture Mlem left
```

Mlem and Mrrp use the same Slint version, pinned in both. Raising it is one change in both, with new golden images.

What M6 built: what such a pack needs, and no pack. Catnip's `[handoff]` picture and `entry = "own"` were there already; `Mrrp.splash` is in Mrrp, with `SplashCover`, which shows Mlem's last picture over everything for 300 ms and fades it out in 600 ms. Penumbra's pack is left for later, in Penumbra's own installer.

## Porting a Plymouth theme

`mlem import-plymouth THEME` converts a theme of Plymouth's two-step plugin, the most common kind: its background colours, its logo, its throbber and animation sequences, its progress bar and its password prompt pictures become a `theme.toml` and a `.slint` file that use the parts above. Script themes are programs in Plymouth's own language and are ported by hand; the [interface](#the-mlem-interface) has an equivalent for what their callbacks receive.

What M6 built. `mlem import-plymouth NAME` reads `/usr/share/plymouth/themes/NAME/NAME.plymouth` and writes `/etc/mlem/themes/NAME`, or `--to FOLDER`. It does not write over a folder that is there, unless `--force`. What it could not carry over it says, and writes at the top of the `.slint` file.

| Plymouth's | Mlem's |
| --- | --- |
| `BackgroundStartColor`, `BackgroundEndColor`, `background-tile.png`, `background.png` (`ScaleBackgroundImage`) | The same gradient, tile and picture; a scaled picture covers the output |
| `throbber-*.png` | A sequence at 30 frames a second, looped, at `HorizontalAlignment` and `VerticalAlignment` |
| `progress-*.png` | A sequence bound to progress, which then takes the throbber's place, as in two-step |
| `watermark.png`, `header-image.png`, `corner-image.png`, `bgrt-fallback.png` | Placed as two-step places them; the firmware's logo where a mode says `UseFirmwareBackground` |
| `box.png`, `lock.png`, `entry.png`, `bullet.png`, `capslock.png`, `keyboard.png` | The prompt, laid out as two-step lays it out, with the question below |
| `ProgressBar*` | The bar, never wider than the output |
| `[boot-up]`, `[shutdown]`, `[reboot]`, `[updates]`, `[firmware-upgrade]` | The phases, each with what it uses; `Title` and `SubTitle` inside `@tr()` |
| `Font`, `TitleFont` | The family that fontconfig finds for it, copied into `fonts/`, at the size in pixels |

- Pictures keep their size in pixels: each is in `[images]` with its longest side.
- The theme's entry is its own when a mode starts from the firmware's logo, and the fade otherwise.
- Left out, and said: the end animation (`animation-*`), until the farewell is built; `Transition`; the console log's colours and font; `keymap-render.png`; `[system-upgrade]` and `[system-reset]` where they differ from `[updates]`.
- Tested: every two-step theme of Arch's `plymouth` package (`bgrt`, `glow`, `spinfinity`, `spinner`) and Penumbra's converts, compiles and draws in the boot, a prompt and an update (`every_installed_two_step_theme_converts_and_runs`). `cargo xtask test --theme spinner` boots the VM with this computer's `spinner`, converted. `breeze-plymouth`, in Arch's repositories too, was not tried.

## Previewing

- `mlem-preview THEME` shows a theme in a window, at the sizes of the monitors given, and follows every change saved. A timeline plays a simulated boot: progress, status lines, a passphrase prompt that takes keys, a wrong passphrase, two disks, a message, the details view, the farewell, a shutdown and an update.
- `--bridge` chooses what the bridge frame is: the firmware's logo, a Catnip theme's handoff picture, or a colour.
- `--screenshot` writes pictures of chosen moments, for golden images and for a theme's `preview.png`.

What M4 built. `mlem-preview THEME`, where THEME is an installed theme's name or a theme's folder, draws with the renderer's own code and with only the fonts the renderer would have. It loads the theme again when a file of its folder is saved, and plays the entry again over the bridge frame:

- One monitor: `--size` (1920x1080), `--scale` (Catnip's rule from the height), F2 and F3 to change them.
- `--bridge firmware` reads the logo from `/sys/firmware/acpi/bgrt`, which only root may; `--bridge FILE` puts a picture in the middle on black; `--bridge "#1e1e2e"` is a colour. Black is the default.
- `--moment` and F6: the boot, a prompt, a wrong passphrase, the check, two messages, an update, a shutdown, a reboot. In a prompt, keys type; Enter tries the passphrase, and "wrong" is refused; the next disk asks four seconds after one opens. F9 is Caps Lock, F10 a second layout, F7 the entry again.
- `--option NAME=VALUE`, as `[theme_options]` in `mlem.toml`.
- `--screenshot FILE --at MS` writes the screen MS after the entry began, with the clock stepped as frames would step it, so the picture is the same on every computer. It ends with 1 if the theme has an error. `cargo xtask golden` uses it.

Not built yet in `mlem-preview`: several monitors, progress and status lines, the details view and the farewell.

What M6 built: `sudo mlem try THEME`, for what only a real screen shows. THEME is an installed theme's name or a theme's folder. It makes a bundle with that theme, as `mlem bundle` would, and runs the real `mlemd` with it on the first VT from tty8 that nobody has open. A boot is played to it: five units, a disk's passphrase, six more units, and the end. "wrong" is refused, and anything else opens the disk.

- It ends at the end of that boot, or at once with Ctrl+Alt+Backspace. Ctrl+Alt+F-keys and Ctrl+Alt+Delete end it too, instead of switching or restarting. The VT that was in front comes back.
- A line at the bottom says how to end it, until the passphrase is asked. `mlemd`'s log comes on the terminal, as `mlemd: …`.
- Nothing is kept: no boot for the progress of the next ones, no handoff record. Its folder, `/run/mlem-try`, is removed at the end. One runs at a time; a folder left by one that died is taken over.
- The `try` scenario runs it twice in the VM once the boot is over: to its end, and ended by Ctrl+Alt+Backspace at the prompt.

| Decision | Why | Rejected |
| --- | --- | --- |
| A VT from tty8 on that nobody has open | tty1 to tty6 are the display manager's and logind's gettys; a VT in use would lose what it shows | The VT in front |
| A socket and a folder of requests of its own | The system's requests, such as a USB disk's passphrase, must never go to a theme being tried | Plymouth's socket and systemd's folder, with a made-up request |
| Every VT switch ends it | A theme being tried can hide everything: the way out needs no screen | A time limit alone |

## Failure and fallback

A theme that does not compile is replaced by the default theme, at boot and already by `mlem bundle`, which then says why. A theme that crashes or hangs while it runs is started once more, and then the plain look takes over. None of this costs a typed character.

A theme started once more skips its entry, but its own animations play again from their start: a theme that moves its logo moves it again *(VM)*. The `broken-theme`, `kill-renderer` and `hang-renderer` scenarios check these paths.
