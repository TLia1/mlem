//! The recording of a boot with Plymouth, replayed (docs/development/milestones.md,
//! M2): every request is read, Plymouth's command and Mlem's send the same
//! bytes, and Mlem answers as Plymouth did, but for the differences listed
//! in [`mlem_answers_as_plymouth_did`].

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::rc::Rc;
use std::time::Duration;

use super::client::{self, Invocation, Io};
use super::*;
use crate::splash::{Action, Edit, Event, OutputId, Reply, Splash, Time};

const RECORDING: &str = include_str!("../../../../tests/recordings/plymouth");

/// One connection of the recording.
#[derive(Debug, Default)]
struct Connection {
    number: u32,
    /// The client's command line, as one line.
    command: String,
    /// Plymouth had quit: nobody answered.
    alone: bool,
    /// What each side sent, in order: true for the client.
    sent: Vec<(bool, u64, Vec<u8>)>,
}

impl Connection {
    fn client_sent(&self) -> Vec<u8> {
        self.sent.iter().filter(|(client, ..)| *client).flat_map(|(_, _, bytes)| bytes.clone()).collect()
    }

    fn plymouth_sent(&self) -> Vec<u8> {
        self.sent.iter().filter(|(client, ..)| !*client).flat_map(|(_, _, bytes)| bytes.clone()).collect()
    }

    /// The arguments of the `plymouth` command that made it, if it did.
    fn plymouth_arguments(&self) -> Option<Vec<String>> {
        let rest = self.command.strip_prefix("plymouth").or_else(|| self.command.strip_prefix("/usr/bin/plymouth"))?;
        Some(split(rest.trim()))
    }
}

/// A run of the `plymouth` command, with its exit status and what it printed.
#[derive(Debug)]
struct Ran {
    arguments: String,
    status: i32,
    output: Vec<u8>,
}

/// The recording's arguments are joined by spaces: a word that is not an
/// option belongs to the option's value before it.
fn split(arguments: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for word in arguments.split(' ').filter(|word| !word.is_empty()) {
        match words.last_mut() {
            Some(last) if last.starts_with("--") && last.contains('=') && !word.starts_with("--") => {
                last.push(' ');
                last.push_str(word);
            }
            _ => words.push(word.to_owned()),
        }
    }
    words
}

fn unescape(text: &str) -> Vec<u8> {
    let text = text.strip_prefix('"').and_then(|text| text.strip_suffix('"')).expect("a quoted string");
    let mut bytes = Vec::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            let mut buffer = [0; 4];
            bytes.extend_from_slice(c.encode_utf8(&mut buffer).as_bytes());
            continue;
        }
        match chars.next().expect("an escape") {
            '0' => bytes.push(0),
            'n' => bytes.push(b'\n'),
            '\\' => bytes.push(b'\\'),
            '"' => bytes.push(b'"'),
            'x' => {
                let hex: String = chars.by_ref().take(2).collect();
                bytes.push(u8::from_str_radix(&hex, 16).expect("two hex digits"));
            }
            other => panic!("an unknown escape \\{other}"),
        }
    }
    bytes
}

/// The quoted string at the start of `text`, and the rest.
fn quoted(text: &str) -> (&str, &str) {
    let mut escaped = false;
    for (i, c) in text.char_indices().skip(1) {
        match c {
            '\\' if !escaped => escaped = true,
            '"' if !escaped => return (&text[..=i], text[i + 1..].trim_start()),
            _ => escaped = false,
        }
    }
    panic!("an unfinished string: {text}")
}

fn recording() -> (Vec<Connection>, Vec<Ran>) {
    let mut connections: Vec<Connection> = Vec::new();
    let mut runs = Vec::new();
    for line in RECORDING.lines() {
        if let Some(rest) = line.strip_prefix("connection ") {
            let (number, rest) = rest.split_once(' ').unwrap();
            let (_, command) = rest.split_once(": ").unwrap();
            connections.push(Connection {
                number: number.parse().unwrap(),
                command: command.to_owned(),
                ..Connection::default()
            });
        } else if line == "# plymouthd had quit: nobody answered" {
            connections.last_mut().unwrap().alone = true;
        } else if let Some(rest) = line.strip_prefix("> ").or_else(|| line.strip_prefix("< ")) {
            let (time, bytes) = rest.split_once(' ').unwrap();
            connections.last_mut().unwrap().sent.push((line.starts_with('>'), time.parse().unwrap(), unescape(bytes)));
        } else if let Some(rest) = line.strip_prefix("ran ") {
            let (arguments, rest) = quoted(rest);
            let (status, output) = rest.split_once(' ').unwrap();
            runs.push(Ran {
                arguments: String::from_utf8(unescape(arguments)).unwrap(),
                status: status.parse().unwrap(),
                output: unescape(output),
            });
        }
    }
    (connections, runs)
}

fn requests(bytes: &[u8]) -> Vec<Request> {
    let mut reader = Reader::default();
    reader.push(bytes);
    let mut requests = Vec::new();
    while let Some(request) = reader.next_request() {
        requests.push(request.expect("a request"));
    }
    requests
}

fn answers(mut bytes: &[u8]) -> Vec<Answer> {
    let mut answers = Vec::new();
    while !bytes.is_empty() {
        let (answer, used) = decode_answer(bytes).expect("a whole answer").expect("a known answer");
        answers.push(answer);
        bytes = &bytes[used..];
    }
    answers
}

#[test]
fn the_recording_is_all_there() {
    let (connections, runs) = recording();
    assert!(connections.len() > 70, "{} connections", connections.len());
    assert!(runs.len() > 20, "{} runs", runs.len());
    let kinds: Vec<u8> =
        connections.iter().flat_map(|connection| requests(&connection.client_sent())).map(|r| r.kind()).collect();
    for kind in b"PUCuSDrQl*cWMmAa$HRV" {
        assert!(kinds.contains(kind), "no request {:?} in the recording", char::from(*kind));
    }
}

#[test]
fn reads_every_request_however_it_comes() {
    let (connections, _) = recording();
    for connection in &connections {
        let bytes = connection.client_sent();
        let whole = requests(&bytes);
        assert!(!whole.is_empty() || connection.command.contains("--wait"), "connection {}", connection.number);
        assert!(whole.iter().all(|request| !matches!(request, Request::Unknown(..))), "{whole:?}");
        // The same bytes back, as Plymouth's client and PID 1 sent them.
        // agetty sends `Q\0`, which is `quit` too.
        let encoded: Vec<u8> = whole.iter().flat_map(|request| request.encode().unwrap()).collect();
        assert_eq!(requests(&encoded), whole);
        if !connection.command.contains("agetty") {
            assert_eq!(encoded, bytes, "connection {}", connection.number);
        }
        // A byte at a time.
        let mut reader = Reader::default();
        let mut one_by_one = Vec::new();
        for byte in &bytes {
            reader.push(&[*byte]);
            while let Some(request) = reader.next_request() {
                one_by_one.push(request.unwrap());
            }
        }
        assert_eq!(one_by_one, whole);
    }
}

#[test]
fn reads_every_answer_of_plymouths() {
    let (connections, _) = recording();
    for connection in &connections {
        let answers = answers(&connection.plymouth_sent());
        if connection.alone {
            assert!(answers.is_empty());
        }
        for answer in &answers {
            if let Answer::Text(_) | Answer::Several(_) = answer {
                // Answers are encoded as Plymouth sends them.
                let encoded = answer.encode();
                assert!(connection.plymouth_sent().windows(encoded.len()).any(|window| window == encoded));
            }
        }
    }
    let cached = connections
        .iter()
        .flat_map(|connection| answers(&connection.plymouth_sent()))
        .find_map(|answer| if let Answer::Several(texts) = answer { Some(texts) } else { None });
    assert_eq!(cached, Some(vec![b"mlem".to_vec(), b"mlem".to_vec()]));
}

#[test]
fn reads_what_the_recording_does_not_have() {
    assert_eq!(requests(b"Q\0"), [Request::Quit { retain: false }]);
    assert_eq!(requests(b"Q\x02\x02\x01\0"), [Request::Quit { retain: true }]);
    assert_eq!(
        requests(b"K\x02\x02y\0L\x02\x02y\0!\0"),
        [Request::Keystroke("y".into()), Request::KeystrokeRemove("y".into()), Request::Error]
    );
    assert_eq!(requests(b"z\x02\x03ab\0"), [Request::Unknown(b'z', Some(b"ab".to_vec()))]);
    assert_eq!(requests(b"u\x02\x04999\0"), [Request::SystemUpdate(100)]);
    let mut reader = Reader::default();
    reader.push(b"P\x07");
    assert_eq!(reader.next_request(), Some(Err(Problem::Framing(7))));
    let mut reader = Reader::default();
    reader.push(b"U\x02\x03ab!");
    assert_eq!(reader.next_request(), Some(Err(Problem::NoNul)));
    let mut reader = Reader::default();
    reader.push(b"U\x02\0");
    assert_eq!(reader.next_request(), Some(Err(Problem::EmptyArgument)));
    assert_eq!(Request::Update("x".repeat(MAX_ARGUMENT)).encode().map(|bytes| bytes.len()), Some(MAX_REQUEST));
    assert_eq!(Request::Update("x".repeat(MAX_ARGUMENT + 1)).encode(), None);
    assert_eq!(Request::Update("a\0b".into()).encode(), None);
}

/// A daemon that answers as Plymouth did, from the recording.
struct Recorded {
    /// The answers of each connection the command makes, one for each
    /// request, in order; None where nobody listened.
    connections: VecDeque<Option<VecDeque<Vec<u8>>>>,
    written: Rc<RefCell<Vec<u8>>>,
    /// What was given to `--command`, and whether it succeeds.
    commands: Vec<Vec<u8>>,
    succeeds: bool,
    printed: Vec<u8>,
}

/// A connection whose answer to each request can be read once the request
/// is written, as with a daemon.
struct Stream {
    answers: VecDeque<Vec<u8>>,
    readable: VecDeque<u8>,
    written: Rc<RefCell<Vec<u8>>>,
}

impl io::Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let len = buffer.len().min(self.readable.len());
        for (to, from) in buffer.iter_mut().zip(self.readable.drain(..len)) {
            *to = from;
        }
        Ok(len)
    }
}

impl io::Write for Stream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.written.borrow_mut().extend_from_slice(bytes);
        self.readable.extend(self.answers.pop_front().unwrap_or_default());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Io for Recorded {
    type Stream = Stream;

    fn connect(&mut self) -> io::Result<Stream> {
        match self.connections.pop_front().flatten() {
            Some(answers) => Ok(Stream { answers, readable: VecDeque::new(), written: self.written.clone() }),
            None => Err(io::ErrorKind::ConnectionRefused.into()),
        }
    }

    fn run(&mut self, _command: &str, input: &[u8]) -> bool {
        self.commands.push(input.to_vec());
        self.succeeds
    }

    fn print(&mut self, bytes: &[u8]) {
        self.printed.extend_from_slice(bytes);
    }
}

/// Plymouth's command asks for the cached passwords before it asks with
/// `--command`; Mlem's does not (client.rs), so that request and its answer
/// are left out of what is compared.
///
/// Plymouth 26 crashed at `quit --retain-splash`: Mlem's ACK is given instead.
fn without_cached(connection: &Connection) -> (Vec<u8>, Vec<Vec<u8>>) {
    let client = requests(&connection.client_sent());
    let plymouth = answers(&connection.plymouth_sent());
    let mut sent = Vec::new();
    let mut answered = Vec::new();
    for (i, request) in client.iter().enumerate() {
        if *request == Request::CachedPassword {
            continue;
        }
        sent.extend(request.encode().unwrap());
        match (plymouth.get(i), request) {
            (Some(answer), _) => answered.push(answer.encode()),
            (None, Request::Quit { .. }) => answered.push(Answer::Ack.encode()),
            (None, _) => {}
        }
    }
    (sent, answered)
}

#[test]
fn the_command_sends_what_plymouths_did() {
    let (connections, runs) = recording();
    let mut compared = 0;
    for connection in &connections {
        let Some(arguments) = connection.plymouth_arguments() else { continue };
        let Invocation::Run(run) = client::parse(&arguments) else { panic!("{arguments:?} is not understood") };
        let (sent, answered) = without_cached(connection);
        let written = Rc::new(RefCell::new(Vec::new()));
        let mut io = Recorded {
            connections: [(!connection.alone).then(|| answered.into_iter().collect())].into(),
            written: written.clone(),
            commands: Vec::new(),
            succeeds: false,
            printed: Vec::new(),
        };
        let status = client::run(&run, &mut io);
        if connection.alone {
            // Without a daemon, only --wait succeeds.
            assert_eq!(status, u8::from(!run.wait || !run.steps.is_empty()), "{arguments:?}");
            continue;
        }
        assert_eq!(*written.borrow(), sent, "{arguments:?}");
        compared += 1;

        let Some(ran) = runs.iter().find(|ran| split(&ran.arguments) == arguments) else { continue };
        // Plymouth 26 crashed at `quit --retain-splash` after `deactivate`
        // (tests/recordings/README.md), and answered nothing.
        if arguments == ["quit", "--retain-splash"] {
            assert_eq!((ran.status, status), (1, 0));
            continue;
        }
        assert_eq!(i32::from(status), ran.status, "{arguments:?}");
        assert_eq!(io.printed, ran.output, "{arguments:?}");
        if arguments.iter().any(|argument| argument.starts_with("--command")) {
            // Twice, to a command that fails both times.
            assert_eq!(io.commands, [b"mlem".to_vec(), b"mlem".to_vec()]);
        }
    }
    assert!(compared > 25, "{compared} connections of the plymouth command");
}

#[test]
fn reads_every_option() {
    let parse = |line: &str| client::parse(&split(line));
    let run = |line: &str| match parse(line) {
        Invocation::Run(run) => run,
        usage => panic!("{line:?}: {usage:?}"),
    };
    let sends = |line: &str| -> Vec<Request> {
        run(line)
            .steps
            .into_iter()
            .map(|step| match step {
                client::Step::Send(request) => request,
                step => panic!("{line:?}: {step:?}"),
            })
            .collect()
    };
    assert_eq!(parse(""), Invocation::Usage { status: 0, problem: None });
    assert_eq!(parse("--help"), Invocation::Usage { status: 0, problem: None });
    assert!(matches!(parse("frobnicate"), Invocation::Usage { status: 1, problem: Some(_) }));
    assert!(matches!(parse("quit --frobnicate"), Invocation::Usage { status: 1, problem: Some(_) }));
    assert!(matches!(parse("--debug"), Invocation::Usage { status: 1, problem: Some(_) }));
    assert_eq!(sends("--ping"), [Request::Ping]);
    assert_eq!(sends("--has-active-vt"), [Request::HasActiveVt]);
    assert_eq!(sends("--quit"), [Request::Quit { retain: false }]);
    assert_eq!(sends("quit --retain-splash"), [Request::Quit { retain: true }]);
    assert_eq!(sends("--sysinit"), [Request::SystemInitialized]);
    assert_eq!(sends("update-root-fs --read-write"), [Request::SystemInitialized]);
    assert_eq!(sends("--newroot=/sysroot"), [Request::NewRoot("/sysroot".into())]);
    assert_eq!(sends("update-root-fs --new-root-dir=/sysroot"), [Request::NewRoot("/sysroot".into())]);
    assert_eq!(sends("--update=fsck"), [Request::Update("fsck".into())]);
    assert_eq!(sends("update --status=fsck"), [Request::Update("fsck".into())]);
    assert_eq!(sends("--details"), [Request::Error]);
    assert_eq!(sends("report-error"), [Request::Error]);
    assert_eq!(sends("--show-splash --hide-splash"), [Request::ShowSplash, Request::HideSplash]);
    assert_eq!(sends("show-splash"), [Request::ShowSplash]);
    assert_eq!(sends("deactivate"), [Request::Deactivate]);
    assert_eq!(sends("reactivate"), [Request::Reactivate]);
    assert_eq!(sends("reload"), [Request::Reload]);
    assert_eq!(sends("pause-progress unpause-progress"), [Request::PauseProgress, Request::UnpauseProgress]);
    assert_eq!(sends("system-update --progress=42"), [Request::SystemUpdate(42)]);
    assert!(matches!(parse("system-update --progress=many"), Invocation::Usage { status: 1, .. }));
    assert_eq!(sends("change-mode --firmware-upgrade"), [Request::ChangeMode(Mode::FirmwareUpgrade)]);
    assert_eq!(sends("change-mode --system-reset"), [Request::ChangeMode(Mode::SystemReset)]);
    assert!(matches!(parse("change-mode"), Invocation::Usage { status: 1, .. }));
    assert_eq!(sends("display-message --text=Hello there"), [Request::ShowMessage("Hello there".into())]);
    assert_eq!(sends("message --text Hello"), [Request::ShowMessage("Hello".into())]);
    assert_eq!(sends("hide-message --text=Hello"), [Request::HideMessage("Hello".into())]);
    assert_eq!(sends("watch-keystroke --keys=yn"), [Request::Keystroke("yn".into())]);
    assert_eq!(sends("ignore-keystroke --keys=yn"), [Request::KeystrokeRemove("yn".into())]);
    assert_eq!(sends("--ignore-keystroke=yn"), [Request::KeystrokeRemove("yn".into())]);

    // `emergency.service`'s `plymouth --wait quit`.
    let quit = run("--wait quit");
    assert!(quit.wait);
    assert_eq!(quit.steps, [client::Step::Send(Request::Quit { retain: false })]);

    assert_eq!(
        run("--ask-for-password").steps,
        [client::Step::Ask { question: false, prompt: String::new(), command: None, tries: 1, pause: true }]
    );
    assert_eq!(
        run("ask-for-password --prompt=Disk --command=cryptsetup --dont-pause-progress").steps,
        [client::Step::Ask {
            question: false,
            prompt: "Disk".into(),
            command: Some("cryptsetup".into()),
            tries: 3,
            pause: false
        }]
    );
    assert_eq!(
        run("ask-question --prompt=Why?").steps,
        [client::Step::Ask { question: true, prompt: "Why?".into(), command: None, tries: 1, pause: true }]
    );
}

#[test]
fn without_a_daemon_only_wait_succeeds() {
    let mut nobody = Recorded {
        connections: VecDeque::new(),
        written: Rc::default(),
        commands: Vec::new(),
        succeeds: true,
        printed: Vec::new(),
    };
    for line in ["--ping", "quit", "deactivate", "display-message --text=x", "ask-for-password", "--wait quit"] {
        let Invocation::Run(run) = client::parse(&split(line)) else { panic!() };
        assert_eq!(client::run(&run, &mut nobody), 1, "{line}");
    }
    let Invocation::Run(run) = client::parse(&split("--wait")) else { panic!() };
    assert_eq!(client::run(&run, &mut nobody), 0);
}

#[test]
fn a_password_too_long_is_not_sent() {
    let long = Request::Password("x".repeat(300));
    let mut stream = Stream { answers: VecDeque::new(), readable: VecDeque::new(), written: Rc::default() };
    assert!(client::send(&mut stream, &long).is_err());
    assert!(stream.written.borrow().is_empty());
}

fn at(ms: u64) -> Time {
    Time(Duration::from_millis(ms))
}

/// The whole boot, played to Mlem's state machine on a screen of its own;
/// each prompt is answered with what was typed in the recording, `mlem`.
/// Mlem's answers are Plymouth's, but for:
///
/// - `c`, the cached passwords: none, since Mlem keeps none.
/// - `l`, `reload`: NAK, since the bundle is read once.
/// - `quit --retain-splash` after `deactivate`: ACK. Plymouth 26 crashed there.
#[test]
fn mlem_answers_as_plymouth_did() {
    let (connections, _) = recording();
    let mut splash = Splash::new();
    splash.on(Event::OutputAdded(OutputId(1)), at(0));
    splash.on(Event::Started, at(0));
    // Each request, and the end of each connection after what was sent on it.
    let mut events: Vec<(u64, u32, Option<Request>)> = Vec::new();
    for connection in &connections {
        let mut reader = Reader::default();
        for (_, time, bytes) in connection.sent.iter().filter(|(client, ..)| *client) {
            reader.push(bytes);
            while let Some(request) = reader.next_request() {
                events.push((*time, connection.number, Some(request.unwrap())));
            }
        }
        let end = connection.sent.iter().map(|(_, time, _)| *time).max().unwrap_or(0);
        events.push((end, connection.number, None));
    }
    // As they reached the socket.
    events.sort_by_key(|(time, _, request)| (*time, request.is_none()));

    let mut replies: Vec<(u32, Vec<Reply>)> =
        connections.iter().map(|connection| (connection.number, Vec::new())).collect();
    let mut exited = false;
    for (time, number, request) in events {
        let Some(request) = request else {
            splash.on(Event::PlymouthClosed { connection: number }, at(time));
            continue;
        };
        let mut actions = splash.on(Event::Plymouth { connection: number, request: request.clone() }, at(time));
        if matches!(request, Request::Password(_) | Request::Question(_)) {
            assert!(!actions.iter().any(|action| matches!(action, Action::Reply { .. })), "{actions:?}");
            splash.on(Event::Flipped(OutputId(1)), at(time));
            for _ in "mlem".chars() {
                splash.on(Event::Edit(Edit::Insert), at(time));
            }
            actions = splash.on(Event::Edit(Edit::Submit), at(time));
        }
        for action in actions {
            match action {
                Action::Reply { connection, reply } => {
                    replies.iter_mut().find(|(number, _)| *number == connection).unwrap().1.push(reply);
                }
                Action::Exit => exited = true,
                _ => {}
            }
        }
    }
    assert!(exited, "did not quit");

    for connection in &connections {
        let mlem = &replies.iter().find(|(number, _)| *number == connection.number).unwrap().1;
        let client = requests(&connection.client_sent());
        let plymouth: Vec<Reply> = answers(&connection.plymouth_sent())
            .into_iter()
            .zip(&client)
            .map(|(answer, request)| match (answer, request) {
                (Answer::Ack, Request::Reload) => Reply::Nak,
                (Answer::Several(_), Request::CachedPassword) => Reply::NoAnswer,
                (Answer::Ack, _) => Reply::Ack,
                (Answer::Nak, _) => Reply::Nak,
                (Answer::NoAnswer, _) => Reply::NoAnswer,
                (Answer::Text(text), _) => {
                    assert_eq!(text, b"mlem");
                    Reply::Typed
                }
                (Answer::Several(_), _) => unreachable!(),
            })
            .collect();
        if client == [Request::Quit { retain: true }] {
            assert_eq!((plymouth.as_slice(), mlem.as_slice()), (&[][..], &[Reply::Ack][..]));
            continue;
        }
        assert_eq!(*mlem, plymouth, "connection {}: {}", connection.number, connection.command);
    }
}
