# Unlocking

Asking for a passphrase is the one thing a boot splash must never get wrong. Mlem is a systemd password agent of its own: it sees each request as systemd writes it, shows it through the theme, keeps what is typed to itself, and answers.

## How systemd asks

systemd-cryptsetup, and anything else that uses `systemd-ask-password`, writes a request as a file `ask.XXXX` in `/run/systemd/ask-password` and waits on a socket for the answer. Every agent that runs may answer, and the first answer counts. The format is in systemd's [password agents](https://systemd.io/PASSWORD_AGENTS/) document. What Mlem reads from it:

| Key | Used for |
| --- | --- |
| `Socket` | Where the answer goes: a datagram of `+` and the passphrase, or `-` to give up |
| `Message` | The question, as systemd words it, for example `Please enter passphrase for disk root:` |
| `Id` | Who asks and for what: `cryptsetup:/dev/nvme0n1p2` names the disk, and the kind of question |
| `Echo` | Whether what is typed may be shown. Never true for a passphrase |
| `NotAfter` | When the question expires |
| `AcceptCached` | Whether systemd will take a passphrase from its cache instead. It tries that itself, before asking |
| `PID` | The process that asks, for the log |

A file that is not owned by root, or is larger than 16 KiB, is ignored. `/run/systemd/ask-password` belongs to root, so neither should happen.

When a request disappears, because another agent answered it, or it expired, or the disk was unlocked another way, the prompt goes away.

## Kinds of questions

| Kind | When | What the theme shows |
| --- | --- | --- |
| Passphrase | A LUKS key slot with a passphrase | The disk's name and a field |
| Recovery key | A systemd recovery key, after a token failed | The same, with a hint about the key's format |
| PIN | A TPM2 or FIDO2 token that wants one | A shorter field |
| Touch | A FIDO2 token that wants to be touched | A message, without a field. It comes as a Plymouth message, not as a request |
| Question | Anything else with `Echo` set | A field that shows what is typed |

The kind is read from `Id` and `Message`, since systemd-cryptsetup words them differently for each. M1 records the requests that systemd 262 makes for each kind, in the test VM with `swtpm` and a simulated FIDO2 token, and the tests replay them. A request of an unknown kind is shown as a passphrase: that is never wrong, only less helpful.

## What the theme sees

```rust
/// What the renderer is told about the prompt. There is no field for what was typed.
pub struct PromptView {
    pub kind: PromptKind,
    pub message: String,     // systemd's question
    pub target: String,      // the disk's name in crypttab, when Id names one
    pub length: u32,         // characters typed so far
    pub shown: String,       // what was typed, only for a Question with Echo; empty otherwise
    pub failed: u32,         // wrong answers to this disk so far
    pub caps_lock: bool,
    pub layout: String,      // "fr", when more than one layout is loaded
    pub expires: Option<u64>, // ms until NotAfter
    pub waiting: u32,        // other requests behind this one
}
```

`length` is what a field needs to draw its dots. A theme that wants no hint at all sets `unlock.feedback = "none"` in its defaults, or the user does in `mlem.toml`, and then `length` is only ever 0 or 1: whether anything has been typed. Mlem itself decides this, so the setting holds for every theme.

## The secret

- What is typed goes into one buffer in `mlemd`, of a fixed size (1 KiB), locked into memory with `mlock` and wiped when the answer has been sent, when the request goes away, and when `mlemd` exits.
- It is never logged, never part of a message to the renderer, and never in a core dump: `mlemd` is not dumpable.
- The answer is sent to the request's socket and nowhere else. Mlem keeps no copy and no cache. systemd-cryptsetup has a cache of its own in the kernel's keyring, which is how one passphrase unlocks several disks.
- Keys typed while no request is open are not kept. A passphrase typed ahead would land in a buffer with nothing to tell it from anything else typed during the boot.

## Several disks

Requests are shown one at a time, the oldest first, and `waiting` says how many are behind it. With the same passphrase for every disk, systemd-cryptsetup tries the cached one before it asks, and the others never reach Mlem.

A wrong passphrase makes systemd-cryptsetup ask again, with a new request with the same `Id`. Mlem counts these per `Id`, and the theme can say "wrong passphrase, try again" from `failed`. The delay between tries is systemd's and cryptsetup's.

## The console agent beside it

Mlem does not switch systemd's console agent off. Both watch the same folder, and both may answer. On the screen, the console agent writes to a VT that Mlem holds in graphics mode, so nothing of it is seen, and it gets no keys, because the keyboard is grabbed. On a serial console it asks as it always does, which keeps headless machines and virtual machines with a serial line working.

This is also the safety net. If `mlemd` dies, the grab ends with it, the unit's `ExecStopPost=` puts the VT back in text mode, and the console agent's question is there, readable, with the keyboard working. See [Robustness](robustness.md).

That is why Mlem does not create `/run/plymouth/pid`. systemd's console agent stays away when that file exists, as it should with Plymouth, which then answers on its behalf through `systemd-tty-ask-password-agent --plymouth`.

## Keyboard layout

A passphrase typed with the wrong layout is the most common reason it is refused. Mlem uses the layout of `XKBLAYOUT`, `XKBVARIANT` and `XKBOPTIONS` in `/etc/vconsole.conf`, the same as Mrrp's login screen, so a passphrase types the same in both. With more than one layout, the active one is part of the prompt, and the switch is the one `XKBOPTIONS` names. [Input](input.md) has the details.

The kernel's own keymap, `KEYMAP=` in the same file, is only used by the console agent. If the two describe different layouts, the passphrase typed at Mlem and the one typed at the console are not the same keys. `mlem doctor` warns about that.
