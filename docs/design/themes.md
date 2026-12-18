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

Only what `theme.toml` names, the `.slint` files and what they import go into the bundle. A file the theme uses without naming it is found by `mlem check`, which compiles the theme as the renderer would.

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
    caps-lock: bool,
    layout: string,       // "fr", when there is more than one layout
    expires: duration,    // until the question expires; 0 for never
    waiting: int,         // further disks behind this one
}

export struct Bridge {
    color: color,
    image: image,         // the bridge frame's picture, or none
    rect: Rect,           // where it is, in this output's logical pixels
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
    in property <OsRelease> os;            // NAME, PRETTY_NAME, ANSI_COLOR, VERSION_ID
    in property <bool> snapshot;           // Catnip booted a read-only snapshot
    in property <bool> leaving;            // a display manager is about to take over
    in property <float> update-progress;   // offline updates, 0 to 1
}
```

A theme has no callbacks into Mlem, and receives no keys. Everything that typing changes reaches it as a change of `prompt`: a theme that wants to bounce at each key bounces when `length` changes.

### Progress

`progress` is how far this boot has come compared with the last ones, not the time that has passed. Mlem notes when systemd reached each target in the last boots, with the time spent waiting for a passphrase left out, and keeps that in its [state](configuration.md#state). It moves only forwards, and slows down instead of stopping when a boot takes longer than expected. Without earlier boots, `progress-known` is false, and a theme should show something that does not promise an end.

### Phases

One theme draws every phase, and can draw each differently: a spinner at boot, a farewell at shutdown, a percentage during an update. A phase that the theme does not list in `phases` is drawn by the default theme.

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

## The entry and the farewell

The theme's first frame is the bridge frame. By default Mlem fades the theme in over it, which works for any theme. A theme that says `entry = "own"` starts from the bridge frame itself, using `BridgeLogo` or `Mlem.bridge`, and can, for instance, let the logo rise and a spinner appear under it. `mlem check` draws the first frame of such a theme and warns if it is not the bridge frame.

The farewell plays when `leaving` turns true, which happens when a target that a display manager waits for is reached. Mlem gives it 400 ms at most, and `deactivate` never waits for it. A theme whose last frame matches the first frame of a Mrrp theme of the same pack hands over a picture that does not change at all.

## The details view

Esc, or `mlem.details=1` on the command line, shows the log: systemd's status lines and the kernel's messages from `/dev/kmsg`, in the theme's monospace font. A theme styles it through three options (background, text, accent), or replaces it with its own use of `Details`. Esc again goes back. A prompt stays above the log.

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

## Porting a Plymouth theme

`mlem import-plymouth THEME` converts a theme of Plymouth's two-step plugin, the most common kind: its background colours, its logo, its throbber and animation sequences, its progress bar and its password prompt pictures become a `theme.toml` and a `.slint` file that use the parts above. Script themes are programs in Plymouth's own language and are ported by hand; the [interface](#the-mlem-interface) has an equivalent for what their callbacks receive.

## Previewing

- `mlem-preview THEME` shows a theme in a window, at the sizes of the monitors given, and follows every change saved. A timeline plays a simulated boot: progress, status lines, a passphrase prompt that takes keys, a wrong passphrase, two disks, a message, the details view, the farewell, a shutdown and an update.
- `--bridge` chooses what the bridge frame is: the firmware's logo, a Catnip theme's handoff picture, or a colour.
- `--screenshot` writes pictures of chosen moments, for golden images and for a theme's `preview.png`.
- `sudo mlem try THEME` runs the real `mlemd` on a free VT with a simulated boot, for what only a real screen shows. It ends with the simulated boot, or at once with Ctrl+Alt+Backspace, and switches back to the VT it came from.

## Failure and fallback

A theme that does not compile is replaced by the default theme, at boot and already by `mlem bundle`, which then says why. A theme that crashes or hangs while it runs is started once more, and then the plain look takes over. None of this costs a typed character.
