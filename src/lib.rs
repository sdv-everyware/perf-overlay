// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! everyware_perf_overlay: a box on top of a harry app's screen with the frames a second, the
//! CPU time and the memory, for the person in front of the device.
//!
//! It needs no node in a design and no change in harry. A harry app owns the channel its
//! frames take to the looper; the overlay sits in that channel and adds its entries to the end
//! of every frame's display list, where they are drawn on top:
//!
//! ```text
//! harry's reducer ── frame ──► overlay ── frame + box ──► looper ──► display
//! ```
//!
//! An app gives it three things (`insert`, `PerfOverlay::listener`): the looper's sender, a
//! font family it loaded into the renderer, and a way to ask harry for a frame. Five quick taps
//! in the display's top left corner show and hide the box (`taps`).
//!
//! While the box is hidden a frame only passes through. While it is shown the numbers are made
//! once a second, and a frame is asked for only after a second in which the app drew none: an
//! app that draws is not made to draw more.

pub mod readout;
pub mod stats;
pub mod taps;

use har_platform_api::looper::{
    DisplayId, HandleEventStatus, LooperMessage, UiEventListener, ViewDescriptor,
};
use har_platform_api::user_input::UserInputEvent;
use readout::{Layout, Numbers};
use stats::Reading;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// How often the numbers are made.
const WINDOW: Duration = Duration::from_secs(1);
/// A frame that comes this soon after the overlay asked for one is the overlay's own: it is
/// not a frame of the app and is not counted.
const OWN_FRAME: Duration = Duration::from_millis(250);

/// What the app decides.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// A font family the app loaded into the renderer. A family the renderer does not have
    /// leaves the box without text.
    pub font_family: String,
    /// Shown from the start, without the gesture.
    pub shown: bool,
    /// The display the box is on and the gesture is taken from; None: every display.
    pub display: Option<DisplayId>,
    /// The text's size in pixels.
    pub font_size: f32,
    /// The box's left and top edge on the display, in pixels.
    pub position: (f32, f32),
}

impl Config {
    /// Hidden at the start, at the top left of every display.
    pub fn new(font_family: impl Into<String>) -> Self {
        Self {
            font_family: font_family.into(),
            shown: false,
            display: None,
            font_size: 22.0,
            position: (16.0, 16.0),
        }
    }
}

/// The app's hold on the overlay: shows and hides it.
#[derive(Clone)]
pub struct PerfOverlay {
    shown: Arc<AtomicBool>,
    refresh: Arc<dyn Fn() + Send + Sync>,
    display: Option<DisplayId>,
}

impl fmt::Debug for PerfOverlay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PerfOverlay").field("shown", &self.is_shown()).finish()
    }
}

impl PerfOverlay {
    /// Whether the box is shown.
    pub fn is_shown(&self) -> bool {
        self.shown.load(Ordering::Relaxed)
    }

    /// Shows or hides the box, with the next frame: one is asked for.
    pub fn show(&self, shown: bool) {
        self.shown.store(shown, Ordering::Relaxed);
        log::info!("perf overlay: {}", if shown { "shown" } else { "hidden" });
        (self.refresh)();
    }

    /// Shows the box when it is hidden, hides it when it is shown.
    pub fn toggle(&self) {
        self.show(!self.is_shown());
    }

    /// The app's listener with the gesture in front of it: every event still reaches `inner`,
    /// and five quick taps in the top left corner show or hide the box.
    pub fn listener<L: UiEventListener>(&self, inner: L) -> Listener<L> {
        Listener { inner, overlay: self.clone(), taps: taps::Taps::new() }
    }
}

/// An app's `UiEventListener` behind the overlay's gesture (`PerfOverlay::listener`).
#[derive(Debug)]
pub struct Listener<L> {
    inner: L,
    overlay: PerfOverlay,
    taps: taps::Taps,
}

impl<L: UiEventListener> UiEventListener for Listener<L> {
    fn handle_event(&mut self, event: UserInputEvent) -> HandleEventStatus {
        let raw = match &event {
            UserInputEvent::TouchEvent(touch) => Some(&touch.triggering_event),
            UserInputEvent::RawUserInputEvent(raw) => Some(raw),
            _ => None,
        };
        if let Some(raw) = raw {
            let here = self.overlay.display.is_none_or(|display| display == raw.display_id);
            if here && self.taps.feed(raw, Instant::now()) {
                self.overlay.toggle();
            }
        }
        self.inner.handle_event(event)
    }

    fn handle_container_size_change(&self, display_id: DisplayId, width: u32, height: u32) {
        self.inner.handle_container_size_change(display_id, width, height);
    }

    fn frame_presented(&mut self, display_id: DisplayId) {
        self.inner.frame_presented(display_id);
    }
}

/// Puts the overlay between an app's reducer and its looper. `looper` is the sender of the
/// looper's channel; the sender that comes back is the one the reducer gets instead
/// (`Reducer::execute`). `refresh` asks harry for a frame (the app sends `Actions::Refresh`):
/// it is called when the box is shown or hidden and, while it is shown, after a second in which
/// the app drew no frame of its own.
///
/// The overlay's thread ends when the reducer drops its sender or the looper is gone.
pub fn insert<F>(
    looper: Sender<LooperMessage>,
    config: Config,
    refresh: F,
) -> (Sender<LooperMessage>, PerfOverlay)
where
    F: Fn() + Send + Sync + 'static,
{
    let shown = Arc::new(AtomicBool::new(config.shown));
    let overlay =
        PerfOverlay { shown: shown.clone(), refresh: Arc::new(refresh), display: config.display };
    let (frames, from_reducer) = channel();
    let filter = Filter::new(config, shown, stats::clock_ticks_per_second(), Reading::take);
    let asking = overlay.clone();
    thread::Builder::new()
        .name("perf-overlay".to_string())
        .spawn(move || run(filter, from_reducer, looper, || (asking.refresh)()))
        .expect("the perf overlay's thread");
    (frames, overlay)
}

/// The overlay's thread: hands every message on, a frame with the box while it is shown.
fn run(
    mut filter: Filter,
    from_reducer: Receiver<LooperMessage>,
    looper: Sender<LooperMessage>,
    refresh: impl Fn(),
) {
    loop {
        // Hidden, there is nothing to do until a frame comes: showing the box asks for one.
        let received = match filter.until_numbers(Instant::now()) {
            Some(wait) => from_reducer.recv_timeout(wait),
            None => from_reducer.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let now = Instant::now();
        match received {
            Ok(mut message) => {
                filter.frame(&mut message, now);
                if looper.send(message).is_err() {
                    return;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if filter.numbers(now) {
            refresh();
        }
    }
}

/// The overlay's state, apart from its thread and from /proc: what `run` does with a message
/// and with the time.
struct Filter {
    layout: Layout,
    display: Option<DisplayId>,
    shown: Arc<AtomicBool>,
    ticks_per_second: u64,
    read: fn(Instant) -> Reading,
    /// The numbers are being made; None while the box is hidden.
    window: Option<Window>,
}

/// The second the numbers are made of.
struct Window {
    began: Instant,
    reading: Reading,
    /// The app's frames in it.
    frames: u32,
    /// When the overlay asked for a frame that has not come yet.
    asked: Option<Instant>,
    /// What the frames of this second get: the numbers of the second before.
    entries: Vec<display_list::DisplayListEntry>,
}

impl Filter {
    fn new(
        config: Config,
        shown: Arc<AtomicBool>,
        ticks_per_second: u64,
        read: fn(Instant) -> Reading,
    ) -> Self {
        let layout = Layout {
            font_family: config.font_family,
            font_size: config.font_size,
            x: config.position.0,
            y: config.position.1,
        };
        Self { layout, display: config.display, shown, ticks_per_second, read, window: None }
    }

    /// Follows `PerfOverlay::show`: the first second begins when the box is shown.
    fn follow(&mut self, now: Instant) {
        let shown = self.shown.load(Ordering::Relaxed);
        if !shown {
            self.window = None;
        } else if self.window.is_none() {
            let reading = (self.read)(now);
            // the memory is known at once; the frames and the CPU time take a second
            let usage = stats::usage(&reading, &reading, self.ticks_per_second);
            let entries = self.entries(&Numbers { fps: None, usage });
            self.window = Some(Window { began: now, reading, frames: 0, asked: None, entries });
        }
    }

    fn entries(&self, numbers: &Numbers) -> Vec<display_list::DisplayListEntry> {
        readout::entries(&readout::lines(numbers), &self.layout)
    }

    /// How long until the next numbers; None while the box is hidden.
    fn until_numbers(&mut self, now: Instant) -> Option<Duration> {
        self.follow(now);
        let window = self.window.as_ref()?;
        Some((window.began + WINDOW).saturating_duration_since(now))
    }

    /// A message on its way to the looper: a frame is counted and gets the box.
    fn frame(&mut self, message: &mut LooperMessage, now: Instant) {
        let views: &mut Vec<ViewDescriptor> = match message {
            LooperMessage::DisplayList(views)
            | LooperMessage::DocumentAndDisplayList(_, views, _)
            | LooperMessage::DisplayListAndCamera(views) => views,
            _ => return,
        };
        self.follow(now);
        let display = self.display;
        let Some(window) = self.window.as_mut() else { return };
        let mut drawn = false;
        for view in views.iter_mut().filter(|view| display.is_none_or(|d| d == view.display_id)) {
            drawn = true;
            for entry in &window.entries {
                view.display_list.push(entry.clone());
            }
        }
        if !drawn {
            return;
        }
        let own = window.asked.take().is_some_and(|asked| now.duration_since(asked) < OWN_FRAME);
        if !own {
            window.frames += 1;
        }
    }

    /// Makes the numbers when the second is over. True when a frame has to be asked for: the
    /// app drew none in that second, so none of its own is expected to show them. An app that
    /// draws shows them with its next frame, and the overlay adds no frame to what it counts.
    fn numbers(&mut self, now: Instant) -> bool {
        self.follow(now);
        let Some(window) = self.window.as_ref() else { return false };
        let elapsed = now.saturating_duration_since(window.began);
        if elapsed < WINDOW {
            return false;
        }
        let reading = (self.read)(now);
        let usage = stats::usage(&window.reading, &reading, self.ticks_per_second);
        let fps = (window.frames as f32 / elapsed.as_secs_f32()).round() as u32;
        let entries = self.entries(&Numbers { fps: Some(fps), usage });
        let still = window.frames == 0;
        self.window =
            Some(Window { began: now, reading, frames: 0, asked: still.then_some(now), entries });
        still
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use display_list::{DisplayList, DisplayListAppearance, DisplayListEntry};
    use har_platform_api::user_input::{RawInputEventType, RawUserInputEvent};
    use squoosh::drawable::bounds::Rect;
    use squoosh::drawable::style::Style;
    use std::sync::atomic::AtomicUsize;

    fn first() -> DisplayId {
        DisplayId::new(0)
    }

    fn second() -> DisplayId {
        DisplayId::new(1)
    }

    /// A fixed reading: the tests of the numbers themselves are in stats.rs.
    fn reading(at: Instant) -> Reading {
        Reading { resident_kb: Some(212 * 1024), ..Reading::none(at) }
    }

    fn filter(shown: bool, display: Option<DisplayId>) -> (Filter, Arc<AtomicBool>) {
        let flag = Arc::new(AtomicBool::new(shown));
        let config = Config { shown, display, ..Config::new("A Face") };
        (Filter::new(config, flag.clone(), 100, reading), flag)
    }

    /// A frame of the app: one entry on each of the displays.
    fn frame(displays: &[DisplayId]) -> LooperMessage {
        let views = displays
            .iter()
            .map(|display| {
                let mut list = DisplayList::new();
                let bounds = Rect::new(0.0, 0.0, 1920.0, 1080.0);
                list.push(DisplayListEntry {
                    bounds,
                    absolute_bounds: bounds,
                    appearance: DisplayListAppearance::Rect {
                        rect: bounds,
                        style: Arc::new(Style::default()),
                    },
                    name: Some("the app's".to_string()),
                    interactive: true,
                });
                ViewDescriptor::new(*display, list, None)
            })
            .collect();
        LooperMessage::DisplayList(views)
    }

    fn views(message: &LooperMessage) -> &[ViewDescriptor] {
        match message {
            LooperMessage::DisplayList(views)
            | LooperMessage::DocumentAndDisplayList(_, views, _)
            | LooperMessage::DisplayListAndCamera(views) => views,
            other => panic!("not a frame: {other:?}"),
        }
    }

    /// The texts the overlay added to a view, top to bottom.
    fn texts(view: &ViewDescriptor) -> Vec<String> {
        view.display_list
            .iter()
            .filter_map(|entry| match &entry.appearance {
                DisplayListAppearance::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_frame_passes_a_hidden_overlay_as_it_came() {
        let (mut filter, _) = filter(false, None);
        let now = Instant::now();
        let mut message = frame(&[first()]);
        filter.frame(&mut message, now);
        assert_eq!(views(&message)[0].display_list.len(), 1, "only the app's entry");
        assert_eq!(filter.until_numbers(now), None, "nothing is waited for");
        assert!(!filter.numbers(now + 10 * WINDOW), "and no frame is asked for");
    }

    #[test]
    fn a_frame_gets_the_box_after_its_own_entries() {
        let (mut filter, _) = filter(true, None);
        let mut message = frame(&[first()]);
        filter.frame(&mut message, Instant::now());
        let list = &views(&message)[0].display_list;
        assert_eq!(list.len(), 1 + 1 + readout::LINES);
        assert_eq!(list.entries()[0].name.as_deref(), Some("the app's"), "the app's entry first");
        assert!(matches!(list.entries()[1].appearance, DisplayListAppearance::RoundedRect { .. }));
        // the first second has no frames and no CPU time yet; the memory is known at once
        assert_eq!(texts(&views(&message)[0]), ["- fps", "cpu -  device -", "mem 212 MB  free -"]);
    }

    #[test]
    fn every_kind_of_frame_gets_the_box() {
        let (mut filter, _) = filter(true, None);
        let now = Instant::now();
        let LooperMessage::DisplayList(list) = frame(&[first()]) else { unreachable!() };
        let mut camera = LooperMessage::DisplayListAndCamera(list);
        filter.frame(&mut camera, now);
        assert_eq!(texts(&views(&camera)[0]).len(), readout::LINES);
    }

    #[test]
    fn a_message_that_is_no_frame_is_left_alone() {
        let (mut filter, _) = filter(true, None);
        let now = Instant::now();
        filter.until_numbers(now);
        let mut exit = LooperMessage::Exit;
        filter.frame(&mut exit, now);
        assert!(matches!(exit, LooperMessage::Exit));
        // and it is no frame of the app
        assert!(filter.numbers(now + WINDOW));
        let mut message = frame(&[first()]);
        filter.frame(&mut message, now + WINDOW + OWN_FRAME);
        assert_eq!(texts(&views(&message)[0])[0], "0 fps");
    }

    #[test]
    fn the_box_is_on_the_display_the_app_named() {
        let (mut filter, _) = filter(true, Some(second()));
        let mut message = frame(&[first(), second()]);
        filter.frame(&mut message, Instant::now());
        assert_eq!(texts(&views(&message)[0]).len(), 0, "not on the first display");
        assert_eq!(texts(&views(&message)[1]).len(), readout::LINES);
    }

    #[test]
    fn the_frames_of_a_second_are_the_number_of_the_next() {
        let (mut filter, _) = filter(true, None);
        let start = Instant::now();
        assert_eq!(filter.until_numbers(start), Some(WINDOW));
        for n in 0..30 {
            let mut message = frame(&[first()]);
            filter.frame(&mut message, start + Duration::from_millis(33 * n));
        }
        assert!(!filter.numbers(start + WINDOW - Duration::from_millis(1)), "not over yet");
        assert!(!filter.numbers(start + WINDOW), "the app draws: its next frame shows them");
        let mut message = frame(&[first()]);
        filter.frame(&mut message, start + WINDOW + Duration::from_millis(5));
        assert_eq!(texts(&views(&message)[0])[0], "30 fps");
    }

    #[test]
    fn a_still_screen_is_asked_for_one_frame_a_second_and_counts_none() {
        let (mut filter, _) = filter(true, None);
        let start = Instant::now();
        filter.until_numbers(start);
        for second in 1..=3u32 {
            let at = start + second * WINDOW;
            assert!(filter.numbers(at), "second {second}: no frame of the app, one is asked for");
            // the frame the overlay asked for comes at once: it is not the app's
            let mut message = frame(&[first()]);
            filter.frame(&mut message, at + Duration::from_millis(10));
            assert_eq!(texts(&views(&message)[0])[0], "0 fps", "second {second}");
        }
    }

    #[test]
    fn a_frame_long_after_the_asking_is_the_apps() {
        let (mut filter, _) = filter(true, None);
        let start = Instant::now();
        filter.until_numbers(start);
        assert!(filter.numbers(start + WINDOW));
        // nothing came for the asking; the app draws half a second later
        let mut message = frame(&[first()]);
        filter.frame(&mut message, start + WINDOW + 2 * OWN_FRAME);
        assert!(!filter.numbers(start + 2 * WINDOW), "the app drew: no frame is asked for");
        let mut message = frame(&[first()]);
        filter.frame(&mut message, start + 2 * WINDOW + Duration::from_millis(10));
        assert_eq!(texts(&views(&message)[0])[0], "1 fps");
    }

    #[test]
    fn an_app_that_draws_once_a_second_is_never_asked_for_a_frame() {
        // a clock: one frame a second of its own
        let (mut filter, _) = filter(true, None);
        let start = Instant::now();
        filter.until_numbers(start);
        for second in 0..5u32 {
            let mut message = frame(&[first()]);
            filter.frame(&mut message, start + second * WINDOW + Duration::from_millis(700));
            assert!(!filter.numbers(start + (second + 1) * WINDOW), "second {second}");
        }
        let mut message = frame(&[first()]);
        filter.frame(&mut message, start + 5 * WINDOW + Duration::from_millis(700));
        assert_eq!(texts(&views(&message)[0])[0], "1 fps");
    }

    #[test]
    fn hiding_the_box_stops_the_numbers_and_showing_starts_them_again() {
        let (mut filter, shown) = filter(true, None);
        let start = Instant::now();
        let mut message = frame(&[first()]);
        filter.frame(&mut message, start);

        shown.store(false, Ordering::Relaxed);
        let mut message = frame(&[first()]);
        filter.frame(&mut message, start + WINDOW);
        assert_eq!(views(&message)[0].display_list.len(), 1, "hidden: the frame as it came");
        assert_eq!(filter.until_numbers(start + WINDOW), None);

        shown.store(true, Ordering::Relaxed);
        let mut message = frame(&[first()]);
        filter.frame(&mut message, start + 5 * WINDOW);
        assert_eq!(texts(&views(&message)[0])[0], "- fps", "a new first second, not an old count");
        assert_eq!(filter.until_numbers(start + 5 * WINDOW), Some(WINDOW));
    }

    #[test]
    fn the_thread_hands_frames_on_and_ends_with_the_reducer() {
        let (looper, at_looper) = channel();
        let asked = Arc::new(AtomicUsize::new(0));
        let counter = asked.clone();
        let config = Config { shown: true, ..Config::new("A Face") };
        let (frames, overlay) = insert(looper, config, move || {
            counter.fetch_add(1, Ordering::Relaxed);
        });
        assert!(overlay.is_shown());

        frames.send(frame(&[first()])).expect("the overlay's thread runs");
        let message = at_looper.recv_timeout(Duration::from_secs(5)).expect("the frame, handed on");
        assert_eq!(texts(&views(&message)[0]).len(), readout::LINES);

        let before = asked.load(Ordering::Relaxed);
        overlay.show(false);
        assert!(asked.load(Ordering::Relaxed) > before, "hiding asks for a frame without the box");
        frames.send(frame(&[first()])).expect("the overlay's thread runs");
        let message = at_looper.recv_timeout(Duration::from_secs(5)).expect("the frame, handed on");
        assert_eq!(texts(&views(&message)[0]).len(), 0);

        drop(frames);
        // the thread drops its sender when the reducer's is gone: the looper's channel closes
        assert_eq!(
            at_looper.recv_timeout(Duration::from_secs(5)).err(),
            Some(RecvTimeoutError::Disconnected),
            "a thread that lives on would only let the wait run out"
        );
    }

    /// A listener that keeps what it was told.
    #[derive(Default)]
    struct Told {
        events: usize,
        presented: usize,
    }

    impl UiEventListener for Told {
        fn handle_event(&mut self, _event: UserInputEvent) -> HandleEventStatus {
            self.events += 1;
            HandleEventStatus::Consumed
        }

        fn frame_presented(&mut self, _display_id: DisplayId) {
            self.presented += 1;
        }
    }

    fn touch(event_type: RawInputEventType, display: DisplayId) -> UserInputEvent {
        UserInputEvent::RawUserInputEvent(RawUserInputEvent {
            display_id: display,
            x: 30.0,
            y: 30.0,
            event_type,
            pointer_id: Some(0),
        })
    }

    fn overlay(display: Option<DisplayId>) -> (PerfOverlay, Arc<AtomicUsize>) {
        let asked = Arc::new(AtomicUsize::new(0));
        let counter = asked.clone();
        let overlay = PerfOverlay {
            shown: Arc::new(AtomicBool::new(false)),
            refresh: Arc::new(move || {
                counter.fetch_add(1, Ordering::Relaxed);
            }),
            display,
        };
        (overlay, asked)
    }

    #[test]
    fn five_taps_in_the_corner_show_the_box_and_the_app_still_gets_every_event() {
        let (overlay, asked) = overlay(None);
        let mut listener = overlay.listener(Told::default());
        for _ in 0..taps::TAPS {
            let status = listener.handle_event(touch(RawInputEventType::TouchStart, first()));
            assert!(matches!(status, HandleEventStatus::Consumed), "the app's answer");
            listener.handle_event(touch(RawInputEventType::TouchEnd, first()));
        }
        assert!(overlay.is_shown());
        assert_eq!(asked.load(Ordering::Relaxed), 1, "a frame with the box is asked for");
        assert_eq!(listener.inner.events, 2 * taps::TAPS);

        listener.frame_presented(first());
        assert_eq!(listener.inner.presented, 1, "the app's listener hears of the frame");

        for _ in 0..taps::TAPS {
            listener.handle_event(touch(RawInputEventType::TouchStart, first()));
            listener.handle_event(touch(RawInputEventType::TouchEnd, first()));
        }
        assert!(!overlay.is_shown(), "the same gesture hides it");
    }

    #[test]
    fn taps_on_another_display_are_not_the_gesture() {
        let (overlay, _) = overlay(Some(second()));
        let mut listener = overlay.listener(Told::default());
        for _ in 0..taps::TAPS {
            listener.handle_event(touch(RawInputEventType::TouchStart, first()));
            listener.handle_event(touch(RawInputEventType::TouchEnd, first()));
        }
        assert!(!overlay.is_shown());
        assert_eq!(listener.inner.events, 2 * taps::TAPS, "the app got them");
    }
}
