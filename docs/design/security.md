# Security

Mlem runs as root, before the disks are unlocked, and sees the passphrase that protects them. The part that does is small and reads almost nothing complicated. Everything complicated, Slint, the theme, fonts and pictures, runs in a process that never sees a key and has no rights worth stealing.

## Threat model

| Who | Could try to | What stops it |
| --- | --- | --- |
| Someone at the keyboard | Get a shell, or past the prompt | Mlem starts nothing. The prompt only answers systemd, and systemd decides what a wrong passphrase means |
| Someone who can write the ESP but not sign anything (an "evil maid") | Make the root process that holds the passphrase decode a hostile file | Mlem reads nothing from the ESP. Catnip's variable is 72 bytes of numbers and a hash; a picture is only drawn if the initramfs has the same file |
| The same person | Change the look so that a fake prompt asks for the passphrase later | Out of Mlem's reach. Secure Boot with a signed initramfs or UKI stops a changed Mlem; Catnip's TPM measurements stop a changed command line |
| A hostile or broken theme | Read the passphrase, send it away, show it | The theme gets the number of characters only. The renderer has no files, sockets or devices to send anything with |
| A renderer taken over through a broken font or picture | Become root, or talk to systemd | It runs as a user of its own, in a sandbox, and its messages are typed and limited in size. It can draw, nothing else |
| A local user, after the boot | Talk to Mlem's sockets | Plymouth's socket and the control socket answer only root |
| Someone who reads the disk later | Find the passphrase in swap or a core dump | Locked memory, wiped, and no core dump |

## The secret

[Unlocking](unlocking.md#the-secret) describes where the passphrase lives and for how long. In short: one locked buffer in `mlemd`, wiped after use, never logged, never sent to the renderer, and never cached.

The message type that carries state to the renderer has no field that could hold it, so a mistake would have to change a type, not just a line, and a test checks that no message to the renderer changes when only the characters typed, and not their number, change.

## The renderer's sandbox

The renderer opens what it needs, then gives up the rest, before it reads the theme's first file:

1. It is started with no descriptors but the socket to `mlemd`, the bundle and its memory files, and with `PR_SET_NO_NEW_PRIVS`.
2. It enters a mount namespace of its own, mounts a small `tmpfs`, unpacks the theme there, and makes the mount read-only.
3. It changes to a user and group ID of its own, which need no entry in `/etc/passwd`, and checks that it cannot change back.
4. **landlock** allows reading the theme's folder and nothing else, no TCP, no abstract sockets, and no signals to other programs.
5. **seccomp** allows a short list of system calls: memory, time, the socket it has, reading files, `futex`, `exit`. No `socket`, no `execve`, no `mount`. All else fails with `ENOSYS`, so that a library that tries something new falls back instead of crashing, and the kernel logs each refusal.

Everything the theme needs is in its folder or comes over the socket, so the list can be this short. It is short enough to be read in full in `crates/mlem-renderer/src/sandbox.rs`.

As M4 built it:

- The renderer starts with the socket as descriptor 3 and the bundle as 4. The memory files come later, over the socket. It dies with `mlemd` (`PR_SET_PDEATHSIG`), and ignores `SIGTERM` and `SIGHUP`: just before the switch to the real root, systemd sends them to every process but root's, and the renderer is no longer root *(VM)*.
- The `tmpfs` goes over `/run`, which every initramfs has, and the theme is unpacked to `/run/themes/NAME`, at most 48 MiB. The bundle's descriptor is closed before the mount is made read-only.
- Its user and group are 61874. Run by anybody but root, as in the tests and the previewer, it gets a user namespace instead and keeps its user.
- Landlock comes before the theme is read, the list of system calls after the theme is compiled and before its first frame.

| Decision | Why | Rejected |
| --- | --- | --- |
| `openat` stays on the list; landlock decides which files | Slint reads a picture when it is first drawn, after the list is in force. Landlock allows only the theme's folder, read-only | Every picture read before the list, which costs memory for pictures never shown |
| The theme is unpacked from the bundle, not read where it lies | Landlock did not match files on the VM's `9p` mount *(VM)*; a `tmpfs` of its own is the same everywhere | Landlock rules for the initramfs's own files |
| A refusal returns `ENOSYS` and is logged by the kernel | A library that tries something new falls back instead of crashing. The default theme makes one refusal at its start, a `prctl` *(VM)* | `SIGSYS`, which kills the renderer |

## mlemd

`mlemd` cannot be sandboxed as tightly: it opens new GPUs and keyboards as they appear, and answers sockets that systemd names. What keeps it safe is what it reads:

| Input | From | Handled as |
| --- | --- | --- |
| The bundle | `mlem bundle`, as root, inside a signed initramfs or UKI | Trusted, and still checked: version, sizes, the index's bounds |
| `CatnipHandoff` | The boot loader | 72 bytes or ignored; the rectangle must lie inside the mode |
| The BGRT image | The firmware | A BMP of limited size, decoded with bounds checks, and fuzzed |
| Password requests | systemd, in a folder only root can write | Only root-owned files up to 16 KiB; fuzzed |
| Plymouth's socket | Any local process | Only root's connections; requests up to 4 KiB; fuzzed |
| Uevents | The kernel | Only messages from the kernel itself (sender 0) |
| Keys | evdev | Turned into edits of the passphrase, nothing else |

Pictures of the theme are never decoded in `mlemd`. The plain look draws with its embedded font, and the bridge frame's picture, if not the BGRT's, comes prepared from the bundle.

## Measured boot

Mlem is part of the initramfs. With Catnip, the kernel measures the initramfs that Catnip hands it into PCR 9, so a new theme, a new setting or a new Mlem changes PCR 9, as every rebuilt initramfs does. Disks should not be sealed to PCR 9. Catnip's [TPM measurements](https://github.com/tlia1/catnip/blob/main/docs/secure-boot.md#tpm-measurements) put the command line in PCR 12, and PCR 7 holds the Secure Boot state; neither changes with the look.

`mlem.theme=` on the command line changes PCR 12, which Catnip measures. A disk sealed to PCR 12 then asks for its passphrase, which is the point of sealing to it.

Under Secure Boot with a UKI, the bundle is inside the signed image. Without one, the initramfs on the ESP is not signed, and Mlem is as trustworthy as everything else in it.

## Hygiene

- `mlemd` is not dumpable, and its memory with the passphrase is locked.
- Neither process ever logs a key, a typed character, or the length of a passphrase.
- Every parser of foreign input (the variable, BMP, password requests, Plymouth's requests, the bundle, `mlem.toml`) has a fuzz target from M1 or M2 on.
- File descriptors are always `OwnedFd` or `BorrowedFd`, and every one has close-on-exec. A descriptor that leaked into the renderer would be a way out of its sandbox.
