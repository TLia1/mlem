# Architecture

Two processes matter: `mlemd` holds the display, the keyboard and the passphrase, and `mlem-renderer` runs the theme and draws. Only the first runs as root, and only the first ever sees what was typed.

```mermaid
flowchart LR
    sys["<b>The system</b><br/>systemd in the initramfs<br/>KMS, evdev, VTs<br/>efivarfs, ACPI BGRT"]
    daemon["<b>mlemd</b> (root)<br/>event loop, outputs<br/>keyboard, passphrase<br/>password agent<br/>Plymouth's socket"]
    renderer["<b>mlem-renderer</b> (no rights)<br/>sandbox<br/>Slint, the theme<br/>draws into shared memory"]
    theme["<b>mlem-theme</b><br/>Slint loader<br/>@mlem interface<br/>options, pictures, sequences"]
    core["<b>mlem-core</b> (no unsafe)<br/>config, bundle, messages<br/>Plymouth protocol, ask files<br/>handoff variable<br/>splash state machine"]
    preview["<b>mlem-preview</b><br/>theme in a window<br/>simulated boots<br/>screenshots"]
    cli["<b>mlem</b><br/>bundle, check, doctor<br/>themes, status<br/>also <code>plymouth</code>"]

    daemon --> sys
    daemon --> core
    renderer --> theme
    theme --> core
    preview --> theme
    cli --> theme

    style daemon stroke-width:3px
```

Arrows point from a part to what it uses. The renderer and the previewer share the theme code, so a theme that works in the window works at boot.

## Processes

| Process | Runs as | Lives | Does | Never does |
| --- | --- | --- | --- | --- |
| `mlemd` | root | From early in the initramfs until the display manager has taken over | Finds the outputs, holds DRM master, reads keyboards, keeps the passphrase, answers password requests and Plymouth's socket, copies frames to the screen. In the initramfs it is also `/usr/bin/plymouth`, where `mlem` is not | Loads a theme, decodes a theme's pictures or fonts, runs Slint |
| `mlem-renderer` | A user ID of its own, in a sandbox | While `mlemd` lives; started again if it fails | Unpacks the theme from the bundle, runs it, draws into shared memory | Opens a device, a socket or a file after its start; sees a key or a passphrase |
| `mlem` | Whoever runs it | One command | Builds the bundle, checks themes and configuration, talks to `mlemd`. Run as `plymouth`, it takes Plymouth's options | |
| `mlem-preview` | The user, on a desktop | While its window is open | Runs a theme with a simulated boot, for writing themes and for golden images | |

There are two processes at boot for three reasons:

- The renderer is the large part: Slint's interpreter, a font rasteriser, image decoders and the theme's own logic. None of it should run in the process that holds a passphrase.
- A theme that crashes or hangs must not take the prompt with it. `mlemd` draws a [plain look](rendering.md#the-plain-look) of its own while a new renderer starts, and the characters typed so far stay.
- The renderer can be locked down completely after its start: no files, no devices, no sockets but the one to `mlemd`. A root process that has to open new GPUs and keyboards as they appear cannot be.

The split costs nothing per frame. Mrrp's greeter also draws into ordinary memory and copies the changed rectangles to the screen's buffer *(Mrrp, laptop)*; in Mlem the ordinary memory is shared between the two processes, and `mlemd` does the copy.

## Messages

`mlemd` and the renderer share an unnamed socket pair, and one memory file per output, which `mlemd` creates and passes over the socket.

```rust
/// mlemd to renderer. Each value is one datagram.
#[derive(Serialize, Deserialize)]
pub enum ToRenderer {
    Hello { version: u32, bundle: Fd, theme: String, options: Options }, // the first message
    Outputs(Vec<Output>),        // size, scale, rotation, primary, bridge frame; with a memory file each
    State(View),                 // what the theme may know, whenever it changes
    Shown { output: OutputId },  // the last frame is on screen: draw the next one when it is due
    Leave,                       // play the farewell, then report Gone
    Ping,
}

/// Renderer to mlemd.
#[derive(Serialize, Deserialize)]
pub enum FromRenderer {
    Ready,                                         // the theme compiled; its first frame follows
    Drawn { output: OutputId, damage: Vec<Rect> }, // these rectangles of the memory file changed
    Gone,                                          // the farewell is on screen
    Problem(String),                               // for the journal and the details view
    Alive,
}
```

`View` is everything the theme can know: the phase, progress, status lines, messages, and the [prompt](unlocking.md#what-the-theme-sees). It has a field for the number of characters typed, and no field that could hold the characters. That is the rule that keeps the passphrase out of the renderer, and it is kept by the type, not by care.

## The splash is a state machine

Every decision of `mlemd` lives in `mlem-core`, as a pure function, as in Mrrp: events go in, actions come out. It opens no file and makes no system call, so it runs in unit tests and property tests without root and without a screen.

```rust
impl Splash {
    /// The only place that decides what happens next.
    pub fn on(&mut self, event: Event, now: Instant) -> Vec<Action>;
}
```

Events are things like a card that appeared or went away, an output found lit, the renderer ready or dead, a password request or its withdrawal, an edit of the passphrase, a message from Plymouth's socket, a deadline. Actions are things like "commit this buffer to that output", "answer this request", "give up DRM master". The secret itself stays outside: the state machine knows its length.

Property tests feed it events in any order and check what must always hold:

- An output that was lit when Mlem found it is never switched off while Mlem holds it, and given a mode-set only if its driver takes no frame without one.
- The first frame Mlem commits to an output equals the bridge frame, or is a later frame of the theme's entry that starts from it.
- While a password request is open, it is shown on at least one lit output, or Mlem has let go of the display and systemd's console agent can answer.
- After `deactivate`, no action touches a card or a VT until `reactivate`.
- After `quit`, every path ends with the display handed over or the console given back.
- Nothing the renderer is sent depends on the characters typed, only on how many there are.

## From the initramfs to the login screen

```mermaid
flowchart TD
    start["systemd in the initramfs<br/>starts mlemd"] --> look["Open /dev, /sys, /run once<br/>read the bundle<br/>find the lit outputs"]
    look --> bridge["Work out the bridge frame<br/>from Catnip, the firmware or the theme<br/>(nothing drawn yet)"]
    bridge --> renderer["Start the renderer<br/>the theme comes in over the bridge frame"]
    renderer --> boot["Boot: progress, status,<br/>a new GPU takes over from simpledrm"]
    boot -- "a disk asks" --> prompt["Prompt, answered by Mlem<br/>or by the console agent"]
    prompt --> boot
    boot --> root["Switch to the real root:<br/>Mlem stays"]
    root --> real["More disks, fsck, updates,<br/>messages from units"]
    real --> dm{"A display manager?"}
    dm -- "yes" --> deact["deactivate: master given up,<br/>the picture stays"]
    deact --> quit["quit --retain-splash:<br/>CLOSEFB, exit"]
    dm -- "no, a text login" --> text["quit: the console comes back"]

    style deact stroke-width:3px
```

The marked step is the [handoff](handoff.md#to-the-display-manager) to Mrrp.

## Across the switch to the real root

At the end of the initramfs, systemd moves `/dev`, `/proc`, `/sys` and `/run` to the real root, deletes the files of the initramfs, and makes the real root `/`. Mlem has to go on through that, as Plymouth does, without anything of the initramfs left on disk and without reading the real root.

1. `mlem.service` starts `mlemd` with an `argv[0]` of `@mlemd` and has `IgnoreOnIsolate=yes`, following systemd's [storage daemons](https://systemd.io/ROOT_STORAGE_DAEMONS/) document. systemd neither stops nor kills it.
2. `mlemd` opens `/dev`, `/sys` and `/run` once at its start and never uses an absolute path afterwards. A mount that is moved is the same mount, so `openat` on those descriptors finds a new GPU or keyboard after the switch as before it.
3. The bundle, and the program of the renderer, are opened once and kept open. A deleted file that is still open stays readable, so a renderer can be started again after the switch, from the initramfs's copy, with `execveat`.
4. The renderer is a static executable. After the switch, the libraries in `/usr/lib` are the real root's, and may be of other versions than those of the initramfs.
5. Plymouth's `NEWROOT` request, which other tools may still send, is answered and noted as an event, and changes nothing else.

The unit has the same name in the initramfs and in the real root, and systemd carries its state across. `systemctl status mlem` therefore works after the boot, and the real root's copy of the unit starts Mlem late on systems whose initramfs has none. The real root's copy is also what keeps Mlem alive: when the real root has no usable unit file, systemd stops the unit right after the switch, `@` or not *(VM)*.
