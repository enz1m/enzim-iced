//! Tell taps, long presses and drags of one finger apart.
//!
//! A widget that draws its own scrolling content feeds its touch events to a
//! [`Gesture`] and acts on the [`Step`]s it returns: a finger that travels past
//! [`SLOP`] in a direction the widget accepts pans it and flings on lift, a
//! finger that stays put is a tap when lifted, and one held for
//! [`LONG_PRESS`] becomes a hold whose moves the widget follows (selecting
//! text, dragging an item). Mouse input never passes through it.
use crate::time::{Duration, Instant};
use crate::touch::{Event, Finger};
use crate::{Point, Vector};

/// How far (logical pixels) a finger travels before it pans.
pub const SLOP: f32 = 8.0;

/// How long a finger rests before it holds.
pub const LONG_PRESS: Duration = Duration::from_millis(400);

/// A fling travels its lift velocity times this many seconds.
const FLING_TIME_CONSTANT: f32 = 0.33;
/// How long a fling takes to come to rest (seconds).
const FLING_DURATION: f32 = 0.78;
/// Slower lifts (pixels per second) do not fling; faster ones are capped.
const FLING_MIN_SPEED: f32 = 250.0;
const FLING_MAX_SPEED: f32 = 8000.0;
/// Velocity samples span at least this long (seconds).
const FLING_SAMPLE_INTERVAL: f32 = 0.008;
/// A finger that rested this long (seconds) before lifting does not fling.
const FLING_IDLE: f32 = 0.06;

/// What a touch event or frame means for the widget.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    /// Nothing for the widget to do.
    None,
    /// A finger landed at this position and may become a tap, pan or hold.
    Pressed(Point),
    /// The finger left the slop and pans from now on. The widget takes the
    /// touch from its content and keeps it from enclosing scrollables.
    PanStarted,
    /// The panning finger moved by this much since the previous step.
    Pan(Vector),
    /// The finger left the slop in a direction the widget does not pan; the
    /// touch is no longer the widget's.
    Declined,
    /// The finger lifted where it landed.
    Tap(Point),
    /// The finger rested at this position for [`LONG_PRESS`].
    Held(Point),
    /// The holding finger moved here.
    HoldMoved(Point),
    /// The holding finger lifted here.
    HoldEnded(Point),
    /// A pan ended; [`Gesture::is_flinging`] tells whether a fling follows.
    PanEnded,
    /// A fling frame moved the content by this much, in the direction a
    /// [`Step::Pan`] does.
    Fling(Vector),
    /// The touch was cancelled before it became anything.
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    Pending,
    Panning,
    Holding,
    Declined,
}

#[derive(Debug, Clone, Copy)]
struct Touch {
    finger: Finger,
    origin: Point,
    last: Point,
    pressed: Instant,
    phase: Phase,
    sampled: Instant,
    pending: Vector,
    velocity: Vector,
}

#[derive(Debug, Clone, Copy)]
struct Fling {
    distance: Vector,
    started: Instant,
    /// The share of `distance` already reported.
    reported: f32,
}

/// One finger's gesture over a widget, and the fling it leaves behind.
#[derive(Debug, Clone, Copy, Default)]
pub struct Gesture {
    touch: Option<Touch>,
    fling: Option<Fling>,
}

impl Gesture {
    /// Feeds a touch event over `bounds`' widget. `pans` says whether the
    /// widget pans for a finger that left the slop with this travel; it is
    /// asked once per touch.
    pub fn update(
        &mut self,
        event: &Event,
        now: Instant,
        contains: impl FnOnce(Point) -> bool,
        pans: impl FnOnce(Vector) -> bool,
    ) -> Step {
        match *event {
            Event::FingerPressed { id, position } => self.press(id, position, now, contains),
            Event::FingerMoved { id, position } => self.moved(id, position, now, pans),
            Event::FingerLifted { id, position } => self.lifted(id, position, now),
            Event::FingerLost { id, .. } => self.lost(id),
        }
    }

    fn press(
        &mut self,
        id: Finger,
        position: Point,
        now: Instant,
        contains: impl FnOnce(Point) -> bool,
    ) -> Step {
        if self.touch.is_some() || !contains(position) {
            return Step::None;
        }
        // A touch catches a running fling where it is.
        self.fling = None;
        self.touch = Some(Touch {
            finger: id,
            origin: position,
            last: position,
            pressed: now,
            phase: Phase::Pending,
            sampled: now,
            pending: Vector::ZERO,
            velocity: Vector::ZERO,
        });
        Step::Pressed(position)
    }

    fn moved(
        &mut self,
        id: Finger,
        position: Point,
        now: Instant,
        pans: impl FnOnce(Vector) -> bool,
    ) -> Step {
        let Some(touch) = self.touch.as_mut().filter(|touch| touch.finger == id) else {
            return Step::None;
        };
        match touch.phase {
            Phase::Pending => {
                let travel = position - touch.origin;
                if travel.x.abs().max(travel.y.abs()) <= SLOP {
                    return Step::None;
                }
                if pans(travel) {
                    touch.phase = Phase::Panning;
                    touch.last = position;
                    touch.sampled = now;
                    Step::PanStarted
                } else {
                    touch.phase = Phase::Declined;
                    Step::Declined
                }
            }
            Phase::Panning => {
                let delta = position - touch.last;
                touch.last = position;
                touch.pending = touch.pending + delta;
                let elapsed = (now - touch.sampled).as_secs_f32();
                if elapsed >= FLING_SAMPLE_INTERVAL {
                    let instant = touch.pending * (1.0 / elapsed);
                    // A long pause means the finger rested: start over.
                    touch.velocity = if elapsed > FLING_IDLE {
                        instant
                    } else {
                        touch.velocity * 0.25 + instant * 0.75
                    };
                    touch.pending = Vector::ZERO;
                    touch.sampled = now;
                }
                if delta == Vector::ZERO {
                    Step::None
                } else {
                    Step::Pan(delta)
                }
            }
            Phase::Holding => {
                touch.last = position;
                Step::HoldMoved(position)
            }
            Phase::Declined => Step::None,
        }
    }

    fn lifted(&mut self, id: Finger, position: Point, now: Instant) -> Step {
        let Some(touch) = self.touch.filter(|touch| touch.finger == id) else {
            return Step::None;
        };
        self.touch = None;
        match touch.phase {
            Phase::Pending => Step::Tap(touch.origin),
            Phase::Holding => Step::HoldEnded(position),
            Phase::Declined => Step::None,
            Phase::Panning => {
                let speed = touch.velocity.x.hypot(touch.velocity.y);
                if (now - touch.sampled).as_secs_f32() <= FLING_IDLE
                    && speed.is_finite()
                    && speed >= FLING_MIN_SPEED
                {
                    let velocity = touch.velocity * (speed.min(FLING_MAX_SPEED) / speed);
                    self.fling = Some(Fling {
                        distance: velocity * FLING_TIME_CONSTANT,
                        started: now,
                        reported: 0.0,
                    });
                }
                Step::PanEnded
            }
        }
    }

    fn lost(&mut self, id: Finger) -> Step {
        let Some(touch) = self.touch.filter(|touch| touch.finger == id) else {
            return Step::None;
        };
        self.touch = None;
        match touch.phase {
            Phase::Pending | Phase::Declined => Step::Cancelled,
            Phase::Panning => Step::PanEnded,
            Phase::Holding => Step::HoldEnded(touch.last),
        }
    }

    /// Advances to `now` on a redraw: a resting finger becomes a hold, and a
    /// fling moves on.
    pub fn frame(&mut self, now: Instant) -> Step {
        if let Some(touch) = self.touch.as_mut()
            && touch.phase == Phase::Pending
            && now.saturating_duration_since(touch.pressed) >= LONG_PRESS
        {
            touch.phase = Phase::Holding;
            return Step::Held(touch.origin);
        }
        let Some(fling) = self.fling.as_mut() else {
            return Step::None;
        };
        let t = (now.saturating_duration_since(fling.started).as_secs_f32() / FLING_DURATION)
            .clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        let delta = fling.distance * (eased - fling.reported);
        fling.reported = eased;
        if t >= 1.0 {
            self.fling = None;
        }
        if delta == Vector::ZERO {
            Step::None
        } else {
            Step::Fling(delta)
        }
    }

    /// When the widget next needs a frame: the end of a long press, or now
    /// while a fling runs.
    pub fn next_frame(&self, now: Instant) -> Option<Instant> {
        if self.fling.is_some() {
            return Some(now);
        }
        self.touch
            .filter(|touch| touch.phase == Phase::Pending)
            .map(|touch| touch.pressed + LONG_PRESS)
    }

    /// Whether a fling is running.
    pub fn is_flinging(&self) -> bool {
        self.fling.is_some()
    }

    /// Whether a finger is down.
    pub fn is_active(&self) -> bool {
        self.touch.is_some()
    }

    /// Whether a finger is down and panning.
    pub fn is_panning(&self) -> bool {
        self.touch
            .is_some_and(|touch| touch.phase == Phase::Panning)
    }

    /// Whether a finger is down and holding.
    pub fn is_holding(&self) -> bool {
        self.touch
            .is_some_and(|touch| touch.phase == Phase::Holding)
    }

    /// Stops a running fling, as when the content reaches its edge or the
    /// mouse wheel takes over.
    pub fn stop_fling(&mut self) {
        self.fling = None;
    }

    /// Forgets the finger and any fling.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const F: Finger = Finger(1);

    fn press(gesture: &mut Gesture, at: Point, now: Instant) -> Step {
        gesture.update(
            &Event::FingerPressed {
                id: F,
                position: at,
            },
            now,
            |_| true,
            |_| true,
        )
    }

    fn move_to(gesture: &mut Gesture, at: Point, now: Instant, vertical_only: bool) -> Step {
        gesture.update(
            &Event::FingerMoved {
                id: F,
                position: at,
            },
            now,
            |_| true,
            |travel| !vertical_only || travel.y.abs() >= travel.x.abs(),
        )
    }

    fn lift(gesture: &mut Gesture, at: Point, now: Instant) -> Step {
        gesture.update(
            &Event::FingerLifted {
                id: F,
                position: at,
            },
            now,
            |_| true,
            |_| true,
        )
    }

    fn ms(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn a_finger_lifted_inside_the_slop_taps_where_it_landed() {
        let start = Instant::now();
        let mut gesture = Gesture::default();
        let origin = Point::new(10.0, 10.0);
        assert_eq!(press(&mut gesture, origin, start), Step::Pressed(origin));
        assert_eq!(
            move_to(&mut gesture, Point::new(15.0, 16.0), ms(start, 20), true),
            Step::None
        );
        assert_eq!(
            lift(&mut gesture, Point::new(15.0, 16.0), ms(start, 60)),
            Step::Tap(origin)
        );
        assert!(!gesture.is_flinging());
    }

    #[test]
    fn a_vertical_drag_pans_and_reports_each_move() {
        let start = Instant::now();
        let mut gesture = Gesture::default();
        let _ = press(&mut gesture, Point::new(10.0, 100.0), start);
        assert_eq!(
            move_to(&mut gesture, Point::new(10.0, 90.0), ms(start, 16), true),
            Step::PanStarted
        );
        assert!(gesture.is_panning());
        assert_eq!(
            move_to(&mut gesture, Point::new(10.0, 70.0), ms(start, 32), true),
            Step::Pan(Vector::new(0.0, -20.0))
        );
    }

    #[test]
    fn a_sideways_drag_is_declined_and_never_taps() {
        let start = Instant::now();
        let mut gesture = Gesture::default();
        let _ = press(&mut gesture, Point::new(10.0, 100.0), start);
        assert_eq!(
            move_to(&mut gesture, Point::new(30.0, 102.0), ms(start, 16), true),
            Step::Declined
        );
        assert_eq!(
            move_to(&mut gesture, Point::new(30.0, 60.0), ms(start, 32), true),
            Step::None
        );
        assert_eq!(
            lift(&mut gesture, Point::new(30.0, 60.0), ms(start, 48)),
            Step::None
        );
    }

    #[test]
    fn a_resting_finger_holds_and_then_follows_moves() {
        let start = Instant::now();
        let mut gesture = Gesture::default();
        let origin = Point::new(10.0, 10.0);
        let _ = press(&mut gesture, origin, start);
        assert_eq!(gesture.next_frame(start), Some(start + LONG_PRESS));
        assert_eq!(gesture.frame(ms(start, 200)), Step::None);
        assert_eq!(gesture.frame(start + LONG_PRESS), Step::Held(origin));
        assert!(gesture.is_holding());
        // Past the slop a hold still follows the finger instead of panning.
        let far = Point::new(10.0, 80.0);
        assert_eq!(
            move_to(&mut gesture, far, ms(start, 500), true),
            Step::HoldMoved(far)
        );
        assert_eq!(
            lift(&mut gesture, far, ms(start, 520)),
            Step::HoldEnded(far)
        );
    }

    #[test]
    fn a_quick_lift_flings_on_and_eases_to_rest() {
        let start = Instant::now();
        let mut gesture = Gesture::default();
        let _ = press(&mut gesture, Point::new(10.0, 300.0), start);
        let mut y = 300.0;
        let mut t = 0;
        while y > 100.0 {
            y -= 20.0;
            t += 10;
            let _ = move_to(&mut gesture, Point::new(10.0, y), ms(start, t), true);
        }
        assert_eq!(
            lift(&mut gesture, Point::new(10.0, y), ms(start, t)),
            Step::PanEnded
        );
        assert!(gesture.is_flinging());
        let lifted = ms(start, t);
        // 2000 px/s upward travels about 660 px further, all of it upward.
        let mut total = 0.0;
        let mut previous = f32::INFINITY;
        for frame in 1..=60 {
            if let Step::Fling(delta) = gesture.frame(lifted + Duration::from_millis(frame * 16)) {
                assert!(delta.y < 0.0);
                assert!(delta.y.abs() <= previous + 0.01, "the fling slows down");
                previous = delta.y.abs();
                total += delta.y;
            }
        }
        assert!(!gesture.is_flinging());
        assert!(
            (total + 2000.0 * FLING_TIME_CONSTANT).abs() < 10.0,
            "{total}"
        );
    }

    #[test]
    fn a_finger_that_rested_before_lifting_does_not_fling() {
        let start = Instant::now();
        let mut gesture = Gesture::default();
        let _ = press(&mut gesture, Point::new(10.0, 300.0), start);
        let _ = move_to(&mut gesture, Point::new(10.0, 250.0), ms(start, 10), true);
        let _ = move_to(&mut gesture, Point::new(10.0, 200.0), ms(start, 20), true);
        assert_eq!(
            lift(&mut gesture, Point::new(10.0, 200.0), ms(start, 200)),
            Step::PanEnded
        );
        assert!(!gesture.is_flinging());
    }

    #[test]
    fn a_new_touch_catches_a_fling_and_other_fingers_are_ignored() {
        let start = Instant::now();
        let mut gesture = Gesture::default();
        let _ = press(&mut gesture, Point::new(10.0, 300.0), start);
        for k in 1..=10 {
            let _ = move_to(
                &mut gesture,
                Point::new(10.0, 300.0 - 20.0 * k as f32),
                ms(start, 10 * k),
                true,
            );
        }
        let _ = lift(&mut gesture, Point::new(10.0, 100.0), ms(start, 100));
        assert!(gesture.is_flinging());
        let other = Event::FingerPressed {
            id: Finger(2),
            position: Point::new(5.0, 5.0),
        };
        let step = gesture.update(&other, ms(start, 110), |_| true, |_| true);
        assert_eq!(step, Step::Pressed(Point::new(5.0, 5.0)));
        assert!(!gesture.is_flinging());
        let second = Event::FingerPressed {
            id: Finger(3),
            position: Point::new(6.0, 6.0),
        };
        assert_eq!(
            gesture.update(&second, ms(start, 120), |_| true, |_| true),
            Step::None
        );
    }

    #[test]
    fn a_press_outside_the_widget_is_not_tracked() {
        let mut gesture = Gesture::default();
        let step = gesture.update(
            &Event::FingerPressed {
                id: F,
                position: Point::new(5.0, 5.0),
            },
            Instant::now(),
            |_| false,
            |_| true,
        );
        assert_eq!(step, Step::None);
        assert_eq!(gesture.next_frame(Instant::now()), None);
    }

    #[test]
    fn losing_the_finger_cancels_without_a_tap() {
        let start = Instant::now();
        let mut gesture = Gesture::default();
        let _ = press(&mut gesture, Point::new(10.0, 10.0), start);
        let lost = Event::FingerLost {
            id: F,
            position: Point::new(10.0, 10.0),
        };
        assert_eq!(
            gesture.update(&lost, ms(start, 30), |_| true, |_| true),
            Step::Cancelled
        );
        assert_eq!(gesture.frame(ms(start, 600)), Step::None);
    }
}
