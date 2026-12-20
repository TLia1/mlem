# Rendering

`mlemd` owns the cards and the screens' buffers. The renderer draws the theme into ordinary memory that both processes share, and `mlemd` copies what changed to the screen. No GPU driver's user-space part is involved, which keeps the initramfs small and the path short.

## Finding the screens

- `mlemd` opens cards from `/dev/dri` through the descriptor it holds for `/dev`, as root: in the initramfs there is no logind to ask. It learns of new cards, and of cards that go, from the kernel's own uevents, which arrive before udev has run its rules.
- A card is `simpledrm` if the driver's name says so (`DRM_IOCTL_VERSION`). It is used while it is the only one, and given up when another card takes over the same outputs.
- An output is *lit* if its CRTC is active and shows a framebuffer that Mlem did not make: the firmware's, or what the kernel inherited from it. Lit outputs keep their mode ([Rules](handoff.md#rules)). Dark ones that are connected get their preferred mode once the lit ones are steady. `simpledrm`'s output counts as lit whatever its CRTC says, since the DRM state can say it is off while the firmware's picture is on screen *(VM)*.
- Each output gets two dumb buffers in `XRGB8888`, its own instance of the theme, and one memory file shared with the renderer.
- Monitors on different GPUs need nothing special, since the picture is drawn in memory and copied to the card that owns the monitor. On a laptop with two GPUs, Mlem waits up to `display.gpu_wait` seconds for the second before deciding which outputs are there.
- A panel that is mounted rotated, as in some tablets and handheld computers, has a `panel orientation` property. The renderer draws upright at the rotated size, and `mlemd` turns the rectangles as it copies them. The bridge frame is not turned: the firmware drew it as the panel's pixels lie.

## Drawing a frame

1. The renderer lets Slint draw the changed regions into the output's memory file, and sends `Drawn` with those rectangles.
2. `mlemd` copies them, and those of the frame before, to the back buffer. With two buffers, the back one is always a frame behind.
3. An atomic commit with a page-flip event shows it. When the event arrives, `mlemd` sends `Shown`, and the renderer may draw the next frame when it is due.

This is Mrrp's path, measured there: 3.0 ms to blend a full 1080p frame in memory on Intel and 0.29 ms to copy it to the screen's buffer, against 296 ms to blend directly in the screen's buffer *(Mrrp, laptop)*. On NVIDIA the copy took 5.8 ms; there it pays even more to copy only what changed.

When nothing changes, nothing is drawn. A spinner at 30 frames per second redraws its own rectangle and nothing else.

## Scale

The theme's logical pixels are the same as Catnip's: one logical pixel is 1 physical pixel up to 1200 pixels tall, 1.5 up to 1800, and 2 above. `display.scale` fixes it. The same rule in both programs means that a theme pack can size Catnip's and Mlem's logo to match.

## The plain look

`mlemd` can draw by itself, without the renderer: the bridge frame, a progress line, and a prompt with the disk's name and the dots. It uses an embedded font and a few hundred lines of drawing code, and no Slint. Its colours come from `[plain]` in `mlem.toml`, or from the theme's `[defaults]`.

It is shown when a password request is open and the renderer is not ready within 300 ms, when the renderer has failed twice, and with `mlem.theme=plain`. When the renderer becomes ready, the theme takes over with what has been typed so far.

How the two hand over, as M4 wrote it:

- The renderer starts when `mlemd` first holds the screen, and is told every change of state from then on, also while another program has the screen.
- An output has one look at a time: untouched, plain or theme. The first theme frame on an output that does not show the bridge frame is shown whole, and so is the first after the plain look or another program drew there. A frame that belongs to the entry is declined on such an output: the entry assumes the bridge frame under it.
- The entry plays once. An output that comes after it has begun, such as the real driver's in the place of `simpledrm`'s, shows the whole theme with its first frame: it is the same screen, and the entry again would take the picture back to the bridge frame *(VM)*. While the renderer is ready, `mlemd` lights such an output with that frame, not with the bridge frame.
- A renderer that ends or stops answering is started once more, without the entry: its first frame is the whole theme. If that one fails too, the plain look draws every output that the theme had, and stays.
- When the screen comes back after another program had it, each output that showed the theme is shown again from the memory file, without waiting for the renderer.

The plain look is to Mlem what the text greeter is to Mrrp: the floor that everything else can fall back to, and the first thing to be written (M1).

What M1 drew, in the VM:

- The disk's name, the kind of answer ("Passphrase"), the field with a dot for each character, the layout inside the field when there are several, and one line below it: "Checking…", "Wrong passphrase, try again", "Caps Lock is on", or how many requests wait. An answer that may be shown is drawn instead of the dots, its end when it is too long.
- The font is Catnip's subset of Inter Regular, 116 KB in the binary (`crates/mlemd/fonts`). Sizes are in logical pixels, by Catnip's rule above.
- No colour is grey, and none blends with black into a colour of the kernel console's palette: the default text is `#e2e2ea`, not `#e0e0e0`, whose edges would pass through the console's `#aaaaaa`. So a picture with a pixel of that palette is console text, which is how the VM's camera tells the two apart.
- It draws nothing before the first request: until then the screen keeps what it shows. The bridge frame comes in M3.

## Images and fonts

- Slint's CPU renderer scales without smoothing, which looks jagged *(Mrrp)*. Pictures that a theme declares in `[images]` are prepared by Mlem with a good filter, once for each size of output. When `mlem bundle` knows the outputs of earlier boots from the [state](configuration.md#state), it prepares them for those sizes there and then, and nothing is scaled at boot.
- Picture sequences, for spinners and animations, are decoded once at the renderer's start and kept.
- There is no fontconfig in the initramfs. Without a font cache, searching for fonts cost Mrrp about 290 ms *(Mrrp, VM)*. A theme names its fonts in `theme.toml`, they go into the bundle, and only they are given to Slint (`set_shared_collection`), with a small font of Mlem's own for the case that a theme brings none.
- Text in other scripts works as far as the theme's fonts cover them. The details view uses a monospace font from the bundle.

## Loading a theme

1. `mlemd` starts the renderer from a descriptor of its program, which it opened at its own start, with the socket and the bundle as descriptors 3 and 4. The program is static: after the switch to the real root, a new renderer still starts from the initramfs that is gone.
2. The renderer unpacks the theme into a private `tmpfs` in a mount namespace of its own, and then closes the sandbox, which allows reading that folder and nothing else.
3. It compiles the theme with `slint_interpreter::Compiler`, with `@mlem` and `@mlem-widgets` served from memory, and sets the options as properties of the theme's component. Translations are put into each `@tr()` as the file is read, as in Mrrp.
4. Each output gets its own instance. Globals belong to an instance, so every change of state is set on each one.
5. It sends `Ready`, and the theme's entry begins: by default a fade over the bridge frame, or the theme's own if it says `entry = "own"`.

Reading and compiling a theme took Mrrp 21 to 78 ms *(Mrrp, VM)*. Mlem's renderer loads the default theme in 39 to 46 ms, and is ready 54 to 64 ms after its start; one started again loads it in 9 to 10 ms and is ready in 13 to 29 ms *(VM)*. At boot this costs nothing that can be seen, since the screen shows the bridge frame meanwhile.

Planned and built differently:

| Decision | Why | Rejected |
| --- | --- | --- |
| The entry's fade is done in Rust, not by a wrapper in a root file | The theme draws into its own frame; each frame of the fade mixes it with the bridge frame. A wrapper that inherits from the theme hides the theme's options *(Mrrp)* | A generated root file with an opacity |
| The theme's clock stands still until the entry | A theme that starts an animation when it is created starts it with its entry, however long its pictures took to prepare | Animations that are half over at the first frame |
| The renderer waits for `show_after` and, on `simpledrm`, for `gpu_wait` before the entry; a prompt makes it enter at once | No fade is wasted on an output that the real driver will replace; a question is never kept waiting | The entry at `Ready` |
| The last frame of the entry says that it is the theme's own | `mlemd` then knows that the output shows the theme, also if it declined the frames before | An extra message |

## Performance targets

| Measure | Target |
| --- | --- |
| Frames that are black or show text, from Catnip's last frame to Mrrp's first | 0, wherever the driver allows |
| `mlemd` starts → ready for a passphrase | under 100 ms |
| `mlemd` starts → the theme's first frame | under 300 ms |
| Password request → prompt on screen | under 50 ms with the theme, under 300 ms in the plain look |
| Key press → updated frame | under 16 ms |
| `deactivate` → master given up | under 20 ms |
| Size added to the initramfs, compressed | no more than Plymouth's hook adds on the same machine |
| `mlemd`'s private memory | under 4,096 kB |
| The renderer's private memory, one 1080p output | under 40,000 kB |

Memory matters less than for Mrrp, since all of Mlem is gone once the boot is over.

What M4 measured with a theme: the renderer is ready 54 to 64 ms after its own start *(VM)*. Mlem's hook adds 7.8 MiB to the laptop's compressed initramfs, Plymouth's 3.8 MiB (`cargo xtask size`, *laptop's configuration*): the size target is not met, and is open in [the design's questions](README.md#what-has-to-be-tried-first).

With the plain look in the VM (M1), `mlemd` is ready 16 ms after it starts, draws the prompt 18 to 35 ms after the request, a mode-set included, and has 2,992 kB of private memory with the prompt on a 1080p output *(VM)*. Its binary is 769 KB.
