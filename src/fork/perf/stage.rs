//! The motions of the options' own parts: a row sliding to its new place, a bar growing, the chosen device's panel
//! coming in. They run on the original's springs (`motion::springs`), stop at once with animations off, and ask for
//! frames only while something moves.
//!
//! What moves is named by a `Key` and says in every frame where it should be; a name no frame asks about is forgotten,
//! so what comes back later starts anew.

#![allow(dead_code)] // each option moves its own parts: without some of them the rest still builds clean

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::*;

use super::{Of, Pick};
use crate::motion::clock::Clock;
use crate::motion::spring::{Motion, Spring};

/// Without a frame for this long the page was closed or paused: everything is where it belongs when it is back.
const AWAY: Duration = Duration::from_secs(2);

/// What moves. The programs' keys carry their device: from one device's list to another's nothing slides.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// The mark of the chosen device, in rows.
    Device,
    /// The chosen device's panel coming in, 0 to 1.
    Panel(Of),
    /// Its chart, after another span of time was chosen, in seconds.
    Chart(Of, usize),
    /// The card under the pointer coming up.
    Hover,
    /// The memory chart's share moving to another place, counted.
    Share(u64),
    /// The name of a band of the power's chart, in pixels.
    Band(usize),
    /// A part of the memory's bar.
    Part(usize),
    /// How many rows of the list show.
    Rows(Of),
    /// The mark of the picked program, in rows.
    Mark(Of),
    /// A program's place in the list, its fade when it is new there, and its bar.
    Place(Of, Pick),
    Fade(Of, Pick),
    Bar(Of, Pick),
}

struct Entry {
    motion: Motion,
    /// The last frame that asked.
    frame: u64,
}

#[derive(Default)]
struct Inner {
    clock: Clock,
    last: Option<Instant>,
    frame: u64,
    animate: bool,
    running: bool,
    first: bool,
    entries: HashMap<Key, Entry>,
}

#[derive(Clone, Default)]
pub struct Stage(Rc<RefCell<Inner>>);

impl Stage {
    /// Before anything of a frame is drawn.
    pub fn begin(&self, animate: bool, at: Instant) {
        let mut s = self.0.borrow_mut();
        if s.last.is_some_and(|last| at.saturating_duration_since(last) > AWAY) {
            s.entries.clear();
        }
        s.last = Some(at);
        s.clock.tick(at);
        let drawn = s.frame;
        s.entries.retain(|_, e| e.frame == drawn);
        s.first = s.entries.is_empty();
        s.frame += 1;
        s.animate = animate;
        s.running = false;
    }

    /// Where `key` is now on its way to `target`. One not known yet starts at `from`.
    pub fn go(&self, key: Key, target: f32, from: f32, spring: Spring) -> f32 {
        let mut s = self.0.borrow_mut();
        let (now, frame, animate) = (s.clock.now(), s.frame, s.animate);
        let e = s.entries.entry(key).or_insert_with(|| Entry { motion: Motion::at(spring, from), frame });
        e.frame = frame;
        e.motion.set_target(target, now, animate);
        let (value, running) = (e.motion.value(now), e.motion.running(now));
        s.running |= running;
        value
    }

    /// Whether this is the page's first frame: what is drawn now was not there before, but the page itself comes in.
    pub fn is_first(&self) -> bool {
        self.0.borrow().first
    }

    /// Nothing moves on the page, or ever did.
    pub fn is_empty(&self) -> bool {
        self.0.borrow().entries.is_empty()
    }

    pub fn knows(&self, key: &Key) -> bool {
        self.0.borrow().entries.contains_key(key)
    }

    /// Where `key` was in the last frame that asked about it.
    pub fn at(&self, key: &Key) -> Option<f32> {
        let s = self.0.borrow();
        s.entries.get(key).map(|e| e.motion.value(s.clock.now()))
    }

    /// Asks for the next frame while something moves. Drawn once, anywhere on the page: it takes no room. The charts'
    /// own flow does not do it in power-saving mode or while the page is paused.
    pub fn driver(&self) -> impl IntoElement {
        let stage = self.0.clone();
        canvas(
            move |_, window, _| {
                if stage.borrow().running {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{Key, Stage};
    use crate::motion::springs;

    const FRAME: Duration = Duration::from_millis(16);

    #[test]
    fn a_thing_moves_to_its_place_and_rests_there() {
        let (stage, t0) = (Stage::default(), Instant::now());
        stage.begin(true, t0);
        assert_eq!(stage.go(Key::Device, 2.0, 2.0, springs::SNAPPY), 2.0, "it does not come from anywhere at first");
        assert!(!stage.0.borrow().running);
        let mut at = Vec::new();
        for i in 1..=60 {
            stage.begin(true, t0 + FRAME * i);
            at.push(stage.go(Key::Device, 5.0, 5.0, springs::SNAPPY));
        }
        assert!(at[3] > 2.0 && at[3] < 5.0);
        assert_eq!(at[59], 5.0);
        assert!(!stage.0.borrow().running, "no frame is asked for at rest");
    }

    #[test]
    fn with_animations_off_it_is_there_at_once() {
        let stage = Stage::default();
        stage.begin(false, Instant::now());
        assert_eq!(stage.go(Key::Device, 1.0, 0.0, springs::SMOOTH), 1.0);
        assert!(!stage.0.borrow().running);
    }

    #[test]
    fn what_no_frame_asks_about_is_forgotten() {
        let (stage, t0) = (Stage::default(), Instant::now());
        stage.begin(true, t0);
        stage.go(Key::Part(0), 1.0, 1.0, springs::SMOOTH);
        stage.begin(true, t0 + FRAME);
        assert!(stage.knows(&Key::Part(0)), "it was in the last frame");
        stage.begin(true, t0 + FRAME * 2);
        assert!(!stage.knows(&Key::Part(0)));
        // nor what was there before the page was closed for a while
        stage.go(Key::Part(1), 1.0, 1.0, springs::SMOOTH);
        stage.begin(true, t0 + Duration::from_secs(9));
        assert!(!stage.knows(&Key::Part(1)));
    }
}
