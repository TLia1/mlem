//! The window on the desktop. It shows the monitor that exists only here,
//! made smaller if it does not fit, and gives what is typed to the made-up
//! boot, as `mlemd` would: the theme never sees a key.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use mlem_theme::Monitor;
use slint::platform::duration_until_next_timer_update;
use softbuffer::{Context, Surface};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, OwnedDisplayHandle};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

use crate::boot::Play;
use crate::stage::Stage;

pub const KEYS: &str = "\
Keys in the window:
  F2   another size: 1280x800, 1920x1080, 3840x2160
  F3   another scale: 1, 1.25, 1.5, 2
  F5   load the theme again (it is loaded again by itself when a file is saved)
  F6   the next moment: boot, prompt, wrong, checking, messages, update, shutdown, reboot
  F7   the entry again, from the bridge frame
  F9   Caps Lock
  F10  a second keyboard layout
Type a passphrase into the prompt; \"wrong\" is refused.";

const SIZES: [(u32, u32); 3] = [(1280, 800), (1920, 1080), (3840, 2160)];
const SCALES: [f32; 4] = [1.0, 1.25, 1.5, 2.0];

/// How often the theme's files are looked at, and how long one frame takes.
const LOOK: Duration = Duration::from_millis(300);
const FRAME: Duration = Duration::from_millis(16);

/// What is around the monitor.
const AROUND: u32 = 0x0020_2020;

type Pixels = Surface<OwnedDisplayHandle, Rc<Window>>;

struct Desktop {
    stage: Stage,
    play: Play,
    window: Option<(Rc<Window>, Pixels)>,
    stamps: BTreeMap<PathBuf, SystemTime>,
    looked: Instant,
    /// When [`Play::next`] was set.
    since: Option<Instant>,
    started: Instant,
    error: Option<String>,
}

/// Opens the window, and returns when it is closed.
pub fn show(stage: Stage, play: Play) -> Result<(), String> {
    let now = Instant::now();
    let mut desktop = Desktop {
        stage,
        play,
        window: None,
        stamps: BTreeMap::new(),
        looked: now,
        since: None,
        started: now,
        error: None,
    };
    desktop.load()?;
    println!("{KEYS}");
    let events = EventLoop::new().map_err(|e| format!("no window can be opened here: {e}"))?;
    events.run_app(&mut desktop).map_err(|e| e.to_string())?;
    desktop.error.map_or(Ok(()), Err)
}

/// The one after `now`, and the first after the last.
fn after<T: PartialEq + Copy>(all: &[T], now: T) -> T {
    let next = all.iter().position(|one| *one == now).map_or(0, |index| (index + 1) % all.len());
    all[next]
}

impl Desktop {
    /// Loads the theme again, over the bridge frame, and says what is wrong
    /// with it. The entry plays at once.
    fn load(&mut self) -> Result<(), String> {
        self.stamps = self.stage.stamps();
        let began = Instant::now();
        let problems = self.stage.load()?;
        crate::report(&problems);
        println!("loaded in {} ms", began.elapsed().as_millis());
        self.stage.enter();
        Ok(())
    }

    fn load_or_end(&mut self, events: &ActiveEventLoop) {
        if let Err(e) = self.load() {
            self.error = Some(e);
            events.exit();
        }
    }

    /// What one of the preview's own keys does. Returns whether it is one.
    fn on_own_key(&mut self, key: NamedKey, events: &ActiveEventLoop) -> bool {
        let monitor = self.stage.monitor;
        match key {
            NamedKey::F2 => {
                let (width, height) = after(&SIZES, (monitor.width, monitor.height));
                self.stage.monitor = Monitor { width, height, scale: crate::catnip_scale(height), ..monitor };
                self.load_or_end(events);
            }
            NamedKey::F3 => {
                self.stage.monitor = Monitor { scale: after(&SCALES, monitor.scale), ..monitor };
                self.load_or_end(events);
            }
            NamedKey::F5 | NamedKey::F7 => self.load_or_end(events),
            NamedKey::F6 => {
                self.since = None;
                let next = self.play.moment().next();
                self.play.go_to(next);
                println!("{next:?}");
            }
            NamedKey::F9 => self.play.toggle_caps_lock(),
            NamedKey::F10 => self.play.toggle_layout(),
            NamedKey::Backspace => self.play.erase(),
            NamedKey::Escape => self.play.clear(),
            NamedKey::Enter => {
                self.since = Some(Instant::now());
                self.play.submit();
            }
            NamedKey::Space => self.play.type_text(" "),
            _ => return false,
        }
        if let Some((window, _)) = &self.window {
            let Monitor { width, height, scale, .. } = self.stage.monitor;
            window.set_title(&format!("mlem-preview · {width} × {height} · scale {scale}"));
            window.request_redraw();
        }
        true
    }

    /// How a point in the window becomes one on the monitor: how much
    /// smaller it is, and where it begins.
    fn fit(&self, window: PhysicalSize<u32>) -> (f64, f64, f64) {
        let Monitor { width, height, .. } = self.stage.monitor;
        let (wide, high) = (f64::from(window.width.max(1)), f64::from(window.height.max(1)));
        let factor = (f64::from(width) / wide).max(f64::from(height) / high).max(1.0);
        let left = (wide - f64::from(width) / factor) / 2.0;
        let top = (high - f64::from(height) / factor) / 2.0;
        (factor, left.floor(), top.floor())
    }

    /// Draws the monitor into the window.
    fn paint(&mut self) -> Result<(), String> {
        let Some(size) = self.window.as_ref().map(|(window, _)| window.inner_size()) else { return Ok(()) };
        let (Some(width), Some(height)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return Ok(());
        };
        let (factor, left, top) = self.fit(size);
        let Some((window, pixels)) = &mut self.window else { return Ok(()) };
        pixels.resize(width, height).map_err(|e| e.to_string())?;
        let mut buffer = pixels.buffer_mut().map_err(|e| e.to_string())?;
        // Four points of what becomes one pixel are enough to read small text.
        let points: &[f64] = if factor > 1.0 { &[0.25, 0.75] } else { &[0.5] };
        for (y, row) in buffer.chunks_exact_mut(size.width as usize).enumerate() {
            for (x, pixel) in row.iter_mut().enumerate() {
                let mut sum = [0_u32; 3];
                let mut count = 0;
                for (inside_y, inside_x) in points.iter().flat_map(|y| points.iter().map(move |x| (y, x))) {
                    let from = (
                        ((x as f64 - left + inside_x) * factor).floor(),
                        ((y as f64 - top + inside_y) * factor).floor(),
                    );
                    if from.0 < 0.0 || from.1 < 0.0 {
                        continue;
                    }
                    if let Some(colour) = self.stage.pixel(from.0 as u32, from.1 as u32) {
                        sum.iter_mut().zip(colour).for_each(|(sum, part)| *sum += u32::from(part));
                        count += 1;
                    }
                }
                let [red, green, blue] = sum.map(|part| part.checked_div(count).unwrap_or_default());
                *pixel = if count == 0 { AROUND } else { red << 16 | green << 8 | blue };
            }
        }
        window.pre_present_notify();
        buffer.present().map_err(|e| e.to_string())
    }

    /// Loads the theme again if one of its files is not as it was.
    fn look(&mut self, events: &ActiveEventLoop) {
        if self.looked.elapsed() < LOOK {
            return;
        }
        self.looked = Instant::now();
        if self.stage.stamps() != self.stamps {
            self.load_or_end(events);
        }
    }

    /// What was only a matter of time in the made-up boot.
    fn go_on(&mut self) {
        match (self.play.waits(), self.since) {
            (Some(after), Some(since)) if since.elapsed() >= after => {
                self.play.go_on();
                // The next step, if there is one, counts from now.
                self.since = self.play.waits().map(|_| Instant::now());
            }
            (Some(_), None) => self.since = Some(Instant::now()),
            _ => {}
        }
    }
}

impl ApplicationHandler for Desktop {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let Monitor { width, height, .. } = self.stage.monitor;
        let room = events.primary_monitor().or_else(|| events.available_monitors().next()).map(|m| m.size());
        let room = room.unwrap_or(PhysicalSize::new(1920, 1080));
        let factor = (f64::from(width) / (f64::from(room.width) * 0.9))
            .max(f64::from(height) / (f64::from(room.height) * 0.85))
            .max(1.0);
        let size = PhysicalSize::new(f64::from(width) / factor, f64::from(height) / factor);
        let attributes = Window::default_attributes().with_title("mlem-preview").with_inner_size(size);
        let open = || {
            let window = Rc::new(events.create_window(attributes).map_err(|e| e.to_string())?);
            let context = Context::new(events.owned_display_handle()).map_err(|e| e.to_string())?;
            let pixels = Surface::new(&context, window.clone()).map_err(|e| e.to_string())?;
            Ok((window, pixels))
        };
        match open() {
            Ok(window) => self.window = Some(window),
            Err(e) => {
                self.error = Some(e);
                events.exit();
            }
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => events.exit(),
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.paint() {
                    self.error = Some(e);
                    events.exit();
                }
            }
            WindowEvent::Resized(_) => {
                if let Some((window, _)) = &self.window {
                    window.request_redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                match &event.logical_key {
                    Key::Named(key) => {
                        if event.repeat && !matches!(key, NamedKey::Backspace) {
                            return;
                        }
                        self.on_own_key(*key, events);
                    }
                    Key::Character(_) => {
                        if let Some(text) = event.text.as_deref() {
                            self.play.type_text(text);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        self.look(events);
        self.go_on();
        if self.stage.draw(self.play.view(), self.started.elapsed())
            && let Some((window, _)) = &self.window
        {
            window.request_redraw();
        }
        let mut wait = LOOK;
        if self.stage.is_moving() {
            wait = FRAME;
        }
        if let Some(timer) = duration_until_next_timer_update() {
            wait = wait.min(timer);
        }
        if let (Some(after), Some(since)) = (self.play.waits(), self.since) {
            wait = wait.min(after.saturating_sub(since.elapsed()));
        }
        events.set_control_flow(ControlFlow::WaitUntil(Instant::now() + wait));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_name_the_passphrase_that_is_refused() {
        assert!(KEYS.contains(&format!("\"{}\" is refused", crate::boot::WRONG)));
    }

    #[test]
    fn the_next_one_comes_after_the_last() {
        assert_eq!([after(&SCALES, 1.0), after(&SCALES, 2.0), after(&SCALES, 1.75)], [1.25, 1.0, 1.0]);
    }
}
