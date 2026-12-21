# Mlem's documentation

## Using Mlem

| To… | Read |
| --- | --- |
| Install Mlem, try it on a spare VT first, update it, or go back to Plymouth | [Installing](install.md) |
| Boot when the splash does not work, or find out what went wrong | [Troubleshooting](troubleshooting.md) |
| Change how it behaves: the theme, the keyboard, the handoff, shutdown | [Configuration](configuration.md) |
| Look up a command, or a key at the splash | [Commands and keys](commands.md) |
| Change how it looks, write a theme, or bring one over from Plymouth | [Themes](themes.md) |
| Check that Mlem works on a certain computer | [Hardware tests](hardware.md) |

## Working on Mlem

| To… | Read |
| --- | --- |
| Set up the workspace, run the VM, and find your way around the code that is to come | [Development](development/README.md) |
| See what is to be tested and how, and what the test VM is | [Testing](development/testing.md) |
| See what comes in which order, and what could go wrong | [Roadmap](development/roadmap.md) |
| Read the steps of each milestone, and what to watch out for | [Milestones](development/milestones.md) |
| See what the package installs, the units and the initramfs hooks | [Packaging](development/packaging.md) |

## How it works, and why

| Part | What it explains |
| --- | --- |
| [Overview](design/README.md) | Goals, the key decisions with what was rejected, the questions M0 has to answer |
| [Architecture](design/architecture.md) | The two processes, their messages, the state machine, the way across the switch to the real root |
| [The handoff](design/handoff.md) | From Catnip to Mrrp without a gap: the bridge frame, Catnip's variable, the rules, what Catnip and Mrrp have to change |
| [Unlocking](design/unlocking.md) | The password agent, the kinds of questions, what the theme sees, the secret |
| [Rendering](design/rendering.md) | Finding the screens, drawing a frame, the plain look, loading a theme, targets |
| [The theme system](design/themes.md) | Theme folders, the `@mlem` interface, parts, phases, entry and farewell, previewing, porting Plymouth themes |
| [Input](design/input.md) | The event loop, keyboards, the keymap, keys, the VT |
| [Compatibility with Plymouth](design/compatibility.md) | The socket, the `plymouth` command, units, systemd, the initramfs generators, display managers |
| [Settings, state and the bundle](design/configuration.md) | `mlem.toml`, when settings take effect, the bundle, what Mlem remembers |
| [Security](design/security.md) | The threat model, the secret, the renderer's sandbox, measured boot |
| [Robustness](design/robustness.md) | What happens when something fails, how a crash keeps the disk reachable, logs |
| [References](design/references.md) | Versions, manuals, prior art |

## Words used here

| Word | Meaning |
| --- | --- |
| `mlemd` | The root process: display, keyboard, passphrase, the sockets |
| Renderer | `mlem-renderer`, the process without rights that runs the theme |
| Bridge frame | What is on screen when Mlem starts, redrawn by Mlem pixel for pixel: a colour and at most one picture |
| Handoff frame | Catnip's last frame, which becomes Mlem's bridge frame |
| Plain look | What `mlemd` draws by itself when there is no renderer |
| Bundle | The one file in the initramfs with Mlem's settings, theme and keymap, made by `mlem bundle` |
| Lit output | A screen that shows a picture when Mlem finds it. It keeps its mode |
| Mode-set | A change of a screen's timing, which shows as a black moment |
| Switch to the real root | The end of the initramfs, when systemd makes the unlocked disk `/` |
| Password agent | A program that answers systemd's questions for passphrases |
| Catnip, Mrrp | The boot manager before Mlem, and the display manager after it |
| M0 to M8 | The [milestones](development/roadmap.md) on the way to 1.0 |
