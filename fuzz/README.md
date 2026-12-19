# Fuzzing

The fuzz targets of docs/development/testing.md: every parser of what Mlem reads from others.

| Target | What it reads | What must hold |
| --- | --- | --- |
| `config` | `mlem.toml` and its fragments | No panic; every problem at a place in the file; the bundle's copy reads back the same |
| `bundle` | The bundle in the initramfs | No panic; every entry inside the file |
| `ask_file` | systemd's ask files | No panic; an answer goes only to a socket in `/run/systemd/ask-password` |
| `plymouth` | Plymouth's protocol, both ways, and the `plymouth` command's arguments | No panic; requests read the same however they are cut, and both ways survive being written again |
| `handoff_variable` | Catnip's `CatnipHandoff` variable, with its attributes | No panic; a variable Mlem believes has a mode and a picture inside it, and reads back the same; the bridge frame's picture lies inside every screen |
| `bgrt` | The firmware's logo, a BMP, and the BGRT's three files | No panic; a picture has every pixel of its size, opaque, and the size read alone is the same |

They need a nightly compiler and `cargo-fuzz`:

```bash
cargo install cargo-fuzz
```

Each starts from its seeds, in `seeds/`, which come from `packaging/mlem.toml` and `tests/recordings`:

```bash
cargo +nightly fuzz run plymouth corpus/plymouth seeds/plymouth -- -max_total_time=600
```

`corpus/` and `artifacts/` are not kept in Git. A crash in `artifacts/` becomes a test in `mlem-core` once it is fixed.
