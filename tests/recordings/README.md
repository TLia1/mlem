# Recordings

What other programs really sent Mlem, or Plymouth, byte for byte, for the
tests and the fuzzers' first inputs. The ask files were made in the test VM
by `cargo xtask test`, which keeps every ask file it sees in
`target/vm/test/SCENARIO`; the socket's by `cargo xtask record`.

| File | Made by | In which scenario |
| --- | --- | --- |
| `ask-passphrase` | systemd 262's `systemd-cryptsetup`, for the encrypted root | `unlock` |
| `ask-passphrase-again` | the same, after a wrong passphrase: `AcceptCached=0` | `wrong-passphrase` |
| `ask-timeout` | the same, with `rd.luks.options=timeout=8s`: `NotAfter=` is set | `timeout` |
| `ask-question` | `systemd-ask-password --id=mlem-vm:switch-root` in the real root | `switch-root` |
| `ask-recovery-key` | the real root's `systemd-cryptsetup`, for a disk sealed to a PCR value that is not there, with a recovery key and no passphrase: `AcceptCached=0` | `token` |

Two things in them surprised the parser *(VM)*:

- The socket's path has two slashes, `/run/systemd/ask-password//sck.…`.
- There is no `Keyring=` or `Credential=` line, which systemd's own agents
  never read either.

A recording of a TPM PIN or a recovery key's prompt waits for `swtpm` (M5).

## Plymouth's socket

`plymouth` is what systemd 262, the `plymouth` command and Plymouth 26 said
to each other on Plymouth's socket during one boot of the test VM, made by
`cargo xtask record` (docs/design/compatibility.md, "The socket"). The VM
boots with Plymouth's own mkinitcpio hook, and `plymouthd` in a network
namespace of its own, where its abstract socket is out of reach; the
recorder of `tests/vm/recorder` listens in its place and passes everything
on. In the real root, xtask runs every option of the `plymouth` command
once, and types the answers to its questions.

What it showed *(VM)*:

- PID 1 opens a connection for each service and mount it starts, sends
  `U`, and closes it without waiting for the answer. It sends nothing for
  targets, nor for the units it starts before Plymouth is there.
- A request without an argument is its type and a NUL, `P\0`. One with an
  argument is its type, `\x02`, the argument's length with its NUL, the
  argument and the NUL. `quit --retain-splash` is `Q\x02\x02\x01\0`, and
  `quit` alone `Q\x02\x01\0`: an argument of one byte, 1 or nothing.
- `update-root-fs --read-write` sends `S`, the same as `--sysinit`, and
  `update-root-fs --new-root-dir=/sysroot` sends `R`.
- `ask-for-password` and `ask-question` send `A` before asking and `a`
  after. With `--command`, the command asks for the cached passwords
  first, `c`, and Plymouth answers with all of them, `\x09`, a length of
  four bytes, little-endian, and the passwords each with a NUL: Plymouth
  keeps every passphrase typed during the boot. Mlem keeps none.
- An answer is `\x02`, the same kind of length, and the text without a NUL.
  Plymouth answers `\x05`, no answer, to a password request while it
  shows nothing.
- `plymouth --wait` sends nothing: it waits for the connection to end.
- `plymouth` alone prints its usage and succeeds; an unknown command
  prints the same, and fails with 1.
- agetty sends `P`, then `Q`, as it starts on the serial console.
- Plymouth 26 dumps core in `ply_logger_close_file` at
  `quit --retain-splash` after `deactivate`, which is what Mrrp does, and
  about 100 ms after a `show-splash` that follows a `hide-splash`. The
  recording therefore has no `show-splash` from the command, and no answer
  to the last `quit`: `plymouth-quit.service` and `plymouth-quit-wait.service`
  find nobody there, and the recorder keeps what they sent.
- Its own `deactivate`, `reactivate` and `reload` are answered at once,
  `hide-splash` and `show-splash` after about 100 ms.
