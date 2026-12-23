//! The moment itself: how the photo, the light and the ring move on one
//! screen. Every app draws what [`DropScene::frame`] returns, so the feel is
//! decided here once. The numbers come from the prototype the owner chose
//! (`docs/design/drop-prototype.html`).
//!
//! Each device draws its half. On the sender the gap is the top edge and the
//! photo leaves through it; on the receiver it is the bottom edge. Lengths are
//! in points. `unit` is the width of a phone, [`UNIT_MM`], in the points of
//! this screen: both halves of the ring then have the same real size.
//!
//! Nothing here says what was sent or saved. The app passes that in, and the
//! picture never claims more.

use std::f32::consts::TAU;

/// The real length of one `unit`, in millimetres.
pub const UNIT_MM: f32 = 68.0;

/// Fewer messages than the receiver allows a second, on any screen.
const MOTION_INTERVAL: f32 = 1.0 / 90.0;
/// The springs stay stable at this step, whatever the screen's rate.
const STEP: f32 = 1.0 / 240.0;
/// How long a photo takes to become sharp when its data is already here.
const SHARPEN: f32 = 0.6;
/// The share of the photo that has to pass the edge, or be about to.
const SEND_POINT: f32 = 0.2;

/// Response in seconds, damping ratio.
type Feel = (f32, f32);
const GLIDE: Feel = (0.4, 0.88);
const BLOOM: Feel = (0.6, 0.75);
const HAND: Feel = (0.09, 1.0);
const THROW: Feel = (0.62, 0.82);
const FALL: Feel = (0.6, 0.72);

#[derive(Clone, Copy, Debug)]
struct Spring {
    at: f32,
    speed: f32,
    to: f32,
    feel: Feel,
}

impl Spring {
    const fn new(at: f32, feel: Feel) -> Self {
        Self {
            at,
            speed: 0.0,
            to: at,
            feel,
        }
    }

    fn step(&mut self, dt: f32) {
        let w = TAU / self.feel.0;
        let pull = (self.to - self.at) * w * w - 2.0 * self.feel.1 * w * self.speed;
        self.speed += pull * dt;
        self.at += self.speed * dt;
    }

    fn jump(&mut self, to: f32) {
        *self = Self::new(to, self.feel);
    }

    fn rests(&self, near: f32) -> bool {
        (self.at - self.to).abs() < near && self.speed.abs() < near * 10.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropSide {
    Sender,
    Receiver,
}

/// What the screen is doing, for its words and buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropPhase {
    /// The other device is not here yet, or no longer.
    Apart,
    /// The ring is whole. The photo can be pushed through.
    Together,
    /// A finger holds the photo.
    Held,
    /// It has left the hand and has not arrived.
    Flying,
    /// Sender: it is gone. Receiver: it has landed.
    Landed,
}

/// Something to hear and feel, once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DropCue {
    /// The devices sense each other.
    Tick,
    /// The ring closes.
    Meet,
    /// It opens again.
    Part,
    /// A finger takes the photo.
    Grab,
    /// The flick. The sender offers the files now.
    Send,
    Land,
    /// The photo is sharp and saved.
    Saved,
    /// It came back.
    Back,
}

/// A photo to draw, in points from the top left corner.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DropCard {
    pub x: f32,
    pub y: f32,
    pub half_width: f32,
    pub half_height: f32,
    /// Radians.
    pub tilt: f32,
    /// 1 is its own shape; more is longer and thinner.
    pub stretch: f32,
    pub alpha: f32,
}

/// A wave of light that started at the middle of the ring.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DropWave {
    /// Seconds.
    pub age: f32,
    pub strength: f32,
}

/// Everything one frame shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DropFrame {
    pub time: f32,
    /// The middle of the ring, on the edge.
    pub ring_x: f32,
    pub ring_y: f32,
    pub ring_radius: f32,
    /// How bright the light is, 0 to 1.
    pub light: f32,
    /// How whole the ring is, about 0 to 1.
    pub join: f32,
    /// How far the screen behind steps back, 0 to 1.
    pub dim: f32,
    /// How much the ring squeezes the photo, 0 to 1.
    pub pinch: f32,
    pub card: DropCard,
    /// The sender's copy, back in its place.
    pub copy: DropCard,
    /// 0 is sharp, 1 is nothing received yet.
    pub blur: f32,
    pub waves: [DropWave; 2],
    /// The volume of the low hum, 0 to 1, and how fast to play it.
    pub hum: f32,
    pub hum_rate: f32,
    pub cues: Vec<DropCue>,
    /// Send this to the other device.
    pub motion: Option<Movement>,
    pub still: bool,
}

/// Where the photo is, as the other device needs it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Movement {
    /// How much of it has passed the edge, 0 to 1.
    pub through: f32,
    /// Sideways distance from the middle, in units.
    pub offset: f32,
    /// Photo heights a second towards the other device.
    pub speed: f32,
}

#[derive(Clone, Copy, Debug)]
struct Hold {
    dx: f32,
    dy: f32,
    /// The last few places and times of the finger.
    trail: [(f32, f32); 6],
    len: usize,
}

impl Hold {
    fn add(&mut self, y: f32, time: f32) {
        if self.len == self.trail.len() {
            self.trail.rotate_left(1);
            self.len -= 1;
        }
        self.trail[self.len] = (y, time);
        self.len += 1;
    }

    /// Points a second, or 0 when the finger had stopped before it left.
    fn speed(&self, now: f32) -> f32 {
        let (first, last) = (self.trail[0], self.trail[self.len - 1]);
        if last.1 > first.1 && now - last.1 < 0.09 {
            (last.0 - first.0) / (last.1 - first.1)
        } else {
            0.0
        }
    }
}

/// One device's half of a Drop.
///
/// `y` is measured from the gap: positive on the sender, negative on the
/// receiver, always growing downwards.
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)] // Each one is its own fact.
pub struct DropScene {
    side: DropSide,
    width: f32,
    height: f32,
    unit: f32,
    calm: bool,
    aspect: f32,
    phase: DropPhase,
    /// The other device is there, though the ring may still be closing.
    met: bool,
    closed: bool,
    hold: Option<Hold>,
    time: f32,
    near: Spring,
    light: Spring,
    join: Spring,
    ring: Spring,
    dim: Spring,
    pinch: Spring,
    x: Spring,
    y: Spring,
    half_width: Spring,
    alpha: Spring,
    copy: Spring,
    waves: [DropWave; 2],
    ticks: u8,
    /// What the other hand does (receiver).
    pushed: Movement,
    received: f32,
    saved: bool,
    blur: f32,
    cues: Vec<DropCue>,
    last_motion: Movement,
    motion_at: f32,
}

impl DropScene {
    /// `calm` is the system's Reduce Motion setting.
    #[must_use]
    pub fn new(side: DropSide, width: f32, height: f32, unit: f32, calm: bool) -> Self {
        let mut scene = Self {
            side,
            width: 1.0,
            height: 1.0,
            unit: 1.0,
            calm,
            aspect: 0.8,
            phase: DropPhase::Apart,
            met: false,
            closed: false,
            hold: None,
            time: 0.0,
            near: Spring::new(0.0, (0.7, 1.0)),
            light: Spring::new(1.0, GLIDE),
            join: Spring::new(0.0, BLOOM),
            ring: Spring::new(0.0, BLOOM),
            dim: Spring::new(0.0, GLIDE),
            pinch: Spring::new(0.0, GLIDE),
            x: Spring::new(0.0, GLIDE),
            y: Spring::new(0.0, GLIDE),
            half_width: Spring::new(1.0, GLIDE),
            alpha: Spring::new(1.0, GLIDE),
            copy: Spring::new(0.0, GLIDE),
            waves: [DropWave {
                age: 9.0,
                strength: 0.0,
            }; 2],
            ticks: 0,
            pushed: Movement::default(),
            received: 0.0,
            saved: false,
            blur: 1.0,
            cues: Vec::new(),
            last_motion: Movement::default(),
            motion_at: 0.0,
        };
        scene.resize(width, height, unit);
        scene.aim();
        for spring in [&mut scene.x, &mut scene.y, &mut scene.half_width] {
            spring.jump(spring.to);
        }
        scene
    }

    /// The screen turned or the window changed. `unit` is [`UNIT_MM`] in points.
    pub fn resize(&mut self, width: f32, height: f32, unit: f32) {
        let whole = |value: f32| {
            if value.is_finite() {
                value.max(1.0)
            } else {
                1.0
            }
        };
        (self.width, self.height) = (whole(width), whole(height));
        // A small window shrinks the show; it never crops it.
        self.unit = whole(unit).min(self.width).min(self.height * 0.6);
    }

    /// Width divided by height of the photo.
    pub fn set_aspect(&mut self, aspect: f32) {
        if aspect.is_finite() && aspect > 0.0 {
            self.aspect = aspect.clamp(0.4, 2.5);
        }
    }

    #[must_use]
    pub fn phase(&self) -> DropPhase {
        self.phase
    }

    /// The other device is there (`true`) or gone before anything was sent.
    pub fn set_near(&mut self, near: bool) {
        if near == self.met || matches!(self.phase, DropPhase::Flying | DropPhase::Landed) {
            return;
        }
        self.met = near;
        self.near.to = if near { 1.0 } else { 0.0 };
        if !near {
            self.ticks = 0;
            self.hold = None;
            self.pushed = Movement::default();
            if self.closed {
                self.closed = false;
                self.cues.push(DropCue::Part);
            }
            self.phase = DropPhase::Apart;
        }
    }

    // ---- the sender's hand ----

    /// A finger comes down. Returns whether it took the photo.
    pub fn touch_down(&mut self, x: f32, y: f32, time: f32) -> bool {
        let (x, y) = (x - self.width / 2.0, y);
        let half_height = self.half_width.at / self.aspect;
        let hit = (x - self.x.at).abs() < self.half_width.at * 1.15
            && (y - self.y.at).abs() < half_height * 1.15;
        if self.side != DropSide::Sender || self.phase != DropPhase::Together || !hit {
            return false;
        }
        let mut hold = Hold {
            dx: self.x.at - x,
            dy: self.y.at - y,
            trail: [(0.0, 0.0); 6],
            len: 0,
        };
        hold.add(y, time);
        self.hold = Some(hold);
        self.phase = DropPhase::Held;
        (self.x.to, self.y.to) = (self.x.at, self.y.at);
        (self.x.feel, self.y.feel) = (HAND, HAND);
        self.cues.push(DropCue::Grab);
        true
    }

    pub fn touch_move(&mut self, x: f32, y: f32, time: f32) {
        let x = x - self.width / 2.0;
        if let Some(hold) = &mut self.hold
            && x.is_finite()
            && y.is_finite()
        {
            hold.add(y, time);
            self.x.to = x + hold.dx;
            self.y.to = y + hold.dy;
        }
    }

    /// The finger leaves. The photo is sent only when it is past the send
    /// point, or thrown there. `cancelled` is a touch the system took away.
    pub fn touch_up(&mut self, time: f32, cancelled: bool) {
        let Some(hold) = self.hold.take() else {
            return;
        };
        let speed = hold.speed(time);
        if !cancelled && self.passes(speed) {
            self.throw(speed);
        } else {
            self.phase = DropPhase::Together;
            (self.x.feel, self.y.feel) = (BLOOM, BLOOM);
            self.y.speed = speed;
        }
    }

    /// Whether letting go now sends the photo.
    #[must_use]
    pub fn would_send(&self) -> bool {
        self.hold.is_some() && self.passes(0.0)
    }

    fn passes(&self, speed: f32) -> bool {
        let half_height = self.half_width.to / self.aspect;
        self.y.to + speed * 0.2 < half_height * (1.0 - 2.0 * SEND_POINT)
    }

    /// Sends without the gesture: a tap on the name, a key, VoiceOver.
    pub fn send(&mut self) {
        if self.side == DropSide::Sender
            && matches!(self.phase, DropPhase::Together | DropPhase::Held)
        {
            self.hold = None;
            self.throw(-1500.0);
        }
    }

    fn throw(&mut self, speed: f32) {
        self.phase = DropPhase::Flying;
        self.cues.push(DropCue::Send);
        self.wave(0.55);
        if self.calm {
            self.alpha.to = 0.0;
        } else {
            for spring in [&mut self.x, &mut self.y, &mut self.half_width] {
                spring.feel = THROW;
            }
            self.y.speed = speed.clamp(-3200.0, -500.0);
        }
    }

    // ---- what the connection says ----

    /// The other hand moved (receiver).
    pub fn peer_moved(&mut self, movement: Movement) {
        let sane = |value: f32, most: f32| {
            if value.is_finite() {
                value.clamp(-most, most)
            } else {
                0.0
            }
        };
        self.pushed = Movement {
            through: sane(movement.through, 1.0).max(0.0),
            offset: sane(movement.offset, 1.0),
            speed: sane(movement.speed, 20.0),
        };
    }

    /// The photo was let go and is accepted (receiver).
    pub fn offered(&mut self) {
        if self.side != DropSide::Receiver
            || matches!(self.phase, DropPhase::Flying | DropPhase::Landed)
        {
            return;
        }
        self.met = true;
        self.near.to = 1.0;
        self.phase = DropPhase::Flying;
        if self.calm {
            let (y, half_width) = self.landing();
            self.x.jump(0.0);
            self.y.jump(y);
            self.half_width.jump(half_width);
            self.alpha.jump(0.0);
            self.alpha.to = 1.0;
        } else {
            for spring in [&mut self.x, &mut self.y, &mut self.half_width] {
                spring.feel = THROW;
            }
            let height = 2.0 * self.half_width.at / self.aspect;
            self.y.speed = (-self.pushed.speed * height).clamp(-3200.0, -500.0);
        }
    }

    /// The share of the data that is here, 0 to 1 (receiver).
    pub fn set_received(&mut self, share: f32) {
        if share.is_finite() {
            self.received = self.received.max(share.clamp(0.0, 1.0));
        }
    }

    /// Everything is saved.
    pub fn saved(&mut self) {
        self.received = 1.0;
        self.saved = true;
    }

    /// It was not sent, or not all of it. The photo goes back where it came from.
    pub fn failed(&mut self) {
        let flew = matches!(self.phase, DropPhase::Flying | DropPhase::Landed);
        self.hold = None;
        self.met = false;
        self.closed = false;
        self.near.to = 0.0;
        self.ticks = 0;
        self.phase = DropPhase::Apart;
        self.pushed = Movement::default();
        self.copy.to = 0.0;
        self.alpha.to = 1.0;
        self.light.to = 1.0;
        if flew {
            (self.x.feel, self.y.feel, self.half_width.feel) = (FALL, FALL, FALL);
            if self.calm {
                self.aim();
                self.y.jump(self.y.to);
                self.alpha.at = 0.0;
            } else {
                self.y.speed = 500.0;
            }
            self.cues.push(DropCue::Back);
        }
    }

    // ---- drawing ----

    /// Where the photo ends up on the receiver, and how wide.
    fn landing(&self) -> (f32, f32) {
        if self.width > self.height {
            let half_height = self.height * 0.33;
            (-self.height * 0.5, half_height * 0.8)
        } else {
            (-self.height * 0.47, self.unit * 0.39)
        }
    }

    /// The half width for a photo of this shape that covers as much as a 4:5
    /// one of `half_width`, and still fits.
    fn shaped(&self, half_width: f32) -> f32 {
        let same_area = half_width * (self.aspect / 0.8).sqrt();
        same_area
            .min(half_width * 1.2)
            .min(half_width * 1.5 * self.aspect)
    }

    /// Sets where everything wants to be.
    fn aim(&mut self) {
        let unit = self.unit;
        let near = self.near.at.clamp(0.0, 1.0);
        let landed = self.phase == DropPhase::Landed;
        let active = self.closed && !landed;
        let bit = |on: bool| if on { 1.0 } else { 0.0 };
        self.light.to = bit(!landed);
        self.join.to = bit(active);
        // The sender opened this screen, so the one behind stays back.
        self.dim.to = if active || self.side == DropSide::Sender {
            1.0
        } else {
            near * 0.35 * bit(!landed)
        };
        self.pinch.to = bit(active && !self.calm);
        let pushing =
            self.pushed.through > 0.0 || matches!(self.phase, DropPhase::Held | DropPhase::Flying);
        self.ring.to = match (landed, active) {
            (true, _) => 0.0,
            (_, true) => unit * if pushing { 0.36 } else { 0.27 },
            _ => near * unit * 0.16,
        };
        match (self.side, self.phase) {
            (DropSide::Sender, DropPhase::Apart) => {
                self.x.to = 0.0;
                self.y.to = unit * 0.84 - near * 20.0;
                self.half_width.to = self.shaped(unit * (0.39 - near * 0.03));
            }
            (DropSide::Sender, DropPhase::Together) => {
                let sway = if self.calm {
                    0.0
                } else {
                    (self.time * 2.1).sin() * 3.5
                };
                self.half_width.to = self.shaped(unit * 0.3);
                // Just under the ring, whatever the photo's shape.
                let half_height = self.half_width.to / self.aspect;
                self.x.to = 0.0;
                self.y.to = unit * 0.285 + half_height + sway;
            }
            (DropSide::Sender, DropPhase::Held) => {
                self.half_width.to = self.shaped(unit * 0.33);
            }
            (DropSide::Sender, _) => {
                self.half_width.to = self.shaped(unit * 0.33);
                if !self.calm {
                    self.x.to = 0.0;
                    self.y.to = -1.3 * self.half_width.to / self.aspect;
                }
            }
            (DropSide::Receiver, DropPhase::Flying | DropPhase::Landed) => {
                let (y, half_width) = self.landing();
                self.half_width.to = self.shaped(half_width);
                (self.x.to, self.y.to) = (0.0, y);
            }
            (DropSide::Receiver, _) => {
                self.half_width.to = self.shaped(unit * 0.33);
                let height = 2.0 * self.half_width.to / self.aspect;
                // Waiting below the edge, far enough to hide its shadow.
                let hidden = height * 0.15 * bit(self.pushed.through <= 0.0);
                self.x.to = self.pushed.offset * unit;
                self.y.to = height * (0.5 - self.pushed.through) + hidden;
                if self.pushed.through > 0.0 {
                    (self.x.feel, self.y.feel) = (HAND, HAND);
                }
            }
        }
    }

    fn wave(&mut self, strength: f32) {
        if !self.calm {
            self.waves.rotate_right(1);
            self.waves[0] = DropWave { age: 0.0, strength };
        }
    }

    fn advance(&mut self, dt: f32) {
        self.time += dt;
        for wave in &mut self.waves {
            wave.age += dt;
        }
        self.aim();
        if self.calm {
            // Fades instead of a show: the same steps, about 150 ms each.
            for spring in [
                &mut self.near,
                &mut self.light,
                &mut self.join,
                &mut self.ring,
                &mut self.dim,
                &mut self.alpha,
                &mut self.copy,
            ] {
                spring.feel = (0.16, 1.0);
            }
        }
        for spring in [
            &mut self.near,
            &mut self.light,
            &mut self.join,
            &mut self.ring,
            &mut self.dim,
            &mut self.pinch,
            &mut self.x,
            &mut self.y,
            &mut self.half_width,
            &mut self.alpha,
            &mut self.copy,
        ] {
            spring.step(dt);
        }
        let blur = 1.0 - self.received;
        self.blur = (self.blur - dt / SHARPEN).max(blur);
        self.turn();
    }

    /// Moves on to the next phase when the picture gets there.
    fn turn(&mut self) {
        if self.met && !self.closed && self.phase != DropPhase::Landed {
            let zone = if self.near.at > 0.7 {
                2
            } else {
                u8::from(self.near.at > 0.3)
            };
            if zone > self.ticks {
                self.ticks = zone;
                self.cues.push(DropCue::Tick);
            }
            if self.near.at > 0.92 {
                self.closed = true;
                if self.phase == DropPhase::Apart {
                    self.phase = DropPhase::Together;
                    (self.x.feel, self.y.feel, self.half_width.feel) = (GLIDE, GLIDE, GLIDE);
                }
                self.cues.push(DropCue::Meet);
                self.wave(0.9);
            }
        }
        if self.phase == DropPhase::Flying {
            let there = if self.calm {
                self.alpha.rests(0.05)
            } else {
                (self.y.at - self.y.to).abs() < self.half_width.at * 0.22
            };
            if there {
                self.phase = DropPhase::Landed;
                self.closed = false;
                if self.side == DropSide::Sender {
                    self.copy.to = 1.0;
                    self.alpha.to = 0.0;
                } else {
                    self.cues.push(DropCue::Land);
                    self.wave(1.25);
                }
            }
        }
        let sharp = self.side == DropSide::Sender || self.blur <= 0.0;
        if self.saved && self.phase == DropPhase::Landed && sharp {
            self.saved = false;
            self.cues.push(DropCue::Saved);
        }
    }

    fn motion(&mut self) -> Option<Movement> {
        if self.side != DropSide::Sender
            || !matches!(self.phase, DropPhase::Together | DropPhase::Held)
        {
            return None;
        }
        let height = 2.0 * self.half_width.at / self.aspect;
        let movement = Movement {
            through: (0.5 - self.y.at / height).clamp(0.0, 1.0),
            offset: (self.x.at / self.unit).clamp(-1.0, 1.0),
            speed: -self.y.speed / height,
        };
        let moved = (movement.through - self.last_motion.through).abs() > 0.001
            || (movement.through > 0.0
                && (movement.offset - self.last_motion.offset).abs() > 0.001);
        if !moved || self.time - self.motion_at < MOTION_INTERVAL {
            return None;
        }
        self.motion_at = self.time;
        self.last_motion = movement;
        Some(movement)
    }

    /// `frame` as the shaders take it: eight groups of four. The Metal and the
    /// Android shader name them in the same order.
    #[must_use]
    pub fn uniforms(&self, frame: &DropFrame) -> [f32; 32] {
        let (card, copy, [new, old]) = (&frame.card, &frame.copy, &frame.waves);
        let receives = f32::from(u8::from(self.side == DropSide::Receiver));
        [
            self.width,
            self.height,
            self.unit,
            receives,
            frame.ring_x,
            frame.ring_y,
            frame.ring_radius,
            frame.light,
            frame.join,
            frame.dim,
            frame.pinch,
            frame.blur,
            card.x,
            card.y,
            card.half_width,
            card.half_height,
            card.tilt,
            card.stretch,
            card.alpha,
            copy.alpha,
            copy.x,
            copy.y,
            copy.half_width,
            copy.half_height,
            new.age,
            new.strength,
            old.age,
            old.strength,
            frame.time,
            0.0,
            0.0,
            0.0,
        ]
    }

    /// Moves everything on by `dt` seconds and says what to draw.
    pub fn frame(&mut self, dt: f32) -> DropFrame {
        // A long pause, as after a phone call, is not replayed.
        let dt = if dt.is_finite() {
            dt.clamp(0.0, 0.1)
        } else {
            0.0
        };
        let steps = (dt / STEP).ceil().max(1.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 1 to 24
        for _ in 0..steps as u32 {
            self.advance(dt / steps);
        }
        let motion = self.motion();
        let light = self.light.at.clamp(0.0, 1.0);
        let near = self.near.at.clamp(0.0, 1.0);
        let lit = if self.closed {
            1.0
        } else {
            (near * near * 0.85 + near * 0.1).max(self.join.at.clamp(0.0, 1.0))
        };
        let edge = match self.side {
            DropSide::Sender => 0.0,
            DropSide::Receiver => self.height,
        };
        let middle = self.width / 2.0;
        let half_width = self.half_width.at.max(8.0);
        let copy = self.copy.at.clamp(0.0, 1.0);
        let copy_half = self.shaped(self.unit * 0.39) * (0.94 + 0.06 * copy);
        let quiet = if self.calm { 0.0 } else { 1.0 };
        DropFrame {
            time: self.time,
            ring_x: middle,
            ring_y: edge,
            ring_radius: self.ring.at.max(0.0),
            light: lit * light,
            join: self.join.at.clamp(0.0, 1.1),
            dim: self.dim.at.clamp(0.0, 1.0),
            pinch: self.pinch.at.clamp(0.0, 1.0),
            card: DropCard {
                x: middle + self.x.at,
                y: edge + self.y.at,
                half_width,
                half_height: half_width / self.aspect,
                tilt: (self.x.speed / 7000.0).clamp(-0.22, 0.22) * quiet,
                stretch: 1.0 + (self.y.speed.abs() / 9000.0).min(0.2) * quiet,
                alpha: self.alpha.at.clamp(0.0, 1.0),
            },
            copy: DropCard {
                x: middle,
                y: edge + self.unit * 0.84,
                half_width: copy_half,
                half_height: copy_half / self.aspect,
                tilt: 0.0,
                stretch: 1.0,
                alpha: copy,
            },
            blur: match self.side {
                DropSide::Sender => 0.0,
                DropSide::Receiver => self.blur,
            },
            waves: self.waves,
            hum: near * light,
            hum_rate: 2_f32.powf((near - 1.0) * 5.0 / 12.0),
            cues: std::mem::take(&mut self.cues),
            motion,
            // Light always shimmers, so only darkness is still.
            still: lit * light < 0.01
                && self.near.rests(0.01)
                && self.waves.iter().all(|wave| wave.age > 3.0)
                && self.y.rests(0.1)
                && self.x.rests(0.1)
                && self.half_width.rests(0.1)
                && self.alpha.rests(0.01)
                && self.copy.rests(0.01)
                && self.dim.rests(0.01)
                && (self.side == DropSide::Sender || self.blur <= 1.0 - self.received),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 120.0;

    fn phone(side: DropSide) -> DropScene {
        DropScene::new(side, 400.0, 860.0, 400.0, false)
    }

    /// Runs for `seconds` and collects every cue and movement on the way.
    fn run(scene: &mut DropScene, seconds: f32) -> (DropFrame, Vec<DropCue>, Vec<Movement>) {
        let (mut cues, mut moves) = (Vec::new(), Vec::new());
        let end = scene.time + seconds;
        loop {
            let frame = scene.frame(DT);
            cues.extend_from_slice(&frame.cues);
            moves.extend(frame.motion);
            if scene.time >= end {
                return (frame, cues, moves);
            }
        }
    }

    fn drag(scene: &mut DropScene, by: f32, seconds: f32) {
        let start = scene.frame(DT).card;
        assert!(scene.touch_down(start.x, start.y, scene.time));
        let begin = scene.time;
        while scene.time - begin < seconds {
            scene.frame(DT);
            let share = (scene.time - begin) / seconds;
            scene.touch_move(start.x, start.y + by * share, scene.time);
        }
    }

    #[test]
    fn a_picture_at_rest_wakes_when_the_other_device_comes() {
        for side in [DropSide::Sender, DropSide::Receiver] {
            let mut scene = phone(side);
            // Apps stop asking for frames at the first still one.
            assert!((0..1200).any(|_| scene.frame(DT).still), "{side:?}");
            scene.set_near(true);
            assert!((0..240).all(|_| !scene.frame(DT).still), "{side:?}");
            assert_eq!(scene.phase(), DropPhase::Together);
        }
    }

    #[test]
    fn devices_meet_with_ticks_then_one_closing_ring() {
        let mut scene = phone(DropSide::Sender);
        let (frame, cues, _) = run(&mut scene, 1.0);
        assert!(cues.is_empty() && frame.light < 0.01 && frame.still);
        assert!(!scene.touch_down(frame.card.x, frame.card.y, scene.time));

        scene.set_near(true);
        let (frame, cues, _) = run(&mut scene, 2.0);
        assert_eq!(cues, [DropCue::Tick, DropCue::Tick, DropCue::Meet]);
        assert_eq!(scene.phase(), DropPhase::Together);
        assert!(frame.light > 0.99 && (frame.ring_radius - 108.0).abs() < 2.0 && !frame.still);
        // The photo waits under the ring and does not touch it.
        assert!(frame.card.y - frame.card.half_height > frame.ring_radius);

        scene.set_near(false);
        let (frame, cues, _) = run(&mut scene, 2.0);
        assert_eq!(cues, [DropCue::Part]);
        assert!(frame.light < 0.01 && frame.still);
    }

    #[test]
    fn a_slow_push_past_the_edge_sends_and_a_pull_back_does_not() {
        let mut scene = phone(DropSide::Sender);
        scene.set_near(true);
        run(&mut scene, 2.0);
        drag(&mut scene, -200.0, 1.0);
        assert!(scene.would_send());
        // Back again before letting go.
        let card = scene.frame(DT).card;
        scene.touch_move(card.x, card.y + 200.0, scene.time);
        run(&mut scene, 0.3);
        assert!(!scene.would_send());
        scene.touch_up(scene.time, false);
        let (_, cues, _) = run(&mut scene, 1.0);
        assert!(!cues.contains(&DropCue::Send));
        assert_eq!(scene.phase(), DropPhase::Together);

        drag(&mut scene, -200.0, 1.0);
        run(&mut scene, 0.3); // the finger rests, so only the place counts
        scene.touch_up(scene.time, false);
        let (frame, cues, _) = run(&mut scene, 2.0);
        assert_eq!(cues, [DropCue::Send]);
        assert_eq!(scene.phase(), DropPhase::Landed);
        assert!(frame.card.alpha < 0.01 && frame.copy.alpha > 0.99 && frame.light < 0.01);

        scene.saved();
        assert_eq!(run(&mut scene, 0.1).1, [DropCue::Saved]);
    }

    #[test]
    fn a_short_flick_sends_but_a_touch_the_system_took_does_not() {
        for cancelled in [false, true] {
            let mut scene = phone(DropSide::Sender);
            scene.set_near(true);
            run(&mut scene, 2.0);
            drag(&mut scene, -120.0, 0.08);
            assert!(!scene.would_send());
            scene.touch_up(scene.time, cancelled);
            let sent = run(&mut scene, 0.1).1.contains(&DropCue::Send);
            assert_eq!(sent, !cancelled);
        }
    }

    #[test]
    fn a_tap_sends_only_when_the_other_device_is_there() {
        let mut scene = phone(DropSide::Sender);
        scene.send();
        assert_eq!(scene.phase(), DropPhase::Apart);
        scene.set_near(true);
        run(&mut scene, 2.0);
        scene.send();
        scene.send();
        assert_eq!(run(&mut scene, 1.0).1, [DropCue::Send]);
    }

    #[test]
    fn movement_is_sent_below_the_receivers_limit_and_only_when_it_changes() {
        let mut scene = phone(DropSide::Sender);
        scene.set_near(true);
        run(&mut scene, 2.0);
        assert_eq!(run(&mut scene, 1.0).2, [], "a waiting photo says nothing");
        let card = scene.frame(DT).card;
        scene.touch_down(card.x, card.y, scene.time);
        scene.touch_move(card.x + 40.0, card.y - 250.0, scene.time);
        let (_, _, moves) = run(&mut scene, 1.0);
        assert!(!moves.is_empty() && moves.len() <= 90, "{}", moves.len());
        let last = moves.last().unwrap();
        assert!(
            last.through > 0.2 && (last.offset - 0.1).abs() < 0.01,
            "{last:?}"
        );
    }

    #[test]
    fn the_receiver_shows_what_the_sender_pushes_through() {
        let mut scene = phone(DropSide::Receiver);
        scene.set_near(true);
        let (frame, cues, _) = run(&mut scene, 2.0);
        assert_eq!(cues.last(), Some(&DropCue::Meet));
        assert!(
            frame.card.y - frame.card.half_height > 860.0,
            "still below the edge"
        );

        scene.peer_moved(Movement {
            through: 0.4,
            offset: 0.1,
            speed: 1.0,
        });
        let (frame, ..) = run(&mut scene, 1.0);
        let shown = 860.0 - (frame.card.y - frame.card.half_height);
        assert!((shown / (2.0 * frame.card.half_height) - 0.4).abs() < 0.01);
        assert!((frame.card.x - 240.0).abs() < 1.0);

        scene.offered();
        let (frame, cues, _) = run(&mut scene, 2.0);
        assert_eq!(cues, [DropCue::Land]);
        assert!((frame.card.y - 860.0 * 0.53).abs() < 1.0 && frame.light < 0.01);
        assert!((frame.blur - 1.0).abs() < 0.01, "no data, so not sharp");

        scene.set_received(0.5);
        assert!((run(&mut scene, 1.0).0.blur - 0.5).abs() < 0.01);
        scene.saved();
        let (frame, cues, _) = run(&mut scene, 1.0);
        assert_eq!(cues, [DropCue::Saved]);
        assert!(frame.blur <= 0.0 && frame.still);
    }

    #[test]
    fn data_that_beats_the_photo_does_not_say_saved_before_it_lands() {
        let mut scene = phone(DropSide::Receiver);
        scene.set_near(true);
        scene.offered();
        scene.saved();
        let (_, cues, _) = run(&mut scene, 3.0);
        let place = |cue| cues.iter().position(|c| *c == cue).unwrap();
        assert!(place(DropCue::Land) < place(DropCue::Saved));
    }

    #[test]
    fn a_failed_drop_brings_the_photo_back_and_can_be_tried_again() {
        let mut scene = phone(DropSide::Sender);
        scene.set_near(true);
        run(&mut scene, 2.0);
        scene.send();
        run(&mut scene, 1.0);
        scene.failed();
        let (frame, cues, _) = run(&mut scene, 2.0);
        assert_eq!(cues, [DropCue::Back]);
        assert!((frame.card.y - 336.0).abs() < 1.0 && frame.card.alpha > 0.99);
        assert!(frame.copy.alpha < 0.01);
        scene.set_near(true);
        run(&mut scene, 2.0);
        scene.send();
        assert_eq!(run(&mut scene, 1.0).1, [DropCue::Send]);

        let mut scene = phone(DropSide::Receiver);
        scene.set_near(true);
        scene.offered();
        run(&mut scene, 2.0);
        scene.failed();
        let (frame, ..) = run(&mut scene, 2.0);
        assert!(
            frame.card.y - frame.card.half_height > 860.0,
            "it left the screen"
        );
    }

    #[test]
    fn reduce_motion_fades_and_keeps_every_step() {
        let mut scene = DropScene::new(DropSide::Receiver, 400.0, 860.0, 400.0, true);
        scene.set_near(true);
        run(&mut scene, 1.0);
        scene.offered();
        scene.saved();
        let first = scene.frame(DT).card.y;
        let (frame, cues, _) = run(&mut scene, 1.0);
        assert!(
            (frame.card.y - first).abs() < 0.1,
            "it fades in where it lands"
        );
        assert_eq!(cues, [DropCue::Land, DropCue::Saved]);
        assert!(frame.waves.iter().all(|wave| wave.strength <= 0.0));
        assert!(frame.pinch < 0.01);
    }

    #[test]
    fn nonsense_numbers_never_reach_the_screen() {
        let mut scene = DropScene::new(DropSide::Receiver, f32::NAN, -3.0, f32::INFINITY, false);
        scene.set_aspect(f32::NAN);
        scene.set_near(true);
        scene.peer_moved(Movement {
            through: f32::INFINITY,
            offset: f32::NAN,
            speed: -1e30,
        });
        run(&mut scene, 1.0);
        scene.offered();
        scene.set_received(f32::NAN);
        scene.frame(f32::NAN);
        let (frame, ..) = run(&mut scene, 1.0);
        let card = frame.card;
        for value in [
            card.x,
            card.y,
            card.half_width,
            card.half_height,
            frame.ring_radius,
        ] {
            assert!(value.is_finite());
        }
    }

    #[test]
    fn every_shape_of_photo_fits_a_phone() {
        for aspect in [0.45, 0.75, 1.0, 1.5, 2.2] {
            let mut scene = phone(DropSide::Receiver);
            scene.set_aspect(aspect);
            scene.set_near(true);
            scene.offered();
            let (frame, ..) = run(&mut scene, 3.0);
            assert!(
                frame.card.half_width < 190.0 && frame.card.half_height < 330.0,
                "{aspect}"
            );
        }
    }
}
