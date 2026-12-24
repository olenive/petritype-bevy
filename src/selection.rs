//! What the user is looking at, and what has happened to each transition:
//! the headless state behind the inspector.
//!
//! [`Selection`], [`Inspector`] and [`FiringStats`] are plain resources
//! kept by [`MirrorPlugin`](crate::MirrorPlugin), so they run, and are
//! tested, under `MinimalPlugins`. A click reaches them as a
//! [`CanvasClick`] message carrying a world position; the camera sends one
//! when a press and release on the canvas did not move far enough to be a
//! drag, and a test can send one directly.

use std::collections::HashMap;
use std::time::Duration;

use bevy::prelude::*;
use petritype::{Event as NetEvent, FailureKind, FiringId, PlaceId, TokenId, TransitionId};
use petritype_layout::{Layout, LayoutNode};

use crate::convert::ToBevy;
use crate::filter::TokenFilter;
use crate::groups::ClosedGroups;
use crate::histories::Histories;
use crate::history_view::{HiddenForHistory, HistoryDisc, HistoryToken};
use crate::inner_nets::InnerNetsMut;
use crate::mirror::{LayoutRes, PetritypeEvent};
use crate::reader::{Epoch, NetReader};
use crate::run;
use crate::thumbnail::{Activities, DrawingSource};
use crate::view::{
    CountShown, Departing, FilteredOut, GhostView, InPane, PlaceView, ReachCellView, TakenBy,
    TokenOverflow, TokenView, TransitionView, ViewIndex,
};

/// How soon a second click on the same token must follow the first to be a
/// double-click, which descends into a token that holds nets.
pub const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// How much larger than a token the badge is, the disc that shows how many
/// tokens a token's nets hold while it is hovered or selected (DESIGN
/// §3.5). The transit city fits a 1280 by 720 window at about 1.6 world
/// units a pixel, so the default disc is about 11 pixels across.
pub(crate) const BADGE_GROWTH: f32 = 3.0;
/// How far the badge's outline, in the page's colour, reaches past its
/// disc, in world units.
pub(crate) const BADGE_OUTLINE: f32 = 1.0;

/// Where a token's badge is drawn, from the token's centre, and its disc's
/// radius: at the token's top-right, a little larger than the token, so
/// that its number reads at the fitted zoom while most of the token stays
/// in sight.
pub(crate) fn badge_disc(layout: &Layout) -> (Vec2, f32) {
    (
        Vec2::splat(layout.token_radius),
        layout.token_radius + BADGE_GROWTH,
    )
}

/// What the inspector is showing: nothing in particular, or one place,
/// transition, token or group.
///
/// A click on a node sets it, and so does a click on an open group's title
/// or on a closed group's box (DESIGN §3.13); a click on empty canvas, or
/// `Escape`, clears it. It is cleared too when the net is replaced (a
/// reset) or its topology changes, because ids from one net mean nothing in
/// another. A selected token that is consumed stays selected, and the
/// inspector says it is gone.
#[derive(Resource, Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum Selection {
    /// Nothing is selected: the inspector shows the net as a whole.
    #[default]
    None,
    /// A place.
    Place(PlaceId),
    /// A transition.
    Transition(TransitionId),
    /// One token, in the place it was in when it was selected. A token
    /// never changes place: moving it means consuming it and producing a
    /// new one.
    Token {
        /// The place holding it.
        place: PlaceId,
        /// The token.
        token: TokenId,
    },
    /// A group of the net, by its name, open or closed: `O` or a
    /// double-click opens or closes it.
    Group(String),
}

/// Whether the inspector panel is showing.
///
/// Hidden at first. `I` and the Inspector button toggle it, and a click
/// that selects a node opens it. The camera leaves room for it when it is
/// open.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Inspector {
    /// Whether the panel is on screen.
    pub open: bool,
}

/// A click on the canvas, as opposed to a drag, at a point in world
/// coordinates. Picks whatever is there into [`Selection`], or clears it.
#[derive(Message, Debug, Clone, Copy, PartialEq)]
pub struct CanvasClick {
    /// Where the click landed, in world coordinates.
    pub world: Vec2,
}

/// What has happened to one transition since the net was built.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransitionStats {
    /// How many firings of it completed: one per `Landed`.
    pub fired: u64,
    /// The error of its last firing, if that firing failed. A later
    /// successful firing clears it.
    pub last_failure: Option<String>,
    /// Its last landing seen.
    pub last_landing: Option<Landing>,
}

/// A landing, as the viewer tells of it: the firing, and the note its
/// transition function handed back saying what the firing meant, if it
/// handed one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Landing {
    /// The firing that landed.
    pub firing: FiringId,
    /// Its transition.
    pub transition: TransitionId,
    /// The transition function's note, shown as text.
    pub note: Option<String>,
}

/// Per-transition firing counts, last landings and last failures, and the
/// net's last landing, kept from the [`PetritypeEvent`]s. A failure is kept
/// once the tokens its firing took are in at its transition, when it
/// flashes (DESIGN §4.4).
///
/// Starts empty for each net: when the net is replaced, by a reset or
/// otherwise, everything recorded about the old one is forgotten.
#[derive(Resource, Debug, Default)]
pub struct FiringStats {
    /// The net these numbers are about.
    epoch: Option<Epoch>,
    per_transition: HashMap<TransitionId, TransitionStats>,
    /// The failures whose firings' tokens are still on their way in, with
    /// their errors.
    held: Vec<(FiringId, TransitionId, String)>,
    /// The net's last landing seen, of any transition.
    last_landing: Option<Landing>,
}

impl FiringStats {
    /// Everything recorded about one transition: zero and no failure if
    /// nothing has happened to it yet.
    pub fn of(&self, transition: TransitionId) -> TransitionStats {
        self.per_transition
            .get(&transition)
            .cloned()
            .unwrap_or_default()
    }

    /// How many firings of `transition` have completed.
    pub fn fired(&self, transition: TransitionId) -> u64 {
        self.per_transition
            .get(&transition)
            .map_or(0, |stats| stats.fired)
    }

    /// The error of `transition`'s last firing, if it failed.
    pub fn last_failure(&self, transition: TransitionId) -> Option<&str> {
        self.per_transition
            .get(&transition)
            .and_then(|stats| stats.last_failure.as_deref())
    }

    /// The net's last landing seen, of any of its transitions: what the
    /// status line tells of it, its note.
    pub fn last_landing(&self) -> Option<&Landing> {
        self.last_landing.as_ref()
    }

    /// The [`Epoch`] of the net these numbers are about, once the mirror
    /// has run.
    pub fn epoch(&self) -> Option<Epoch> {
        self.epoch
    }
}

/// Adds the selection, the inspector switch and the firing statistics to
/// the mirror. Called from [`MirrorPlugin`](crate::MirrorPlugin).
pub(crate) fn build(app: &mut App) {
    app.init_resource::<Selection>()
        .init_resource::<Inspector>()
        .init_resource::<FiringStats>()
        .init_resource::<ClosedGroups>()
        .add_message::<CanvasClick>();
}

/// Counts completed firings and keeps the last landing and the last failure
/// of each transition, and the net's last landing, starting afresh
/// whenever the net is a different one. A failure is kept once no token its
/// firing took is still on its way in on the canvas.
pub(crate) fn track_firings(
    net: NetReader,
    mut stats: ResMut<FiringStats>,
    mut events: MessageReader<PetritypeEvent>,
    departing: Query<(&Departing, Option<&TakenBy>), Without<InPane>>,
) {
    let epoch = net.view().epoch();
    if stats.epoch != Some(epoch) {
        stats.epoch = Some(epoch);
        stats.per_transition.clear();
        stats.held.clear();
        stats.last_landing = None;
    }
    let stats = &mut *stats;
    for PetritypeEvent(event) in events.read() {
        match event {
            NetEvent::Landed {
                firing,
                transition,
                note,
                ..
            } => {
                let landing = Landing {
                    firing: *firing,
                    transition: *transition,
                    note: note.clone(),
                };
                let entry = stats.per_transition.entry(*transition).or_default();
                entry.fired += 1;
                entry.last_failure = None;
                entry.last_landing = Some(landing.clone());
                stats.last_landing = Some(landing);
            }
            // A firing a reset or a load cancelled is no failure of the
            // net's own.
            NetEvent::Failed {
                firing,
                transition,
                kind,
                error,
                ..
            } if *kind != FailureKind::Cancelled => {
                stats.held.push((*firing, *transition, error.clone()));
            }
            _ => {}
        }
    }
    let per_transition = &mut stats.per_transition;
    stats.held.retain(|(firing, transition, error)| {
        if run::absorbing(departing.iter(), &[(*firing, *transition)]) {
            return true;
        }
        per_transition.entry(*transition).or_default().last_failure = Some(error.clone());
        false
    });
}

/// Forgets the selection when the net it pointed into is gone: a reset
/// replaces the net, and ids from the old one may name something else in
/// the new one.
pub(crate) fn forget_stale_selection(
    net: NetReader,
    mut selection: ResMut<Selection>,
    mut seen: Local<Option<Epoch>>,
) {
    let key = net.view().epoch();
    if seen.is_some_and(|old| old != key) {
        selection.set_if_neq(Selection::None);
    }
    *seen = Some(key);
}

/// Clears a selection of something the view no longer shows, which is what
/// a [`ViewFilter`](crate::ViewFilter) change does to the nodes it hides.
/// A node hidden in a closed group's box is still shown, by the box, and
/// stays selected (DESIGN §3.13): closing a group leaves the selection, and
/// a side panel following a subnet place in it, as they were.
pub(crate) fn forget_hidden_selection(
    index: Res<ViewIndex>,
    layout: Res<LayoutRes>,
    mut selection: ResMut<Selection>,
) {
    if index.epoch().is_none() {
        return;
    }
    let boxed = |node: LayoutNode| layout.hidden_in(node).is_some();
    let shown = match &*selection {
        Selection::None => true,
        // A place with no home node is still shown by its ghosts.
        Selection::Place(place) => {
            index.places.contains_key(place)
                || index.ghosts.keys().any(|k| k.0 == *place)
                || index.group_ghosts.keys().any(|k| k.0 == *place)
                || boxed(LayoutNode::Place(*place))
        }
        Selection::Transition(transition) => {
            index.transitions.contains_key(transition) || boxed(LayoutNode::Transition(*transition))
        }
        Selection::Token { place, .. } => {
            index.places.contains_key(place) || boxed(LayoutNode::Place(*place))
        }
        // A group is shown while it is drawn, open or closed.
        Selection::Group(group) => index.by_group.contains_key(group),
    };
    if !shown {
        *selection = Selection::None;
    }
}

/// Refuses a selected token the [`TokenFilter`] hides, clearing it: a click
/// cannot pick one (it is not drawn), and a token that becomes hidden while
/// selected is deselected, so that the inspector never shows a hidden
/// token. A selected token that is gone stays selected, as it always has,
/// and the inspector says it is gone.
pub(crate) fn refuse_filtered_selection(
    net: NetReader,
    filter: Res<TokenFilter>,
    mut selection: ResMut<Selection>,
) {
    let Selection::Token { place, token } = *selection else {
        return;
    };
    if !filter.is_active() {
        return;
    }
    let net = net.view();
    if net.label(place, token).is_some() && !net.matches(&filter.effective(), place, token) {
        *selection = Selection::None;
    }
}

/// Turns each [`CanvasClick`] into a [`Selection`], and opens the
/// inspector when the click picked something. A token the token filter
/// hides is not there to pick, nor is a live token while the drawing
/// follows the history: a history disc that stands for a token
/// ([`HistoryToken`]) is picked in its place, as that token, and a plain
/// disc is not, a click there picking the place. A click selects and never
/// fires, the history shown or not.
///
/// A second click on the same token that holds nets within
/// [`DOUBLE_CLICK`] is a double-click, which descends into it, as `Enter`
/// does (DESIGN §3.5); so is one on the same subnet place, which descends
/// into its subnet (DESIGN §3.12). One on the same group, its open frame's
/// title or its closed box, opens or closes it, as `O` does (DESIGN §3.13).
/// While the history is on and the drawing follows it, a double-click on a
/// history disc opens the net its token held at the moment shown, across a
/// drain and refill, and one on a subnet place opens its subnet, each as it
/// stood then, drawn from what the history kept of it whatever has become
/// of it since: alive where it was, alive elsewhere, or gone; a net the
/// history kept nothing of, one that never did anything, opens live where
/// the canvas's net holds it, and otherwise the status line says why not
/// (DESIGN §3.14).
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn select_at(
    mut clicks: MessageReader<CanvasClick>,
    layout: Res<LayoutRes>,
    time: Res<Time>,
    mut selection: ResMut<Selection>,
    mut inspector: ResMut<Inspector>,
    mut inner: InnerNetsMut,
    mut closed: ResMut<ClosedGroups>,
    mut last: Local<Option<(Duration, Selection)>>,
    tokens: Query<
        (&TokenView, &Transform, Has<CountShown>),
        (
            Without<TokenOverflow>,
            Without<FilteredOut>,
            Without<HiddenForHistory>,
            Without<InPane>,
        ),
    >,
    transitions: Query<(&TransitionView, &Transform), Without<InPane>>,
    places: Query<(&PlaceView, &Transform), Without<InPane>>,
    ghosts: Query<(&GhostView, &Transform), Without<InPane>>,
    (discs, histories, activities, source, cells): (
        Query<(&HistoryDisc, &HistoryToken, &Transform), Without<InPane>>,
        Option<Res<Histories>>,
        Option<Res<Activities>>,
        DrawingSource,
        Query<(&ReachCellView, &Transform), Without<InPane>>,
    ),
) {
    let held_by = activities
        .as_deref()
        .and_then(Activities::canvas_name)
        .and_then(|name| histories.as_deref()?.get(name.as_deref()));
    for click in clicks.read() {
        let on_cell = pick_cell(
            &layout,
            click.world,
            cells
                .iter()
                .map(|(cell, at)| (cell, at.translation.truncate())),
        );
        let picked = match on_cell {
            Some(cell) => Selection::Place(cell.place),
            None => pick(
                &layout,
                click.world,
                tokens
                    .iter()
                    .map(|(view, at, counted)| {
                        (view.place, view.id, at.translation.truncate(), counted)
                    })
                    .chain(discs.iter().map(|(disc, named, at)| {
                        (disc.place, named.token, at.translation.truncate(), false)
                    })),
                transitions
                    .iter()
                    .map(|(view, at)| (view.id, at.translation.truncate())),
                places
                    .iter()
                    .map(|(view, at)| (view.id, at.translation.truncate())),
                ghosts
                    .iter()
                    .map(|(view, at)| (view.place, at.translation.truncate())),
            ),
        };
        selection.set_if_neq(picked.clone());
        if picked != Selection::None && !inspector.open {
            inspector.open = true;
        }
        let now = time.elapsed();
        let double = last.as_ref().is_some_and(|(at, before)| {
            *before == picked && now.saturating_sub(*at) <= DOUBLE_CLICK
        });
        *last = Some((now, picked.clone()));
        if let (true, Selection::Group(group)) = (double, &picked) {
            closed.toggle(group);
            *last = None;
            continue;
        }
        let (true, Some(mut inner)) = (double, inner.get()) else {
            continue;
        };
        let disc = |place: PlaceId, token: TokenId| {
            discs
                .iter()
                .any(|(disc, named, _)| disc.place == place && named.token == token)
        };
        // While the history is on, the net as it stood at the moment shown.
        if let (Some(histories), true) = (histories.as_deref(), source.descends_from_history()) {
            let held = match picked {
                Selection::Token { place, token } if disc(place, token) => {
                    Some((place, Some(token)))
                }
                Selection::Place(place) if inner.as_ref().canvas().subnet(place).is_some() => {
                    Some((place, None))
                }
                _ => None,
            };
            if let Some((place, token)) = held {
                crate::histories::descend_from_history(
                    &mut inner, histories, held_by, place, token,
                );
                *last = None;
            }
            continue;
        }
        match picked {
            Selection::Token { place, token }
                if inner.as_ref().canvas().inner_count(place, token).is_some() =>
            {
                // The first of its nets, as `Enter` takes.
                inner.descend(place, token, 0);
                *last = None;
            }
            Selection::Place(place) if inner.as_ref().canvas().subnet(place).is_some() => {
                inner.descend_subnet(place);
                *last = None;
            }
            _ => {}
        }
    }
}

/// What is at `world`: the drawn token whose drawing it is on, else a
/// transition whose box contains it, else a place whose circle does, each
/// by its own radius (a port's circle in its subnet place's box is
/// smaller), else the place a ghost whose circle does is a ghost of, else a
/// subnet place whose box does, else a group: a closed one whose box
/// contains it, or an open one whose title does (DESIGN §3.13). Tokens come
/// first because they sit on top of their places; a box comes last, so
/// that a port's circle in it wins over it, and so does anything else
/// drawn over it (DESIGN §3.12). The groups are read from the layout, whose
/// boxes and titles nothing else is drawn over.
///
/// Each token is given as its place, its id, its centre and whether its
/// badge is drawn ([`CountShown`]). A token's drawing is its disc, with
/// the ring round one that holds nets, all within one unit of its radius,
/// and its badge when that is drawn ([`badge_disc`], with its outline).
/// Where the drawings of two tokens both hold `world`, the token whose
/// centre is nearer wins.
///
/// The hover tooltip and the click share this, so what the tooltip
/// describes is what a click selects.
pub(crate) fn pick(
    layout: &Layout,
    world: Vec2,
    tokens: impl IntoIterator<Item = (PlaceId, TokenId, Vec2, bool)>,
    transitions: impl IntoIterator<Item = (TransitionId, Vec2)>,
    places: impl IntoIterator<Item = (PlaceId, Vec2)>,
    ghosts: impl IntoIterator<Item = (PlaceId, Vec2)>,
) -> Selection {
    let reach = layout.token_radius + 1.0;
    let (corner, badge) = badge_disc(layout);
    let on_badge = |at: Vec2| (at + corner).distance(world) <= badge + BADGE_OUTLINE;
    let token = tokens
        .into_iter()
        .filter(|&(_, _, at, counted)| at.distance(world) <= reach || (counted && on_badge(at)))
        .map(|(place, token, at, _)| (place, token, at.distance(world)))
        .min_by(|a, b| a.2.total_cmp(&b.2));
    if let Some((place, token, _)) = token {
        return Selection::Token { place, token };
    }

    let half = layout.transition_size.to_bevy() / 2.0;
    for (transition, at) in transitions {
        let offset = (world - at).abs();
        if offset.x <= half.x && offset.y <= half.y {
            return Selection::Transition(transition);
        }
    }

    let places: Vec<(PlaceId, Vec2)> = places.into_iter().collect();
    for &(place, at) in &places {
        if layout
            .radius_of_place(place)
            .is_some_and(|radius| at.distance(world) <= radius)
        {
            return Selection::Place(place);
        }
    }
    for (place, at) in ghosts {
        if at.distance(world) <= layout.ghost_radius {
            return Selection::Place(place);
        }
    }
    for &(place, at) in &places {
        if let Some(drawn) = layout.subnet_box(place) {
            let half = drawn.size.to_bevy() / 2.0;
            let offset = (world - at).abs();
            if offset.x <= half.x && offset.y <= half.y {
                return Selection::Place(place);
            }
        }
    }
    for group in layout.group_names() {
        let room = match (layout.group_box(group), layout.group_bounds(group)) {
            (Some(drawn), _) => drawn.bounds().to_bevy(),
            (None, Some(frame)) => title_room(frame.to_bevy(), group),
            (None, None) => continue,
        };
        if room.contains(world) {
            return Selection::Group(group.to_string());
        }
    }
    Selection::None
}

/// The cell of a place that holds nets whose circle holds `world`, each by
/// its own radius (DESIGN §3.16), given with its centre: a click there
/// selects the place that holds it, as a click on a ghost selects its
/// place, and the tooltip names it. Asked before [`pick`], since nothing is
/// drawn over a cell, and a port's cells lie in its subnet place's box,
/// which they win over as the port's circle does.
pub(crate) fn pick_cell<'a>(
    layout: &Layout,
    world: Vec2,
    cells: impl IntoIterator<Item = (&'a ReachCellView, Vec2)>,
) -> Option<&'a ReachCellView> {
    cells
        .into_iter()
        .find(|(cell, at)| at.distance(world) <= crate::render::cell_radius(layout, cell))
        .map(|(cell, _)| cell)
}

/// The height of an open group's title, from the top of its frame: the
/// title starts 8 below it, in 18-unit type.
const TITLE_HEIGHT: f32 = 30.0;
/// How wide one character of a group's title is taken to be, for the room
/// a click on it lands in.
const TITLE_CHAR_WIDTH: f32 = 11.0;

/// Where a click on the title of the open group `group`, framed by
/// `frame`, lands: along the frame's top, from its left edge to past the
/// title's end, within the frame.
pub(crate) fn title_room(frame: Rect, group: &str) -> Rect {
    let width = 24.0 + group.chars().count() as f32 * TITLE_CHAR_WIDTH;
    Rect::new(
        frame.min.x,
        frame.max.y - TITLE_HEIGHT.min(frame.height()),
        (frame.min.x + width).min(frame.max.x),
        frame.max.y,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ghost_picks_the_place_it_is_a_ghost_of() {
        let layout = Layout::default();
        let place = PlaceId::new(3);
        let at = Vec2::new(100.0, 50.0);
        let none = || std::iter::empty::<(PlaceId, Vec2)>();
        let picked = pick(
            &layout,
            at + Vec2::new(layout.ghost_radius - 1.0, 0.0),
            std::iter::empty(),
            std::iter::empty(),
            none(),
            [(place, at)],
        );
        assert_eq!(picked, Selection::Place(place));
        let missed = pick(
            &layout,
            at + Vec2::new(layout.ghost_radius + 1.0, 0.0),
            std::iter::empty(),
            std::iter::empty(),
            none(),
            [(place, at)],
        );
        assert_eq!(missed, Selection::None);
    }

    #[test]
    fn a_click_on_a_shown_badge_picks_its_token_and_where_two_drawings_meet_the_nearer_centre_wins()
    {
        use crate::convert::ToBevy;
        let layout = Layout::default();
        let place = PlaceId::new(0);
        let (a, b) = (TokenId::new(1), TokenId::new(2));
        // `a` at the place's centre, `b` beside it at its top-right, under
        // `a`'s badge.
        let a_at = Vec2::ZERO;
        let b_at = layout.token_offset(2).expect("a slot").to_bevy();
        let (corner, radius) = badge_disc(&layout);
        assert!((a_at + corner).distance(b_at) < radius, "under the badge");
        let pick_at = |world: Vec2, counted: bool| {
            pick(
                &layout,
                world,
                [(place, a, a_at, counted), (place, b, b_at, false)],
                std::iter::empty(),
                std::iter::empty(),
                std::iter::empty(),
            )
        };
        let token = |token| Selection::Token { place, token };
        // On the badge, past `a`'s disc and clear of `b`'s.
        let lone = a_at + corner + Vec2::new(-0.5, 1.0).normalize() * radius * 0.8;
        assert!(lone.distance(a_at) > layout.token_radius + 1.0);
        assert!(lone.distance(b_at) > layout.token_radius + 1.0);
        assert_eq!(pick_at(lone, true), token(a), "the badge is a's");
        assert_eq!(pick_at(lone, false), Selection::None, "no badge, nothing");
        // On the badge's outline, and just past it.
        let rim = |scale: f32| {
            a_at + corner + Vec2::new(-1.0, 1.0).normalize() * (radius + BADGE_OUTLINE) * scale
        };
        assert_eq!(pick_at(rim(0.999), true), token(a));
        assert_eq!(pick_at(rim(1.05), true), Selection::None);
        // Where the badge covers `b`, `b`'s centre is the nearer.
        assert_eq!(pick_at(b_at, true), token(b));
        assert_eq!(pick_at(a_at, true), token(a));
    }

    #[test]
    fn a_ports_circle_is_picked_over_its_box_and_the_box_elsewhere_in_it() {
        // `levels`, whose `Level 1` has the ports `Lobby` and `Exit Hall`.
        let net = crate::levels_net::build_levels().expect("the levels build");
        let door = net.place_named("Door").expect("the door");
        let level_1 = net.place_named("Level 1").expect("level 1");
        let port = |name: &str| {
            net.port_ref::<crate::levels_net::Hero>(level_1, name)
                .expect("a port")
                .id()
        };
        let (lobby, exit) = (port("Lobby"), port("Exit Hall"));
        let mut layout = Layout::default();
        layout.compute(&net);
        let at = |place: PlaceId| layout.position_of_place(place).expect("placed").to_bevy();
        let places: Vec<(PlaceId, Vec2)> = net.places().map(|(id, _)| (id, at(id))).collect();
        let pick_at = |world: Vec2| {
            pick(
                &layout,
                world,
                std::iter::empty(),
                std::iter::empty(),
                places.iter().copied(),
                std::iter::empty(),
            )
        };
        let drawn = layout.subnet_box(level_1).expect("a box").clone();
        // On a port's circle: the port, though the box is under it too.
        for port in [lobby, exit] {
            let circle = at(port);
            assert!(drawn.bounds().contains(circle.to_array().into()));
            assert_eq!(pick_at(circle), Selection::Place(port));
            let edge = circle + Vec2::new(layout.port_radius - 1.0, 0.0);
            assert_eq!(pick_at(edge), Selection::Place(port), "by its own radius");
        }
        // On the box's title, away from the circles: the subnet place.
        let title = drawn.title.center().to_bevy();
        assert_eq!(pick_at(title), Selection::Place(level_1));
        // Just outside the box: nothing.
        let outside_box = drawn.centre.to_bevy() + Vec2::new(drawn.size.x / 2.0 + 2.0, 0.0);
        assert_eq!(pick_at(outside_box), Selection::None);
        // A place is still picked within its own radius.
        assert_eq!(pick_at(at(door)), Selection::Place(door));
    }

    #[test]
    fn a_closed_box_and_an_open_frames_title_pick_their_group_and_the_rest_of_the_frame_does_not() {
        use petritype::{Lent, NetBuilder, TakeArc};
        // `Trail -Hike-> Summit` in `Walk`, open; `Pack -Eat-> Eaten` in
        // `Eat`, closed.
        let mut b = NetBuilder::new();
        let walk = b.group("Walk");
        let eat = b.group("Eat");
        let trail = b.place::<u32>("Trail");
        let summit = b.place::<u32>("Summit");
        let pack = b.place::<u32>("Pack");
        let eaten = b.place::<u32>("Eaten");
        b.in_group(walk, trail);
        b.in_group(walk, summit);
        b.in_group(eat, pack);
        b.in_group(eat, eaten);
        b.transition(
            "Hike",
            (TakeArc::new(trail).named("n"),),
            (summit.named("summit").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        )
        .group(walk);
        b.transition(
            "Eat",
            (TakeArc::new(pack).named("n"),),
            (eaten.named("eaten").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        )
        .group(eat);
        let net = b.build().expect("the net builds");
        let mut layout = Layout::default().with_closed(["Eat"]);
        layout.compute(&net);
        let pick_at = |world: Vec2| {
            pick(
                &layout,
                world,
                std::iter::empty(),
                std::iter::empty(),
                std::iter::empty(),
                std::iter::empty(),
            )
        };
        let drawn = layout.group_box("Eat").expect("a box");
        assert_eq!(
            pick_at(drawn.centre.to_bevy()),
            Selection::Group("Eat".into())
        );
        let frame = layout.group_bounds("Walk").expect("a frame").to_bevy();
        let title = Vec2::new(frame.min.x + 20.0, frame.max.y - 12.0);
        assert_eq!(pick_at(title), Selection::Group("Walk".into()));
        assert!(title_room(frame, "Walk").contains(title));
        // Inside the frame, below its title: nothing.
        let below = Vec2::new(frame.max.x - 5.0, frame.min.y + 5.0);
        assert_eq!(pick_at(below), Selection::None);
        // A node drawn wins over its frame.
        let trail_at = layout.position_of_place(trail.id()).unwrap().to_bevy();
        let picked = pick(
            &layout,
            trail_at,
            std::iter::empty(),
            std::iter::empty(),
            [(trail.id(), trail_at)],
            std::iter::empty(),
        );
        assert_eq!(picked, Selection::Place(trail.id()));
    }
}
