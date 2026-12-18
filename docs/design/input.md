# Input and the event loop

`mlemd` is one thread that sleeps until a key, a card, a password request, a message or a deadline wakes it. The renderer is another, which sleeps until it is told to draw. By itself, `mlemd` wakes only for the theme's animations and the blinking cursor.

```rust
loop {
    for source in poller.wait(splash.next_deadline())? {
        let events = match source {
            Source::Key(id) => keyboards.read(id)?,          // already edits: Char, Erase, Enter, Esc…
            Source::Uevent => devices.rescan()?,              // cards and keyboards that came or went
            Source::Card(id) => outputs.flip_done(id)?,
            Source::AskPassword => agent.scan()?,             // inotify on /run/systemd/ask-password
            Source::Plymouth => plymouth.accept_or_read()?,   // Plymouth's socket
            Source::Renderer => renderer.receive()?,
            Source::Signal => signals.read()?,                // SIGTERM, the VT's signals
            Source::Timer => vec![Event::Tick],
        };
        for event in events {
            for action in splash.on(event, Instant::now()) {
                act(action)?;                                 // the only place that changes the world
            }
        }
    }
}
```

## Keyboards

- `mlemd` reads keyboards directly from `/dev/input/event*`: a device counts as a keyboard if it reports letter keys. libinput would bring the udev database, which may not be ready yet, and nothing that a splash needs.
- New keyboards come and go with the kernel's uevents. One that is plugged in during a prompt works at once.
- Each keyboard is grabbed (`EVIOCGRAB`), so the kernel's console receives none of its keys. A passphrase must never land in the console's input buffer, where a shell started later would read it. A grab ends when the process does, so a crash gives the keyboard back by itself.
- With the grab, the kernel no longer handles Ctrl+Alt+F-keys, and Mlem does. Whether Alt+SysRq still works is one of the [questions for M0](README.md#what-has-to-be-tried-first).
- Key repeat is a timer of Mlem's, at the kernel's rate. Caps Lock and Num Lock lights are set by hand on every keyboard, after every change and on every new one.

## Keymap

- The layout is `XKBLAYOUT`, `XKBVARIANT`, `XKBMODEL` and `XKBOPTIONS` in `/etc/vconsole.conf`, as for Mrrp. `unlock.layouts` in `mlem.toml` overrides it.
- `mlem bundle` compiles the keymap with xkbcommon when the initramfs is built, and puts the result in the bundle as text: about 100 kB for two layouts, instead of the 5 MB of `/usr/share/X11/xkb` that Plymouth's hook copies. At boot, xkbcommon only reads that text.
- The Compose table of the locale goes into the bundle as well. Without it, a passphrase with `ê` cannot be typed on a French keyboard, as Mrrp found.
- All layouts are in one keymap, so switching is instant, and the active one is part of the prompt.

## Keys

| Key | Does |
| --- | --- |
| Enter | Sends the answer |
| Backspace | Removes the last character |
| Ctrl+U | Removes all of them |
| Esc | Shows the log, or hides it. While a prompt is open, the first Esc clears the field |
| The layout switch from `XKBOPTIONS` | The next layout |
| Ctrl+Alt+F1 to F12 | Switches the VT, once in the real root |
| Ctrl+Alt+Delete | Left to systemd, as without a splash |

A theme cannot add keys. There is nothing at boot that a key should do besides these, and keeping keys out of the renderer is what keeps the passphrase out of it.

## The VT

`mlemd` takes the VT that is in front, normally tty1, in `VT_PROCESS` mode and in graphics mode, before it tells systemd it is ready. The VT's signals tell it when somebody switches away and back: it gives up DRM master and takes it back, as Mrrp's greeter does.

After `deactivate`, it does not touch the VT again. Mrrp found that a splash that changed the VT after it had let go painted the empty console over the desktop for 250 ms *(Mrrp, VM)*.

## Pointer and touch

Ignored. There is nothing to point at, and an on-screen keyboard for passphrases is not in 1.0.

## Accessibility

`display.scale` makes everything larger. The plain look is high in contrast. A screen reader in the initramfs is out of reach for 1.0, as is sound.
