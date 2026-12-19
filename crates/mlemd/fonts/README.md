# The plain look's font

`mlemd` draws the plain look's text with one font, built into the binary
(`plain.rs`).

| File | Made from | Used for |
| --- | --- | --- |
| `Inter-Regular.subset.ttf` | Catnip's file of the same name, unchanged: Inter 4.001, Regular, cut down by Catnip's `cargo xtask fonts` | the disk's name, the field's label, the notes, an echoed answer |

Catnip's subset has ASCII, Latin-1, Latin Extended-A and the punctuation a
boot menu needs, including `•` (U+2022) for the dots and `…` (U+2026) for
"Checking…". It is 116 KB; the whole of Inter would be about 800 KB of a
daemon that stays in memory. A character the subset lacks, in a disk's
name or a question, gets the font's glyph 0, which `fontdue` uses for any
character it cannot find. A theme's renderer (M4) brings its own fonts.

To take a newer subset, copy it from `../catnip/assets/fonts/`.

## Licence

Inter is under the SIL Open Font License 1.1, which allows it to be
embedded in and distributed with Mlem. The subset is a modified version
under the same licence; it keeps the font's `name` table with the copyright
and licence notices. Inter declares no Reserved Font Name.

- Inter: Copyright 2016 The Inter Project Authors (https://github.com/rsms/inter).
  [LICENSE-Inter.txt](LICENSE-Inter.txt)
