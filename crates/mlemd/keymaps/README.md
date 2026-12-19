# The keymap of last resort

`us.xkb` is the keymap `mlemd` uses when the bundle has none, or one that
libxkbcommon refuses (`keys.rs`). Without it, a broken bundle would leave
a prompt that nothing can be typed into, and the console's agent would
have to take over.

It is the US layout compiled to a single file, with no includes, so that
it needs nothing from `/usr/share/X11/xkb`:

```sh
xkbcli compile-keymap --layout us > crates/mlemd/keymaps/us.xkb
```

It was made with xkeyboard-config 2.49 and is 71 KB. It has no Compose: a
dead key does nothing with it.
