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

A file that is not owned by root, or is larger than 16 KiB, is ignored. `/run/systemd/ask-password` belongs to root, so neither should happen. A socket outside that folder is ignored too: the answer goes nowhere else. systemd 262 writes the path with two slashes, `/run/systemd/ask-password//sck.…`, and Mlem takes any number *(VM)*. The requests it really writes are in `tests/recordings`.

When a request disappears, because another agent answered it, or it expired, or the disk was unlocked another way, the prompt goes away.

## Kinds of questions

| Kind | When | What the theme shows |
| --- | --- | --- |
| Passphrase | A LUKS key slot with a passphrase | The disk's name and a field |
| Recovery key | A systemd recovery key, after a token failed | The same, with a hint about the key's format |
| PIN | A TPM2 or FIDO2 token that wants one | A shorter field |
| Touch | A FIDO2 token that wants to be touched | A prompt without a field. It comes as a Plymouth message, not as a request, and goes with the empty message that follows |
| Question | Anything else with `Echo` set | A field that shows what is typed |

The kind is read from `Id` and `Message`, since systemd-cryptsetup words them differently for each. M1 recorded the passphrase's requests in the test VM, and M5 the recovery key's, with `swtpm` (`token`); the tests replay them. The PIN's wording is still taken from systemd 262's source. A request of an unknown kind is shown as a passphrase: that is never wrong, only less helpful.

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

This is the renderer's message, from M4. The plain look draws from the state machine's own view, `mlem_core::PromptView`, which has `echo` and `checking` where this has `shown`, and keeps `NotAfter` as systemd wrote it; `mlemd` makes the message from it.

`length` is what a field needs to draw its dots. A theme that wants no hint at all sets `unlock.feedback = "none"` in its defaults, or the user does in `mlem.toml`, and then `length` is only ever 0 or 1: whether anything has been typed. Mlem itself decides this, so the setting holds for every theme.

## The secret

- What is typed goes into one buffer in `mlemd`, of a fixed size (1 KiB), locked into memory with `mlock` and wiped when the answer has been sent, when the request goes away, and when `mlemd` exits.
- It is never logged, never part of a message to the renderer, and never in a core dump: `mlemd` is not dumpable.
- The answer is sent to the request's socket and nowhere else. Mlem keeps no copy and no cache. systemd-cryptsetup has a cache of its own in the kernel's keyring, which is how one passphrase unlocks several disks.
- Keys typed while no request is open are not kept. A passphrase typed ahead would land in a buffer with nothing to tell it from anything else typed during the boot.
- Enter in an empty field sends nothing. An empty passphrase is never right, and systemd-cryptsetup would count it as a try.
- What is typed stays while the VT is switched away and back: it is the same prompt. It is wiped when the prompt goes, whatever the reason.

## Several disks

Requests are shown one at a time, the oldest first, and `waiting` says how many are behind it. With the same passphrase for every disk, systemd-cryptsetup tries the cached one before it asks, and the others never reach Mlem.

What M5 found, with three more disks in the real root's `crypttab` *(VM)*:

- **The root's passphrase opens a disk that has it without asking.** systemd-cryptsetup in the initramfs keeps what was typed in the kernel's keyring for 150 s, and the real root's tries it first: the disk `same` never reached Mlem.
- **Two disks with another passphrase ask at once**, 420 ms apart, 1.2 s after the switch. Mlem shows the older, with `waiting` at 1, and the other once it is answered.
- **A request that is already open does not take a passphrase from the keyring.** The two disks had the same one, and it had to be typed twice: systemd adds what was typed to the keyring after the first answer, but the second request was waiting by then.

What M5 found with a TPM, `swtpm`, and two disks sealed to it *(VM)*:

- **A disk the TPM opens makes no request**: Mlem sees nothing of it, and the splash goes on as before.
- **A disk whose PCR does not match asks for its recovery key** once it has nothing else: "Please enter recovery key for disk moved:", with `AcceptCached=0`, since the root's passphrase in the keyring was tried first. The theme shows it as a recovery key.
- **The request goes as soon as the key is given**, before the disk is open: the "Checking…" below covers that time.

A wrong passphrase makes systemd-cryptsetup ask again, with a new request with the same `Id` and `AcceptCached=0` *(VM)*. Mlem counts these per `Id`, and the theme can say "wrong passphrase, try again" from `failed`. The delay between tries is systemd's and cryptsetup's.

Meanwhile the answered request is gone, and the prompt says "Checking…" rather than vanish and come back. It does so until the process that asked (`PID`) asks again, as systemd-cryptsetup does after a wrong passphrase, or ends, as it does once the disk is open: 190 ms after a right answer, and 340 ms before asking again after a wrong one, in the VM's cheap key slots *(VM)*. On a real machine cryptsetup spends about 2 s on each key slot it tries, which no fixed delay would cover. Mlem watches the process with a pidfd. A request that names no process keeps "Checking…" for 3 s, and none keeps it for more than 30 s.

## The console agent beside it

Mlem does not switch systemd's console agent off. Both watch the same folder, and both may answer. On the screen, the console agent writes to a VT that Mlem holds in graphics mode, so nothing of it is seen, and it gets no keys, because the keyboard is grabbed. On a serial console it asks as it always does, which keeps headless machines and virtual machines with a serial line working. systemd 262 asks on every console at once, tty1 and the serial line alike *(VM)*.

"Nothing of it is seen" holds only on a card that Mlem has opened and is master of. The console agent's first line makes `fbcon` take the console over, and on a card that nobody is master of, `fbcon` draws it, graphics mode or not *(VM)*. Mlem therefore opens a new card as soon as its uevent comes, and tries again every 10 ms for as long as the driver answers `ENODEV`, which `virtio-gpu` does for a few milliseconds after its uevent *(VM)*.

This is also the safety net. If `mlemd` dies, the grab ends with it, the unit's `ExecStopPost=` puts the VT back in text mode, and the console agent's question is there, readable, with the keyboard working. See [Robustness](robustness.md).

That is why Mlem does not create `/run/plymouth/pid`. systemd's console agent stays away when that file exists, as it should with Plymouth, which then answers on its behalf through `systemd-tty-ask-password-agent --plymouth`.

## Keyboard layout

A passphrase typed with the wrong layout is the most common reason it is refused. Mlem uses the layout of `XKBLAYOUT`, `XKBVARIANT` and `XKBOPTIONS` in `/etc/vconsole.conf`, the same as Mrrp's login screen, so a passphrase types the same in both. With more than one layout, the active one is part of the prompt, and the switch is the one `XKBOPTIONS` names. [Input](input.md) has the details.

The kernel's own keymap, `KEYMAP=` in the same file, is only used by the console agent. If the two describe different layouts, the passphrase typed at Mlem and the one typed at the console are not the same keys. `mlem doctor` warns about that.

What M7 built. `mlem doctor` compiles both with xkbcommon, the console's keymap through systemd's own table (`/usr/share/systemd/kbd-model-map`), and compares what each key types, with and without Shift and AltGr. A difference without AltGr is a problem, one only with AltGr a note, and it names up to three keys and the `KEYMAP` that systemd's table gives for Mlem's layout. On the laptop, `KEYMAP=fr` with `fr(latin9)` differs on one key: `œ` at Mlem and `²` at the console *(laptop)*.
