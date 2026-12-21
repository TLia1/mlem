//! The test VM (docs/development/testing.md, "The test VM"): OVMF, Catnip
//! from an ESP image, this computer's kernel with an initramfs from
//! `mkinitcpio`, and an encrypted disk with a small root. `/usr` is this
//! computer's, read-only, over 9p.
//!
//! Each run has a folder: `target/vm` for `cargo xtask vm`, one in
//! `target/vm/probe` for each probe. In it are the firmware's variables,
//! the ESP, the logs, QEMU's sockets, and `out`, the one folder the VM can
//! write to. The disk and the initramfs are shared by all runs.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::IsTerminal;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use mlem_core::plain::{ERROR, Rgb, TEXT, WARNING};
use mlem_vm_camera::{Camera, Qmp};

use crate::cpio::Cpio;
use crate::lines::Lines;
use crate::setup::{LUKS_UUID, MAPPED};
use crate::{Gpu, VmArgs, cargo_command, esp, initramfs, root, setup, target_dir};

/// The programs that run before `/usr` is there, or after it has changed
/// under them, are static, so they are built for a named target: otherwise
/// cargo would link build scripts and procedural macros the same way.
pub const STATIC_TARGET: &str = "x86_64-unknown-linux-gnu";
pub const STATIC_PROGRAMS: [&str; 7] = [
    "mlem-renderer",
    "mlem-vm-init",
    "mlem-vm-monitor",
    "mlem-vm-probes",
    "mlem-vm-first-frame",
    "mlem-vm-scenario",
    "mlem-vm-recorder",
];

/// The VM's screen, which OVMF, Catnip and the kernel take over: a monitor
/// whose preferred mode is the one OVMF picks, as a laptop's panel is. Its
/// EDID has no 1280x800 mode otherwise, and the real driver could not keep
/// Catnip's picture (docs/design/handoff.md, "What M3 found").
const SCREEN: &str = "xres=1280,yres=800";

/// Where the VM's screen goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Window,
    /// There is a graphics card, but its picture is only for the camera.
    Hidden,
}

/// The boot splash the VM is installed with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Splash {
    /// Mlem's package, and no Plymouth: the run's own Mlem.
    Mlem,
    /// Plymouth as this computer has it, and Mlem switched off, for
    /// `cargo xtask record` (`mlem.vm.record` on the command line).
    Plymouth,
}

#[derive(Debug)]
pub struct Vm {
    pub splash: Splash,
    pub screen: Screen,
    /// The serial port on this terminal instead of in `serial.log`.
    pub terminal: bool,
    /// Through Catnip, or the kernel started by OVMF itself.
    pub catnip: bool,
    pub gpu: Gpu,
    /// What else to tell the kernel, and whoever reads its command line.
    pub arguments: Vec<String>,
    /// The port `mlem.probe`, and the serial port on a socket, for xtask
    /// to read as it comes.
    pub probe: bool,
    /// Every change to the disk is forgotten when QEMU stops.
    pub snapshot: bool,
    /// QEMU waits for `cont` over QMP, so that the camera sees the first frame.
    pub paused: bool,
    /// The `/etc/vconsole.conf` that `mlem bundle` reads for this run,
    /// instead of the VM's own.
    pub vconsole: Option<String>,
    /// More for Catnip's `catnip.toml`, such as a `[display]` table.
    pub catnip_settings: String,
    /// `mlem bundle` asks Catnip's `catnipctl` for its handoff pictures, as
    /// a package's hook does. Without, the bundle has none.
    pub catnip_pictures: bool,
    /// `splash.theme`: a folder of the repository's `themes`, a two-step
    /// theme of this computer's Plymouth, `default`, or `plain`.
    pub theme: String,
    /// Disks of setup::MORE_DISKS, by name, beside the root's. The real
    /// root opens them from the scenario's crypttab
    /// (tests/vm/etc/mlem-vm/crypttab.NAME).
    pub more_disks: &'static [&'static str],
    /// A TPM, swtpm, from a copy of the state the setup sealed disks to.
    pub tpm: bool,
}

/// A VM ready to start. The VM's folder is locked for as long as this lives.
#[derive(Debug)]
pub struct Prepared {
    pub qemu: Command,
    pub dir: PathBuf,
    probe: bool,
    tpm: Option<setup::Swtpm>,
    lock: File,
}

/// A VM that runs, with xtask's ends of its sockets.
#[derive(Debug)]
pub struct Running {
    pub child: Child,
    /// The run's folder.
    pub dir: PathBuf,
    pub qmp: Arc<Mutex<Qmp>>,
    /// When xtask connected to it: the camera's and the lines' time 0.
    pub started: Instant,
    pub serial: Option<Lines>,
    pub probe: Option<Lines>,
    _tpm: Option<setup::Swtpm>,
    _lock: File,
}

pub fn run(args: &VmArgs) -> Result<()> {
    if args.shell && !std::io::stdin().is_terminal() {
        bail!("--shell needs a terminal to put the shell in");
    }
    let screen = if args.window || !args.shell { Screen::Window } else { Screen::Hidden };
    let mut arguments = Vec::new();
    if args.shell {
        // The serial port is the shell's, not a getty's.
        arguments.extend(["systemd.wants=mlem-vm-shell.service", "systemd.getty_auto=no"].map(str::to_owned));
    }
    if args.film {
        arguments.push("mlem.vm.monitor".to_owned());
        if args.shell {
            // Something for the camera: systemd's console agent asks on every console.
            arguments.push("console=tty0".to_owned());
        }
    }
    arguments.extend(args.append.iter().cloned());
    let catnip = !args.no_catnip;
    let vm = Vm {
        splash: Splash::Mlem,
        screen,
        terminal: args.shell,
        catnip,
        gpu: args.gpu,
        arguments,
        probe: false,
        snapshot: false,
        paused: args.film,
        vconsole: None,
        catnip_settings: String::new(),
        catnip_pictures: true,
        theme: args.theme.clone(),
        more_disks: &[],
        tpm: false,
    };
    let dir = target_dir().join("vm");
    let prepared = vm.prepare(&dir, args.fresh)?;
    if args.shell {
        eprintln!(
            "xtask: the passphrase is `{}`; `exit` ends the VM, and so does Ctrl+A X when it hangs",
            setup::PASSPHRASE
        );
    } else {
        eprintln!("xtask: the passphrase is `{}`; closing the window ends the VM", setup::PASSPHRASE);
    }
    if !args.film {
        let mut prepared = prepared;
        let status = prepared.qemu.status().context("starting qemu-system-x86_64")?;
        if !status.success() {
            bail!("QEMU failed ({status})");
        }
        return Ok(());
    }
    let mut running = prepared.start()?;
    let camera = Camera::start(running.qmp.clone(), running.started, &dir)?;
    running.go()?;
    let status = running.child.wait()?;
    let film = camera.stop();
    let folder = dir.join("film");
    film.save(&folder)?;
    eprintln!(
        "xtask: the film, {} pictures over {:.1} s, is in {}",
        film.pictures(),
        film.length().as_secs_f64(),
        folder.display()
    );
    eprintln!("{}", film.summary());
    if !status.success() {
        bail!("QEMU failed ({status})");
    }
    Ok(())
}

impl Vm {
    /// Builds Catnip, and lays out its part of the ESP in `dir/esp`: the
    /// skeleton of tests/vm/esp, and `catnip.toml` with this run's settings
    /// and entry. Returns Catnip's program and that folder.
    fn catnip_esp(&self, dir: &Path, line: &str) -> Result<(PathBuf, PathBuf)> {
        let Some(catnip) = catnip()? else {
            bail!("there is no checkout of Catnip in ../catnip or MLEM_CATNIP; --no-catnip boots without it");
        };
        let esp = dir.join("esp");
        if esp.exists() {
            fs::remove_dir_all(&esp)?;
        }
        copy_tree(&root().join("tests/vm/esp"), &esp)?;
        let config = esp.join("EFI/catnip/catnip.toml");
        let text = fs::read_to_string(&config)?;
        let settings = if self.catnip_settings.is_empty() {
            String::new()
        } else {
            format!("\n# This run's.\n{}", self.catnip_settings)
        };
        fs::write(&config, format!("{text}{settings}{}", catnip_entry(line)))?;
        Ok((catnip, esp))
    }

    /// Builds what goes into the VM and lays it out in `dir`, the run's folder.
    pub fn prepare(&self, dir: &Path, fresh: bool) -> Result<Prepared> {
        let shared = target_dir().join("vm");
        fs::create_dir_all(&shared).with_context(|| format!("creating {}", shared.display()))?;
        let lock = File::create(shared.join("lock"))?;
        if lock.try_lock().is_err() {
            bail!("another VM is running with {}", shared.join("disk.img").display());
        }
        let kernel = crate::kernel::Kernel::find()?;
        let disk = setup::ensure_disk(&shared, &kernel, fresh)?;
        let initramfs = initramfs::build(&shared, &kernel, self.splash)?;

        fs::create_dir_all(dir)?;
        let line = self.command_line();
        // Catnip's ESP is laid out first: `mlem bundle` reads Catnip's
        // settings and its theme there.
        let catnip = if self.catnip { Some(self.catnip_esp(dir, &line)?) } else { None };
        let pictures = catnip.as_ref().filter(|_| self.catnip_pictures).map(|(_, esp)| esp.as_path());
        let initramfs = with_bundle(&initramfs, dir, self.vconsole.as_deref(), pictures, &self.theme)?;
        // Left over from the last run, and all made here.
        for name in ["out", "share", "film"] {
            let path = dir.join(name);
            if path.exists() {
                fs::remove_dir_all(&path).with_context(|| format!("emptying {}", path.display()))?;
            }
        }
        for name in ["serial.log", "monitor.log", "probe.log", "qmp.sock", "probe.sock", "serial.sock", "esp.img"] {
            let _ = fs::remove_file(dir.join(name));
        }
        fs::create_dir(dir.join("out"))?;
        fs::create_dir(dir.join("share"))?;
        // The real root's Mlem: mlemd for its unit's ExecStopPost=, mlem for
        // `plymouth` and the units that end Mlem
        // (tests/vm/etc/systemd/system-generators/mlem-vm); from M5 on,
        // mlemd and its renderer for the splash on the way down, and mlem
        // for mlem-save.service.
        fs::create_dir(dir.join("share/mlem"))?;
        for program in ["mlemd", "mlem"] {
            fs::copy(mlem_programs()?.join(program), dir.join("share/mlem").join(program))?;
        }
        fs::copy(static_programs()?.join("mlem-renderer"), dir.join("share/mlem/mlem-renderer"))?;
        // The repository's themes, for `mlem try` (the `try` scenario).
        copy_tree(&root().join("themes"), &dir.join("share/themes"))?;
        let (code, vars) = ovmf()?;
        fs::copy(&vars, dir.join("vars.fd")).with_context(|| format!("copying {}", vars.display()))?;

        let mut qemu = qemu_base();
        qemu.current_dir(dir);
        qemu.arg("-drive").arg(format!("if=pflash,format=raw,unit=0,readonly=on,file={}", code.display()));
        qemu.args(["-drive", "if=pflash,format=raw,unit=1,file=vars.fd"]);
        if let Some((catnip, esp)) = catnip {
            let mut files = Vec::new();
            list_tree(&esp, "", &mut files)?;
            files.push(("EFI/BOOT/BOOTX64.EFI".to_owned(), catnip.clone()));
            files.push(("EFI/catnip/catnipx64.efi".to_owned(), catnip));
            files.push(("vmlinuz-linux".to_owned(), kernel.image()));
            files.push(("initramfs-linux.img".to_owned(), initramfs));
            esp::write(&dir.join("esp.img"), &files)?;
            qemu.args(["-drive", "if=none,id=esp,format=raw,file=esp.img"]);
            qemu.args(["-device", "virtio-blk-pci,drive=esp,bootindex=0"]);
        } else {
            // OVMF loads it through the kernel's EFI stub, as it would a boot loader.
            qemu.arg("-kernel").arg(kernel.image()).arg("-initrd").arg(&initramfs).arg("-append").arg(&line);
        }
        let snapshot = if self.snapshot { ",snapshot=on" } else { "" };
        qemu.arg("-drive").arg(format!("if=none,id=root,format=raw,file={}{snapshot}", disk.display()));
        qemu.args(["-device", "virtio-blk-pci,drive=root"]);
        for name in self.more_disks {
            let path = setup::more_disk(&shared, name);
            qemu.arg("-drive").arg(format!("if=none,id={name},format=raw,file={}{snapshot}", path.display()));
            qemu.arg("-device").arg(format!("virtio-blk-pci,drive={name}"));
        }
        // A copy of the setup's TPM: what the run does to it stays in the run.
        let tpm = if self.tpm {
            let state = dir.join(setup::TPM_STATE);
            let _ = fs::remove_dir_all(&state);
            fs::create_dir(&state)?;
            let setup_state = shared.join(setup::TPM_STATE);
            let entries = fs::read_dir(&setup_state)
                .with_context(|| format!("the VM's setup made no TPM, in {}", setup_state.display()))?;
            for entry in entries {
                let path = entry?.path();
                if path.extension().is_some_and(|extension| extension == "permall") {
                    fs::copy(&path, state.join(path.file_name().context("a file without a name")?))?;
                }
            }
            qemu.args(setup::Swtpm::qemu_args(setup::TPM_STATE));
            Some(setup::Swtpm::start(&state)?)
        } else {
            None
        };
        share(&mut qemu, "usr", "/usr", true);
        share(&mut qemu, "share", "share", true);
        share(&mut qemu, "out", "out", false);
        let device = match self.gpu {
            Gpu::VirtioVga => Some("virtio-vga"),
            Gpu::Bochs => Some("VGA"),
            Gpu::Qxl => Some("qxl-vga"),
            Gpu::VirtioVgaGl => Some("virtio-vga-gl"),
            Gpu::None => None,
        };
        if let Some(device) = device {
            qemu.arg("-device").arg(format!("{device},{SCREEN}"));
        }
        let gl = self.gpu == Gpu::VirtioVgaGl;
        qemu.arg("-display").arg(match (self.screen, gl) {
            _ if self.gpu == Gpu::None => "none",
            (Screen::Window, false) => "gtk",
            (Screen::Window, true) => "gtk,gl=on",
            (Screen::Hidden, false) => "none",
            (Screen::Hidden, true) => "egl-headless",
        });
        qemu.args(["-device", "virtio-keyboard-pci"]);
        qemu.args(["-device", "virtio-serial-pci,id=ports"]);
        qemu.args(["-chardev", "file,id=monitor,path=monitor.log"]);
        qemu.args(["-device", "virtserialport,bus=ports.0,chardev=monitor,name=mlem.monitor"]);
        if self.probe {
            qemu.args(["-chardev", "socket,id=probe,path=probe.sock,server=on,wait=off"]);
            qemu.args(["-device", "virtserialport,bus=ports.0,chardev=probe,name=mlem.probe"]);
        }
        qemu.args(["-qmp", "unix:qmp.sock,server=on,wait=off"]);
        if self.terminal {
            // With QEMU's monitor on the same terminal: Ctrl+C goes to the
            // guest, and Ctrl+A X works even when the guest does not.
            qemu.args(["-serial", "mon:stdio"]);
        } else if self.probe {
            qemu.args([
                "-chardev",
                "socket,id=serial,path=serial.sock,server=on,wait=off",
                "-serial",
                "chardev:serial",
            ]);
        } else {
            qemu.args(["-serial", "file:serial.log"]);
        }
        if self.paused {
            qemu.arg("-S");
        }
        Ok(Prepared { qemu, dir: dir.to_owned(), probe: self.probe, tpm, lock })
    }

    fn command_line(&self) -> String {
        let mut line = format!(
            "rd.luks.name={LUKS_UUID}={MAPPED} root=/dev/mapper/{MAPPED} rw \
             mount.usr=usr mount.usrfstype=9p mount.usrflags=trans=virtio,version=9p2000.L,msize=262144,cache=loose,ro \
             quiet panic=-1"
        );
        // The last is /dev/console, where systemd's console agent asks.
        line.push_str(if self.terminal { " console=ttyS0" } else { " console=ttyS0 console=tty0" });
        for argument in &self.arguments {
            line.push_str(&format!(" {argument}"));
        }
        if self.terminal {
            // A serial port does not know the size of the terminal behind it.
            if let Ok(size) = rustix::termios::tcgetwinsize(std::io::stdout())
                && size.ws_row > 0
                && size.ws_col > 0
            {
                line.push_str(&format!(" systemd.tty.rows.ttyS0={}", size.ws_row));
                line.push_str(&format!(" systemd.tty.columns.ttyS0={}", size.ws_col));
            }
            if let Ok(term) = std::env::var("TERM")
                && !term.is_empty()
                && term.chars().all(|c| c.is_ascii_alphanumeric() || "+-._".contains(c))
            {
                line.push_str(&format!(" systemd.tty.term.ttyS0={term}"));
            }
        }
        line
    }
}

impl Prepared {
    /// Starts QEMU and connects to its sockets. A paused VM waits for [`Running::go`].
    pub fn start(mut self) -> Result<Running> {
        let mut child = self.qemu.spawn().context("starting qemu-system-x86_64")?;
        let connect = |name: &str, child: &mut Child| -> Result<UnixStream> {
            let path = self.dir.join(name);
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                match UnixStream::connect(&path) {
                    Ok(stream) => return Ok(stream),
                    Err(e) if Instant::now() > deadline => {
                        return Err(e).with_context(|| format!("connecting to {}", path.display()));
                    }
                    Err(_) => {
                        if let Some(status) = child.try_wait()? {
                            bail!("QEMU stopped at once ({status}); its command: {:?}", self.qemu);
                        }
                        thread::sleep(Duration::from_millis(20));
                    }
                }
            }
        };
        let qmp = Qmp::new(connect("qmp.sock", &mut child)?)?;
        let started = Instant::now();
        let (mut serial, mut probe) = (None, None);
        if self.probe {
            serial = Some(Lines::read(connect("serial.sock", &mut child)?, started, &self.dir.join("serial.log"))?);
            probe = Some(Lines::read(connect("probe.sock", &mut child)?, started, &self.dir.join("probe.log"))?);
        }
        Ok(Running {
            child,
            dir: self.dir,
            qmp: Arc::new(Mutex::new(qmp)),
            started,
            serial,
            probe,
            _tpm: self.tpm,
            _lock: self.lock,
        })
    }
}

impl Running {
    /// Lets a paused VM run.
    pub fn go(&mut self) -> Result<()> {
        self.qmp.lock().expect("nobody panics with QMP").execute("cont", None)?;
        Ok(())
    }

    /// Stops QEMU, if it has not stopped by itself.
    pub fn stop(&mut self) -> Result<()> {
        if self.child.try_wait()?.is_none() {
            let _ = self.qmp.lock().expect("nobody panics with QMP").execute("quit", None);
            let deadline = Instant::now() + Duration::from_secs(5);
            while self.child.try_wait()?.is_none() {
                if Instant::now() > deadline {
                    self.child.kill()?;
                    self.child.wait()?;
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
        Ok(())
    }
}

/// `qemu-system-x86_64` with what every VM here has: KVM where it can, no
/// network, no defaults.
pub fn qemu_base() -> Command {
    let mut cmd = Command::new("qemu-system-x86_64");
    cmd.args(["-name", "Mlem", "-nodefaults", "-no-user-config", "-no-reboot"]);
    if kvm_available() {
        cmd.args(["-machine", "q35,accel=kvm", "-cpu", "host"]);
    } else {
        eprintln!("xtask: /dev/kvm is not usable, the VM will be very slow");
        cmd.args(["-machine", "q35,accel=tcg", "-cpu", "max"]);
    }
    cmd.args(["-smp", "2", "-m", "2G", "-nic", "none"]);
    cmd
}

/// Shares a folder of the host with the VM, as the 9p file system `tag`.
pub fn share(cmd: &mut Command, tag: &str, path: &str, readonly: bool) {
    let readonly = if readonly { ",readonly=on" } else { "" };
    // `remap` keeps files apart when /usr spans several file systems.
    cmd.arg("-fsdev").arg(format!("local,id={tag},path={path},security_model=none,multidevs=remap{readonly}"));
    cmd.arg("-device").arg(format!("virtio-9p-pci,fsdev={tag},mount_tag={tag}"));
}

/// Builds the VM's static programs, and returns their folder.
pub fn static_programs() -> Result<PathBuf> {
    let mut args = vec!["build", "--quiet", "--release", "--target", STATIC_TARGET];
    for program in STATIC_PROGRAMS {
        args.extend(["--package", program]);
    }
    eprintln!("xtask: cargo {}", args.join(" "));
    let status = cargo_command(&args)
        .env("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS", "-C target-feature=+crt-static")
        .status()
        .context("running cargo")?;
    if !status.success() {
        bail!("building the VM's programs failed ({status})");
    }
    Ok(target_dir().join(STATIC_TARGET).join("release"))
}

/// Builds `mlemd` and `mlem` for this computer, as a package would, and
/// returns their folder.
pub fn mlem_programs() -> Result<PathBuf> {
    let args = ["build", "--quiet", "--release", "--package", "mlemd", "--package", "mlem-cli"];
    eprintln!("xtask: cargo {}", args.join(" "));
    let status = cargo_command(&args).status().context("running cargo")?;
    if !status.success() {
        bail!("building mlemd and mlem failed ({status})");
    }
    Ok(target_dir().join("release"))
}

/// Where this computer's Plymouth keeps its themes.
const PLYMOUTH_THEMES: &str = "/usr/share/plymouth/themes";

/// The repository's themes, and the VM's own.
fn theme_folders() -> [PathBuf; 2] {
    [root().join("themes"), root().join("tests/vm/themes")]
}

/// Whether `--theme` names a Plymouth theme of this computer's, which the
/// run converts.
pub fn is_converted(theme: &str) -> bool {
    !matches!(theme, "default" | "plain")
        && !theme_folders().iter().any(|themes| themes.join(theme).is_dir())
        && Path::new(PLYMOUTH_THEMES).join(theme).is_dir()
}

/// The initramfs with this run's bundle after it, as one more cpio archive:
/// what a package's hook puts in with `mlem bundle`, from the VM's
/// `/etc`, or with this `vconsole.conf`, and with `theme`, from the
/// repository's `themes` as if a package had installed them, or from this
/// computer's Plymouth themes as if its user had converted it.
fn with_bundle(image: &Path, dir: &Path, vconsole: Option<&str>, esp: Option<&Path>, theme: &str) -> Result<PathBuf> {
    let etc = root().join("tests/vm/etc");
    let settings = dir.join("bundle-root");
    if settings.exists() {
        fs::remove_dir_all(&settings)?;
    }
    fs::create_dir_all(settings.join("etc"))?;
    let vconsole = match vconsole {
        Some(text) => text.to_owned(),
        None => fs::read_to_string(etc.join("vconsole.conf"))?,
    };
    fs::write(settings.join("etc/vconsole.conf"), vconsole)?;
    fs::copy(etc.join("locale.conf"), settings.join("etc/locale.conf"))?;
    fs::create_dir_all(settings.join("etc/mlem"))?;
    let mut mlem_toml = format!("[splash]\ntheme = {theme:?}\n");
    // The repository's themes, and the VM's own broken one.
    let found = theme_folders().into_iter().find(|themes| themes.join(theme).is_dir());
    if let Some(themes) = found {
        fs::create_dir_all(settings.join("usr/share/mlem/themes"))?;
        copy_tree(&themes.join(theme), &settings.join("usr/share/mlem/themes").join(theme))?;
    } else if is_converted(theme) {
        // A Plymouth theme of this computer's, converted as its user would
        // (docs/design/themes.md, "Porting a Plymouth theme").
        let to = settings.join("etc/mlem/themes").join(theme);
        let said = Command::new(mlem_programs()?.join("mlem"))
            .arg("import-plymouth")
            .arg(theme)
            .arg("--to")
            .arg(&to)
            .output()
            .context("starting mlem import-plymouth")?;
        fs::write(dir.join("import.log"), [&said.stdout[..], &said.stderr[..]].concat())?;
        if !said.status.success() {
            bail!("mlem import-plymouth {theme} failed: {}", String::from_utf8_lossy(&said.stderr).trim());
        }
        // The scenarios find texts by the plain look's colours, which the
        // repository's themes use: this one is told to as well.
        mlem_toml.push_str("\n[theme_options]\n");
        for (option, Rgb(red, green, blue)) in [("text", TEXT), ("alarm", ERROR), ("warning", WARNING)] {
            writeln!(mlem_toml, "{option} = \"#{red:02x}{green:02x}{blue:02x}\"").unwrap();
        }
    }
    fs::write(settings.join("etc/mlem/mlem.toml"), mlem_toml)?;
    let out = dir.join("bundle");
    let mut cmd = Command::new(mlem_programs()?.join("mlem"));
    cmd.arg("bundle").arg("--root").arg(&settings).arg("--out").arg(&out);
    // Catnip's branch's catnipctl, which has `handoff`, about this run's ESP;
    // or none at all, and the bundle has no picture of Catnip's.
    match esp {
        Some(esp) => cmd.arg("--catnipctl").arg(catnipctl()?).arg("--esp").arg(esp),
        None => cmd.arg("--catnipctl").arg(dir.join("no-catnipctl")),
    };
    let said = cmd.output().context("starting mlem bundle")?;
    if !said.status.success() {
        bail!("mlem bundle failed ({}): {}", said.status, String::from_utf8_lossy(&said.stderr).trim());
    }
    fs::write(dir.join("bundle.log"), [said.stdout, said.stderr].concat())?;
    let bundle = fs::read(out.join("bundle"))?;
    let cpio = Cpio::new().dir("usr").dir("usr/lib").dir("usr/lib/mlem").file("usr/lib/mlem/bundle", 0o644, &bundle);
    let mut bytes = fs::read(image).with_context(|| format!("reading {}", image.display()))?;
    // Each archive starts at a multiple of four bytes.
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    bytes.extend_from_slice(&cpio.finish());
    // Not initramfs.img: `cargo xtask vm`'s run folder is the shared one.
    let path = dir.join("initramfs-run.img");
    fs::write(&path, bytes)?;
    Ok(path)
}

/// Builds Catnip in its own checkout, if there is one (docs/development/README.md,
/// "What you need"), and returns its program.
fn catnip() -> Result<Option<PathBuf>> {
    let Some(dir) = catnip_dir() else { return Ok(None) };
    eprintln!("xtask: cargo xtask build --release, in {}", dir.display());
    let mut cmd = Command::new("cargo");
    cmd.args(["xtask", "build", "--release"]).current_dir(&dir);
    // Catnip's own toolchain and target folder, not this workspace's.
    for var in ["CARGO", "CARGO_TARGET_DIR", "RUSTC", "RUSTDOC", "RUSTUP_TOOLCHAIN"] {
        cmd.env_remove(var);
    }
    crate::run(&mut cmd).context("building Catnip")?;
    let efi = dir.join("target/xtask/x86_64-release/catnipx64.efi");
    if !efi.is_file() {
        bail!("Catnip's build left no {}", efi.display());
    }
    Ok(Some(efi))
}

/// `catnipctl`, built in Catnip's checkout.
fn catnipctl() -> Result<PathBuf> {
    let dir = catnip_dir().context("there is no checkout of Catnip")?;
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "-q", "-p", "catnipctl"]).current_dir(&dir);
    for var in ["CARGO", "CARGO_TARGET_DIR", "RUSTC", "RUSTDOC", "RUSTUP_TOOLCHAIN"] {
        cmd.env_remove(var);
    }
    crate::run(&mut cmd).context("building catnipctl")?;
    Ok(dir.join("target/debug/catnipctl"))
}

/// Catnip's checkout: `../catnip`, or `MLEM_CATNIP`.
pub fn catnip_dir() -> Option<PathBuf> {
    let dir = std::env::var_os("MLEM_CATNIP").map_or_else(|| root().join("../catnip"), PathBuf::from);
    dir.join("Cargo.toml").is_file().then_some(dir)
}

/// The `[[entry]]` that boots the VM's kernel, with this run's command line.
fn catnip_entry(line: &str) -> String {
    let quoted = line.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        "\n# Added by cargo xtask vm, for this run.\n[[entry]]\nid = \"linux\"\ntitle = \"Linux (the test VM)\"\n\
         kernel = \"/vmlinuz-linux\"\ninitrd = [\"/initramfs-linux.img\"]\noptions = \"{quoted}\"\n"
    )
}

/// OVMF's code and the template of its variables, as distributions install
/// them. MLEM_OVMF_CODE and MLEM_OVMF_VARS say where they are elsewhere.
fn ovmf() -> Result<(PathBuf, PathBuf)> {
    const KNOWN: &[(&str, &str)] = &[
        // Arch (edk2-ovmf)
        ("/usr/share/edk2/x64/OVMF_CODE.4m.fd", "/usr/share/edk2/x64/OVMF_VARS.4m.fd"),
        // Debian, Ubuntu (ovmf)
        ("/usr/share/OVMF/OVMF_CODE_4M.fd", "/usr/share/OVMF/OVMF_VARS_4M.fd"),
        // Fedora (edk2-ovmf)
        ("/usr/share/edk2/ovmf/OVMF_CODE.fd", "/usr/share/edk2/ovmf/OVMF_VARS.fd"),
    ];
    if let (Some(code), Some(vars)) = (std::env::var_os("MLEM_OVMF_CODE"), std::env::var_os("MLEM_OVMF_VARS")) {
        return Ok((code.into(), vars.into()));
    }
    KNOWN
        .iter()
        .find(|(code, vars)| Path::new(code).is_file() && Path::new(vars).is_file())
        .map(|(code, vars)| (code.into(), vars.into()))
        .context("OVMF not found: install edk2-ovmf, or set MLEM_OVMF_CODE and MLEM_OVMF_VARS")
}

fn kvm_available() -> bool {
    File::options().read(true).write(true).open("/dev/kvm").is_ok()
}

/// Every file under `dir`, as `(path on the ESP, path here)`.
fn list_tree(dir: &Path, prefix: &str, files: &mut Vec<esp::EspFile>) -> Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
        let entry = entry?;
        let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
        if entry.file_type()?.is_dir() {
            list_tree(&entry.path(), &format!("{name}/"), files)?;
        } else {
            files.push((name, entry.path()));
        }
    }
    Ok(())
}

/// Copies a folder to one that is not there yet, with all that is in it.
pub fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir(to).with_context(|| format!("creating {}", to.display()))?;
    for entry in fs::read_dir(from).with_context(|| format!("listing {}", from.display()))? {
        let entry = entry?;
        let (path, to) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&path, &to)?;
        } else if kind.is_symlink() {
            symlink(fs::read_link(&path)?, &to)?;
        } else {
            fs::copy(&path, &to).with_context(|| format!("copying {}", path.display()))?;
        }
    }
    Ok(())
}

/// The last lines of a file, for an error message.
pub fn tail(path: &Path, lines: usize) -> String {
    let text = fs::read(path).unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let all: Vec<&str> = text.lines().collect();
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
    if all.is_empty() {
        return format!("{name} is empty");
    }
    format!("the end of {name}:\n{}", all[all.len().saturating_sub(lines)..].join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entry_quotes_the_command_line() {
        let entry = catnip_entry(r#"quiet a="b c" d\e"#);
        assert!(entry.contains(r#"options = "quiet a=\"b c\" d\\e""#), "{entry}");
    }
}
