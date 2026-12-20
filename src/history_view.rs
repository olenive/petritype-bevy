//! The canvas's drawing while it follows the [`History`]: the history
//! discs in place of the live tokens, the frame round the canvas with the
//! history's position captioned under the bar. The panes beside it follow
//! the same moment, each drawn from its own net's history
//! (`pane_history.rs`).
//!
//! Whether the drawing follows is [`DrawingSource`]'s to say, the one place
//! that decides: while the history shows a fold and
//! [`RecordSettings::drawing`](crate::RecordSettings::drawing) is on. The
//! colours of the places and transitions are `render.rs`'s, from the same
//! source.
//!
//! The discs are headless, as the mirror's view entities are, and
//! [`ThumbnailPlugin`](crate::ThumbnailPlugin) keeps them: while the drawing
//! follows, every live token of the canvas is hidden (`Visibility::Hidden`)
//! with its entity, its tween and its `Departing` state kept, so that the
//! step machine, which waits on tweens, goes on as before; and each place
//! shown holds a [`HistoryDisc`] per token the fold counts there, at the
//! slots the live tokens take at rest, as many as a place has room to draw
//! ([`TOKEN_CAPACITY`](crate::TOKEN_CAPACITY)), with no label, ring or badge.
//! When it stops, the discs go and the live tokens show where they are.
//! [`RenderPlugin`](crate::RenderPlugin) gives each disc the theme's plain
//! token disc, and a disc fading in or out a material of its own.
//!
//! While [`RecordSettings::motion`](crate::RecordSettings::motion) is on,
//! as it is by default, a step of the history by event, by a step or by
//! play, moves the discs of the entry stepped over: a `Launched` entry's
//! leave the places it took from along the input arcs and gather on the
//! transition, staying there while the firing is in flight
//! ([`InFlightDisc`]), and the `Landed` entry with the same firing takes
//! them on along the output arcs to the places it put to; a failure's come
//! back along the input arcs; and a disc that appears
//! or disappears otherwise fades in or out in place. Each disc on its way
//! carries a [`Motion`] along the paths a live token takes, over
//! [`STEP_MOTION`] for a step and a dwell under play; a step back plays the
//! entry's journey the other way. A new step finishes the motion before it at once, so the
//! canvas never shows two entries, and a jump, a step by bin and a change
//! of mode move nothing: the fold at the new position is drawn at once,
//! with no disc on a transition.
//!
//! Across an arc with an end hidden in a closed group's box (DESIGN
//! §3.13), a disc travels the box's arrow, as a live token of the same
//! event does with the same groups closed, through the same functions of
//! `route.rs`: a disc taken from a place hidden in a box starts at the
//! box's edge, one put into a place hidden in a box goes to the edge and
//! is gone, and through a transition hidden in a box each disc going in
//! vanishes at the edge as its leg in ends and each coming out starts at
//! the edge as its leg out begins, none resting on the transition while it
//! is in flight. An arc with both ends in one box moves nothing, and the
//! box's count shows the change. Opening or closing a group lays the
//! canvas out again, which finishes every motion and draws the fold as it
//! stands. A closed box on the canvas is lit as the fold's levels light
//! the transitions it hides, `render.rs`'s to draw.
//!
//! The frame is Bevy UI, added by `RenderPlugin`. It
//! shows while the history is on and `RecordSettings::drawing` is on,
//! before the history's first fold too, so that it comes in the same frame
//! as the thumbnail panel's outline; the drawing follows once there is a
//! fold. It is a node over the canvas that takes no pointer, from the bar
//! down to the window's bottom edge and across the canvas, from its left
//! edge, right of the filter bar while it is open, to its right edge, left
//! of the inspector and the side panel while they are open. It has a 2
//! pixel inset border in the theme's active colour, and a caption centred
//! under the bar (the legend has the top-left and the inspector the
//! right): the history's time text, `bin 1234, 0:12.3` or `net event 5678,
//! 0:12.3`, as the history player's line says it, or while nothing is
//! recorded yet in the mode shown `no bin recorded yet` or `no event
//! recorded yet`, with no position and no second line; and by event a second line
//! saying what the entry at the position is, with the net's names:
//! `landed dispatch: queue +1`. The panes are not veiled: they
//! show the same moment (DESIGN §3.14).

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use bevy::prelude::*;
use bevy::ui::FocusPolicy;
use petritype::{FiringId, PlaceId, TokenId, TransitionId};
use petritype_activity::{Activity, Entry};
use petritype_layout::{GhostSide, Layout, LayoutNode};

use crate::camera::CanvasEdges;
use crate::controls::{BAR_FONT_SIZE, BAR_HEIGHT, TOOLTIP_CHARS, truncate};
use crate::convert::ToBevy;
use crate::histories::Histories;
use crate::inner_nets::InnerNets;
use crate::mirror::{LayoutRes, TOKEN_Z, placed, taken, taken_by_arc};
use crate::route;
use crate::theme::{Paint, Theme};
use crate::thumbnail::{Activities, DrawingSource, History, HistoryMode, RecordSettings};
use crate::view::{Departing, InPane, TokenFill, TokenView, Tween, ViewIndex};

/// How thick the frame's border is, in logical pixels.
const FRAME_BORDER: f32 = 2.0;
/// How far the caption stands below the bar, in logical pixels.
const CAPTION_GAP: f32 = 4.0;

/// How long a step of the history by event moves its discs: 350 ms. Under
/// play a motion takes the dwell instead, so that the discs arrive as the
/// next entry begins.
pub const STEP_MOTION: Duration = Duration::from_millis(350);

/// The share of a [`Motion`] each leg through a transition takes, in and
/// out: two fifths each, the pause on the transition the fifth between.
const LEG: f32 = 0.4;

/// A disc the canvas draws in a place while its drawing follows the
/// [`History`]: one per token the history's fold counts in the place, at
/// the slot the `slot`th token takes at rest, up to the
/// [`TOKEN_CAPACITY`](crate::TOKEN_CAPACITY) a place has room for. A disc
/// whose token the history names at the moment shown stands for it, with
/// a [`HistoryToken`]: drawn in the fill it had, ringed when it held
/// nets then, its label in the tooltip, and picked by a click as a live
/// token is. One the history cannot name, past the first page of a place
/// read by pages or after a correction of the place's count, is a plain
/// disc with no tooltip, never picked. A disc with a [`Motion`] is on its
/// way to this slot, and rests there when the motion ends.
///
/// Spawned and despawned by [`ThumbnailPlugin`](crate::ThumbnailPlugin) to
/// match the fold's counts, headless, like the mirror's view entities;
/// [`RenderPlugin`](crate::RenderPlugin) draws it as a token.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryDisc {
    /// The place it is drawn in.
    pub place: PlaceId,
    /// Which of the place's token slots it takes, from 0.
    pub slot: usize,
}

/// The token a [`HistoryDisc`] stands for at the moment the history shows,
/// as the history names it: its id, the label it had, cut to
/// [`RecordSettings::label_cap`](crate::RecordSettings::label_cap), the
/// fill it had, and the inner nets it held, by their ids, for a disc
/// that wears the ring. Kept on the disc by
/// [`ThumbnailPlugin`](crate::ThumbnailPlugin) as the history moves.
#[derive(Component, Debug, Clone, PartialEq)]
pub struct HistoryToken {
    /// The token.
    pub token: TokenId,
    /// Its label at the moment shown, or `None` when the history kept none.
    pub label: Option<String>,
    /// Its fill at the moment shown, when it had one.
    pub fill: Option<Color>,
    /// The inner nets it held, by their ids: what a double-click opens.
    pub nets: Vec<String>,
}

/// A disc on a transition the history's fold has in flight, at its centre:
/// one per token a launch took, gathered there by a step over the
/// `Launched` entry, until a step over the `Landed` or `Failed` entry with
/// the same firing takes them on. A step gathers them; a jump, a step by
/// bin and a change of mode draw none, since the fold counts no tokens in
/// flight. With a [`Motion`], it is on its way to the transition.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct InFlightDisc {
    /// The transition it is on.
    pub transition: TransitionId,
    /// The firing that took its token, which the entry that ends it names.
    pub firing: FiringId,
}

/// A history disc's journey over one entry of the event log: put on a
/// [`HistoryDisc`] or an [`InFlightDisc`], or on a disc on its way out,
/// when the history steps one entry by event while
/// [`RecordSettings::motion`](crate::RecordSettings::motion) is on, and
/// taken off when it ends, the disc then at rest where its component says,
/// or gone.
///
/// A journey through a transition (`via`) has up to two legs along the
/// arrows the canvas draws, the paths a live token takes: in from a place
/// along its arc to the transition's centre over the first two fifths of
/// the motion, a pause on the centre over the fifth between, and out along
/// an arc to a slot over the last two fifths, each leg eased as a live
/// move is. A disc that starts on the transition has no leg in, and one
/// that ends there no leg out. Across a closed group's box a leg runs
/// along the box's arrow, from or to the box's edge, and through a
/// transition the box hides a disc has one leg only, shown while it runs.
/// A fade has no transition: the disc stays where it is while it appears
/// or disappears.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    /// Where the disc starts: its slot in a place, the place's ghost by the
    /// transition, or the transition's centre.
    pub from: Vec2,
    /// The point it passes through and pauses on: the centre of the
    /// transition, or, for a transition hidden in a closed group's box, the
    /// point on the box's edge where it vanishes or starts (DESIGN §3.13);
    /// `None` for a fade in place.
    pub via: Option<Vec2>,
    /// Where it ends: its slot, or the transition's centre for a disc that
    /// stays, goes or fades there.
    pub to: Vec2,
    /// When it started, by the app's clock (`Time::elapsed`).
    pub started: Duration,
    /// How long it takes, the pause included: [`STEP_MOTION`] for a step,
    /// the dwell under play.
    pub duration: Duration,
    /// The leg into the transition, the motion's first two fifths.
    inward: Option<Tween>,
    /// The leg out of it, the motion's last two fifths.
    outward: Option<Tween>,
    /// When the disc shows.
    shown: Shown,
}

impl Motion {
    /// A journey through the transition at `via`: in along `inward` and out
    /// along `outward`, each a path of points, to rest at `to`.
    fn through(
        via: Vec2,
        (inward, outward): (Option<Vec<Vec2>>, Option<Vec<Vec2>>),
        to: Vec2,
        (started, duration): (Duration, Duration),
        shown: Shown,
    ) -> Self {
        let leg = duration.mul_f32(LEG);
        let inward = inward.map(|path| Tween::along(path, leg));
        let outward = outward.map(|path| Tween::along(path, leg));
        Self {
            from: inward.map_or(via, |leg| leg.from),
            via: Some(via),
            to,
            started,
            duration,
            inward,
            outward,
            shown,
        }
    }

    /// A fade in place at `at`.
    pub(crate) fn fade(at: Vec2, (started, duration): (Duration, Duration), shown: Shown) -> Self {
        Self {
            from: at,
            via: None,
            to: at,
            started,
            duration,
            inward: None,
            outward: None,
            shown,
        }
    }

    /// How far through the motion it is at `now`, from 0 to 1.
    pub fn share(&self, now: Duration) -> f32 {
        if self.duration.is_zero() {
            return 1.0;
        }
        let gone = now.saturating_sub(self.started).as_secs_f32();
        (gone / self.duration.as_secs_f32()).clamp(0.0, 1.0)
    }

    /// Whether the motion is over at `now`.
    pub fn is_finished(&self, now: Duration) -> bool {
        now.saturating_sub(self.started) >= self.duration
    }

    /// Where the disc is at `now`: along the leg in, on the transition, or
    /// along the leg out, and at `to` once the motion is over.
    pub fn position(&self, now: Duration) -> Vec2 {
        if self.is_finished(now) {
            return self.to;
        }
        let Some(via) = self.via else {
            return self.from;
        };
        let gone = now.saturating_sub(self.started);
        let leg = self.duration.mul_f32(LEG);
        let out = self.duration.mul_f32(1.0 - LEG);
        let along = |leg: Option<Tween>, elapsed: Duration| {
            leg.map_or(via, |mut leg| {
                leg.elapsed = elapsed;
                leg.position()
            })
        };
        if gone < leg {
            along(self.inward, gone)
        } else if gone < out {
            via
        } else {
            along(self.outward, gone - out)
        }
    }

    /// How opaque the disc is at `now`, from 0, not drawn, to 1.
    pub fn opacity(&self, now: Duration) -> f32 {
        self.shown.opacity(self.share(now))
    }
}

/// When a disc in [`Motion`] shows, by the share of the motion gone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Shown {
    /// Throughout.
    Always,
    /// From this share on: a disc a transition gives, which appears on it
    /// as the pause begins.
    From(f32),
    /// Until this share: a disc a transition takes, which goes as the pause
    /// ends.
    Until(f32),
    /// Fading in between the two shares.
    FadeIn(f32, f32),
    /// Fading out between the two shares.
    FadeOut(f32, f32),
}

impl Shown {
    /// How opaque the disc is with `share` of the motion gone.
    fn opacity(self, share: f32) -> f32 {
        let ramp = |from: f32, to: f32| {
            if to > from {
                ((share - from) / (to - from)).clamp(0.0, 1.0)
            } else {
                f32::from(u8::from(share >= to))
            }
        };
        match self {
            Shown::Always => 1.0,
            Shown::From(at) => f32::from(u8::from(share >= at)),
            Shown::Until(at) => f32::from(u8::from(share < at)),
            Shown::FadeIn(from, to) => ramp(from, to),
            Shown::FadeOut(from, to) => 1.0 - ramp(from, to),
        }
    }
}

/// On a live token of the canvas hidden while the drawing follows the
/// history, so that it shows again when the drawing stops following, and
/// the render systems, the hover and the click leave it alone meanwhile.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct HiddenForHistory;

/// Where the drawing stood last frame while it followed the history, so
/// that [`follow_tokens`] tells a step of one entry from a jump, and the
/// transitions the fold had in flight there, which a step over a failure
/// asks. Kept by [`ThumbnailPlugin`](crate::ThumbnailPlugin).
#[derive(Resource, Debug, Default)]
pub(crate) struct Replay {
    /// The history's mode and how far it stood, the entries applied by
    /// event (the base before the oldest entry one fewer than the oldest),
    /// the bin's position plus one by time; or `None` while the drawing did
    /// not follow it.
    last: Option<(HistoryMode, u64)>,
    /// Whether the history was playing.
    playing: bool,
}

/// Where a disc rests, or comes to rest when its motion ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rest {
    /// In a place's slot: a [`HistoryDisc`].
    Place(PlaceId, usize),
    /// On a transition in flight, with the firing that took its token: an
    /// [`InFlightDisc`].
    Transition(TransitionId, FiringId),
    /// Nowhere: despawned when its motion ends.
    Gone,
}

/// A history disc as [`follow_tokens`] plans it: the entity, or `None` for
/// one to spawn, where it rests, and its motion; and the two as read, to
/// write back only what changed.
#[derive(Debug, Clone)]
struct Disc {
    entity: Option<Entity>,
    rest: Rest,
    motion: Option<Motion>,
    was: (Rest, Option<Motion>),
}

impl Disc {
    /// A disc to spawn.
    fn new(rest: Rest, motion: Option<Motion>) -> Self {
        Self {
            entity: None,
            rest,
            motion,
            was: (Rest::Gone, None),
        }
    }
}

/// While the drawing follows the history, hides every live token of the
/// canvas and keeps a [`HistoryDisc`] per token the fold counts in each
/// place shown, at the slots the layout gives tokens at rest; otherwise
/// drops the discs and shows the live tokens again where they are, for the
/// render systems to judge as ever.
///
/// A step of one entry by event, while [`RecordSettings::motion`] is on,
/// first finishes any motion still running, then plans the step's motions
/// from the entry stepped over ([`Journey::of`], [`plan`]); a motion that
/// ends leaves its disc at rest or despawns it. Anything else that moves
/// the history draws the fold at once, with no disc on a transition, and
/// while no motion runs the discs are kept to the fold's counts.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn follow_tokens(
    mut commands: Commands,
    source: DrawingSource,
    (history, record, time): (Res<History>, Res<RecordSettings>, Res<Time>),
    (histories, activities): (Res<Histories>, Res<Activities>),
    mut replay: ResMut<Replay>,
    layout: Res<LayoutRes>,
    index: Res<ViewIndex>,
    live: Query<
        Entity,
        (
            Or<(With<TokenView>, With<Departing>)>,
            Without<InPane>,
            Without<HiddenForHistory>,
        ),
    >,
    hidden: Query<(Entity, Option<&Visibility>), (With<HiddenForHistory>, Without<InPane>)>,
    mut discs: Query<
        (
            Entity,
            Option<&HistoryDisc>,
            Option<&InFlightDisc>,
            Option<&Motion>,
            &mut Transform,
            Option<&mut Visibility>,
            Option<&HistoryToken>,
        ),
        (
            Or<(With<HistoryDisc>, With<InFlightDisc>, With<Motion>)>,
            Without<HiddenForHistory>,
            Without<InPane>,
        ),
    >,
) {
    let (Some(fold), Some(position)) = (source.history(), history.position()) else {
        for (entity, ..) in &discs {
            commands.entity(entity).despawn();
        }
        for (entity, visibility) in &hidden {
            let mut token = commands.entity(entity);
            token.remove::<HiddenForHistory>();
            if visibility == Some(&Visibility::Hidden) {
                token.insert(Visibility::Inherited);
            }
        }
        replay.last = None;
        return;
    };
    for entity in &live {
        commands
            .entity(entity)
            .insert((HiddenForHistory, Visibility::Hidden));
    }
    let now = time.elapsed();
    // By event, the base before the oldest entry is one step before it: a
    // count of the entries applied, which a step moves by one.
    let at = (
        history.mode(),
        if history.at_base() {
            position
        } else {
            position + 1
        },
    );
    let moved = replay.last != Some(at);
    // The token each slot's disc stands for, as the history names it.
    let roster = source.tokens();
    let held_by = activities
        .canvas_name()
        .and_then(|name| histories.get(name.as_deref()));
    let named = |rest: Rest| -> Option<HistoryToken> {
        let Rest::Place(place, slot) = rest else {
            return None;
        };
        let roster = roster?;
        let token = *roster.tokens(place).get(slot)?;
        let look = roster.look(token);
        Some(HistoryToken {
            token,
            label: look.map(|look| look.label.clone()),
            fill: look
                .and_then(|look| look.fill)
                .map(|petritype::style::Rgb(red, green, blue)| Color::srgb_u8(red, green, blue)),
            nets: held_by.map_or_else(Vec::new, |history| history.carried(token).to_vec()),
        })
    };
    let mut all: Vec<Disc> = discs
        .iter()
        .map(|(entity, disc, held, motion, ..)| {
            let rest = match (disc, held) {
                (Some(disc), _) => Rest::Place(disc.place, disc.slot),
                (None, Some(held)) => Rest::Transition(held.transition, held.firing),
                (None, None) => Rest::Gone,
            };
            let motion = motion.copied();
            Disc {
                entity: Some(entity),
                rest,
                motion,
                was: (rest, motion),
            }
        })
        .collect();
    // A new position, a new layout or the setting off finishes every motion
    // at once, so that the canvas never shows two entries.
    if moved || layout.is_changed() || !record.motion {
        for disc in &mut all {
            disc.motion = None;
        }
    }
    let step = match replay.last {
        Some((HistoryMode::Events, was))
            if record.motion
                && at.0 == HistoryMode::Events
                && at.1.abs_diff(was) == 1
                && !layout.is_changed() =>
        {
            Some(at.1 > was)
        }
        _ => None,
    };
    if let Some(forward) = step {
        // The entry stepped over: the one now shown, or back, the one left.
        let entry = history
            .events()
            .and_then(|events| events.get(if forward { at.1 - 1 } else { at.1 }));
        let journey = entry.and_then(|logged| Journey::of(&logged.entry, forward));
        let duration = if history.is_playing() || replay.playing {
            record.dwell
        } else {
            STEP_MOTION
        };
        plan(
            &mut all,
            journey.as_ref(),
            fold,
            (&layout, &index),
            (now, duration),
        );
    } else if moved {
        // A jump draws the fold as it stands: no disc on a transition.
        for disc in &mut all {
            if matches!(disc.rest, Rest::Transition(..)) {
                disc.rest = Rest::Gone;
            }
        }
    }
    for disc in &mut all {
        if disc.motion.is_some_and(|motion| motion.is_finished(now)) {
            disc.motion = None;
        }
    }
    if all.iter().all(|disc| disc.motion.is_none()) {
        settle(&mut all, fold, &layout, &index);
    }
    for disc in all {
        let rest_at = match disc.rest {
            Rest::Place(place, slot) => layout.position_of_token(place, slot),
            Rest::Transition(transition, _) => layout.position_of_transition(transition),
            Rest::Gone => None,
        }
        .map(ToBevy::to_bevy);
        let (at, visible) = match (&disc.motion, rest_at) {
            (Some(motion), _) => (motion.position(now), motion.opacity(now) > 0.0),
            (None, Some(at)) => (at, true),
            (None, None) => {
                if let Some(entity) = disc.entity {
                    commands.entity(entity).despawn();
                }
                continue;
            }
        };
        let visibility = if visible {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        let at = at.extend(TOKEN_Z);
        let wanted = named(disc.rest);
        let Some(entity) = disc.entity else {
            let mut spawned = commands.spawn((
                Transform::from_translation(at),
                visibility,
                Name::new("history disc"),
            ));
            match disc.rest {
                Rest::Place(place, slot) => {
                    spawned.insert(HistoryDisc { place, slot });
                }
                Rest::Transition(transition, firing) => {
                    spawned.insert(InFlightDisc { transition, firing });
                }
                Rest::Gone => {}
            }
            if let Some(motion) = disc.motion {
                spawned.insert(motion);
            }
            if let Some(colour) = wanted.as_ref().and_then(|token| token.fill) {
                spawned.insert(TokenFill(colour));
            }
            if let Some(token) = wanted {
                spawned.insert(token);
            }
            continue;
        };
        let Ok((_, _, _, _, mut transform, shown, standing_for)) = discs.get_mut(entity) else {
            continue;
        };
        if standing_for != wanted.as_ref() {
            let colour = wanted.as_ref().and_then(|token| token.fill);
            let mut entity = commands.entity(entity);
            match colour {
                Some(colour) => {
                    entity.insert(TokenFill(colour));
                }
                None => {
                    entity.remove::<TokenFill>();
                }
            }
            match wanted {
                Some(token) => {
                    entity.insert(token);
                }
                None => {
                    entity.remove::<HistoryToken>();
                }
            }
        }
        if transform.translation != at {
            transform.translation = at;
        }
        match shown {
            Some(mut shown) if *shown != visibility => *shown = visibility,
            Some(_) => {}
            None => {
                commands.entity(entity).insert(visibility);
            }
        }
        let mut entity = commands.entity(entity);
        if disc.rest != disc.was.0 {
            match disc.was.0 {
                Rest::Place(..) => {
                    entity.remove::<HistoryDisc>();
                }
                Rest::Transition(..) => {
                    entity.remove::<InFlightDisc>();
                }
                Rest::Gone => {}
            }
            match disc.rest {
                Rest::Place(place, slot) => {
                    entity.insert(HistoryDisc { place, slot });
                }
                Rest::Transition(transition, firing) => {
                    entity.insert(InFlightDisc { transition, firing });
                }
                Rest::Gone => {}
            }
        }
        if disc.motion != disc.was.1 {
            match disc.motion {
                Some(motion) => {
                    entity.insert(motion);
                }
                None => {
                    entity.remove::<Motion>();
                }
            }
        }
    }
    replay.last = Some(at);
    replay.playing = history.is_playing();
}

/// Whether `fold` has `transition` in flight.
fn in_flight(fold: &Activity, transition: TransitionId) -> bool {
    fold.transition(transition).is_some_and(|t| t.in_flight)
}

/// Keeps the discs at rest to `fold`, while no motion runs: a disc per
/// token it counts in each place shown, as far as the place has slots, and
/// the discs on a transition only while the fold has it in flight.
fn settle(all: &mut Vec<Disc>, fold: &Activity, layout: &Layout, index: &ViewIndex) {
    // Each slot a disc is wanted in: the fold's count in every place shown,
    // as far as the place has slots.
    let mut wanted: HashSet<(PlaceId, usize)> = HashSet::new();
    for &place in index.places.keys() {
        let count = fold.place(place).map_or(0, |p| p.count);
        wanted.extend((0..drawn(layout, place, count)).map(|slot| (place, slot)));
    }
    for disc in all.iter_mut() {
        let stays = match disc.rest {
            Rest::Place(place, slot) => wanted.remove(&(place, slot)),
            Rest::Transition(transition, _) => {
                in_flight(fold, transition) && layout.position_of_transition(transition).is_some()
            }
            Rest::Gone => false,
        };
        if !stays {
            disc.rest = Rest::Gone;
        }
    }
    all.extend(
        wanted
            .into_iter()
            .map(|(place, slot)| Disc::new(Rest::Place(place, slot), None)),
    );
}

/// How many of `count` tokens `place` has slots to draw: none for a port
/// drawn in its subnet place's box, which is no node of the layout and
/// holds no discs, as it holds no tokens out there (DESIGN §3.12).
pub(crate) fn drawn(layout: &Layout, place: PlaceId, count: usize) -> usize {
    if layout.placement(LayoutNode::Place(place)).is_none() {
        return 0;
    }
    (0..count)
        .take_while(|&slot| layout.position_of_token(place, slot).is_some())
        .count()
}

/// The way a disc goes out of `transition` to `place` along the arrow of
/// the `nth` arc between them on `side`, the way a live token comes out of
/// it, and on to
/// `slot` when it has one to go to: along the arc's own arrow
/// ([`route_out`](crate::route::route_out)), or, for an arc with an end
/// hidden in a closed group's box, along the box's arrow that stands for it
/// ([`merged_route_out`](crate::route::merged_route_out)), from the edge of
/// the box hiding the transition, or to the edge of the box hiding the
/// place, where it ends (DESIGN §3.13). Through the place's ghost beside
/// the transition or the box, when it has one there, it ends at the ghost
/// and takes its slot as it comes to rest, as a live token does. The way
/// in is the same way back. `None` when the layout has placed neither the
/// transition nor a box hiding it, or when both ends are in one box, where
/// nothing travels.
fn leg_out(
    layout: &Layout,
    transition: TransitionId,
    (place, side, nth): (PlaceId, GhostSide, usize),
    slot: Option<Vec2>,
) -> Option<Vec<Vec2>> {
    let mut path = if route::through_box(layout, place, transition) {
        route::merged_route_out(layout, transition, place, side)?
    } else {
        route::route_out(layout, transition, place, side, nth)?
    };
    if route::ghost_beside(layout, place, transition, side).is_none() {
        path.extend(slot);
    }
    Some(path)
}

/// The way in to `transition` from `place` along the arc on `side`: the
/// way out ([`leg_out`]) turned round, from `slot` or from the edge of the
/// box hiding the place.
fn leg_in(
    layout: &Layout,
    transition: TransitionId,
    arc: (PlaceId, GhostSide, usize),
    slot: Option<Vec2>,
) -> Option<Vec<Vec2>> {
    let mut path = leg_out(layout, transition, arc, slot)?;
    path.reverse();
    Some(path)
}

/// Each leg of a journey through `transition` with which of the arcs
/// between its place and the transition on its side it travels, as a live
/// token does: the one its entry names ([`ViewIndex::arc_travelled`],
/// protocol §5.1), and none for an arc the view does not know.
fn by_arc(
    index: &ViewIndex,
    transition: TransitionId,
    legs: &[Leg],
) -> Vec<(PlaceId, GhostSide, Option<usize>)> {
    legs.iter()
        .map(|&(place, side, arc)| {
            (
                place,
                side,
                index.arc_travelled(transition, (place, side, arc)),
            )
        })
        .collect()
}

/// One disc's leg of a [`Journey`]: its place, the side of the transition
/// it goes by, and its arc's position among the transition's arcs on that
/// side, as the entry names it.
type Leg = (PlaceId, GhostSide, usize);

/// Where the discs of a [`Journey`] go through its transition.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Through {
    /// The transition's centre, drawn: they pause on it.
    Centre(Vec2),
    /// The box of the closed group hiding the transition (DESIGN §3.13):
    /// a disc going in vanishes at the box's edge as its leg in ends, and
    /// one coming out starts at the edge as its leg out begins, as live
    /// tokens do; none rests on the transition.
    Box,
}

impl Through {
    /// Where the discs through `transition` go, or `None` for a transition
    /// the view does not show, which the filter leaves out.
    fn of(layout: &Layout, transition: TransitionId) -> Option<Self> {
        match layout.position_of_transition(transition) {
            Some(centre) => Some(Through::Centre(centre.to_bevy())),
            None => layout
                .hidden_in(LayoutNode::Transition(transition))
                .map(|_| Through::Box),
        }
    }
}

/// A disc a [`Journey`] sends in to its transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Inbound {
    /// One at rest in a place, by its index into the discs.
    Resting(usize),
    /// One that starts at the edge of the box hiding its place, as a live
    /// token taken from a hidden place does.
    FromBox,
}

/// Where a [`Journey`] sends a disc out to: the slot it rests in, or the
/// edge of the box hiding its place, where it goes; and the way there.
#[derive(Debug, Clone)]
struct Target {
    rest: Rest,
    to: Vec2,
    outward: Option<Vec<Vec2>>,
}

/// What becomes of the discs on a transition that a [`Journey`] sends to no
/// place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Left {
    /// The transition takes them: they go as the pause ends.
    Taken,
    /// They stay on it, in flight.
    Held,
}

/// What one entry of the log moves through its transition, stepped over
/// forward or back: the discs that go in from their places, those already
/// on the transition that join them, where they all go out to, and what
/// becomes of the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Journey {
    /// The firing whose moment the entry is.
    firing: FiringId,
    /// The transition the discs go through.
    transition: TransitionId,
    /// A disc for each token, from its place along the arc on that side.
    inbound: Vec<Leg>,
    /// Whether the discs resting on the transition for this firing join
    /// them.
    held: bool,
    /// A disc for each token, out along the arc on that side to its place.
    outbound: Vec<Leg>,
    /// What becomes of the discs on the transition that go to no place.
    left: Left,
}

impl Journey {
    /// The journey of `entry`, stepped over `forward` or back; `None` for
    /// an entry that moves nothing through a transition.
    ///
    /// Forward: a `Launched` entry's discs go in from the places it took
    /// from (not those it only read) and stay on the transition; a
    /// `Landed` entry's start there and go out; a failure's start there and
    /// come back along the input arcs. Back: the same journey the other
    /// way, its sides exchanged.
    fn of(entry: &Entry, forward: bool) -> Option<Self> {
        use GhostSide::{Input, Output};
        let along = |tokens: &[petritype::PlacedToken], side: GhostSide| -> Vec<Leg> {
            tokens
                .iter()
                .map(|token| (token.place, side, token.arc))
                .collect()
        };
        let (firing, transition, legs, side) = match entry {
            // The history's tokens leave their places as its roster says:
            // at a reservation, or at a launch that was not reserved.
            Entry::Reserved {
                firing,
                transition,
                tokens,
                ..
            }
            | Entry::Launched {
                firing,
                transition,
                tokens: Some(tokens),
                ..
            } => (*firing, *transition, taken_by_arc(tokens), Input),
            Entry::Landed {
                firing,
                transition,
                produced,
                ..
            } => (*firing, *transition, produced.clone(), Output),
            Entry::Failed {
                firing,
                transition,
                put_back,
                ..
            } => (*firing, *transition, put_back.clone(), Input),
            _ => return None,
        };
        let legs = along(&legs, side);
        // Into the transition and held there, or from the transition out.
        let gathers = matches!(entry, Entry::Reserved { .. } | Entry::Launched { .. }) == forward;
        Some(if gathers {
            Journey {
                firing,
                transition,
                inbound: legs,
                held: false,
                outbound: Vec::new(),
                left: Left::Held,
            }
        } else {
            Journey {
                firing,
                transition,
                inbound: Vec::new(),
                held: true,
                outbound: legs,
                left: Left::Taken,
            }
        })
    }
}

/// Plans the motions of one step over an entry, `all` at rest when called
/// and `fold` the model after the step: the discs of `journey` through its
/// transition, paired in order with the slots they go to; then a fade in
/// place for every slot the fold's counts gain or lose besides, and for the
/// discs on a transition the fold no longer has in flight. Each motion
/// starts at `now` and takes `duration`.
///
/// The discs that go in are each place's in its highest slots. The slots
/// they go to are each place's highest once the step is over, as many as
/// the place has room for beside the discs that stay; a disc with no slot
/// to go to stays on the transition, goes or fades as the journey says,
/// and a slot with no disc gets one from the transition as the pause
/// begins.
///
/// Across an arc with an end hidden in a closed group's box, a disc
/// travels the box's arrow as a live token does (DESIGN §3.13): one taken
/// from a place hidden in a box starts at the box's edge, and one put into
/// a place hidden in a box goes to the box's edge, where it goes. For a
/// transition hidden in a box ([`Through::Box`]) nothing passes through:
/// each disc going in vanishes at the box's edge as its leg in ends, and
/// each slot the journey fills gets a disc from the box's edge as the leg
/// out begins. An arc with both ends in one box moves nothing, and the
/// box's count says what changed.
fn plan(
    all: &mut Vec<Disc>,
    journey: Option<&Journey>,
    fold: &Activity,
    (layout, index): (&Layout, &ViewIndex),
    timing: (Duration, Duration),
) {
    let slot_at =
        |place: PlaceId, slot: usize| layout.position_of_token(place, slot).map(ToBevy::to_bevy);
    let count = |place: PlaceId| fold.place(place).map_or(0, |p| p.count);
    let hidden = |place: PlaceId| layout.hidden_in(LayoutNode::Place(place)).is_some();
    // Which discs the journey takes from where they rest.
    let mut taken = vec![false; all.len()];
    // How many slots the journey fills in each place: its highest after the
    // step.
    let mut filled: HashMap<PlaceId, usize> = HashMap::new();
    let through =
        journey.and_then(|journey| Some((journey, Through::of(layout, journey.transition)?)));
    if let Some((journey, through)) = through {
        let transition = journey.transition;
        // The discs on their way to the transition, each with its leg in.
        let mut pool: Vec<(Inbound, Option<Vec<Vec2>>)> = Vec::new();
        for (place, side, nth) in by_arc(index, transition, &journey.inbound) {
            // Taken by an arc no token travels: its disc fades in its
            // place, as one lost there does.
            let Some(nth) = nth else {
                continue;
            };
            if hidden(place) {
                // No disc rests in a hidden place: one starts at its box's
                // arc, unless the arc is inside one box.
                if let Some(inward) = leg_in(layout, transition, (place, side, nth), None) {
                    pool.push((Inbound::FromBox, Some(inward)));
                }
                continue;
            }
            if !index.places.contains_key(&place) {
                continue;
            }
            let highest = all
                .iter()
                .enumerate()
                .filter(|&(k, _)| !taken[k])
                .filter_map(|(k, disc)| match disc.rest {
                    Rest::Place(p, slot) if p == place => Some((slot, k)),
                    _ => None,
                })
                .max();
            let Some((slot, k)) = highest else {
                continue;
            };
            let Some(at) = slot_at(place, slot) else {
                continue;
            };
            let Some(inward) = leg_in(layout, transition, (place, side, nth), Some(at)) else {
                continue;
            };
            taken[k] = true;
            pool.push((Inbound::Resting(k), Some(inward)));
        }
        if journey.held {
            for (k, disc) in all.iter().enumerate() {
                if disc.rest == Rest::Transition(transition, journey.firing) && !taken[k] {
                    taken[k] = true;
                    pool.push((Inbound::Resting(k), None));
                }
            }
        }
        // The slots the journey fills: each place's highest after the step,
        // beside the discs that stay there.
        let mut wants: HashMap<PlaceId, usize> = HashMap::new();
        for &(place, _, _) in &journey.outbound {
            if index.places.contains_key(&place) {
                *wants.entry(place).or_default() += 1;
            }
        }
        let mut next: HashMap<PlaceId, usize> = HashMap::new();
        for (&place, &want) in &wants {
            let staying = all
                .iter()
                .enumerate()
                .filter(|&(k, disc)| {
                    !taken[k] && matches!(disc.rest, Rest::Place(p, _) if p == place)
                })
                .count();
            let room = drawn(layout, place, count(place));
            let fills = want.min(room.saturating_sub(staying));
            filled.insert(place, fills);
            next.insert(place, room - fills);
        }
        // Where the journey sends its discs, in its order: the slots it
        // fills, and the edges of the boxes hiding the places it puts to.
        let mut targets: Vec<Target> = Vec::new();
        for (place, side, nth) in by_arc(index, transition, &journey.outbound) {
            let Some(nth) = nth else {
                continue;
            };
            if hidden(place) {
                let outward = leg_out(layout, transition, (place, side, nth), None);
                if let Some(to) = outward.as_ref().and_then(|path| path.last().copied()) {
                    targets.push(Target {
                        rest: Rest::Gone,
                        to,
                        outward,
                    });
                }
                continue;
            }
            let (Some(slot), Some(&fills)) = (next.get_mut(&place), filled.get(&place)) else {
                continue;
            };
            if fills == 0 || *slot >= drawn(layout, place, count(place)) {
                continue;
            }
            if let Some(at) = slot_at(place, *slot) {
                targets.push(Target {
                    rest: Rest::Place(place, *slot),
                    to: at,
                    outward: leg_out(layout, transition, (place, side, nth), Some(at)),
                });
            }
            *slot += 1;
        }
        let planned = match through {
            Through::Centre(centre) => through_centre(pool, targets, journey, centre, timing),
            Through::Box => through_box(pool, targets, timing),
        };
        for (disc, rest, motion) in planned {
            match disc {
                Some(k) => {
                    all[k].rest = rest;
                    all[k].motion = motion;
                }
                None => all.push(Disc::new(rest, motion)),
            }
        }
    }
    taken.resize(all.len(), true);
    // Every other slot gained or lost fades in or out in place: each place's
    // discs that stay fill its lowest slots, below those the journey fills.
    for &place in index.places.keys() {
        let below = drawn(layout, place, count(place)) - filled.get(&place).copied().unwrap_or(0);
        let mut stays = vec![false; below];
        for (k, disc) in all.iter_mut().enumerate() {
            let Rest::Place(p, slot) = disc.rest else {
                continue;
            };
            if p != place || taken[k] {
                continue;
            }
            match stays.get_mut(slot) {
                Some(stay) if !*stay => *stay = true,
                _ => {
                    let at = slot_at(place, slot).unwrap_or_default();
                    disc.rest = Rest::Gone;
                    disc.motion = Some(Motion::fade(at, timing, Shown::FadeOut(0.0, 1.0)));
                }
            }
        }
        for (slot, _) in stays.into_iter().enumerate().filter(|(_, stay)| !stay) {
            if let Some(at) = slot_at(place, slot) {
                all.push(Disc::new(
                    Rest::Place(place, slot),
                    Some(Motion::fade(at, timing, Shown::FadeIn(0.0, 1.0))),
                ));
            }
        }
    }
    // The discs on a transition the fold no longer has in flight fade there.
    for disc in all.iter_mut() {
        if let (Rest::Transition(transition, _), None) = (disc.rest, disc.motion)
            && !in_flight(fold, transition)
        {
            let at = layout
                .position_of_transition(transition)
                .map(ToBevy::to_bevy)
                .unwrap_or_default();
            disc.rest = Rest::Gone;
            disc.motion = Some(Motion::fade(at, timing, Shown::FadeOut(0.0, 1.0)));
        }
    }
}

/// A disc as a step over an entry plans it: by its index into the discs,
/// or `None` for one to spawn; where it rests once the step is over; and
/// its motion.
type Planned = (Option<usize>, Rest, Option<Motion>);

/// The discs of `journey` through its transition, drawn at `centre`: each
/// disc of `pool` paired in order with a target of `targets`, in along its
/// leg, a pause on the centre and out along the target's. A disc with no
/// target stays on the transition or goes, as the journey says, and
/// a target with no disc gets one from the transition as the pause
/// begins.
fn through_centre(
    pool: Vec<(Inbound, Option<Vec<Vec2>>)>,
    targets: Vec<Target>,
    journey: &Journey,
    centre: Vec2,
    timing: (Duration, Duration),
) -> Vec<Planned> {
    let transition = journey.transition;
    let mut planned = Vec::new();
    let mut targets = targets.into_iter();
    for (inbound, inward) in pool {
        let disc = match inbound {
            Inbound::Resting(k) => Some(k),
            Inbound::FromBox => None,
        };
        let (rest, motion) = match targets.next() {
            Some(Target { rest, to, outward }) => (
                rest,
                Some(Motion::through(
                    centre,
                    (inward, outward),
                    to,
                    timing,
                    Shown::Always,
                )),
            ),
            None => match journey.left {
                Left::Held if inward.is_none() => {
                    (Rest::Transition(transition, journey.firing), None)
                }
                left => {
                    let (rest, shown) = match left {
                        Left::Taken => (Rest::Gone, Shown::Until(1.0 - LEG)),
                        Left::Held => (Rest::Transition(transition, journey.firing), Shown::Always),
                    };
                    (
                        rest,
                        Some(Motion::through(
                            centre,
                            (inward, None),
                            centre,
                            timing,
                            shown,
                        )),
                    )
                }
            },
        };
        planned.push((disc, rest, motion));
    }
    for Target { rest, to, outward } in targets {
        planned.push((
            None,
            rest,
            Some(Motion::through(
                centre,
                (None, outward),
                to,
                timing,
                Shown::From(LEG),
            )),
        ));
    }
    planned
}

/// The discs of a journey through a transition hidden in a closed group's
/// box (DESIGN §3.13), where nothing is drawn: each disc of `pool` travels
/// its leg in to the box's edge and vanishes there as the leg ends, and
/// each target gets a disc that starts at the box's edge as the leg out
/// begins, as the live tokens do. A disc with no leg in, one resting on the
/// transition, has nowhere to be drawn and is left out.
fn through_box(
    pool: Vec<(Inbound, Option<Vec<Vec2>>)>,
    targets: Vec<Target>,
    timing: (Duration, Duration),
) -> Vec<Planned> {
    let mut planned = Vec::new();
    for (inbound, inward) in pool {
        let Some(edge) = inward.as_ref().and_then(|path| path.last().copied()) else {
            continue;
        };
        let disc = match inbound {
            Inbound::Resting(k) => Some(k),
            Inbound::FromBox => None,
        };
        planned.push((
            disc,
            Rest::Gone,
            Some(Motion::through(
                edge,
                (inward, None),
                edge,
                timing,
                Shown::Until(LEG),
            )),
        ));
    }
    for Target { rest, to, outward } in targets {
        let Some(edge) = outward.as_ref().and_then(|path| path.first().copied()) else {
            continue;
        };
        planned.push((
            None,
            rest,
            Some(Motion::through(
                edge,
                (None, outward),
                to,
                timing,
                Shown::From(1.0 - LEG),
            )),
        ));
    }
    planned
}

/// The frame round the canvas while the history is on and the drawing set
/// to follow it: under the bar, along the window's left and bottom edges,
/// and left of the inspector and the side panel while they are open.
#[derive(Component, Debug)]
struct HistoryFrame;

/// The caption centred under the bar: where the history is, and by event
/// what the entry there is.
#[derive(Component, Debug)]
struct HistoryCaption;

/// The frame and the caption's text. Added by
/// [`RenderPlugin`](crate::RenderPlugin).
pub(crate) fn build(app: &mut App) {
    app.add_systems(Startup, spawn_frame)
        .add_systems(Update, show_frame.after(crate::thumbnail::ThumbnailSystems));
}

/// Spawns the frame, not displayed, and the caption's text in it.
fn spawn_frame(mut commands: Commands, theme: Res<Theme>) {
    let palette = theme.palette();
    commands
        .spawn((
            HistoryFrame,
            Node {
                position_type: PositionType::Absolute,
                // Under the bar, as the inspector and the side panel are.
                top: Val::Px(BAR_HEIGHT),
                // The canvas's left and right edges, which `show_frame`
                // keeps.
                left: Val::Px(0.0),
                right: Val::Px(0.0),
                bottom: Val::Px(0.0),
                border: UiRect::all(Val::Px(FRAME_BORDER)),
                display: Display::None,
                ..default()
            },
            BorderColor::all(palette.button_active),
            // Over the panels on the canvas, under the tooltip; and no
            // pointer stops at it, so everything under it works as ever.
            GlobalZIndex(9),
            FocusPolicy::Pass,
            Pickable::IGNORE,
            Name::new("petritype history frame"),
        ))
        .with_children(|frame| {
            frame.spawn((
                HistoryCaption,
                Text::new(String::new()),
                TextFont::from_font_size(BAR_FONT_SIZE),
                TextLayout::new(Justify::Center, LineBreak::NoWrap),
                TextColor(palette.text),
                Paint::Text,
                Node {
                    position_type: PositionType::Absolute,
                    // Centred: the legend has the top-left and the
                    // inspector the right. The offset is from the
                    // border's inner edge, so that the caption stands
                    // `CAPTION_GAP` below the bar.
                    top: Val::Px(CAPTION_GAP - FRAME_BORDER),
                    left: Val::Px(0.0),
                    right: Val::Px(0.0),
                    ..default()
                },
                FocusPolicy::Pass,
                Pickable::IGNORE,
            ));
        });
}

/// Shows the frame while the history is on and [`RecordSettings::drawing`]
/// is on, before the history's first fold too, as the thumbnail panel's
/// outline shows, in the theme's active colour under the bar with its left
/// and right edges at the canvas's; and writes the caption's text: the
/// history's time text, and by event a second line for the entry at the
/// position.
#[allow(clippy::too_many_arguments)]
fn show_frame(
    record: Option<Res<RecordSettings>>,
    history: Option<Res<History>>,
    activities: Option<Res<Activities>>,
    theme: Res<Theme>,
    edges: CanvasEdges,
    (source, inner): (DrawingSource, InnerNets),
    mut frames: Query<(&mut Node, &mut BorderColor), With<HistoryFrame>>,
    mut captions: Query<&mut Text, With<HistoryCaption>>,
) {
    // A net shown from the history is the history's to draw, whatever the
    // drawing is set to.
    let kept = source.canvas_is_kept();
    let history = history
        .as_deref()
        .filter(|history| history.is_on())
        .filter(|_| kept || record.as_deref().is_none_or(|record| record.drawing));
    let display = if history.is_some() {
        Display::Flex
    } else {
        Display::None
    };
    let colour = BorderColor::all(theme.palette().button_active);
    // The canvas's left edge, as the legend takes it; and its right edge,
    // as the thumbnail's stack takes it, the side panel's drawing being
    // rendered by its own camera over this UI.
    let edges = edges.get();
    let left = Val::Px(edges.left);
    let right = Val::Px(edges.right());
    for (mut node, mut border) in &mut frames {
        if node.display != display {
            node.display = display;
        }
        if node.left != left {
            node.left = left;
        }
        if node.right != right {
            node.right = right;
        }
        if *border != colour {
            *border = colour;
        }
    }
    let Some(history) = history else {
        return;
    };
    let names = activities.as_deref().and_then(Activities::canvas);
    let edge = kept
        .then(|| {
            let net = activities.as_deref()?.canvas_name()??;
            kept_edge(history, inner.get()?, &net)
        })
        .flatten();
    let text = caption_text(history, names.map(|shown| shown.activity()), edge);
    for mut caption in &mut captions {
        if caption.0 != text {
            caption.0.clone_from(&text);
        }
    }
}

/// What the caption says of a net shown from the history before its first
/// event, a moment before it was first seen among them: it is shown as it
/// began (DESIGN §3.14).
pub(crate) const KEPT_BEFORE_FIRST: &str = "before its first event the net is shown as it began";
/// What it says at the last event of such a net that is gone now.
pub(crate) const KEPT_ENDED: &str = "its last event: the net ended after it";
/// What it says at the last event of such a net that the connection
/// follows nothing holding now, gone or out of sight.
pub(crate) const KEPT_LAST_HEARD: &str = "its last event: nothing after it was heard";

/// The caption's last line for `net`, the net the canvas shows from the
/// history, by where the history stands in its log: before its first
/// event, by event at its base or by time by its log, that it is shown as
/// it began; at its last event, or a moment past it, when no net the
/// viewer follows holds it now, that it ended there, or remotely that
/// nothing after it was heard. `None` anywhere else.
pub(crate) fn kept_edge(
    history: &History,
    inner: crate::inner_nets::Inners,
    net: &str,
) -> Option<&'static str> {
    let events = history.events().filter(|events| !events.is_empty())?;
    let last = events.first() + events.len() as u64 - 1;
    let shown = if history.by_log() {
        events.index_at(history.moment()?)
    } else if history.mode() != HistoryMode::Events {
        return None;
    } else if history.at_base() {
        None
    } else {
        Some(history.position()?)
    };
    let Some(index) = shown else {
        return Some(KEPT_BEFORE_FIRST);
    };
    if index < last {
        return None;
    }
    use crate::histories::Whereabouts;
    match crate::histories::whereabouts(inner, net) {
        Whereabouts::Gone => Some(KEPT_ENDED),
        Whereabouts::OutOfSight => Some(KEPT_LAST_HEARD),
        Whereabouts::Here | Whereabouts::Elsewhere => None,
    }
}

/// What the caption says of `history`: its time text, and by event a second
/// line for the entry at its position, named by `names`, cut as a tooltip
/// is; then `edge`, for a net shown from the history before its first event
/// or at its last ([`kept_edge`]).
fn caption_text(history: &History, names: Option<&Activity>, edge: Option<&str>) -> String {
    let mut text = history.time_text();
    let entry = history
        .position()
        .filter(|_| history.mode() == HistoryMode::Events)
        .and_then(|at| history.events().and_then(|events| events.get(at)));
    if let (Some(logged), Some(names)) = (entry, names) {
        text.push('\n');
        text.push_str(&truncate(&entry_text(&logged.entry, names), TOOLTIP_CHARS));
    }
    if let Some(edge) = edge {
        text.push('\n');
        text.push_str(edge);
    }
    text
}

/// What an entry of the log is, with the places and transitions named as
/// `names` names them: `launched dispatch: inbox -2` (the places taken
/// from, not those only read, with their counts negative, in the entry's
/// order), a batch firing's reservation or launch with how many times it
/// does its transition, `launched Throw, 3 times: Clay -6`, `landed
/// dispatch: queue +1`, with the note its transition function handed back
/// after it, `landed hold: holds +1, note: held for the parade`, `failed
/// dispatch`, `added inbox +1`, `removed inbox -1`, `mutated inbox`,
/// `count inbox = 3`, `in flight dispatch on` or `off`.
pub(crate) fn entry_text(entry: &Entry, names: &Activity) -> String {
    let place = |id: PlaceId| {
        names
            .place_name(id)
            .map_or_else(|| format!("place {}", id.index()), str::to_owned)
    };
    let transition = |id: petritype::TransitionId| {
        names
            .transition_name(id)
            .map_or_else(|| format!("transition {}", id.index()), str::to_owned)
    };
    // `inbox -2, queue -1`: each place once, in the order it first comes,
    // with how many tokens it gave or took.
    let moved = |tokens: &[(PlaceId, petritype::TokenId)], sign: char| {
        let mut counts: Vec<(PlaceId, usize)> = Vec::new();
        for (id, _) in tokens {
            match counts.iter_mut().find(|(seen, _)| seen == id) {
                Some((_, n)) => *n += 1,
                None => counts.push((*id, 1)),
            }
        }
        counts
            .into_iter()
            .map(|(id, n)| format!("{} {sign}{n}", place(id)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let with_moves = |head: String, moves: String| {
        if moves.is_empty() {
            head
        } else {
            format!("{head}: {moves}")
        }
    };
    let firing = |what: &str, t: petritype::TransitionId, times: Option<u32>| match times {
        Some(times) => format!("{what} {}, {times} times", transition(t)),
        None => format!("{what} {}", transition(t)),
    };
    match entry {
        Entry::Reserved {
            transition: t,
            tokens,
            times,
            ..
        } => with_moves(firing("reserved", *t, *times), moved(&taken(tokens), '-')),
        Entry::Launched {
            transition: t,
            tokens,
            times,
            ..
        } => with_moves(
            firing("launched", *t, *times),
            moved(&taken(tokens.as_deref().unwrap_or_default()), '-'),
        ),
        Entry::Landed {
            transition: t,
            produced,
            note,
            ..
        } => {
            let landed = with_moves(
                format!("landed {}", transition(*t)),
                moved(&placed(produced), '+'),
            );
            match note {
                Some(note) => format!("{landed}, note: {note}"),
                None => landed,
            }
        }
        // Its tokens are back where they stood, so the counts did not move.
        Entry::Failed { transition: t, .. } => format!("failed {}", transition(*t)),
        Entry::Added { place: p, .. } => format!("added {} +1", place(*p)),
        Entry::Removed { place: p, .. } => format!("removed {} -1", place(*p)),
        Entry::Mutated { place: p, .. } => format!("mutated {}", place(*p)),
        Entry::Count { place: p, count } => format!("count {} = {count}", place(*p)),
        Entry::InFlight { transition: t, on } => format!(
            "in flight {} {}",
            transition(*t),
            if *on { "on" } else { "off" }
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::time::TimeUpdateStrategy;
    use petritype::{
        Does, FailureKind, InputToken, Lent, NetBuilder, TakeArc, TokenId, TransitionId,
    };
    use petritype_activity::ActivitySettings;

    use super::*;
    use crate::camera::INSPECTOR_WIDTH;
    use crate::filter::FilterBar;
    use crate::filter_bar::FILTER_BAR_WIDTH;
    use crate::inner_views::SidePanel;
    use crate::mirror::{MirrorPlugin, NetRes, puts, takes};
    use crate::pane_render::SIDE_PANEL_WIDTH;
    use crate::run::{Executor, Pace};
    use crate::selection::Inspector;
    use crate::thumbnail::ThumbnailPlugin;

    /// The mirror, the thumbnail's model and the frame, headless,
    /// on `A -> Move -> B -> Pass -> C` with two tokens in `A`, after two
    /// steps and a few bins of the record.
    fn framed() -> App {
        let mut b = NetBuilder::new();
        let a = b.place::<u32>("A");
        let b_place = b.place::<u32>("B");
        let c = b.place::<u32>("C");
        b.seed(a, [1, 2]);
        b.transition(
            "Move",
            (TakeArc::new(a).named("n"),),
            (b_place.named("b_place").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        );
        b.transition(
            "Pass",
            (TakeArc::new(b_place).named("n"),),
            (c.named("c").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        );
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                16,
            )))
            .add_plugins((MirrorPlugin, ThumbnailPlugin))
            .insert_resource(NetRes(b.build().expect("the net builds")))
            .insert_resource(Executor::Blocking)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            })
            .init_resource::<Theme>();
        build(&mut app);
        app.update();
        for _ in 0..2 {
            app.world_mut()
                .resource_mut::<NetRes>()
                .0
                .fire_with(None, petritype::Launch::WAIT)
                .expect("it fires");
            app.update();
        }
        for _ in 0..20 {
            app.update();
        }
        app
    }

    fn history(app: &mut App) -> Mut<'_, History> {
        app.world_mut().resource_mut::<History>()
    }

    /// Whether the frame shows, and the caption's lines.
    fn frame(app: &mut App) -> (bool, Vec<String>) {
        let mut frames = app
            .world_mut()
            .query_filtered::<(&Node, &BorderColor), With<HistoryFrame>>();
        let (node, border) = frames.single(app.world()).expect("one frame");
        let shown = node.display != Display::None;
        assert_eq!(node.border, UiRect::all(Val::Px(FRAME_BORDER)));
        assert_eq!(
            *border,
            BorderColor::all(Theme::default().palette().button_active)
        );
        let mut captions = app
            .world_mut()
            .query_filtered::<&Text, With<HistoryCaption>>();
        let text = captions.single(app.world()).expect("one caption");
        (shown, text.0.lines().map(str::to_owned).collect())
    }

    #[test]
    fn the_frame_and_its_caption_show_with_the_history_one_line_by_bin_two_by_event() {
        let mut app = framed();
        assert!(!frame(&mut app).0, "not while the history is off");

        // By bin, flipped to before it is on: the time text alone.
        history(&mut app).toggle_mode();
        history(&mut app).toggle();
        app.update();
        let (shown, lines) = frame(&mut app);
        assert!(shown);
        assert_eq!(lines, [app.world().resource::<History>().time_text()]);
        assert!(lines[0].starts_with("bin "), "{lines:?}");

        // By event: the entry at the position on a second line.
        history(&mut app).toggle_mode();
        app.update();
        let (first, last) = app.world().resource::<History>().range().expect("a range");
        assert_eq!(app.world().resource::<History>().position(), Some(last));
        let (shown, lines) = frame(&mut app);
        assert!(shown);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines[0].starts_with(&format!("net event {last}, ")),
            "{lines:?}"
        );
        history(&mut app).seek(first);
        app.update();
        assert_eq!(
            frame(&mut app).1,
            [
                app.world().resource::<History>().time_text(),
                "launched Move: A -1".to_owned()
            ]
        );
        history(&mut app).seek(first + 1);
        app.update();
        assert_eq!(
            frame(&mut app).1,
            [
                app.world().resource::<History>().time_text(),
                "landed Move: B +1".to_owned()
            ]
        );

        // The setting off: the thumbnail shows the history, and no frame.
        app.world_mut().resource_mut::<RecordSettings>().drawing = false;
        app.update();
        assert!(app.world().resource::<History>().is_on());
        assert!(!frame(&mut app).0, "not with the setting off");
        app.world_mut().resource_mut::<RecordSettings>().drawing = true;
        app.update();
        assert!(frame(&mut app).0);
        history(&mut app).toggle();
        app.update();
        assert!(!frame(&mut app).0, "nor with the history off");
    }

    #[test]
    fn the_frame_and_its_caption_show_as_the_history_turns_on_before_its_first_fold() {
        let mut app = framed();
        // A bin of a second: the record starts anew and holds no bin for
        // some sixty frames, so there is nothing to fold.
        app.world_mut().resource_mut::<RecordSettings>().bin = Duration::from_secs(1);
        app.update();
        // By time, flipped to before it is on.
        history(&mut app).toggle_mode();
        history(&mut app).toggle();
        app.update();
        assert!(history(&mut app).fold().is_none(), "no fold yet");
        let (shown, lines) = frame(&mut app);
        assert!(shown, "the frame comes with the history");
        assert_eq!(
            lines,
            ["no bin recorded yet"],
            "no position named while nothing is kept"
        );
        assert_eq!(app.world().resource::<History>().position(), None);
        let mut discs = app.world_mut().query::<&HistoryDisc>();
        assert_eq!(
            discs.iter(app.world()).count(),
            0,
            "the drawing waits for a fold"
        );

        // A bin recorded: the drawing follows the fold, the frame still up.
        for _ in 0..80 {
            app.update();
        }
        let tokens: usize = (0..3)
            .map(|place| {
                history(&mut app)
                    .fold()
                    .expect("a fold")
                    .place(PlaceId::new(place))
                    .map_or(0, |p| p.count)
            })
            .sum();
        assert_eq!(tokens, 2);
        assert_eq!(discs.iter(app.world()).count(), tokens, "a disc a token");
        let (shown, lines) = frame(&mut app);
        assert!(shown);
        let at = app.world().resource::<History>().position().expect("a bin");
        assert!(lines[0].starts_with(&format!("bin {at}, ")), "{lines:?}");
    }

    #[test]
    fn the_frame_runs_under_the_bar_right_of_the_filter_bar_and_left_of_the_inspector_and_the_side_panel_while_they_are_open()
     {
        let mut app = framed();
        history(&mut app).toggle();
        app.update();
        assert!(frame(&mut app).0);
        // The frame's left and right, after checking its other sides.
        let sides = |app: &mut App| {
            let mut frames = app
                .world_mut()
                .query_filtered::<&Node, With<HistoryFrame>>();
            let node = frames.single(app.world()).expect("one frame");
            assert_eq!(
                (node.top, node.bottom, node.width, node.height),
                (Val::Px(BAR_HEIGHT), Val::ZERO, Val::Auto, Val::Auto),
                "under the bar and along the window's bottom edge"
            );
            (node.left, node.right)
        };
        assert_eq!(
            sides(&mut app),
            (Val::ZERO, Val::ZERO),
            "at the window's edges"
        );

        app.world_mut().resource_mut::<Inspector>().open = true;
        app.update();
        assert_eq!(sides(&mut app), (Val::ZERO, Val::Px(INSPECTOR_WIDTH)));
        app.world_mut().resource_mut::<SidePanel>().open = true;
        app.update();
        assert_eq!(
            sides(&mut app),
            (Val::ZERO, Val::Px(INSPECTOR_WIDTH + SIDE_PANEL_WIDTH)),
            "left of both"
        );
        app.world_mut().resource_mut::<FilterBar>().open = true;
        app.update();
        assert_eq!(
            sides(&mut app),
            (
                Val::Px(FILTER_BAR_WIDTH),
                Val::Px(INSPECTOR_WIDTH + SIDE_PANEL_WIDTH)
            ),
            "right of the filter bar, the right as it was"
        );
        app.world_mut().resource_mut::<Inspector>().open = false;
        app.update();
        assert_eq!(
            sides(&mut app),
            (Val::Px(FILTER_BAR_WIDTH), Val::Px(SIDE_PANEL_WIDTH))
        );
        app.world_mut().resource_mut::<SidePanel>().open = false;
        app.update();
        assert_eq!(
            sides(&mut app),
            (Val::Px(FILTER_BAR_WIDTH), Val::ZERO),
            "right of the filter bar alone"
        );
        app.world_mut().resource_mut::<FilterBar>().open = false;
        app.update();
        assert_eq!(
            sides(&mut app),
            (Val::ZERO, Val::ZERO),
            "back at the window's edges"
        );
        // At the widths the lines beside the panels are dragged to.
        app.insert_resource(crate::PanelWidths {
            side: 500.0,
            inspector: 250.0,
        });
        app.world_mut().resource_mut::<Inspector>().open = true;
        app.update();
        assert_eq!(sides(&mut app), (Val::ZERO, Val::Px(250.0)));
        app.world_mut().resource_mut::<SidePanel>().open = true;
        app.update();
        assert_eq!(sides(&mut app), (Val::ZERO, Val::Px(750.0)), "left of both");
        assert!(frame(&mut app).0, "shown throughout");
    }

    #[test]
    fn the_caption_names_what_each_kind_of_entry_did() {
        let (inbox, queue) = (PlaceId::new(0), PlaceId::new(1));
        let dispatch = TransitionId::new(0);
        let names = Activity::named(
            [(inbox, "inbox".to_owned()), (queue, "queue".to_owned())],
            [(dispatch, "dispatch".to_owned())],
            ActivitySettings::default(),
        );
        let t = TokenId::new;
        let firing = FiringId::new(1);
        let cases = [
            (
                Entry::Launched {
                    firing,
                    transition: dispatch,
                    tokens: Some(takes(&[(inbox, t(1)), (inbox, t(2))])),
                    times: None,
                },
                "launched dispatch: inbox -2",
            ),
            (
                Entry::Landed {
                    firing,
                    transition: dispatch,
                    produced: puts(&[(queue, t(3))]),
                    note: None,
                },
                "landed dispatch: queue +1",
            ),
            // A landing's note, as text, after what it moved.
            (
                Entry::Landed {
                    firing,
                    transition: dispatch,
                    produced: puts(&[(queue, t(3))]),
                    note: Some("sent by the night post".to_owned()),
                },
                "landed dispatch: queue +1, note: sent by the night post",
            ),
            (
                Entry::Failed {
                    firing,
                    transition: dispatch,
                    kind: FailureKind::TransitionFunction,
                    error: "boom".to_owned(),
                    put_back: puts(&[(inbox, t(1))]),
                },
                "failed dispatch",
            ),
            (
                Entry::Added {
                    place: inbox,
                    token: t(4),
                },
                "added inbox +1",
            ),
            (
                Entry::Removed {
                    place: inbox,
                    token: t(4),
                },
                "removed inbox -1",
            ),
            (
                Entry::Mutated {
                    place: inbox,
                    token: t(4),
                },
                "mutated inbox",
            ),
            (
                Entry::Count {
                    place: inbox,
                    count: 3,
                },
                "count inbox = 3",
            ),
            (
                Entry::InFlight {
                    transition: dispatch,
                    on: true,
                },
                "in flight dispatch on",
            ),
            (
                Entry::InFlight {
                    transition: dispatch,
                    on: false,
                },
                "in flight dispatch off",
            ),
        ];
        for (entry, expected) in cases {
            assert_eq!(entry_text(&entry, &names), expected, "{entry:?}");
        }
        // Each place taken from once, in order; a token only read moves
        // nothing.
        let mut tokens = takes(&[(queue, t(1)), (inbox, t(2)), (queue, t(3))]);
        tokens.push(InputToken {
            arc: 1,
            place: inbox,
            id: t(5),
            does: Does::Read,
        });
        let launched = Entry::Launched {
            firing,
            transition: dispatch,
            tokens: Some(tokens),
            times: None,
        };
        assert_eq!(
            entry_text(&launched, &names),
            "launched dispatch: queue -2, inbox -1"
        );
    }

    /// A batch firing's reservation, or its launch where it was not
    /// reserved first, says how many times it does its transition, after
    /// the transition's name; its places count every token it took. A
    /// firing of a transition that does not fire in batches says none, and
    /// nor does the launch of a batch firing reserved first, whose
    /// reservation told it, as the library's entries do.
    #[test]
    fn the_caption_says_how_many_times_a_batch_firing_does_its_transition() {
        let (clay, wheel) = (PlaceId::new(0), PlaceId::new(1));
        let throw = TransitionId::new(0);
        let names = Activity::named(
            [(clay, "Clay".to_owned()), (wheel, "Wheel".to_owned())],
            [(throw, "Throw".to_owned())],
            ActivitySettings::default(),
        );
        let lumps = |n: u64| -> Vec<InputToken> {
            let taken: Vec<(PlaceId, TokenId)> = (1..=n).map(|i| (clay, TokenId::new(i))).collect();
            let mut tokens = takes(&taken);
            tokens.push(InputToken {
                arc: 1,
                place: wheel,
                id: TokenId::new(100),
                does: Does::Read,
            });
            tokens
        };
        let firing = FiringId::new(1);
        let cases = [
            (
                Entry::Reserved {
                    firing,
                    transition: throw,
                    tokens: lumps(4),
                    times: Some(2),
                },
                "reserved Throw, 2 times: Clay -4",
            ),
            (
                Entry::Launched {
                    firing,
                    transition: throw,
                    tokens: None,
                    times: None,
                },
                "launched Throw",
            ),
            (
                Entry::Launched {
                    firing,
                    transition: throw,
                    tokens: Some(lumps(6)),
                    times: Some(3),
                },
                "launched Throw, 3 times: Clay -6",
            ),
            (
                Entry::Reserved {
                    firing,
                    transition: throw,
                    tokens: lumps(2),
                    times: None,
                },
                "reserved Throw: Clay -2",
            ),
        ];
        for (entry, expected) in cases {
            assert_eq!(entry_text(&entry, &names), expected, "{entry:?}");
        }
    }

    /// `In -> T -> Out` laid out, its view index, and a model of it with
    /// `counts` in the two places and `T` in flight or not.
    fn little(counts: (usize, usize), flying: bool) -> (Layout, ViewIndex, Activity) {
        use petritype::{ArcInfo, ArcKind, Count, Does, OutputCount};
        let (a, b, t) = (PlaceId::new(0), PlaceId::new(1), TransitionId::new(0));
        let mut layout = Layout::default();
        layout.compute_named(
            [(a, "In".to_owned()), (b, "Out".to_owned())],
            [(t, "T".to_owned())],
            [
                ArcInfo::Input {
                    name: "n".to_owned(),
                    place: a,
                    transition: t,
                    kind: ArcKind {
                        does: Does::Take,
                        count: Count::One,
                    },
                    filter: None,
                    reaches: Vec::new(),
                    cancels_reserved: false,
                },
                ArcInfo::Output {
                    name: "n".to_owned(),
                    transition: t,
                    place: b,
                    count: OutputCount::ONE,
                    passes_on: None,
                },
            ],
            &[],
        );
        let mut index = ViewIndex::default();
        index.places.insert(a, Entity::PLACEHOLDER);
        index.places.insert(b, Entity::PLACEHOLDER);
        index.transitions.insert(t, Entity::PLACEHOLDER);
        index.arc_places.insert((t, GhostSide::Input), vec![a]);
        index.arc_places.insert((t, GhostSide::Output), vec![b]);
        let mut fold = Activity::named(
            [(a, "In".to_owned()), (b, "Out".to_owned())],
            [(t, "T".to_owned())],
            ActivitySettings::default(),
        );
        fold.set_count(a, counts.0);
        fold.set_count(b, counts.1);
        fold.set_in_flight(t, flying);
        (layout, index, fold)
    }

    /// Discs at rest in `place`'s first `count` slots, as `plan` reads them.
    /// A disc at rest on `transition`, held there by `firing`.
    fn held(transition: TransitionId, firing: FiringId) -> Disc {
        let rest = Rest::Transition(transition, firing);
        Disc {
            entity: Some(Entity::PLACEHOLDER),
            rest,
            motion: None,
            was: (rest, None),
        }
    }

    /// A landing takes on the discs its own launch put on the transition,
    /// by the firing's id, and leaves those of another firing of the same
    /// transition where they are; a step back over it puts its discs back
    /// on the transition under its own firing.
    #[test]
    fn a_landing_takes_on_only_the_discs_of_its_own_firing() {
        let (b, t) = (PlaceId::new(1), TransitionId::new(0));
        let timing = (Duration::ZERO, STEP_MOTION);
        let (first, second) = (FiringId::new(1), FiringId::new(2));
        let landing = Entry::Landed {
            firing: first,
            transition: t,
            produced: puts(&[(b, TokenId::new(5))]),
            note: None,
        };
        let (layout, index, fold) = little((0, 1), true);
        let mut all = vec![held(t, second), held(t, first)];
        plan(
            &mut all,
            Journey::of(&landing, true).as_ref(),
            &fold,
            (&layout, &index),
            timing,
        );
        assert_eq!(all.len(), 2, "nothing spawned");
        assert_eq!(
            (all[0].rest, all[0].motion),
            (Rest::Transition(t, second), None),
            "the other firing's disc stays on the transition"
        );
        assert_eq!(all[1].rest, Rest::Place(b, 0), "its own goes out");
        assert!(all[1].motion.is_some());

        // Back over it: the disc in the place goes back on the transition,
        // held by the firing that landed it.
        let (layout, index, fold) = little((0, 0), true);
        let mut all = resting(b, 1);
        all.push(held(t, second));
        plan(
            &mut all,
            Journey::of(&landing, false).as_ref(),
            &fold,
            (&layout, &index),
            timing,
        );
        assert_eq!(all[0].rest, Rest::Transition(t, first));
        assert_eq!(all[1].rest, Rest::Transition(t, second));
    }

    fn resting(place: PlaceId, count: usize) -> Vec<Disc> {
        (0..count)
            .map(|slot| {
                let rest = Rest::Place(place, slot);
                Disc {
                    entity: Some(Entity::PLACEHOLDER),
                    rest,
                    motion: None,
                    was: (rest, None),
                }
            })
            .collect()
    }

    #[test]
    fn each_kind_of_entry_plans_its_journey_and_the_same_journey_the_other_way_back() {
        use GhostSide::{Input, Output};
        let (inbox, queue, rates) = (PlaceId::new(0), PlaceId::new(1), PlaceId::new(2));
        let t = TransitionId::new(0);
        let token = TokenId::new;
        let firing = FiringId::new(7);
        let journey = |inbound: &[Leg], held, outbound: &[Leg], left| {
            Some(Journey {
                firing,
                transition: t,
                inbound: inbound.to_vec(),
                held,
                outbound: outbound.to_vec(),
                left,
            })
        };
        // Two taken from the inbox, and a rate read where it lies.
        let mut tokens = takes(&[(inbox, token(1)), (inbox, token(2))]);
        tokens.push(InputToken {
            arc: 1,
            place: rates,
            id: token(9),
            does: Does::Read,
        });
        let cases = [
            // In, and held on the transition; back, the held go home. The
            // token read goes nowhere.
            (
                Entry::Launched {
                    firing,
                    transition: t,
                    tokens: Some(tokens),
                    times: None,
                },
                journey(
                    &[(inbox, Input, 0), (inbox, Input, 1)],
                    false,
                    &[],
                    Left::Held,
                ),
                journey(
                    &[],
                    true,
                    &[(inbox, Input, 0), (inbox, Input, 1)],
                    Left::Taken,
                ),
            ),
            // The held go out; back, they return to the transition.
            (
                Entry::Landed {
                    firing,
                    transition: t,
                    produced: puts(&[(queue, token(3))]),
                    note: None,
                },
                journey(&[], true, &[(queue, Output, 0)], Left::Taken),
                journey(&[(queue, Output, 0)], false, &[], Left::Held),
            ),
            // A failure: the held go back; back, they return to the
            // transition.
            (
                Entry::Failed {
                    firing,
                    transition: t,
                    kind: FailureKind::TransitionFunction,
                    error: "boom".to_owned(),
                    put_back: puts(&[(inbox, token(1))]),
                },
                journey(&[], true, &[(inbox, Input, 0)], Left::Taken),
                journey(&[(inbox, Input, 0)], false, &[], Left::Held),
            ),
        ];
        for (entry, forward, back) in cases {
            assert_eq!(Journey::of(&entry, true), forward, "{entry:?}");
            assert_eq!(Journey::of(&entry, false), back, "{entry:?} back");
        }
        for entry in [
            Entry::Added {
                place: inbox,
                token: token(4),
            },
            Entry::Removed {
                place: inbox,
                token: token(4),
            },
            Entry::Mutated {
                place: inbox,
                token: token(4),
            },
            Entry::Count {
                place: inbox,
                count: 3,
            },
            Entry::InFlight {
                transition: t,
                on: false,
            },
        ] {
            assert_eq!(Journey::of(&entry, true), None, "{entry:?}");
            assert_eq!(Journey::of(&entry, false), None, "{entry:?}");
        }
    }

    #[test]
    fn a_motion_goes_in_over_two_fifths_pauses_a_fifth_on_the_transition_and_goes_out_over_two() {
        let second = Duration::from_secs(1);
        let start = Duration::from_secs(5);
        let (place, centre, slot) = (Vec2::ZERO, Vec2::new(100.0, 0.0), Vec2::new(200.0, 0.0));
        let motion = Motion::through(
            centre,
            (Some(vec![place, centre]), Some(vec![centre, slot])),
            slot,
            (start, second),
            Shown::Always,
        );
        let at = |share: f32| motion.position(start + second.mul_f32(share));
        let near = |share: f32, there: Vec2| {
            let here = at(share);
            assert!(
                here.distance(there) < 1e-3,
                "at {share}: {here}, not {there}"
            );
        };
        assert_eq!(
            (motion.from, motion.via, motion.to),
            (place, Some(centre), slot)
        );
        near(0.0, place);
        near(0.2, Vec2::new(50.0, 0.0));
        near(0.4, centre);
        near(0.5, centre);
        near(0.6, centre);
        near(0.8, Vec2::new(150.0, 0.0));
        assert_eq!(at(1.0), slot);
        assert!(motion.is_finished(start + second));
        assert!(!motion.is_finished(start + second.mul_f32(0.99)));

        // When a disc shows: one a transition gives appears as the pause
        // begins, one it takes goes as the pause ends, and fades ramp.
        let shown = |shown: Shown, share: f32| shown.opacity(share);
        assert_eq!(shown(Shown::From(LEG), 0.39), 0.0);
        assert_eq!(shown(Shown::From(LEG), 0.4), 1.0);
        assert_eq!(shown(Shown::Until(1.0 - LEG), 0.59), 1.0);
        assert_eq!(shown(Shown::Until(1.0 - LEG), 0.6), 0.0);
        assert_eq!(shown(Shown::FadeIn(0.0, 1.0), 0.25), 0.25);
        assert!((shown(Shown::FadeOut(0.4, 1.0), 0.7) - 0.5).abs() < 1e-6);
        assert_eq!(shown(Shown::FadeOut(0.0, 1.0), 1.0), 0.0);
        let fade = Motion::fade(slot, (start, second), Shown::FadeIn(0.0, 1.0));
        assert_eq!(fade.via, None, "a fade has no transition");
        assert_eq!(fade.position(start + second / 2), slot, "and stays put");
        assert_eq!(fade.opacity(start + second / 2), 0.5);
    }

    #[test]
    fn a_disc_that_appears_or_disappears_without_a_journey_fades_in_place() {
        let (a, b, t) = (PlaceId::new(0), PlaceId::new(1), TransitionId::new(0));
        let timing = (Duration::ZERO, STEP_MOTION);
        let opacity = |disc: &Disc, share: f32| {
            disc.motion
                .expect("in motion")
                .opacity(STEP_MOTION.mul_f32(share))
        };

        // A count gained: a disc fades in at the new slot.
        let (layout, index, fold) = little((3, 0), false);
        let mut all = resting(a, 2);
        plan(&mut all, None, &fold, (&layout, &index), timing);
        assert_eq!(all.len(), 3);
        assert!(
            all[..2].iter().all(|disc| disc.motion.is_none()),
            "the two stay"
        );
        assert_eq!(all[2].rest, Rest::Place(a, 2));
        let motion = all[2].motion.expect("a fade");
        assert_eq!(motion.via, None);
        assert_eq!(
            motion.from,
            layout.position_of_token(a, 2).unwrap().to_bevy()
        );
        assert_eq!((opacity(&all[2], 0.0), opacity(&all[2], 1.0)), (0.0, 1.0));

        // A count lost: the disc in the highest slot fades out and goes.
        let (layout, index, fold) = little((1, 0), false);
        let mut all = resting(a, 2);
        plan(&mut all, None, &fold, (&layout, &index), timing);
        assert_eq!(all[0].motion, None);
        assert_eq!(all[1].rest, Rest::Gone);
        assert_eq!((opacity(&all[1], 0.0), opacity(&all[1], 1.0)), (1.0, 0.0));

        // A transition out of flight: its discs fade on it.
        let (layout, index, fold) = little((0, 0), false);
        let mut all = vec![held(t, FiringId::new(1))];
        plan(&mut all, None, &fold, (&layout, &index), timing);
        assert_eq!(all[0].rest, Rest::Gone);
        let motion = all[0].motion.expect("a fade");
        assert_eq!(
            motion.from,
            layout.position_of_transition(t).unwrap().to_bevy(),
            "on the transition"
        );

        // A landing in a full place: the disc it takes on has no slot to
        // go to, and the transition takes it as the pause ends.
        let full = petritype_layout::TOKEN_CAPACITY;
        let (layout, index, fold) = little((0, full + 1), false);
        let firing = FiringId::new(1);
        let mut all = vec![held(t, firing)];
        all.extend(resting(b, full));
        let landed = Journey::of(
            &Entry::Landed {
                firing,
                transition: t,
                produced: puts(&[(b, TokenId::new(2))]),
                note: None,
            },
            true,
        );
        plan(&mut all, landed.as_ref(), &fold, (&layout, &index), timing);
        assert_eq!(all[0].rest, Rest::Gone, "taken by the transition");
        assert_eq!(opacity(&all[0], 0.5), 1.0, "shown through the pause");
        assert_eq!(opacity(&all[0], 0.65), 0.0, "gone once it ends");
        assert!(
            all[1..].iter().all(|disc| disc.motion.is_none()),
            "the full place stays"
        );
        assert_eq!(all.len(), 1 + full, "nothing spawned");
    }

    // ----- through closed groups' boxes ------------------------------------------

    /// The depot's places and transitions ([`depot`]).
    const INBOX: PlaceId = PlaceId::new(0);
    const SORTED: PlaceId = PlaceId::new(1);
    const PACKED: PlaceId = PlaceId::new(2);
    const WRAPPED: PlaceId = PlaceId::new(3);
    const SHIPPED: PlaceId = PlaceId::new(4);
    const TALLY: PlaceId = PlaceId::new(5);
    const SORT: TransitionId = TransitionId::new(0);
    const PACK: TransitionId = TransitionId::new(1);
    const WRAP: TransitionId = TransitionId::new(2);
    const SHIP: TransitionId = TransitionId::new(3);
    const RECALL: TransitionId = TransitionId::new(4);
    const RESORT: TransitionId = TransitionId::new(5);

    /// A depot with a parcel in `Inbox`: `Inbox -Sort-> Sorted -Pack->
    /// Packed -Wrap-> Wrapped -Ship-> Shipped`, `Sort` putting a mark into
    /// `Tally` too, `Recall` taking a packed parcel back to `Inbox` and
    /// `Resort` a shipped one back to `Sorted`. `Sort` and `Sorted` are in
    /// `Sorting`; `Pack`, `Packed`, `Wrap`, `Wrapped` and `Ship` in
    /// `Packing`; the rest in no group. Both closed, every case of a box's
    /// arrow is here: into a box from a place drawn (`Inbox -> Sort`, and
    /// `Sort -> Tally` through `Tally`'s ghost beside the box when it is
    /// ghosted), out of one (`Ship -> Shipped`), from one box into another
    /// (`Sorted -> Pack`), from a box to a transition drawn (`Packed ->
    /// Recall`), from a transition drawn into a box (`Resort -> Sorted`), and
    /// inside one (`Wrap`).
    fn depot() -> petritype::Net {
        depot_gated(&crate::gate::Gate::opened())
    }

    /// [`depot`], every transition function waiting at `gate`.
    fn depot_gated(gate: &crate::gate::Gate) -> petritype::Net {
        let at = |gate: &crate::gate::Gate| {
            let gate = gate.clone();
            move || gate.wait()
        };
        let mut b = NetBuilder::new();
        let sorting = b.group("Sorting");
        let packing = b.group("Packing");
        let inbox = b.place::<u32>("Inbox");
        let sorted = b.place::<u32>("Sorted");
        let packed = b.place::<u32>("Packed");
        let wrapped = b.place::<u32>("Wrapped");
        let shipped = b.place::<u32>("Shipped");
        let tally = b.place::<u32>("Tally");
        b.in_group(sorting, sorted);
        b.in_group(packing, packed);
        b.in_group(packing, wrapped);
        b.seed(inbox, [1]);
        b.transition(
            "Sort",
            (TakeArc::new(inbox).named("n"),),
            (sorted.named("sorted"), tally.named("tally").passing_on("n")),
            {
                let wait = at(gate);
                move |n: Lent<u32>| {
                    wait();
                    (*n, n.pass_on())
                }
            },
        )
        .group(sorting);
        b.transition(
            "Pack",
            (TakeArc::new(sorted).named("n"),),
            (packed.named("packed").passing_on("n"),),
            {
                let wait = at(gate);
                move |n: Lent<u32>| {
                    wait();
                    (n.pass_on(),)
                }
            },
        )
        .group(packing);
        b.transition(
            "Wrap",
            (TakeArc::new(packed).named("n"),),
            (wrapped.named("wrapped").passing_on("n"),),
            {
                let wait = at(gate);
                move |n: Lent<u32>| {
                    wait();
                    (n.pass_on(),)
                }
            },
        )
        .group(packing);
        b.transition(
            "Ship",
            (TakeArc::new(wrapped).named("n"),),
            (shipped.named("shipped").passing_on("n"),),
            {
                let wait = at(gate);
                move |n: Lent<u32>| {
                    wait();
                    (n.pass_on(),)
                }
            },
        )
        .group(packing);
        b.transition(
            "Recall",
            (TakeArc::new(packed).named("n"),),
            (inbox.named("inbox").passing_on("n"),),
            {
                let wait = at(gate);
                move |n: Lent<u32>| {
                    wait();
                    (n.pass_on(),)
                }
            },
        );
        b.transition(
            "Resort",
            (TakeArc::new(shipped).named("n"),),
            (sorted.named("sorted").passing_on("n"),),
            {
                let wait = at(gate);
                move |n: Lent<u32>| {
                    wait();
                    (n.pass_on(),)
                }
            },
        );
        b.build().expect("the depot builds")
    }

    /// The layout the depot is drawn with: `Tally` ghosted, and the groups
    /// in `closed` closed.
    fn depot_layout(closed: &[&str]) -> Layout {
        Layout::default()
            .with_ghosting(petritype_layout::Ghosting::named(["Tally"]))
            .with_closed(closed.iter().copied())
    }

    /// Each arc's place in `net`, as `spawn_view` indexes them.
    fn arc_places_of(net: &petritype::Net) -> HashMap<(TransitionId, GhostSide), Vec<PlaceId>> {
        let arcs: Vec<crate::ArcSummary> = net.arcs().filter_map(crate::ArcSummary::of).collect();
        crate::mirror::arc_places(&arcs)
    }

    /// The depot laid out with both groups closed, its view index as
    /// `spawn_view` makes it (an entry for each place and transition drawn),
    /// and a model of it with `counts` in its places and `flying` in flight.
    fn depot_closed(
        counts: &[(PlaceId, usize)],
        flying: &[TransitionId],
    ) -> (Layout, ViewIndex, Activity) {
        let net = depot();
        let mut layout = depot_layout(&["Sorting", "Packing"]);
        layout.compute(&net);
        let mut index = ViewIndex::default();
        for (place, _) in net.places() {
            if layout.position_of_place(place).is_some() {
                index.places.insert(place, Entity::PLACEHOLDER);
            }
        }
        for (transition, _) in net.transitions() {
            if layout.position_of_transition(transition).is_some() {
                index.transitions.insert(transition, Entity::PLACEHOLDER);
            }
        }
        index.arc_places = arc_places_of(&net);
        let mut fold = Activity::from_net(&net, ActivitySettings::default());
        for (place, _) in net.places() {
            fold.set_count(place, 0);
        }
        for &(place, count) in counts {
            fold.set_count(place, count);
        }
        for &transition in flying {
            fold.set_in_flight(transition, true);
        }
        (layout, index, fold)
    }

    /// The legs of a disc's motion, as the points each runs through.
    fn legs(disc: &Disc) -> (Option<Vec<Vec2>>, Option<Vec<Vec2>>) {
        let motion = disc.motion.expect("in motion");
        let points = |leg: Option<Tween>| leg.map(|leg| leg.points().collect());
        (points(motion.inward), points(motion.outward))
    }

    /// A path turned round.
    fn reversed(mut path: Vec<Vec2>) -> Vec<Vec2> {
        path.reverse();
        path
    }

    /// Whether `point` is where an arrow meets the box of `group`: on its
    /// outline, a hair outside it.
    fn on_the_box(layout: &Layout, group: &str, point: Vec2) -> bool {
        let bounds = layout.group_box(group).expect("closed").bounds().to_bevy();
        bounds.inflate(3.0).contains(point) && !bounds.contains(point)
    }

    /// Plans a step over `entry`, forward or back: discs resting as
    /// `resting` says, and the fold after the step `after`, `in_flight`
    /// after it.
    fn step_over(
        entry: &Entry,
        forward: bool,
        at_rest: &[(PlaceId, usize)],
        (after, in_flight): (&[(PlaceId, usize)], &[TransitionId]),
    ) -> (Layout, Vec<Disc>) {
        let (layout, index, fold) = depot_closed(after, in_flight);
        let mut all: Vec<Disc> = at_rest
            .iter()
            .flat_map(|&(place, count)| resting(place, count))
            .collect();
        let journey = Journey::of(entry, forward);
        plan(
            &mut all,
            journey.as_ref(),
            &fold,
            (&layout, &index),
            (Duration::ZERO, STEP_MOTION),
        );
        (layout, all)
    }

    /// A step of the history over a launch that took two radicals through
    /// two take arcs on a place its transition also reads through a read
    /// arc declared first moves each disc along its own take's arrow, the
    /// first leg by the second arc and the second by the third, never by
    /// the read's, and leaves the token read where it lies, as the live
    /// tokens go (protocol §5.1). The core refuses
    /// that mix on one place, so the net is laid out from its arcs, as a
    /// connection gives them.
    #[test]
    fn the_history_moves_each_disc_by_its_consuming_arc_wherever_the_others_stand() {
        use petritype::{ArcInfo, OutputCount};

        use crate::view::InputArc;
        let (radicals, molecules) = (PlaceId::new(0), PlaceId::new(1));
        let bond = TransitionId::new(0);
        let input = |(name, kind): (&str, InputArc)| ArcInfo::Input {
            name: name.to_owned(),
            place: radicals,
            transition: bond,
            kind: petritype::ArcKind {
                does: kind.does.does().expect("a known does"),
                count: kind.count,
            },
            filter: None,
            reaches: Vec::new(),
            cancels_reserved: false,
        };
        let kinds = [InputArc::READ, InputArc::TAKE, InputArc::TAKE];
        let names = ["seen", "first", "second"];
        let places = [
            (radicals, "Radicals".to_owned()),
            (molecules, "Molecules".to_owned()),
        ];
        let mut layout = Layout::default();
        layout.compute_named(
            places.clone(),
            [(bond, "Bond".to_owned())],
            names
                .into_iter()
                .zip(kinds)
                .map(input)
                .chain([ArcInfo::Output {
                    name: "molecule".to_owned(),
                    transition: bond,
                    place: molecules,
                    count: OutputCount::ONE,
                    passes_on: None,
                }]),
            &[],
        );
        let mut index = ViewIndex::default();
        index.places.insert(radicals, Entity::PLACEHOLDER);
        index.places.insert(molecules, Entity::PLACEHOLDER);
        index.transitions.insert(bond, Entity::PLACEHOLDER);
        index
            .arc_places
            .insert((bond, GhostSide::Input), vec![radicals; 3]);
        let t = TokenId::new;
        // The read's token is listed too, read where it lies.
        let mut tokens = vec![InputToken {
            arc: 0,
            place: radicals,
            id: t(7),
            does: Does::Read,
        }];
        // Taken by `first` and `second`, the input arcs 1 and 2.
        tokens.extend([(1, t(1)), (2, t(2))].map(|(arc, id)| InputToken {
            arc,
            place: radicals,
            id,
            does: Does::Take,
        }));
        let launched = Entry::Launched {
            firing: FiringId::new(1),
            transition: bond,
            tokens: Some(tokens),
            times: None,
        };
        let mut fold = Activity::named(
            places,
            [(bond, "Bond".to_owned())],
            ActivitySettings::default(),
        );
        fold.set_count(radicals, 1);
        fold.set_count(molecules, 0);
        fold.set_in_flight(bond, true);
        let mut all = resting(radicals, 3);
        plan(
            &mut all,
            Journey::of(&launched, true).as_ref(),
            &fold,
            (&layout, &index),
            (Duration::ZERO, STEP_MOTION),
        );
        let slot = |k| layout.position_of_token(radicals, k).unwrap().to_bevy();
        let leg = |nth, k| {
            let mut path =
                route::route_out(&layout, bond, radicals, GhostSide::Input, nth).unwrap();
            path.push(slot(k));
            reversed(path)
        };
        // The discs go in from the highest slots first: the first leg, the
        // disc in slot 2, by the first take; the second, slot 1's, by the
        // second. The one in slot 0, the token read, stays.
        let ins: Vec<Vec<Vec2>> = all
            .iter()
            .filter(|disc| disc.motion.is_some())
            .filter_map(|disc| legs(disc).0)
            .collect();
        assert_eq!(ins.len(), 2, "{all:?}");
        assert!(ins.contains(&leg(1, 2)), "the first take's arrow: {ins:?}");
        assert!(ins.contains(&leg(2, 1)), "the second take's arrow: {ins:?}");
        assert!(!ins.contains(&leg(0, 2)), "not the read's arrow");
        assert_eq!(
            (all[0].rest, all[0].motion),
            (Rest::Place(radicals, 0), None),
            "the token read stays"
        );
    }

    /// A step of the history over a firing that took two radicals from one
    /// place through two take arcs moves each disc along its own arc's
    /// arrow, the first leg by the first arc and the second by the
    /// second, as the live tokens go.
    #[test]
    fn the_history_moves_each_disc_a_firing_took_from_a_shared_place_along_its_own_arc() {
        let mut b = NetBuilder::new();
        let radicals = b.place::<String>("Radicals");
        let molecules = b.place::<String>("Molecules");
        let bond = b
            .transition(
                "Bond",
                (
                    TakeArc::new(radicals).named("a"),
                    TakeArc::new(radicals).named("b"),
                ),
                (molecules.named("molecules"),),
                |a: Lent<String>, b: Lent<String>| (format!("{a}{b}"),),
            )
            .id();
        let net = b.build().expect("the net builds");
        let mut layout = Layout::default();
        layout.compute(&net);
        let mut index = ViewIndex::default();
        for (place, _) in net.places() {
            index.places.insert(place, Entity::PLACEHOLDER);
        }
        index.transitions.insert(bond, Entity::PLACEHOLDER);
        let (radicals, molecules) = (radicals.id(), molecules.id());
        index
            .arc_places
            .insert((bond, GhostSide::Input), vec![radicals; 2]);
        let t = TokenId::new;
        // Taken by `a` and `b`, the input arcs 0 and 1.
        let tokens = [(0, t(1)), (1, t(2))].map(|(arc, id)| InputToken {
            arc,
            place: radicals,
            id,
            does: Does::Take,
        });
        let launched = Entry::Launched {
            firing: FiringId::new(1),
            transition: bond,
            tokens: Some(tokens.to_vec()),
            times: None,
        };
        let mut fold = Activity::from_net(&net, ActivitySettings::default());
        fold.set_count(radicals, 0);
        fold.set_count(molecules, 0);
        fold.set_in_flight(bond, true);
        let mut all = resting(radicals, 2);
        plan(
            &mut all,
            Journey::of(&launched, true).as_ref(),
            &fold,
            (&layout, &index),
            (Duration::ZERO, STEP_MOTION),
        );
        let slot = |k| layout.position_of_token(radicals, k).unwrap().to_bevy();
        let leg = |nth, k| {
            let mut path =
                route::route_out(&layout, bond, radicals, GhostSide::Input, nth).unwrap();
            path.push(slot(k));
            reversed(path)
        };
        // The discs go in from the highest slots first: the first leg, the
        // disc in slot 1, by the first arc; the second, slot 0's, by the
        // second.
        let ins: Vec<Vec<Vec2>> = all.iter().filter_map(|disc| legs(disc).0).collect();
        assert_eq!(ins.len(), 2, "{all:?}");
        assert!(ins.contains(&leg(0, 1)), "the first arc's arrow");
        assert!(ins.contains(&leg(1, 0)), "the second arc's arrow");
        assert_ne!(leg(0, 1)[1..], leg(1, 1)[1..], "two arrows");
    }

    #[test]
    fn a_disc_goes_into_a_closed_box_and_vanishes_at_its_edge_and_comes_out_of_it_the_way_a_live_token_does()
     {
        let t = TokenId::new;
        let firing = FiringId::new(1);
        let launch = Entry::Launched {
            firing,
            transition: SORT,
            tokens: Some(takes(&[(INBOX, t(1))])),
            times: None,
        };
        let landing = Entry::Landed {
            firing,
            transition: SORT,
            produced: puts(&[(SORTED, t(2)), (TALLY, t(3))]),
            note: None,
        };
        // Over the launch: the parcel's disc leaves `Inbox` along the box's
        // arrow, as a live token taken by a hidden transition does, and
        // vanishes at the box's edge as its leg ends.
        let (layout, all) = step_over(&launch, true, &[(INBOX, 1)], (&[], &[SORT]));
        let slot = |place, k| layout.position_of_token(place, k).unwrap().to_bevy();
        assert_eq!(all.len(), 1, "{all:?}");
        let (inward, outward) = legs(&all[0]);
        assert_eq!(all[0].rest, Rest::Gone);
        let live_in = route::merged_route_in(&layout, Some(slot(INBOX, 0)), INBOX, SORT).unwrap();
        assert_eq!(inward, Some(live_in.clone()), "the live token's route");
        assert_eq!(outward, None);
        let motion = all[0].motion.unwrap();
        let edge = *live_in.last().unwrap();
        assert!(on_the_box(&layout, "Sorting", edge));
        assert_eq!((motion.via, motion.to), (Some(edge), edge));
        assert_eq!(
            motion.shown,
            Shown::Until(LEG),
            "gone as it reaches the edge"
        );

        // Over the landing: the mark comes out of the box to `Tally`'s
        // ghost beside it, then rests in its slot; nothing goes into
        // `Sorted`, inside the box.
        let (layout, all) = step_over(&landing, true, &[], (&[(SORTED, 1), (TALLY, 1)], &[]));
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0].rest, Rest::Place(TALLY, 0));
        let live_out = route::merged_route_out(&layout, SORT, TALLY, GhostSide::Output).unwrap();
        let ghost = layout
            .group_ghost_position(TALLY, "Sorting", GhostSide::Output)
            .expect("Tally's ghost beside the box")
            .to_bevy();
        assert_eq!(live_out.last(), Some(&ghost), "through the ghost");
        assert_eq!(legs(&all[0]), (None, Some(live_out.clone())));
        let motion = all[0].motion.unwrap();
        assert!(on_the_box(&layout, "Sorting", live_out[0]));
        assert_eq!((motion.via, motion.to), (Some(live_out[0]), slot(TALLY, 0)));
        assert_eq!(
            motion.shown,
            Shown::From(1.0 - LEG),
            "from the edge as the leg out begins"
        );
        let halfway = motion.position(STEP_MOTION.mul_f32(0.8));
        assert!(
            halfway.distance(ghost) < live_out[0].distance(ghost),
            "on its way"
        );

        // Back: the same journeys the other way. The mark leaves its ghost
        // for the box, and the parcel comes out of the box to `Inbox`.
        let (_, all) = step_over(&landing, false, &[(TALLY, 1)], (&[], &[SORT]));
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0].rest, Rest::Gone);
        assert_eq!(legs(&all[0]), (Some(reversed(live_out)), None));
        let (_, all) = step_over(&launch, false, &[], (&[(INBOX, 1)], &[]));
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0].rest, Rest::Place(INBOX, 0));
        assert_eq!(legs(&all[0]), (None, Some(reversed(live_in.clone()))));
        assert_eq!(
            Some(reversed(live_in)),
            route::merged_route_out(&layout, SORT, INBOX, GhostSide::Input).map(|mut path| {
                path.push(slot(INBOX, 0));
                path
            }),
            "as a live token a failure gives back"
        );
    }

    #[test]
    fn a_disc_crosses_from_box_to_box_and_from_a_box_through_a_transition_drawn_as_live_tokens_do()
    {
        let t = TokenId::new;
        let firing = FiringId::new(1);
        let launch = |transition, from| Entry::Launched {
            firing,
            transition,
            tokens: Some(takes(&[(from, t(1))])),
            times: None,
        };
        let landing = |transition, to| Entry::Landed {
            firing,
            transition,
            produced: puts(&[(to, t(2))]),
            note: None,
        };
        // A step over `entry` with a disc held on its transition by its
        // firing, the fold after it `after`.
        let over_held = |entry: &Entry, forward, after: &[(PlaceId, usize)]| {
            let (layout, index, fold) = depot_closed(after, &[]);
            let journey = Journey::of(entry, forward).expect("a journey");
            let mut all = vec![held(journey.transition, journey.firing)];
            plan(
                &mut all,
                Some(&journey),
                &fold,
                (&layout, &index),
                (Duration::ZERO, STEP_MOTION),
            );
            (layout, all)
        };
        // `Pack`: from `Sorting`'s box to `Packing`'s, both places and the
        // transition hidden. At the launch a disc appears at the one box's
        // edge, travels the arrow between them and vanishes at the other's;
        // the landing, inside `Packing`, moves nothing.
        let (layout, all) = step_over(&launch(PACK, SORTED), true, &[], (&[], &[PACK]));
        let live = route::merged_route_in(&layout, None, SORTED, PACK).unwrap();
        assert!(on_the_box(&layout, "Sorting", live[0]));
        assert!(on_the_box(&layout, "Packing", *live.last().unwrap()));
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(
            (all[0].rest, legs(&all[0])),
            (Rest::Gone, (Some(live.clone()), None))
        );
        assert_eq!(all[0].motion.unwrap().shown, Shown::Until(LEG));
        let (_, all) = step_over(&landing(PACK, PACKED), true, &[], (&[(PACKED, 1)], &[]));
        assert!(all.is_empty(), "{all:?}");
        // Back over the launch, from `Packing`'s box to `Sorting`'s.
        let (_, all) = step_over(&launch(PACK, SORTED), false, &[], (&[(SORTED, 1)], &[]));
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(
            (all[0].rest, legs(&all[0])),
            (Rest::Gone, (None, Some(reversed(live))))
        );
        assert_eq!(all[0].motion.unwrap().shown, Shown::From(1.0 - LEG));

        // `Recall`, drawn: at the launch from `Packing`'s box to its
        // centre, where it stays; at the landing out to `Inbox`.
        let (layout, all) = step_over(&launch(RECALL, PACKED), true, &[], (&[], &[RECALL]));
        let slot = layout.position_of_token(INBOX, 0).unwrap().to_bevy();
        let centre = layout.position_of_transition(RECALL).unwrap().to_bevy();
        let live_in = route::merged_route_in(&layout, None, PACKED, RECALL).unwrap();
        let mut live_out = route::route_out(&layout, RECALL, INBOX, GhostSide::Output, 0).unwrap();
        live_out.push(slot);
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0].rest, Rest::Transition(RECALL, firing));
        assert_eq!(legs(&all[0]), (Some(live_in.clone()), None));
        let motion = all[0].motion.unwrap();
        assert_eq!(
            (motion.from, motion.via, motion.to),
            (live_in[0], Some(centre), centre)
        );
        assert_eq!(motion.shown, Shown::Always, "seen from the box's edge on");
        let (_, all) = over_held(&landing(RECALL, INBOX), true, &[(INBOX, 1)]);
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0].rest, Rest::Place(INBOX, 0));
        assert_eq!(legs(&all[0]), (None, Some(live_out.clone())));
        let motion = all[0].motion.unwrap();
        assert_eq!((motion.via, motion.to), (Some(centre), slot));
        // Back: from `Inbox` to `Recall`, and from there into `Packing`'s
        // box, where it goes.
        let (_, all) = step_over(
            &landing(RECALL, INBOX),
            false,
            &[(INBOX, 1)],
            (&[], &[RECALL]),
        );
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0].rest, Rest::Transition(RECALL, firing));
        assert_eq!(legs(&all[0]), (Some(reversed(live_out)), None));
        let (_, all) = over_held(&launch(RECALL, PACKED), false, &[(PACKED, 1)]);
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0].rest, Rest::Gone);
        assert_eq!(legs(&all[0]), (None, Some(reversed(live_in))));

        // `Resort`, drawn: at the landing from its centre into `Sorting`'s
        // box, as a live token put into a hidden place goes.
        let (layout, all) = over_held(&landing(RESORT, SORTED), true, &[(SORTED, 1)]);
        let live_out = route::merged_route_out(&layout, RESORT, SORTED, GhostSide::Output).unwrap();
        assert!(on_the_box(&layout, "Sorting", *live_out.last().unwrap()));
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0].rest, Rest::Gone);
        assert_eq!(legs(&all[0]).1, Some(live_out.clone()));
        assert_eq!(all[0].motion.unwrap().to, *live_out.last().unwrap());

        // `Wrap`, wholly inside `Packing`: nothing moves.
        for (entry, after) in [
            (launch(WRAP, PACKED), vec![]),
            (landing(WRAP, WRAPPED), vec![(WRAPPED, 1)]),
        ] {
            for forward in [true, false] {
                let (_, all) = step_over(&entry, forward, &[], (&after, &[]));
                assert!(all.is_empty(), "{entry:?}: {all:?}");
            }
        }
    }

    #[test]
    fn each_kind_of_entry_through_a_hidden_transition_leaves_no_disc_on_it() {
        let t = TokenId::new;
        let firing = FiringId::new(1);
        let launch = Entry::Launched {
            firing,
            transition: SORT,
            tokens: Some(takes(&[(INBOX, t(1))])),
            times: None,
        };
        let landing = Entry::Landed {
            firing,
            transition: SHIP,
            produced: puts(&[(SHIPPED, t(2))]),
            note: None,
        };
        let failed = Entry::Failed {
            firing,
            transition: SORT,
            kind: FailureKind::TransitionFunction,
            error: "boom".to_owned(),
            put_back: puts(&[(INBOX, t(1))]),
        };
        // What each step leaves: the discs' rests, and for each disc in
        // motion whether it goes into the box (vanishing) or comes out.
        let into = Shown::Until(LEG);
        let out = Shown::From(1.0 - LEG);
        let gone = Rest::Gone;
        let inbox = Rest::Place(INBOX, 0);
        let shipped = Rest::Place(SHIPPED, 0);
        type Case<'a> = (
            &'a str,
            Entry,
            bool,
            Vec<(PlaceId, usize)>,
            Vec<(PlaceId, usize)>,
            Vec<TransitionId>,
            Vec<(Rest, Shown)>,
        );
        let cases: Vec<Case> = vec![
            (
                "a launch",
                launch.clone(),
                true,
                vec![(INBOX, 1)],
                vec![],
                vec![SORT],
                vec![(gone, into)],
            ),
            (
                "a launch back",
                launch,
                false,
                vec![],
                vec![(INBOX, 1)],
                vec![],
                vec![(inbox, out)],
            ),
            (
                "a landing",
                landing.clone(),
                true,
                vec![],
                vec![(SHIPPED, 1)],
                vec![],
                vec![(shipped, out)],
            ),
            (
                "a landing back",
                landing,
                false,
                vec![(SHIPPED, 1)],
                vec![],
                vec![SHIP],
                vec![(gone, into)],
            ),
            (
                "a failure",
                failed.clone(),
                true,
                vec![],
                vec![(INBOX, 1)],
                vec![],
                vec![(inbox, out)],
            ),
            (
                "a failure back",
                failed,
                false,
                vec![(INBOX, 1)],
                vec![],
                vec![SORT],
                vec![(gone, into)],
            ),
        ];
        for (what, entry, forward, resting, after, in_flight, expected) in cases {
            let (layout, all) = step_over(&entry, forward, &resting, (&after, &in_flight));
            let got: Vec<(Rest, Shown)> = all
                .iter()
                .map(|disc| (disc.rest, disc.motion.expect("in motion").shown))
                .collect();
            assert_eq!(got, expected, "{what}");
            // Every disc that moves does so at the edge of the box hiding
            // the transition.
            let transition = Journey::of(&entry, forward).expect("a journey").transition;
            let group = layout
                .hidden_in(LayoutNode::Transition(transition))
                .expect("hidden");
            for disc in &all {
                let edge = disc.motion.unwrap().via.expect("through the box");
                assert!(on_the_box(&layout, group, edge), "{what}: at the edge");
            }
        }

        // An added and a removed token fade in place where the place is
        // drawn, and draw nothing where it is hidden.
        for (entry, resting, after, fades) in [
            (
                Entry::Added {
                    place: INBOX,
                    token: t(4),
                },
                vec![],
                vec![(INBOX, 1)],
                1,
            ),
            (
                Entry::Removed {
                    place: INBOX,
                    token: t(4),
                },
                vec![(INBOX, 1)],
                vec![],
                1,
            ),
            (
                Entry::Added {
                    place: SORTED,
                    token: t(4),
                },
                vec![],
                vec![(SORTED, 1)],
                0,
            ),
            (
                Entry::Removed {
                    place: SORTED,
                    token: t(4),
                },
                vec![],
                vec![],
                0,
            ),
        ] {
            for forward in [true, false] {
                let (_, all) = step_over(&entry, forward, &resting, (&after, &[]));
                assert_eq!(all.len(), fades, "{entry:?}");
                assert!(
                    all.iter()
                        .all(|disc| disc.motion.is_some_and(|m| m.via.is_none())),
                    "{entry:?}: a fade"
                );
            }
        }
    }

    /// The mirror and the thumbnail's model, headless, on `net`, the depot
    /// with both groups closed and `Tally` ghosted, every move taking a
    /// second so that the live tokens are seen on their way.
    fn depot_app_on(net: petritype::Net) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                16,
            )))
            .add_plugins((MirrorPlugin, ThumbnailPlugin))
            .insert_resource(LayoutRes(depot_layout(&[])))
            .insert_resource(NetRes(net))
            .insert_resource(Executor::Blocking)
            .insert_resource(Pace {
                step_tween: Duration::from_secs(1),
                activate_tween: Duration::from_secs(1),
            })
            .init_resource::<Theme>();
        app.update();
        app
    }

    /// `paths` in one order, whatever order they were found in.
    fn sorted(mut paths: Vec<Vec<Vec2>>) -> Vec<Vec<Vec2>> {
        paths.sort_by(|a, b| {
            let key = |path: &Vec<Vec2>| {
                path.iter()
                    .map(|point| point.to_array())
                    .collect::<Vec<_>>()
            };
            key(a).partial_cmp(&key(b)).expect("no NaN")
        });
        paths
    }

    /// Every path a live token of the canvas is travelling now, turned to
    /// points: those going into a transition, a port or a box, and those
    /// coming out to their slots.
    fn live_paths(app: &mut App) -> Vec<Vec<Vec2>> {
        let mut query = app.world_mut().query_filtered::<&Tween, (
            Or<(
                With<TokenView>,
                With<Departing>,
                With<crate::view::Entering>,
            )>,
            Without<InPane>,
        )>();
        sorted(
            query
                .iter(app.world())
                .map(|tween| tween.points().collect())
                .collect(),
        )
    }

    /// Every leg of the history's discs in motion now, turned to points.
    fn history_paths(app: &mut App) -> Vec<Vec<Vec2>> {
        let mut query = app.world_mut().query::<&Motion>();
        sorted(
            query
                .iter(app.world())
                .flat_map(|motion| [motion.inward, motion.outward])
                .flatten()
                .map(|leg| leg.points().collect())
                .collect(),
        )
    }

    #[test]
    fn a_step_of_the_history_over_a_closed_box_moves_its_discs_along_the_paths_the_live_tokens_took()
     {
        use crate::groups::history_group_count;
        use crate::reader::NetReader;
        use bevy::ecs::system::RunSystemOnce;

        // Each transition function waits at the gate, so that its firing
        // stays in flight until the test lands it.
        let gate = crate::gate::Gate::default();
        let mut app = depot_app_on(depot_gated(&gate));
        assert_eq!(
            app.world()
                .resource::<crate::groups::ClosedGroups>()
                .closed()
                .len(),
            2,
            "both closed"
        );
        // The parcel round the depot, one launch and one landing at a
        // time, the live tokens' paths noted at each.
        let mut live = Vec::new();
        for transition in [SORT, PACK, RECALL, SORT, PACK, WRAP, SHIP, RESORT] {
            let firing = app
                .world_mut()
                .resource_mut::<NetRes>()
                .0
                .fire(transition)
                .unwrap_or_else(|_| panic!("{transition:?} can fire"))
                .expect("named");
            app.update();
            live.push(live_paths(&mut app));
            for _ in 0..70 {
                app.update();
            }
            gate.let_through(1);
            let landed = app
                .world_mut()
                .resource_mut::<NetRes>()
                .0
                .wait(&[firing])
                .unwrap();
            assert!(landed[0].landed(), "{transition:?} lands");
            app.update();
            live.push(live_paths(&mut app));
            for _ in 0..70 {
                app.update();
            }
        }
        // Some went into a box and some came out of one.
        assert!(
            live.iter().filter(|paths| !paths.is_empty()).count() >= 8,
            "{live:?}"
        );

        // The history by event, each launch and landing after the
        // oldest stepped over, forward and back: the discs take the live
        // tokens' paths forward, and the same the other way back.
        {
            let mut history = app.world_mut().resource_mut::<History>();
            history.toggle();
        }
        app.update();
        let (first, last) = app.world().resource::<History>().range().expect("a range");
        let moves: Vec<u64> = (first..=last)
            .filter(|&k| {
                matches!(
                    app.world()
                        .resource::<History>()
                        .events()
                        .unwrap()
                        .get(k)
                        .map(|logged| &logged.entry),
                    Some(Entry::Launched { .. } | Entry::Landed { .. })
                )
            })
            .collect();
        assert_eq!(moves.len(), live.len(), "every launch and landing logged");
        let settle = |app: &mut App| {
            for _ in 0..60 {
                app.update();
            }
            let mut moving = app.world_mut().query::<&Motion>();
            assert_eq!(moving.iter(app.world()).count(), 0, "at rest");
            let mut held = app.world_mut().query::<&InFlightDisc>();
            let layout = app.world().resource::<LayoutRes>().0.clone();
            for disc in held.iter(app.world()) {
                assert!(
                    layout.position_of_transition(disc.transition).is_some(),
                    "none on a hidden transition"
                );
            }
            // Every token the fold counts is a disc in a place drawn or in
            // a box's count.
            let fold = app
                .world_mut()
                .resource_mut::<History>()
                .fold()
                .cloned()
                .expect("a fold");
            let total: usize = (0..6)
                .map(|k| fold.place(PlaceId::new(k)).map_or(0, |p| p.count))
                .sum();
            let discs = {
                let mut discs = app.world_mut().query::<&HistoryDisc>();
                discs.iter(app.world()).count()
            };
            let boxed = app
                .world_mut()
                .run_system_once(move |net: NetReader| {
                    let view = net.view();
                    ["Sorting", "Packing"].map(|group| history_group_count(&view, &fold, group))
                })
                .unwrap();
            assert_eq!(
                discs + boxed[0] + boxed[1],
                total,
                "every token a disc or in a box's count"
            );
            boxed
        };
        for (k, &at) in moves.iter().enumerate() {
            if at == first {
                continue;
            }
            app.world_mut().resource_mut::<History>().seek(at - 1);
            app.update();
            settle(&mut app);
            app.world_mut().resource_mut::<History>().step_forward();
            app.update();
            let forward = history_paths(&mut app);
            assert_eq!(
                forward, live[k],
                "entry {at}, forward: the live tokens' paths"
            );
            settle(&mut app);
            app.world_mut().resource_mut::<History>().step_back();
            app.update();
            let back = sorted(forward.into_iter().map(reversed).collect());
            assert_eq!(
                history_paths(&mut app),
                back,
                "entry {at}, back: the same the other way"
            );
            settle(&mut app);
        }
    }

    mod prop_tests {
        use proptest::prelude::*;

        use super::*;

        fn duration_strategy() -> impl Strategy<Value = Duration> {
            prop_oneof![
                1 => Just(Duration::ZERO),
                1 => Just(Duration::MAX),
                2 => (1u64..1_000).prop_map(Duration::from_nanos),
                3 => (1u64..60_000).prop_map(Duration::from_millis),
                2 => (0u64..1_000_000).prop_map(Duration::from_secs),
            ]
        }

        fn finite_vec2_strategy() -> impl Strategy<Value = Vec2> {
            (-10_000.0f32..=10_000.0f32, -10_000.0f32..=10_000.0f32)
                .prop_map(|(x, y)| Vec2::new(x, y))
        }

        fn shown_strategy() -> impl Strategy<Value = Shown> {
            prop_oneof![
                Just(Shown::Always),
                (0.0f32..=1.0f32).prop_map(Shown::From),
                (0.0f32..=1.0f32).prop_map(Shown::Until),
                (0.0f32..=1.0f32, 0.0f32..=1.0f32).prop_map(|(a, b)| Shown::FadeIn(a, b)),
                (0.0f32..=1.0f32, 0.0f32..=1.0f32).prop_map(|(a, b)| Shown::FadeOut(a, b)),
            ]
        }

        #[derive(Debug, Clone)]
        struct MotionSpec {
            is_fade: bool,
            via: Vec2,
            to: Vec2,
            inward: Option<Vec<Vec2>>,
            outward: Option<Vec<Vec2>>,
            shown: Shown,
        }

        fn motion_spec_strategy() -> impl Strategy<Value = MotionSpec> {
            (
                any::<bool>(),
                finite_vec2_strategy(),
                finite_vec2_strategy(),
                prop::option::of(prop::collection::vec(finite_vec2_strategy(), 1..=5)),
                prop::option::of(prop::collection::vec(finite_vec2_strategy(), 1..=5)),
                shown_strategy(),
            )
                .prop_map(|(is_fade, via, to, inward, outward, shown)| MotionSpec {
                    is_fade,
                    via,
                    to,
                    inward,
                    outward,
                    shown,
                })
        }

        #[derive(Debug, Clone)]
        enum DiscSpec {
            Place(u32, usize),
            Transition(u32, u64),
            Gone,
        }

        fn disc_spec_strategy() -> impl Strategy<Value = DiscSpec> {
            let max_slot = petritype_layout::TOKEN_CAPACITY + 2;
            prop_oneof![
                4 => (0u32..6, 0usize..=max_slot).prop_map(|(p, s)| DiscSpec::Place(p, s)),
                2 => (0u32..6, 1u64..=3).prop_map(|(t, f)| DiscSpec::Transition(t, f)),
                1 => Just(DiscSpec::Gone),
            ]
        }

        #[derive(Debug, Clone)]
        enum EntrySpec {
            Reserved {
                firing: u64,
                transition: u32,
                extra_take: Option<u32>,
                read_place: Option<u32>,
            },
            Launched {
                firing: u64,
                transition: u32,
                has_tokens: bool,
                extra_take: Option<u32>,
            },
            Landed {
                firing: u64,
                transition: u32,
                extra_out: Option<u32>,
            },
            Failed {
                firing: u64,
                transition: u32,
            },
            Added(u32),
            Removed(u32),
            Mutated(u32),
            Count(u32, usize),
            InFlight(u32, bool),
        }

        fn depot_arcs(transition: TransitionId) -> (Vec<PlaceId>, Vec<PlaceId>) {
            match transition {
                t if t == SORT => (vec![INBOX], vec![SORTED, TALLY]),
                t if t == PACK => (vec![SORTED], vec![PACKED]),
                t if t == WRAP => (vec![PACKED], vec![WRAPPED]),
                t if t == SHIP => (vec![WRAPPED], vec![SHIPPED]),
                t if t == RECALL => (vec![PACKED], vec![INBOX]),
                t if t == RESORT => (vec![SHIPPED], vec![SORTED]),
                _ => (vec![INBOX], vec![SHIPPED]),
            }
        }

        impl EntrySpec {
            fn into_entry(self, seq: u64) -> Entry {
                let tok = |offset: u64| TokenId::new(seq * 10 + offset + 1);
                match self {
                    EntrySpec::Reserved {
                        firing,
                        transition,
                        extra_take,
                        read_place,
                    } => {
                        let t = TransitionId::new(transition);
                        let (mut ins, _) = depot_arcs(t);
                        if let Some(p) = extra_take {
                            ins.push(PlaceId::new(p));
                        }
                        let pairs: Vec<(PlaceId, TokenId)> = ins
                            .into_iter()
                            .enumerate()
                            .map(|(i, p)| (p, tok(i as u64)))
                            .collect();
                        let mut tokens = takes(&pairs);
                        if let Some(rp) = read_place {
                            tokens.push(InputToken {
                                arc: 1,
                                place: PlaceId::new(rp),
                                id: tok(9),
                                does: Does::Read,
                            });
                        }
                        Entry::Reserved {
                            firing: FiringId::new(firing),
                            transition: t,
                            tokens,
                            times: None,
                        }
                    }
                    EntrySpec::Launched {
                        firing,
                        transition,
                        has_tokens,
                        extra_take,
                    } => {
                        let t = TransitionId::new(transition);
                        let tokens = has_tokens.then(|| {
                            let (mut ins, _) = depot_arcs(t);
                            if let Some(p) = extra_take {
                                ins.push(PlaceId::new(p));
                            }
                            let pairs: Vec<(PlaceId, TokenId)> = ins
                                .into_iter()
                                .enumerate()
                                .map(|(i, p)| (p, tok(i as u64)))
                                .collect();
                            takes(&pairs)
                        });
                        Entry::Launched {
                            firing: FiringId::new(firing),
                            transition: t,
                            tokens,
                            times: None,
                        }
                    }
                    EntrySpec::Landed {
                        firing,
                        transition,
                        extra_out,
                    } => {
                        let t = TransitionId::new(transition);
                        let (_, mut outs) = depot_arcs(t);
                        if let Some(p) = extra_out {
                            outs.push(PlaceId::new(p));
                        }
                        let pairs: Vec<(PlaceId, TokenId)> = outs
                            .into_iter()
                            .enumerate()
                            .map(|(i, p)| (p, tok(i as u64)))
                            .collect();
                        Entry::Landed {
                            firing: FiringId::new(firing),
                            transition: t,
                            produced: puts(&pairs),
                            note: None,
                        }
                    }
                    EntrySpec::Failed { firing, transition } => {
                        let t = TransitionId::new(transition);
                        let (ins, _) = depot_arcs(t);
                        let pairs: Vec<(PlaceId, TokenId)> = ins
                            .into_iter()
                            .enumerate()
                            .map(|(i, p)| (p, tok(i as u64)))
                            .collect();
                        Entry::Failed {
                            firing: FiringId::new(firing),
                            transition: t,
                            kind: FailureKind::TransitionFunction,
                            error: "boom".to_owned(),
                            put_back: puts(&pairs),
                        }
                    }
                    EntrySpec::Added(p) => Entry::Added {
                        place: PlaceId::new(p),
                        token: tok(0),
                    },
                    EntrySpec::Removed(p) => Entry::Removed {
                        place: PlaceId::new(p),
                        token: tok(0),
                    },
                    EntrySpec::Mutated(p) => Entry::Mutated {
                        place: PlaceId::new(p),
                        token: tok(0),
                    },
                    EntrySpec::Count(p, count) => Entry::Count {
                        place: PlaceId::new(p),
                        count,
                    },
                    EntrySpec::InFlight(t, on) => Entry::InFlight {
                        transition: TransitionId::new(t),
                        on,
                    },
                }
            }
        }

        fn entry_spec_strategy() -> impl Strategy<Value = EntrySpec> {
            let max_count = petritype_layout::TOKEN_CAPACITY + 6;
            prop_oneof![
                2 => (1u64..=3, 0u32..6, prop::option::of(0u32..6), prop::option::of(0u32..6))
                    .prop_map(|(firing, transition, extra_take, read_place)| EntrySpec::Reserved {
                        firing,
                        transition,
                        extra_take,
                        read_place,
                    }),
                3 => (1u64..=3, 0u32..6, any::<bool>(), prop::option::of(0u32..6)).prop_map(
                    |(firing, transition, has_tokens, extra_take)| EntrySpec::Launched {
                        firing,
                        transition,
                        has_tokens,
                        extra_take,
                    },
                ),
                3 => (1u64..=3, 0u32..6, prop::option::of(0u32..6)).prop_map(
                    |(firing, transition, extra_out)| EntrySpec::Landed {
                        firing,
                        transition,
                        extra_out,
                    },
                ),
                2 => (1u64..=3, 0u32..6)
                    .prop_map(|(firing, transition)| EntrySpec::Failed { firing, transition }),
                1 => (0u32..6).prop_map(EntrySpec::Added),
                1 => (0u32..6).prop_map(EntrySpec::Removed),
                1 => (0u32..6).prop_map(EntrySpec::Mutated),
                1 => (0u32..6, 0usize..=max_count).prop_map(|(p, c)| EntrySpec::Count(p, c)),
                1 => (0u32..6, any::<bool>()).prop_map(|(t, on)| EntrySpec::InFlight(t, on)),
            ]
        }

        #[derive(Debug, Clone)]
        struct StepSpec {
            entry: EntrySpec,
            forward: bool,
            override_fold: Option<([usize; 6], [bool; 6])>,
        }

        fn step_spec_strategy() -> impl Strategy<Value = StepSpec> {
            let max_count = petritype_layout::TOKEN_CAPACITY + 6;
            (
                entry_spec_strategy(),
                any::<bool>(),
                prop::option::of((
                    prop::array::uniform6(0usize..=max_count),
                    prop::array::uniform6(any::<bool>()),
                )),
            )
                .prop_map(|(entry, forward, override_fold)| StepSpec {
                    entry,
                    forward,
                    override_fold,
                })
        }

        fn depot_with(
            close_sorting: bool,
            close_packing: bool,
            ghost_tally: bool,
        ) -> (Layout, ViewIndex, Activity) {
            let net = depot();
            let mut closed = Vec::new();
            if close_sorting {
                closed.push("Sorting");
            }
            if close_packing {
                closed.push("Packing");
            }
            let mut layout = Layout::default().with_closed(closed);
            if ghost_tally {
                layout = layout.with_ghosting(petritype_layout::Ghosting::named(["Tally"]));
            }
            layout.compute(&net);
            let mut index = ViewIndex::default();
            for (place, _) in net.places() {
                if layout.position_of_place(place).is_some() {
                    index.places.insert(place, Entity::PLACEHOLDER);
                }
            }
            for (transition, _) in net.transitions() {
                if layout.position_of_transition(transition).is_some() {
                    index.transitions.insert(transition, Entity::PLACEHOLDER);
                }
            }
            index.arc_places = super::arc_places_of(&net);
            let fold = Activity::from_net(&net, ActivitySettings::default());
            (layout, index, fold)
        }

        proptest! {
            #![proptest_config(crate::prop::config(128))]

            #[test]
            fn shown_opacity_is_bounded_monotone_and_matches_endpoints(
                s1 in 0.0f32..=1.0f32,
                s2 in 0.0f32..=1.0f32,
                a in 0.0f32..=1.0f32,
                b in 0.0f32..=1.0f32,
            ) {
                let (lo, hi) = (s1.min(s2), s1.max(s2));
                let (t0, t1) = (a.min(b), a.max(b));

                for shown in [
                    Shown::Always,
                    Shown::From(a),
                    Shown::Until(a),
                    Shown::FadeIn(a, b),
                    Shown::FadeOut(a, b),
                ] {
                    let op_lo = shown.opacity(lo);
                    let op_hi = shown.opacity(hi);
                    prop_assert!(op_lo.is_finite() && (0.0..=1.0).contains(&op_lo));
                    prop_assert!(op_hi.is_finite() && (0.0..=1.0).contains(&op_hi));
                    match shown {
                        Shown::Always => {
                            prop_assert_eq!(op_lo, 1.0);
                            prop_assert_eq!(op_hi, 1.0);
                        }
                        Shown::From(_) | Shown::FadeIn(..) => prop_assert!(op_lo <= op_hi),
                        Shown::Until(_) | Shown::FadeOut(..) => prop_assert!(op_lo >= op_hi),
                    }
                }

                if t0 < t1 {
                    prop_assert_eq!(Shown::FadeIn(t0, t1).opacity(0.0), 0.0);
                    prop_assert_eq!(Shown::FadeIn(t0, t1).opacity(1.0), 1.0);
                    prop_assert_eq!(Shown::FadeOut(t0, t1).opacity(0.0), 1.0);
                    prop_assert_eq!(Shown::FadeOut(t0, t1).opacity(1.0), 0.0);
                }
                prop_assert_eq!(Shown::From(a).opacity(1.0), 1.0);
                prop_assert_eq!(Shown::Until(a).opacity(1.0), 0.0);
            }

            #[test]
            fn motion_is_bounded_monotone_finite_and_agrees_at_endpoints(
                spec in motion_spec_strategy(),
                started in duration_strategy(),
                duration in duration_strategy(),
                now1 in duration_strategy(),
                now2 in duration_strategy(),
            ) {
                let is_fade = spec.is_fade;
                let motion = if is_fade {
                    Motion::fade(spec.via, (started, duration), spec.shown)
                } else {
                    Motion::through(
                        spec.via,
                        (spec.inward, spec.outward),
                        spec.to,
                        (started, duration),
                        spec.shown,
                    )
                };

                let mut samples = vec![
                    Duration::ZERO,
                    started.saturating_sub(Duration::from_millis(1)),
                    started,
                    started.saturating_add(duration / 2),
                    started.saturating_add(duration),
                    Duration::MAX,
                    now1,
                    now2,
                ];
                samples.sort();

                let mut prev_share = 0.0f32;
                let mut prev_finished = false;
                for &now in &samples {
                    let share = motion.share(now);
                    let opacity = motion.opacity(now);
                    let pos = motion.position(now);
                    let finished = motion.is_finished(now);

                    prop_assert!(share.is_finite() && (0.0..=1.0).contains(&share));
                    prop_assert!(opacity.is_finite() && (0.0..=1.0).contains(&opacity));
                    prop_assert!(pos.is_finite());
                    prop_assert!(share >= prev_share);
                    if prev_finished {
                        prop_assert!(finished);
                    }
                    if finished {
                        prop_assert_eq!(share, 1.0);
                        prop_assert_eq!(pos, motion.to);
                    }
                    if is_fade {
                        prop_assert_eq!(pos, motion.from);
                    } else if now <= started && !duration.mul_f32(LEG).is_zero() {
                        prop_assert_eq!(share, 0.0);
                        prop_assert_eq!(pos, motion.from);
                    }
                    prev_share = share;
                    prev_finished = finished;
                }

                if duration.is_zero() {
                    prop_assert!(motion.is_finished(Duration::ZERO));
                    prop_assert_eq!(motion.share(Duration::ZERO), 1.0);
                    prop_assert_eq!(motion.position(Duration::ZERO), motion.to);
                }
                if let Some(end) = started.checked_add(duration) {
                    prop_assert!(motion.is_finished(end));
                    prop_assert_eq!(motion.share(end), 1.0);
                    prop_assert_eq!(motion.position(end), motion.to);
                }
            }
        }

        proptest! {
            #![proptest_config(crate::prop::config(64))]

            #[test]
            fn plan_and_settle_maintain_exact_slot_bijection_and_no_hidden_transition_discs(
                flags in (any::<bool>(), any::<bool>(), any::<bool>()),
                init_state in (
                    prop::array::uniform6(0usize..=(petritype_layout::TOKEN_CAPACITY + 6)),
                    prop::array::uniform6(any::<bool>()),
                ),
                init_discs in prop::collection::vec(disc_spec_strategy(), 0..=20),
                steps in prop::collection::vec(step_spec_strategy(), 1..=10),
            ) {
                let (close_sorting, close_packing, ghost_tally) = flags;
                let (init_counts, init_flights) = init_state;
                let (layout, index, mut fold) =
                    depot_with(close_sorting, close_packing, ghost_tally);
                for (p, &count) in init_counts.iter().enumerate() {
                    fold.set_count(PlaceId::new(p as u32), count);
                }
                for (t, &on) in init_flights.iter().enumerate() {
                    fold.set_in_flight(TransitionId::new(t as u32), on);
                }
                let mut all: Vec<Disc> = init_discs
                    .into_iter()
                    .map(|spec| {
                        let rest = match spec {
                            DiscSpec::Place(p, slot) => Rest::Place(PlaceId::new(p), slot),
                            DiscSpec::Transition(t, f) => {
                                Rest::Transition(TransitionId::new(t), FiringId::new(f))
                            }
                            DiscSpec::Gone => Rest::Gone,
                        };
                        Disc {
                            entity: Some(Entity::PLACEHOLDER),
                            rest,
                            motion: None,
                            was: (rest, None),
                        }
                    })
                    .collect();

                let mut now = Duration::ZERO;
                for (step_idx, step) in steps.into_iter().enumerate() {
                    now += STEP_MOTION;
                    let entry = step.entry.into_entry(step_idx as u64);
                    if let Some((counts, flights)) = step.override_fold {
                        for (p, count) in counts.into_iter().enumerate() {
                            fold.set_count(PlaceId::new(p as u32), count);
                        }
                        for (t, on) in flights.into_iter().enumerate() {
                            fold.set_in_flight(TransitionId::new(t as u32), on);
                        }
                    } else {
                        fold.apply_entry(&entry);
                    }

                    for disc in &mut all {
                        disc.motion = None;
                    }
                    let had_hidden_before = all.iter().any(|disc| {
                        matches!(
                            disc.rest,
                            Rest::Transition(t, _) if layout.position_of_transition(t).is_none()
                        )
                    });

                    let journey = Journey::of(&entry, step.forward);
                    plan(
                        &mut all,
                        journey.as_ref(),
                        &fold,
                        (&layout, &index),
                        (now, STEP_MOTION),
                    );

                    for disc in &all {
                        if let Some(motion) = disc.motion {
                            prop_assert!(motion.from.is_finite());
                            prop_assert!(motion.to.is_finite());
                            if let Some(via) = motion.via {
                                prop_assert!(via.is_finite());
                            }
                            for sample in [now, now + STEP_MOTION / 2, now + STEP_MOTION] {
                                prop_assert!(motion.position(sample).is_finite());
                                let op = motion.opacity(sample);
                                prop_assert!(op.is_finite() && (0.0..=1.0).contains(&op));
                            }
                        }
                        if !had_hidden_before
                            && let Rest::Transition(t, _) = disc.rest
                        {
                            prop_assert!(layout.position_of_transition(t).is_some());
                        }
                    }

                    // Once motions finish and settle runs, resting discs are in
                    // exact bijection with `{ (p, 0..drawn(layout, p, count)) }`
                    // and none rest on hidden box transitions.
                    for disc in &mut all {
                        disc.motion = None;
                    }
                    settle(&mut all, &fold, &layout, &index);
                    all.retain(|disc| disc.rest != Rest::Gone);

                    let mut place_list: Vec<(PlaceId, usize)> = Vec::new();
                    let mut place_set: HashSet<(PlaceId, usize)> = HashSet::new();
                    for disc in &all {
                        prop_assert!(disc.motion.is_none());
                        match disc.rest {
                            Rest::Place(p, slot) => {
                                place_list.push((p, slot));
                                place_set.insert((p, slot));
                            }
                            Rest::Transition(t, _) => {
                                prop_assert!(layout.position_of_transition(t).is_some());
                                prop_assert!(in_flight(&fold, t));
                            }
                            Rest::Gone => {
                                return Err(TestCaseError::fail("unexpected Rest::Gone after retain"));
                            }
                        }
                    }
                    prop_assert_eq!(place_list.len(), place_set.len());

                    let mut expected: HashSet<(PlaceId, usize)> = HashSet::new();
                    for &place in index.places.keys() {
                        let count = fold.place(place).map_or(0, |p| p.count);
                        for slot in 0..drawn(&layout, place, count) {
                            expected.insert((place, slot));
                        }
                    }
                    prop_assert_eq!(place_set, expected);
                }
            }
        }
    }
}
