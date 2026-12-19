# Roadmap

Nine milestones lead from an empty workspace to 1.0. Each one ends in something you can use, and its gate is the definition of done. Mlem unlocks a disk from M1 and replaces Plymouth on the laptop at M7.

**M0, M1 and M2 are done in the VM**: the workspace, the test VM, the camera, the monitor, CI, and the answers to the [questions](../design/README.md#what-has-to-be-tried-first) that the design depends on; then `mlemd` with its plain look, which unlocks the VM's root with no text on the screen; then Mlem in Plymouth's place, with Plymouth's socket and command, the settings, the hook, the units, and Mrrp following it unchanged. All fifteen scenarios of M1 and M2 pass. The laptop's answers, for its own drivers, are still to come, and Mlem has not run there yet; neither GDM nor SDDM has been tried, since neither is installed where the VM runs. M3 is next. [Milestones](milestones.md) has the steps of each one.

| Milestone | Scope | Gate |
| --- | --- | --- |
| M0 · Foundations and the questions | Workspace, CI, the test VM with OVMF, Catnip and LUKS, the camera, the prototypes | `cargo xtask vm --shell` gives a root prompt after a passphrase typed at systemd's console; every question has an answer in the design |
| M1 · A prompt that unlocks | `mlemd` with the plain look: KMS without a mode-set, keyboards, the password agent, the switch to the real root, giving the console back | The VM's root is unlocked through Mlem, with no text on the screen; `kill-core` passes |
| M2 · Plymouth's place | Plymouth's socket and command, the units, settings, the bundle, the mkinitcpio hook and the dracut module | Plymouth uninstalled in the VM, and Mrrp, systemd, GDM and SDDM do not notice |
| M3 · The handoff chain | The bridge frame, `CatnipHandoff` with a branch of Catnip, the BGRT, `simpledrm` to the real driver, `CLOSEFB`, the handoff record, the monitor in the VM | `hundred-boots` from OVMF's logo to Mrrp's login screen with no gap; on the laptop, a film with no black frame after the firmware's logo |
| M4 · Themes | The renderer and its sandbox, the Slint loader, `@mlem`, the parts, sequences, options, the preview, golden images | The default theme and two more; `kill-renderer` passes with a theme; a theme writer needs no reboot |
| M5 · The whole boot | Progress from earlier boots, the details view, messages, more disks, the shutdown and update phases, `mlem-save` | `update`, `reboot` and `two-disks` pass |
| M6 · Customisation | `extends`, `mlem import-plymouth`, translations, `mlem try`, theme packs with Catnip and Mrrp, `Mrrp.splash` in a branch of Mrrp | Penumbra's look runs from Catnip through Mlem into Mrrp; a two-step theme from Arch's repositories converts and runs |
| **M7 · Daily driver** | Package, `mlem doctor`, `mlem log`, hardware checklist | **Mlem is the laptop's only boot splash for two weeks** |
| **M8 · Hardening and 1.0** | seccomp, review of the root part, fuzzing of every parser, other distributions, aarch64 | **1.0 release; every machine in the test list passes the checklist** |

Unlocking (M1) comes first because it is the one thing Mlem must never get wrong, and the plain look is what everything later falls back to. The handoff (M3) comes before themes (M4) on purpose, as in Mrrp: it is the hardest part, and the most expensive to change later.

## Risks

The largest risk is that the seamless chain depends on drivers. The VM's virtual GPUs say little about i915, amdgpu and NVIDIA, so M3 has its gate on the laptop, and M0 asks the driver questions on the laptop's spare VT as well as in the VM.

| Risk | Effect | Mitigation |
| --- | --- | --- |
| A driver sets a mode when it takes over from `simpledrm` | One black moment on that hardware | Listed honestly; nothing Mlem does makes it worse |
| Locking yourself out of your own disk during development | No boot | The VM first; then the laptop with systemd's console agent always beside Mlem; `mlem.enable=0` from Catnip's editor; Plymouth stays installed until M7 |
| The switch to the real root does not carry `mlemd` as planned | No splash after the switch, or a second one | M0 answers it before M1 is written; Plymouth's `update-root-fs` way is the fallback |
| Slint in the initramfs is too large or too slow | A larger initramfs, a later first frame | The bridge frame hides the start; `cargo xtask size` from M4; themes compiled when the bundle is made, if needed |
| Catnip and Mrrp change in ways that break the contract | Gaps at either end | The contract is written down in [The handoff](../design/handoff.md#what-has-to-change-in-catnip-and-mrrp), the variable has a version, and the scenarios boot both |
| systemd changes how it talks to Plymouth | Status or messages missing | Recordings per systemd version; the agent, the part that matters, uses a documented interface |
| A passphrase typed with the wrong layout | Unlocking fails | The layout from the same file as Mrrp, shown in the prompt; `mlem doctor` compares it with the console's keymap |
| The theme engine keeps growing | 1.0 never ships | The interface and the parts are fixed for 1.0; new parts come after |
