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
- Each keyboard is grabbed (`EVIOCGRAB`) while Mlem holds the display, so the kernel's console receives none of its keys. A passphrase must never land in the console's input buffer, where a shell started later would read it. A grab ends when the process does, so a crash gives the keyboard back by itself. When Mlem lets go, or the VT is switched away, the grab ends and the console has the keys again.
- With the grab, the kernel no longer handles Ctrl+Alt+F-keys and Alt+SysRq, and Mlem does ([M0's answer](README.md#what-has-to-be-tried-first)). A SysRq combination is written to `/proc/sysrq-trigger` only if `kernel.sysrq` allows that function, and is found by the key's place on a US keyboard, as the kernel finds it.
- The keyboard's mode in the console is never changed: without the grab, everything works as it would without Mlem.
- Key repeat is a timer of Mlem's, at the kernel's rate. Caps Lock and Num Lock lights are set by hand on every keyboard, after every change and on every new one.

## Keymap

- The layout is `XKBLAYOUT`, `XKBVARIANT`, `XKBMODEL` and `XKBOPTIONS` in `/etc/vconsole.conf`, as for Mrrp. `unlock.layouts` in `mlem.toml` overrides it.
- `mlem bundle` compiles the keymap with xkbcommon when the initramfs is built, and puts the result in the bundle as text: 36 kB for `us`, 40 kB for `fr(latin9)` and `us`, instead of the 5 MB of `/usr/share/X11/xkb` that Plymouth's hook copies. At boot, xkbcommon only reads that text, with no include path and no environment.
- The Compose table of the locale goes into the bundle as well, its includes put in and its comments left out: 124 kB for `en_US.UTF-8`. Lines that need a Compose key are left out when the keymap has none. Without the table, a passphrase with `ê` cannot be typed on a French keyboard, as Mrrp found; with it, `pêche` unlocks the VM's disk (`layout`).
- The locale is the one of `LC_ALL`, `LC_CTYPE` or `LANG` in `/etc/locale.conf`, if it is UTF-8; otherwise `en_US.UTF-8`, whose table most others include.
- Without a bundle, or with a keymap that xkbcommon refuses, `mlemd` uses a US keymap of its own, built in (`crates/mlemd/keymaps`), and says so in the journal. A prompt that nothing can be typed into is never an option.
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
