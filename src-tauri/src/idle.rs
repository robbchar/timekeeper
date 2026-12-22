//! How long since the user last touched the keyboard or mouse: `GetLastInputInfo` on Windows,
//! Wayland idle notifications (`ext-idle-notify-v1`) on Linux. The rules for acting on it are
//! `timekeeper_core::idle`.

#[cfg(target_os = "linux")]
pub use wayland::{idle_for, supported};

/// Whether `idle_for` can answer here; the UI hides the idle setting when it can't.
#[cfg(windows)]
pub fn supported() -> bool {
    true
}

/// Time since the last input in this session, or `None` where that can't be read.
#[cfg(windows)]
pub fn idle_for() -> Option<std::time::Duration> {
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: `info` is a LASTINPUTINFO with `cbSize` set, as the call requires.
    if unsafe { GetLastInputInfo(&mut info) } == 0 {
        return None;
    }
    // Both are 32-bit tick counts that wrap every ~49.7 days; the wrapping difference stays right.
    // SAFETY: GetTickCount has no preconditions.
    let ms = unsafe { GetTickCount() }.wrapping_sub(info.dwTime);
    Some(std::time::Duration::from_millis(ms.into()))
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn supported() -> bool {
    false
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn idle_for() -> Option<std::time::Duration> {
    None
}

/// Turns an idle notification's `idled` and `resumed` events into the time since the last input.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug)]
struct InputClock {
    /// The notification's timeout: `idled` arrives this long after the last input.
    after: chrono::Duration,
    /// The last input, once `idled` says none has come since; `None` while input keeps coming.
    idle_since: Option<chrono::DateTime<chrono::Utc>>,
}

#[cfg(any(target_os = "linux", test))]
impl InputClock {
    fn new(after: chrono::Duration) -> Self {
        Self {
            after,
            idle_since: None,
        }
    }

    fn idled(&mut self, now: chrono::DateTime<chrono::Utc>) {
        self.idle_since.get_or_insert(now - self.after);
    }

    fn resumed(&mut self) {
        self.idle_since = None;
    }

    /// Before `idled`, all that's known is "under `after`", which reads as input just now.
    fn idle_for(&self, now: chrono::DateTime<chrono::Utc>) -> std::time::Duration {
        self.idle_since
            .and_then(|since| (now - since).to_std().ok())
            .unwrap_or_default()
    }
}

/// Listens on a Wayland connection of its own, not GTK's, so it works whatever backend GTK uses.
#[cfg(target_os = "linux")]
mod wayland {
    use super::InputClock;
    use crate::lock_recovering;
    use chrono::Utc;
    use std::sync::{Arc, Mutex, OnceLock};
    use wayland_client::globals::{registry_queue_init, GlobalListContents};
    use wayland_client::protocol::{wl_registry, wl_seat::WlSeat};
    use wayland_client::{delegate_noop, Connection, Dispatch, Proxy, QueueHandle};
    use wayland_protocols::ext::idle_notify::v1::client::{
        ext_idle_notification_v1::{self, ExtIdleNotificationV1},
        ext_idle_notifier_v1::ExtIdleNotifierV1,
    };

    /// `idled` comes this long after the last input: well under any threshold.
    const NOTIFY_AFTER_MS: u32 = 5_000;

    /// `None` once the connection has dropped.
    type Shared = Arc<Mutex<Option<InputClock>>>;

    /// Connects on first use; `None` where there is no compositor offering idle notifications.
    fn clock() -> Option<&'static Shared> {
        static CLOCK: OnceLock<Option<Shared>> = OnceLock::new();
        CLOCK
            .get_or_init(|| {
                listen()
                    .map_err(|e| eprintln!("idle time is unavailable: {e}"))
                    .ok()
            })
            .as_ref()
    }

    pub fn supported() -> bool {
        clock().is_some()
    }

    pub fn idle_for() -> Option<std::time::Duration> {
        let clock = lock_recovering(clock()?);
        clock.as_ref().map(|c| c.idle_for(Utc::now()))
    }

    struct Listener {
        clock: Shared,
        _notification: ExtIdleNotificationV1,
    }

    fn listen() -> Result<Shared, Box<dyn std::error::Error>> {
        let conn = Connection::connect_to_env()?;
        let (globals, mut queue) = registry_queue_init::<Listener>(&conn)?;
        let qh = queue.handle();
        let notifier: ExtIdleNotifierV1 = globals.bind(&qh, 1..=2, ())?;
        let seat: WlSeat = globals.bind(&qh, 1..=1, ())?;
        // Version 2 counts input alone, so an idle inhibitor (a playing video) can't hide time away.
        let notification = if notifier.version() >= 2 {
            notifier.get_input_idle_notification(NOTIFY_AFTER_MS, &seat, &qh, ())
        } else {
            notifier.get_idle_notification(NOTIFY_AFTER_MS, &seat, &qh, ())
        };
        let after = chrono::Duration::milliseconds(NOTIFY_AFTER_MS.into());
        let clock: Shared = Arc::new(Mutex::new(Some(InputClock::new(after))));
        let mut listener = Listener {
            clock: Arc::clone(&clock),
            _notification: notification,
        };
        queue.roundtrip(&mut listener)?;
        std::thread::Builder::new()
            .name("idle".into())
            .spawn(move || {
                let err = loop {
                    if let Err(e) = queue.blocking_dispatch(&mut listener) {
                        break e;
                    }
                };
                eprintln!("idle notifications stopped: {err}");
                *lock_recovering(&listener.clock) = None;
            })?;
        Ok(clock)
    }

    impl Dispatch<ExtIdleNotificationV1, ()> for Listener {
        fn event(
            listener: &mut Self,
            _: &ExtIdleNotificationV1,
            event: ext_idle_notification_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            let mut clock = lock_recovering(&listener.clock);
            let Some(clock) = clock.as_mut() else { return };
            match event {
                ext_idle_notification_v1::Event::Idled => clock.idled(Utc::now()),
                ext_idle_notification_v1::Event::Resumed => clock.resumed(),
                _ => {}
            }
        }
    }

    /// Globals that come and go after startup don't matter here.
    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Listener {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    delegate_noop!(Listener: ignore ExtIdleNotifierV1);
    delegate_noop!(Listener: ignore WlSeat);
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn reads_the_idle_time() {
        // Any session has had input at some point; this checks the call succeeds and is sane.
        let idle = super::idle_for().expect("GetLastInputInfo");
        assert!(idle < std::time::Duration::from_secs(50 * 24 * 3600));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod wayland_tests {
    #[test]
    #[ignore = "needs a Wayland compositor with idle notifications"]
    fn reads_the_idle_time_from_the_compositor() {
        assert!(super::supported());
        let idle = super::idle_for().expect("idle notifications");
        assert!(idle < std::time::Duration::from_secs(24 * 3600));
    }
}

#[cfg(test)]
mod clock_tests {
    use super::InputClock;
    use chrono::{DateTime, Duration, Utc};
    use timekeeper_core::idle::{idle_action, IdleAction};

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }
    const AFTER: Duration = Duration::seconds(5);
    fn secs(s: u64) -> std::time::Duration {
        std::time::Duration::from_secs(s)
    }

    #[test]
    fn input_counts_as_just_now_until_idled() {
        let clock = InputClock::new(AFTER);
        assert_eq!(clock.idle_for(at("2026-12-21T15:00:00Z")), secs(0));
    }

    #[test]
    fn idled_dates_the_last_input_one_timeout_back() {
        let mut clock = InputClock::new(AFTER);
        clock.idled(at("2026-12-21T15:00:05Z"));
        assert_eq!(clock.idle_for(at("2026-12-21T15:00:05Z")), secs(5));
        assert_eq!(clock.idle_for(at("2026-12-21T15:10:00Z")), secs(600));
    }

    #[test]
    fn resumed_is_input_now() {
        let mut clock = InputClock::new(AFTER);
        clock.idled(at("2026-12-21T15:00:05Z"));
        clock.resumed();
        assert_eq!(clock.idle_for(at("2026-12-21T15:10:00Z")), secs(0));
    }

    #[test]
    fn a_repeated_idled_keeps_the_first_start() {
        let mut clock = InputClock::new(AFTER);
        clock.idled(at("2026-12-21T15:00:05Z"));
        clock.idled(at("2026-12-21T15:03:00Z"));
        assert_eq!(clock.idle_for(at("2026-12-21T15:10:00Z")), secs(600));
    }

    #[test]
    fn a_clock_set_back_reads_as_no_idle_time() {
        let mut clock = InputClock::new(AFTER);
        clock.idled(at("2026-12-21T15:00:05Z"));
        assert_eq!(clock.idle_for(at("2026-12-21T14:00:00Z")), secs(0));
    }

    /// The ticker's view: last input = now - idle_for, judged by core's rules.
    #[test]
    fn an_away_stretch_marks_then_asks() {
        let twenty = Some(Duration::minutes(20));
        let mut clock = InputClock::new(AFTER);
        let seen = |c: &InputClock, now| now - Duration::from_std(c.idle_for(now)).unwrap();
        let act = |c: &InputClock, since, now| idle_action(twenty, true, since, seen(c, now), now);

        let typing = at("2026-12-21T15:00:00Z");
        assert_eq!(act(&clock, None, typing), IdleAction::Nothing);

        clock.idled(at("2026-12-21T15:00:05Z"));
        assert_eq!(
            act(&clock, None, at("2026-12-21T15:19:59Z")),
            IdleAction::Nothing
        );
        let gone = at("2026-12-21T15:00:00Z");
        assert_eq!(
            act(&clock, None, at("2026-12-21T15:20:00Z")),
            IdleAction::MarkIdle(gone)
        );
        assert_eq!(
            act(&clock, Some(gone), at("2026-12-21T15:40:00Z")),
            IdleAction::Nothing
        );

        clock.resumed();
        let back = at("2026-12-21T15:45:00Z");
        assert_eq!(
            act(&clock, Some(gone), back),
            IdleAction::Ask {
                since: gone,
                returned_at: back
            }
        );
    }
}
