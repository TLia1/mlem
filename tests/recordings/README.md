# Recordings

What other programs really sent Mlem, byte for byte, for the tests and,
from M8, the fuzzers' first inputs. Each was made in the test VM by
`cargo xtask test`, which keeps every ask file it sees in
`target/vm/test/SCENARIO`.

| File | Made by | In which scenario |
| --- | --- | --- |
| `ask-passphrase` | systemd 262's `systemd-cryptsetup`, for the encrypted root | `unlock` |
| `ask-passphrase-again` | the same, after a wrong passphrase: `AcceptCached=0` | `wrong-passphrase` |
| `ask-timeout` | the same, with `rd.luks.options=timeout=8s`: `NotAfter=` is set | `timeout` |
| `ask-question` | `systemd-ask-password --id=mlem-vm:switch-root` in the real root | `switch-root` |

Two things in them surprised the parser *(VM)*:

- The socket's path has two slashes, `/run/systemd/ask-password//sck.…`.
- There is no `Keyring=` or `Credential=` line, which systemd's own agents
  never read either.

A recording of a TPM PIN or a recovery key's prompt waits for `swtpm` (M5).
Plymouth's protocol is recorded in M2.
