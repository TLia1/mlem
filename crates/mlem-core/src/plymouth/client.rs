//! The `plymouth` command (docs/design/compatibility.md, "The `plymouth`
//! command"): its options, what each sends, and what it makes of the
//! answer. `mlem` and `mlemd` run it when they are called `plymouth`; they
//! give it the socket and the processes through [`Io`], so that all of it
//! runs in tests.
//!
//! It sends the same bytes as Plymouth 26's command for the same options
//! (`tests/recordings/plymouth`), with one difference: with `--command`,
//! `ask-for-password` does not first ask for the cached passwords, `c`,
//! because Mlem keeps none.

use std::io::{self, Read, Write};

use zeroize::Zeroizing;

use super::{Answer, MAX_ARGUMENT, Mode, Request, decode_answer};

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invocation {
    /// Print the usage. Plymouth succeeds with no command at all, and fails
    /// with 1 after a mistake, having printed the same.
    Usage {
        status: u8,
        problem: Option<String>,
    },
    Run(Run),
}

/// The commands, in the order given, and whether to wait for the daemon to
/// end after them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Run {
    pub steps: Vec<Step>,
    pub wait: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Send it; it succeeds when the answer is ACK.
    Send(Request),
    /// `ask-for-password` or `ask-question`: the answer is printed, or
    /// given to a command on its standard input, which may fail and ask
    /// again, `tries` times in all.
    Ask { question: bool, prompt: String, command: Option<String>, tries: u32, pause: bool },
}

/// Who the command talks to, and what it starts.
pub trait Io {
    type Stream: Read + Write;
    /// A connection to the daemon's socket.
    fn connect(&mut self) -> io::Result<Self::Stream>;
    /// Runs `command` with `/bin/sh -c`, with `input` on its standard input;
    /// whether it succeeded.
    fn run(&mut self, command: &str, input: &[u8]) -> bool;
    /// Writes to standard output.
    fn print(&mut self, bytes: &[u8]);
}

/// Plymouth's usage, as `plymouth --help` prints it, with what Mlem does not do left out.
pub const USAGE: &str = "\
Splash control client (Mlem)
USAGE: plymouth [OPTION...] [COMMAND [OPTION...]...]

Options:
  --help                         This help message
  --newroot=<string>             Tell boot daemon that new root filesystem is mounted
  --quit                         Tell boot daemon to quit
  --ping                         Check if boot daemon is running
  --has-active-vt                Check if boot daemon has an active vt
  --sysinit                      Tell boot daemon root filesystem is mounted read-write
  --show-splash                  Show splash screen
  --hide-splash                  Hide splash screen
  --ask-for-password             Ask user for password
  --ignore-keystroke=<string>    Remove sensitivity to a keystroke
  --update=<string>              Tell boot daemon an update about boot progress
  --details                      Tell boot daemon there were errors during boot
  --wait                         Wait for boot daemon to quit

Available commands:
  change-mode        Change the operation mode
  system-update      Tell the daemon about updates progress
  update             Tell daemon about boot status changes
  update-root-fs     Tell daemon about root filesystem changes
  show-splash        Tell daemon to show splash screen
  hide-splash        Tell daemon to hide splash screen
  ask-for-password   Ask user for password
  ask-question       Ask user a question
  display-message    Display a message
  hide-message       Hide a message
  watch-keystroke    Become sensitive to a keystroke
  ignore-keystroke   Remove sensitivity to a keystroke
  pause-progress     Pause boot progress bar
  unpause-progress   Unpause boot progress bar
  report-error       Tell boot daemon there were errors during boot
  deactivate         Tell boot daemon to deactivate
  reactivate         Tell boot daemon to reactivate
  quit               Tell boot daemon to quit
  reload             Tell the daemon to reload the theme

Options for change-mode command:
  --boot-up             Starting the system up
  --shutdown            Shutting the system down
  --reboot              Rebooting the system
  --updates             Applying updates
  --system-upgrade      Upgrading the OS to a new version
  --firmware-upgrade    Upgrading firmware to a new version
  --system-reset        Resetting the OS and erasing all user data

Options for system-update command:
  --progress=<integer>    The percentage progress of the updates

Options for update command:
  --status=<string>    Tell daemon the current boot status

Options for update-root-fs command:
  --new-root-dir=<string>    Root filesystem is about to change
  --read-write               Root filesystem is no longer read-only

Options for ask-for-password command:
  --command=<string>             Command to send password to via standard input
  --prompt=<string>              Message to display when asking for password
  --number-of-tries=<integer>    Number of times to ask before giving up (requires --command)
  --dont-pause-progress          Don't pause boot progress bar while asking

Options for ask-question command:
  --command=<string>       Command to send the answer to via standard input
  --prompt=<string>        Message to display when asking the question
  --dont-pause-progress    Don't pause boot progress bar while asking

Options for display-message command:
  --text=<string>    The message text

Options for hide-message command:
  --text=<string>    The message text

Options for watch-keystroke command:
  --command=<string>    Command to send keystroke to via standard input
  --keys=<string>       Keys to become sensitive to

Options for ignore-keystroke command:
  --keys=<string>    Keys to remove sensitivity to

Options for quit command:
  --retain-splash    Don't explicitly hide boot splash on exit
";

/// One `--name` or `--name=value`, or a word.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Word {
    Flag(String),
    Valued(String, String),
    Command(String),
}

fn words(arguments: &[String]) -> Vec<Word> {
    let mut words = Vec::new();
    let mut i = 0;
    while i < arguments.len() {
        let argument = &arguments[i];
        i += 1;
        let Some(option) = argument.strip_prefix("--") else {
            words.push(Word::Command(argument.clone()));
            continue;
        };
        match option.split_once('=') {
            Some((name, value)) => words.push(Word::Valued(name.to_owned(), value.to_owned())),
            // `--prompt text` is `--prompt=text` for the options that take a value.
            None if takes_value(option) && i < arguments.len() => {
                words.push(Word::Valued(option.to_owned(), arguments[i].clone()));
                i += 1;
            }
            None => words.push(Word::Flag(option.to_owned())),
        }
    }
    words
}

fn takes_value(option: &str) -> bool {
    matches!(
        option,
        "newroot"
            | "ignore-keystroke"
            | "update"
            | "progress"
            | "status"
            | "new-root-dir"
            | "command"
            | "prompt"
            | "number-of-tries"
            | "text"
            | "keys"
    )
}

/// Reads the command line, without the program's name.
pub fn parse(arguments: &[String]) -> Invocation {
    let words = words(arguments);
    if words.is_empty() {
        return Invocation::Usage { status: 0, problem: None };
    }
    let mut run = Run::default();
    let mut i = 0;
    while i < words.len() {
        let word = &words[i];
        i += 1;
        // A command's own options are the options that follow it.
        let mut options = Vec::new();
        if let Word::Command(_) = word {
            while let Some(option @ (Word::Flag(_) | Word::Valued(..))) = words.get(i) {
                options.push(option.clone());
                i += 1;
            }
        }
        let step = match word {
            Word::Flag(flag) if flag == "help" => return Invocation::Usage { status: 0, problem: None },
            Word::Flag(flag) if flag == "wait" => {
                run.wait = true;
                continue;
            }
            Word::Flag(flag) => global_flag(flag),
            Word::Valued(name, value) => global_valued(name, value),
            Word::Command(command) => command_step(command, &options),
        };
        match step {
            Ok(step) => run.steps.push(step),
            Err(problem) => return Invocation::Usage { status: 1, problem: Some(problem) },
        }
    }
    Invocation::Run(run)
}

fn global_flag(flag: &str) -> Result<Step, String> {
    Ok(Step::Send(match flag {
        "ping" => Request::Ping,
        "has-active-vt" => Request::HasActiveVt,
        "sysinit" => Request::SystemInitialized,
        "quit" => Request::Quit { retain: false },
        "show-splash" => Request::ShowSplash,
        "hide-splash" => Request::HideSplash,
        "details" => Request::Error,
        "ask-for-password" => return Ok(ask(false, &[])),
        "debug" => {
            return Err("--debug is Plymouth's: Mlem logs with mlem.debug=1 on the kernel's command line".to_owned());
        }
        "get-splash-plugin-path" => return Err("Mlem has no splash plugins".to_owned()),
        other => return Err(format!("there is no option --{other}")),
    }))
}

fn global_valued(name: &str, value: &str) -> Result<Step, String> {
    Ok(Step::Send(match name {
        "newroot" => Request::NewRoot(value.to_owned()),
        "update" => Request::Update(value.to_owned()),
        "ignore-keystroke" => Request::KeystrokeRemove(value.to_owned()),
        other => return Err(format!("there is no option --{other}")),
    }))
}

fn command_step(command: &str, options: &[Word]) -> Result<Step, String> {
    let flag = |name: &str| options.iter().any(|option| *option == Word::Flag(name.to_owned()));
    let valued = |name: &str| {
        options.iter().rev().find_map(|option| match option {
            Word::Valued(key, value) if key == name => Some(value.clone()),
            _ => None,
        })
    };
    let known: &[&str] = match command {
        "change-mode" => {
            &["boot-up", "shutdown", "reboot", "updates", "system-upgrade", "firmware-upgrade", "system-reset"]
        }
        "system-update" => &["progress"],
        "update" => &["status"],
        "update-root-fs" => &["new-root-dir", "read-write"],
        "ask-for-password" => &["command", "prompt", "number-of-tries", "dont-pause-progress"],
        "ask-question" => &["command", "prompt", "dont-pause-progress"],
        "display-message" | "message" | "hide-message" => &["text"],
        "watch-keystroke" => &["command", "keys"],
        "ignore-keystroke" => &["keys"],
        "quit" => &["retain-splash"],
        _ => &[],
    };
    for option in options {
        let (Word::Flag(name) | Word::Valued(name, _)) = option else { continue };
        if !known.contains(&name.as_str()) {
            return Err(format!("{command} has no option --{name}"));
        }
    }
    let send = |request| Ok(Step::Send(request));
    match command {
        "change-mode" => {
            let mode = known.iter().find(|name| flag(name)).map(|name| Mode::from_name(name));
            send(Request::ChangeMode(mode.ok_or("change-mode needs one of its options")?))
        }
        "system-update" => {
            let progress = valued("progress").ok_or("system-update needs --progress")?;
            let progress = progress.trim().parse::<u32>().map_err(|_| format!("{progress:?} is not a number"))?;
            send(Request::SystemUpdate(progress.min(100)))
        }
        "update" => send(Request::Update(valued("status").ok_or("update needs --status")?)),
        "update-root-fs" => match (valued("new-root-dir"), flag("read-write")) {
            (Some(dir), _) => send(Request::NewRoot(dir)),
            (None, true) => send(Request::SystemInitialized),
            (None, false) => Err("update-root-fs needs --new-root-dir or --read-write".to_owned()),
        },
        "show-splash" => send(Request::ShowSplash),
        "hide-splash" => send(Request::HideSplash),
        "ask-for-password" | "ask-question" => Ok(ask(command == "ask-question", options)),
        "display-message" | "message" => send(Request::ShowMessage(valued("text").unwrap_or_default())),
        "hide-message" => send(Request::HideMessage(valued("text").unwrap_or_default())),
        "watch-keystroke" => send(Request::Keystroke(valued("keys").unwrap_or_default())),
        "ignore-keystroke" => send(Request::KeystrokeRemove(valued("keys").unwrap_or_default())),
        "pause-progress" => send(Request::PauseProgress),
        "unpause-progress" => send(Request::UnpauseProgress),
        "report-error" => send(Request::Error),
        "deactivate" => send(Request::Deactivate),
        "reactivate" => send(Request::Reactivate),
        "quit" => send(Request::Quit { retain: flag("retain-splash") }),
        "reload" => send(Request::Reload),
        other => Err(format!("there is no command {other}")),
    }
}

fn ask(question: bool, options: &[Word]) -> Step {
    let value = |name: &str| {
        options.iter().rev().find_map(|option| match option {
            Word::Valued(key, value) if key == name => Some(value.clone()),
            _ => None,
        })
    };
    let command = value("command");
    // Without a command there is nothing to try again with.
    let tries = match &command {
        Some(_) => value("number-of-tries").and_then(|tries| tries.parse().ok()).unwrap_or(3).max(1),
        None => 1,
    };
    let pause = !options.contains(&Word::Flag("dont-pause-progress".to_owned()));
    Step::Ask { question, prompt: value("prompt").unwrap_or_default(), command, tries, pause }
}

/// Runs what was asked for; the exit status. Every step needs the daemon:
/// without one, the status is 1, and nothing is printed, as with Plymouth.
/// `--wait` alone succeeds when there is nothing to wait for.
pub fn run(invocation: &Run, io: &mut impl Io) -> u8 {
    for step in &invocation.steps {
        let Ok(mut stream) = io.connect() else { return 1 };
        let done = match step {
            Step::Send(request) => send(&mut stream, request).is_ok_and(|answer| answer == Answer::Ack),
            Step::Ask { question, prompt, command, tries, pause } => {
                ask_with(&mut stream, io, *question, prompt, command.as_deref(), *tries, *pause)
            }
        };
        if !done {
            return 1;
        }
    }
    if invocation.wait {
        // The daemon ends the connection when it ends.
        let Ok(mut stream) = io.connect() else { return 0 };
        let mut buffer = [0; 64];
        while stream.read(&mut buffer).is_ok_and(|len| len > 0) {}
    }
    0
}

fn ask_with(
    stream: &mut impl ReadWrite,
    io: &mut impl Io,
    question: bool,
    prompt: &str,
    command: Option<&str>,
    tries: u32,
    pause: bool,
) -> bool {
    if pause && send(stream, &Request::PauseProgress).is_err() {
        return false;
    }
    let mut done = false;
    for _ in 0..tries {
        let request =
            if question { Request::Question(prompt.to_owned()) } else { Request::Password(prompt.to_owned()) };
        let Ok(Answer::Text(text)) = send(stream, &request) else { break };
        let text = Zeroizing::new(text);
        match command {
            None => {
                io.print(&text);
                done = true;
                break;
            }
            Some(command) => {
                if io.run(command, &text) {
                    done = true;
                    break;
                }
            }
        }
    }
    if pause {
        let _ = send(stream, &Request::UnpauseProgress);
    }
    done
}

/// Both ways of a connection.
pub trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

/// Sends one request and reads its answer.
pub fn send(stream: &mut impl ReadWrite, request: &Request) -> io::Result<Answer> {
    let bytes = request.encode().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, format!("an argument longer than {MAX_ARGUMENT} bytes"))
    })?;
    stream.write_all(&bytes)?;
    let mut received = Zeroizing::new(Vec::new());
    let mut buffer = Zeroizing::new([0u8; 512]);
    loop {
        if let Some(answer) = decode_answer(&received) {
            return answer
                .map(|(answer, _)| answer)
                .map_err(|byte| io::Error::new(io::ErrorKind::InvalidData, format!("an answer of type {byte}")));
        }
        let len = stream.read(&mut *buffer)?;
        if len == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        received.extend_from_slice(&buffer[..len]);
    }
}
