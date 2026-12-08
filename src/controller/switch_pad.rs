//! Read a Nintendo Switch Pro Controller on Windows from the reports it sends itself.
//!
//! Windows does not describe this controller as a gamepad, so the launcher's gamepad library maps
//! its report onto numbered elements it cannot name, and the launcher pressed keys at itself until
//! it closed (issue 326). The controller's own report 0x30 carries the buttons and both sticks
//! correctly, which is the same reading the game gets, so on Windows the launcher reads the
//! controller directly and drives navigation from that. The controller is opened shared, so the
//! game keeps using it at the same time.
//!
//! [`super::switch_report`] holds the decode, which is checked on every system; this file holds the
//! reading state and the deadline rules, and its `windows` child holds the Windows calls.

use super::Press;
use super::switch_report::{Sample, nav};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(windows)]
#[path = "switch_pad/windows.rs"]
mod windows;

/// How long the launcher waits for any report on an interface before treating it as silent.
const REPORT_WAIT: Duration = Duration::from_secs(3);

/// How long a reading counts as current. A wired pad reports about seventy times a second, so this
/// only ever ages out a pad that stopped reporting with a stick still pushed, or went away.
const CURRENT: Duration = Duration::from_millis(500);

/// Why the launcher stopped reading one interface. A timeout is not a read error: the handle is
/// still open, but the controller is not saying anything.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Failure {
    Read,
    Timeout,
}

/// One source of reports, so the reading rules and their checks do not need a Windows handle.
pub(super) trait ReportSource {
    /// Wait up to `wait` for one report. `Ok(None)` means a report arrived but was not a usable
    /// Switch input report, which is different from a source that never answers.
    fn read(&mut self, wait: Duration) -> Result<Option<Sample>, Failure>;
}

pub(super) trait Clock {
    fn millis(&self) -> u128;
}

#[cfg(windows)]
struct SystemClock(Instant);

#[cfg(windows)]
impl SystemClock {
    fn start() -> Self {
        Self(Instant::now())
    }
}

#[cfg(windows)]
impl Clock for SystemClock {
    fn millis(&self) -> u128 {
        self.0.elapsed().as_millis()
    }
}

#[derive(Default)]
struct Latest {
    sample: Option<Sample>,
    at: Option<Instant>,
    revision: u64,
    consumed: u64,
}

/// What the launcher's poll needs from the native reading. `press` is the current direction, which
/// stays present while it is held. `fresh` says a report has arrived since the last poll, so the
/// repeat timer can tell a held direction from a stream that stopped.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Reading {
    pub press: Option<Press>,
    pub fresh: bool,
}

/// The controller the launcher is reading itself, shared between the reader and the launcher's
/// poll. Cloning it hands out another handle on the same reading.
#[derive(Clone, Default)]
pub(crate) struct Pads(Arc<Mutex<Latest>>);

impl Pads {
    /// Start reading. The reader runs for the life of the launcher and finds the controller again
    /// after it is replugged, which is what a wired pad does whenever its cable is moved.
    #[cfg(windows)]
    pub(crate) fn start() -> Pads {
        let pads = Pads::default();
        let reading = pads.clone();
        if std::thread::Builder::new()
            .name("longshot-switch-pad".to_owned())
            .spawn(move || windows::reader(reading))
            .is_err()
        {
            crate::diagnostics::event("Controller reader could not start");
        }
        pads
    }

    /// What the controller is doing now and whether a report has arrived since the last poll.
    pub(crate) fn reading(&self) -> Reading {
        self.reading_at(Instant::now())
    }

    fn reading_at(&self, now: Instant) -> Reading {
        let Ok(mut latest) = self.0.lock() else {
            return Reading::default();
        };
        if latest.at.is_none_or(|at| now.duration_since(at) >= CURRENT) {
            latest.consumed = latest.revision;
            return Reading::default();
        }
        let Some(sample) = latest.sample else {
            return Reading::default();
        };
        let fresh = latest.consumed != latest.revision;
        latest.consumed = latest.revision;
        Reading {
            press: nav(&sample),
            fresh,
        }
    }

    fn note(&self, sample: Sample) {
        self.note_at(sample, Instant::now());
    }

    fn note_at(&self, sample: Sample, at: Instant) {
        if let Ok(mut latest) = self.0.lock() {
            latest.sample = Some(sample);
            latest.at = Some(at);
            latest.revision = latest.revision.wrapping_add(1);
        }
    }

    fn quiet(&self) {
        if let Ok(mut latest) = self.0.lock() {
            latest.sample = None;
            latest.at = None;
            latest.consumed = latest.revision;
        }
    }
}

/// Read one interface until it stops being usable. A stream with no usable report within
/// [`REPORT_WAIT`] is not this controller and is abandoned; a stream that stops reporting after a
/// valid sample is abandoned too, so the next interface can be tried.
pub(super) fn read_reports(
    pads: &Pads,
    source: &mut dyn ReportSource,
    clock: &dyn Clock,
) -> Failure {
    let began = clock.millis();
    let mut last_report = began;
    let mut reporting = false;
    loop {
        // Pass the remaining part of the deadline to the source. A stream that keeps sending
        // reports this launcher cannot use must not extend the three seconds indefinitely.
        let reference = if reporting { last_report } else { began };
        let elapsed = clock.millis().saturating_sub(reference);
        if elapsed >= REPORT_WAIT.as_millis() {
            return if reporting {
                Failure::Timeout
            } else {
                Failure::Read
            };
        }
        let remaining = REPORT_WAIT.saturating_sub(Duration::from_millis(
            u64::try_from(elapsed).unwrap_or(u64::MAX),
        ));
        match source.read(remaining) {
            Ok(Some(sample)) => {
                if !reporting {
                    reporting = true;
                    crate::diagnostics::event("Switch controller read from its own reports");
                }
                last_report = clock.millis();
                pads.note(sample);
            }
            Ok(None) => {}
            Err(Failure::Timeout) => {
                return if reporting {
                    Failure::Timeout
                } else {
                    Failure::Read
                };
            }
            Err(failure) => return failure,
        }
    }
}

/// Try each matching interface in turn until one keeps reporting. A failure releases the source
/// before the next candidate opens, so a device that never answers cannot hide a healthy one.
pub(super) fn try_candidates<S, I, O>(
    pads: &Pads,
    candidates: I,
    mut open: O,
    clock: &dyn Clock,
) -> bool
where
    I: IntoIterator,
    O: FnMut(I::Item) -> Option<S>,
    S: ReportSource,
{
    let mut opened = false;
    for candidate in candidates {
        let Some(mut source) = open(candidate) else {
            continue;
        };
        opened = true;
        read_reports(pads, &mut source, clock);
        pads.quiet();
    }
    opened
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        collections::VecDeque,
        rc::Rc,
    };

    #[derive(Clone)]
    struct FakeClock(Rc<Cell<u128>>);

    impl FakeClock {
        fn new() -> Self {
            Self(Rc::new(Cell::new(0)))
        }

        fn advance(&self, millis: u128) {
            self.0.set(self.0.get() + millis);
        }
    }

    impl Clock for FakeClock {
        fn millis(&self) -> u128 {
            self.0.get()
        }
    }

    #[derive(Clone)]
    enum Reply {
        Sample(Sample),
        Empty,
        Timeout,
        Read,
    }

    struct ScriptSource {
        replies: VecDeque<Reply>,
        events: Rc<RefCell<Vec<&'static str>>>,
        name: &'static str,
        advance: u128,
        clock: FakeClock,
        waits: Rc<RefCell<Vec<Duration>>>,
    }

    impl ScriptSource {
        fn new(
            replies: Vec<Reply>,
            events: Rc<RefCell<Vec<&'static str>>>,
            name: &'static str,
            clock: FakeClock,
        ) -> Self {
            Self {
                replies: replies.into(),
                events,
                name,
                advance: 0,
                clock,
                waits: Rc::new(RefCell::new(Vec::new())),
            }
        }

        fn advancing(mut self, millis: u128) -> Self {
            self.advance = millis;
            self
        }

        fn recording_waits(mut self, waits: Rc<RefCell<Vec<Duration>>>) -> Self {
            self.waits = waits;
            self
        }
    }

    impl ReportSource for ScriptSource {
        fn read(&mut self, wait: Duration) -> Result<Option<Sample>, Failure> {
            self.events.borrow_mut().push(self.name);
            self.waits.borrow_mut().push(wait);
            self.clock.advance(self.advance);
            match self.replies.pop_front().unwrap_or(Reply::Timeout) {
                Reply::Sample(sample) => Ok(Some(sample)),
                Reply::Empty => Ok(None),
                Reply::Timeout => Err(Failure::Timeout),
                Reply::Read => Err(Failure::Read),
            }
        }
    }

    impl Drop for ScriptSource {
        fn drop(&mut self) {
            self.events.borrow_mut().push(if self.name == "A read" {
                "A closed"
            } else {
                "B closed"
            });
        }
    }

    fn down() -> Sample {
        Sample {
            dpad_down: true,
            ..Sample::default()
        }
    }

    fn left() -> Sample {
        Sample {
            dpad_left: true,
            ..Sample::default()
        }
    }

    #[test]
    fn a_native_direction_is_reported_once_per_report() {
        let pads = Pads::default();
        let now = Instant::now();
        pads.note_at(down(), now);
        assert_eq!(
            pads.reading_at(now),
            Reading {
                press: Some(Press::Down),
                fresh: true
            }
        );
        assert_eq!(
            pads.reading_at(now),
            Reading {
                press: Some(Press::Down),
                fresh: false
            }
        );
        pads.note_at(down(), now);
        assert_eq!(
            pads.reading_at(now),
            Reading {
                press: Some(Press::Down),
                fresh: true
            }
        );
    }

    #[test]
    fn a_poll_without_a_new_report_is_not_a_release() {
        let pads = Pads::default();
        let now = Instant::now();
        pads.note_at(down(), now);
        assert_eq!(pads.reading_at(now).press, Some(Press::Down));
        let held = pads.reading_at(now + Duration::from_millis(1));
        assert_eq!(held.press, Some(Press::Down));
        assert!(
            !held.fresh,
            "the same report must not look like a new press"
        );
    }

    #[test]
    fn a_stopped_stream_does_not_repeat_its_last_direction() {
        let pads = Pads::default();
        let now = Instant::now();
        pads.note_at(down(), now);
        assert_eq!(
            pads.reading_at(now),
            Reading {
                press: Some(Press::Down),
                fresh: true
            }
        );
        assert_eq!(
            pads.reading_at(now + Duration::from_millis(100)),
            Reading {
                press: Some(Press::Down),
                fresh: false
            }
        );
        assert_eq!(
            pads.reading_at(now + Duration::from_millis(600)),
            Reading::default()
        );
    }

    #[test]
    fn a_source_with_only_wrong_reports_is_abandoned() {
        let pads = Pads::default();
        let clock = FakeClock::new();
        let events = Rc::new(RefCell::new(Vec::new()));
        let waits = Rc::new(RefCell::new(Vec::new()));
        let mut source = ScriptSource::new(vec![Reply::Empty; 40], events, "wrong", clock.clone())
            .advancing(100)
            .recording_waits(waits.clone());

        assert_eq!(read_reports(&pads, &mut source, &clock), Failure::Read);
        assert_eq!(pads.reading().press, None);
        let waits = waits.borrow();
        assert!(
            waits.last().is_some_and(|wait| *wait < REPORT_WAIT),
            "an unusable stream kept the full wait: {waits:?}"
        );
    }

    #[test]
    fn a_source_that_stops_after_one_report_is_abandoned_and_the_next_is_tried() {
        let pads = Pads::default();
        let clock = FakeClock::new();
        let events = Rc::new(RefCell::new(Vec::new()));
        let (a_events, b_events) = (events.clone(), events.clone());
        let (a_clock, b_clock) = (clock.clone(), clock.clone());
        let mut opened = Vec::new();

        let opened_any = try_candidates(
            &pads,
            ["A", "B"],
            |name| {
                opened.push(name);
                Some(match name {
                    "A" => ScriptSource::new(
                        vec![Reply::Sample(down()), Reply::Timeout],
                        a_events.clone(),
                        "A read",
                        a_clock.clone(),
                    ),
                    _ => ScriptSource::new(
                        vec![Reply::Sample(left()), Reply::Read],
                        b_events.clone(),
                        "B read",
                        b_clock.clone(),
                    ),
                })
            },
            &clock,
        );

        assert!(opened_any);
        assert_eq!(opened, ["A", "B"]);
        assert_eq!(
            events.borrow().as_slice(),
            [
                "A read", "A read", "A closed", "B read", "B read", "B closed"
            ]
        );
    }

    #[test]
    fn a_valid_report_drives_navigation_before_its_source_is_released() {
        let pads = Pads::default();
        let clock = FakeClock::new();
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut source = ScriptSource::new(
            vec![Reply::Sample(left()), Reply::Read],
            events,
            "good",
            clock.clone(),
        );

        assert_eq!(read_reports(&pads, &mut source, &clock), Failure::Read);
        assert_eq!(
            pads.reading(),
            Reading {
                press: Some(Press::Left),
                fresh: true
            }
        );
    }

    #[test]
    fn a_candidate_that_never_answers_does_not_hide_a_healthy_one() {
        let pads = Pads::default();
        let clock = FakeClock::new();
        let events = Rc::new(RefCell::new(Vec::new()));
        let (a_events, b_events) = (events.clone(), events.clone());
        let (a_clock, b_clock) = (clock.clone(), clock.clone());

        let opened_any = try_candidates(
            &pads,
            ["A", "B"],
            |name| {
                Some(match name {
                    "A" => ScriptSource::new(
                        vec![Reply::Timeout],
                        a_events.clone(),
                        "A read",
                        a_clock.clone(),
                    ),
                    _ => ScriptSource::new(
                        vec![Reply::Sample(left()), Reply::Read],
                        b_events.clone(),
                        "B read",
                        b_clock.clone(),
                    ),
                })
            },
            &clock,
        );

        assert!(opened_any);
        assert_eq!(
            events.borrow().as_slice(),
            ["A read", "A closed", "B read", "B read", "B closed"]
        );
    }
}
