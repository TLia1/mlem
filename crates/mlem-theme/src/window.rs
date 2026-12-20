//! The windows that themes are drawn in. No desktop knows of them: whoever
//! has asked for one takes the picture from it. Mrrp's, with a clock that
//! the entry's fade shares with Slint's animations.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter, WindowEvent, set_platform, update_timers_and_animations};
use slint::{PhysicalSize, PlatformError};

use crate::Monitor;

/// Gives each theme the window that has been prepared for it.
#[derive(Clone)]
pub struct Windows {
    next: Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>>,
    /// When the clock began to run, as if it had never stopped since.
    began: Rc<Cell<Instant>>,
    /// The time for animations, if it stands still.
    stopped_at: Rc<Cell<Option<Duration>>>,
}

impl Windows {
    /// To be called once, before the first theme is shown. The clock stands
    /// still at zero until [`Windows::go`]: a theme that starts an animation
    /// as it is created starts it with its entry, however long its pictures
    /// took to prepare.
    pub fn install() -> Result<Self, PlatformError> {
        let windows = Self {
            next: Rc::default(),
            began: Rc::new(Cell::new(Instant::now())),
            stopped_at: Rc::new(Cell::new(Some(Duration::ZERO))),
        };
        set_platform(Box::new(windows.clone())).map_err(|e| e.to_string())?;
        Ok(windows)
    }

    /// The clock runs on from where it stands. Nothing if it runs.
    pub fn go(&self) {
        if let Some(at) = self.stopped_at.take() {
            self.began.set(Instant::now().checked_sub(at).unwrap_or_else(Instant::now));
        }
    }

    /// From now on it is so long after the beginning, until somebody says
    /// otherwise: an animation is where it is at that time, also on a slow
    /// computer.
    pub fn stop_time(&self, at: Duration) {
        self.stopped_at.set(Some(at));
        update_timers_and_animations();
    }

    /// The time of animations: since the beginning, or where it stands.
    pub fn now(&self) -> Duration {
        self.stopped_at.get().unwrap_or_else(|| self.began.get().elapsed())
    }

    /// The window for the theme that is created next. It has its size from
    /// the beginning, so nothing is laid out twice.
    pub(crate) fn prepare(&self, monitor: Monitor) -> Rc<MinimalSoftwareWindow> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
        window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: monitor.scale });
        window.set_size(PhysicalSize::new(monitor.width, monitor.height));
        self.next.replace(Some(window.clone()));
        window
    }
}

impl std::fmt::Debug for Windows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Windows")
    }
}

impl Platform for Windows {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        match self.next.borrow_mut().take() {
            Some(window) => Ok(window),
            None => Err("a theme wants a second window".into()),
        }
    }

    fn duration_since_start(&self) -> Duration {
        self.now()
    }
}
