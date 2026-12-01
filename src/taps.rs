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

//! The gesture that shows and hides the box: a few quick taps in a corner of the display. It
//! needs nothing in a design, so it is the same in every app and on every screen of an app.

use har_platform_api::user_input::{RawInputEventType, RawUserInputEvent};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// The taps the gesture takes.
pub const TAPS: usize = 5;
/// The time all of them have.
pub const WITHIN: Duration = Duration::from_secs(3);
/// The corner: a square of this side at the display's top left, in pixels.
pub const CORNER: f64 = 160.0;

/// Counts the taps in the corner.
#[derive(Debug, Default)]
pub struct Taps {
    /// When the taps in the corner began, the oldest first.
    began: VecDeque<Instant>,
    /// The touches that are down: pointer -> where it went down. harry hands one touch to a
    /// listener several times (once for every node under the finger, and once more without a
    /// node): the place tells a touch that is told again from the next one.
    down: HashMap<u64, (f64, f64)>,
}

impl Taps {
    /// No tap yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// A touch event of the display. True when it is the tap that completes the gesture.
    pub fn feed(&mut self, event: &RawUserInputEvent, now: Instant) -> bool {
        let pointer = event.pointer_id.unwrap_or(0);
        match event.event_type {
            RawInputEventType::TouchStart | RawInputEventType::MouseDown => {
                let place = (event.x, event.y);
                if self.down.insert(pointer, place) == Some(place) {
                    return false;
                }
                self.tap(place, now)
            }
            RawInputEventType::TouchEnd | RawInputEventType::MouseUp => {
                self.down.remove(&pointer);
                false
            }
            RawInputEventType::TouchMove | RawInputEventType::MouseMove => false,
        }
    }

    fn tap(&mut self, (x, y): (f64, f64), now: Instant) -> bool {
        if !(0.0..CORNER).contains(&x) || !(0.0..CORNER).contains(&y) {
            // a tap elsewhere is the app in use: the count starts again
            self.began.clear();
            return false;
        }
        self.began.push_back(now);
        while self.began.front().is_some_and(|first| now.duration_since(*first) > WITHIN) {
            self.began.pop_front();
        }
        if self.began.len() < TAPS {
            return false;
        }
        self.began.clear();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use har_platform_api::looper::DisplayId;

    fn event(event_type: RawInputEventType, x: f64, y: f64) -> RawUserInputEvent {
        RawUserInputEvent { display_id: DisplayId::new(0), x, y, event_type, pointer_id: Some(0) }
    }

    /// A finger down and up at a place; true when the tap completed the gesture.
    fn tap(taps: &mut Taps, x: f64, y: f64, now: Instant) -> bool {
        let done = taps.feed(&event(RawInputEventType::TouchStart, x, y), now);
        assert!(!taps.feed(&event(RawInputEventType::TouchEnd, x, y), now));
        done
    }

    #[test]
    fn the_fifth_quick_tap_in_the_corner_completes_the_gesture() {
        let mut taps = Taps::new();
        let start = Instant::now();
        for n in 0..TAPS - 1 {
            let at = start + Duration::from_millis(200 * n as u64);
            assert!(!tap(&mut taps, 40.0, 60.0, at), "tap {} is not the last", n + 1);
        }
        assert!(tap(&mut taps, 40.0, 60.0, start + Duration::from_secs(1)));
        // the count starts again: the next tap alone does nothing
        assert!(!tap(&mut taps, 40.0, 60.0, start + Duration::from_millis(1100)));
    }

    #[test]
    fn slow_taps_do_not_add_up() {
        let mut taps = Taps::new();
        let start = Instant::now();
        for n in 0..3 * TAPS {
            let at = start + Duration::from_secs(n as u64);
            assert!(!tap(&mut taps, 10.0, 10.0, at), "one tap a second is not the gesture");
        }
    }

    #[test]
    fn a_tap_outside_the_corner_starts_the_count_again() {
        let mut taps = Taps::new();
        let now = Instant::now();
        for _ in 0..TAPS - 1 {
            assert!(!tap(&mut taps, 10.0, 10.0, now));
        }
        assert!(!tap(&mut taps, CORNER + 1.0, 10.0, now), "outside the corner");
        assert!(!tap(&mut taps, 10.0, 10.0, now), "the first of a new count");
    }

    #[test]
    fn a_touch_that_is_told_twice_is_one_tap() {
        // harry tells the listener of the touch for a node under it, then once more without one
        let mut taps = Taps::new();
        let now = Instant::now();
        let mut done = false;
        for _ in 0..TAPS - 1 {
            for _ in 0..3 {
                done |= taps.feed(&event(RawInputEventType::TouchStart, 20.0, 20.0), now);
            }
            done |= taps.feed(&event(RawInputEventType::TouchEnd, 20.0, 20.0), now);
        }
        assert!(!done, "{} touches, however often they were told", TAPS - 1);
        assert!(taps.feed(&event(RawInputEventType::TouchStart, 20.0, 20.0), now));
    }

    #[test]
    fn a_touch_whose_end_was_lost_does_not_block_the_next() {
        let mut taps = Taps::new();
        let now = Instant::now();
        let mut done = false;
        for n in 0..TAPS {
            // no TouchEnd; the next finger lands a little elsewhere
            done = taps.feed(&event(RawInputEventType::TouchStart, 20.0 + n as f64, 20.0), now);
        }
        assert!(done);
    }

    #[test]
    fn moving_a_finger_is_no_tap() {
        let mut taps = Taps::new();
        let now = Instant::now();
        for _ in 0..3 * TAPS {
            assert!(!taps.feed(&event(RawInputEventType::TouchMove, 20.0, 20.0), now));
        }
    }
}
