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
use petritype::{Event as NetEvent, PlaceId, TokenId, TransitionId};
use petritype_layout::Layout;

use crate::convert::ToBevy;
use crate::filter::TokenFilter;
use crate::history_view::HiddenForHistory;
use crate::inner_nets::InnerNetsMut;
use crate::mirror::{LayoutRes, PetritypeEvent};
use crate::reader::{Epoch, NetReader};
use crate::view::{
    FilteredOut, GhostView, InPane, PlaceView, TokenOverflow, TokenView, TransitionView, ViewIndex,
};

/// How soon a second click on the same token must follow the first to be a
/// double-click, which descends into a token that holds nets.
pub const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// What the inspector is showing: nothing in particular, or one place,
/// transition or token.
///
/// A click on a node sets it; a click on empty canvas, or `Escape`, clears
/// it. It is cleared too when the net is replaced (a reset) or its topology
/// changes, because ids from one net mean nothing in another. A selected
/// token that is consumed stays selected, and the inspector says it is gone.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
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
    /// How many firings of it completed: one per `Fired` (a sequential
    /// firing) or `Distributed` (a staged one, which is how this app fires).
    pub fired: u64,
    /// The error of its last firing, if that firing failed. A later
    /// successful firing clears it.
    pub last_failure: Option<String>,
}

/// Per-transition firing counts and last failures, kept from the
/// [`PetritypeEvent`]s.
///
/// Starts empty for each net: when the net is replaced, by a reset or
/// otherwise, everything recorded about the old one is forgotten.
#[derive(Resource, Debug, Default)]
pub struct FiringStats {
    /// The net these numbers are about.
    epoch: Option<Epoch>,
    per_transition: HashMap<TransitionId, TransitionStats>,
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
        .add_message::<CanvasClick>();
}

/// Counts completed firings and keeps the last failure of each transition,
/// starting afresh whenever the net is a different one.
pub(crate) fn track_firings(
    net: NetReader,
    mut stats: ResMut<FiringStats>,
    mut events: MessageReader<PetritypeEvent>,
) {
    let epoch = net.view().epoch();
    if stats.epoch != Some(epoch) {
        stats.epoch = Some(epoch);
        stats.per_transition.clear();
    }
    for PetritypeEvent(event) in events.read() {
        match event {
            NetEvent::Fired { transition, .. } | NetEvent::Distributed { transition, .. } => {
                let entry = stats.per_transition.entry(*transition).or_default();
                entry.fired += 1;
                entry.last_failure = None;
            }
            NetEvent::Failed {
                transition, error, ..
            } => {
                let entry = stats.per_transition.entry(*transition).or_default();
                entry.last_failure = Some(error.clone());
            }
            _ => {}
        }
    }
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
pub(crate) fn forget_hidden_selection(index: Res<ViewIndex>, mut selection: ResMut<Selection>) {
    if index.epoch().is_none() {
        return;
    }
    let shown = match *selection {
        Selection::None => true,
        // A place with no home node is still shown by its ghosts.
        Selection::Place(place) => {
            index.places.contains_key(&place) || index.ghosts.keys().any(|k| k.0 == place)
        }
        Selection::Transition(transition) => index.transitions.contains_key(&transition),
        Selection::Token { place, .. } => index.places.contains_key(&place),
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
/// follows the history: a click there picks the place. A click selects and
/// never fires, the history shown or not.
///
/// A second click on the same token that holds nets within
/// [`DOUBLE_CLICK`] is a double-click, which descends into it, as `Enter`
/// does (DESIGN §3.5).
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn select_at(
    mut clicks: MessageReader<CanvasClick>,
    layout: Res<LayoutRes>,
    time: Res<Time>,
    mut selection: ResMut<Selection>,
    mut inspector: ResMut<Inspector>,
    mut inner: InnerNetsMut,
    mut last: Local<Option<(Duration, Selection)>>,
    tokens: Query<
        (&TokenView, &Transform),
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
) {
    for click in clicks.read() {
        let picked = pick(
            &layout,
            click.world,
            tokens
                .iter()
                .map(|(view, at)| (view.place, view.id, at.translation.truncate())),
            transitions
                .iter()
                .map(|(view, at)| (view.id, at.translation.truncate())),
            places
                .iter()
                .map(|(view, at)| (view.id, at.translation.truncate())),
            ghosts
                .iter()
                .map(|(view, at)| (view.place, at.translation.truncate())),
        );
        selection.set_if_neq(picked);
        if picked != Selection::None && !inspector.open {
            inspector.open = true;
        }
        let now = time.elapsed();
        let double = last
            .is_some_and(|(at, before)| before == picked && now.saturating_sub(at) <= DOUBLE_CLICK);
        *last = Some((now, picked));
        if let (true, Selection::Token { place, token }, Some(mut inner)) =
            (double, picked, inner.get())
            && inner.as_ref().canvas().inner_count(place, token).is_some()
        {
            // The first of its nets, as `Enter` takes.
            inner.descend(place, token, 0);
            *last = None;
        }
    }
}

/// What is at `world`: the nearest drawn token within reach, else a
/// transition whose box contains it, else a place whose circle does, else
/// the place a ghost whose circle does is a ghost of. Tokens come first
/// because they sit on top of their places.
///
/// The hover tooltip and the click share this, so what the tooltip
/// describes is what a click selects.
pub(crate) fn pick(
    layout: &Layout,
    world: Vec2,
    tokens: impl IntoIterator<Item = (PlaceId, TokenId, Vec2)>,
    transitions: impl IntoIterator<Item = (TransitionId, Vec2)>,
    places: impl IntoIterator<Item = (PlaceId, Vec2)>,
    ghosts: impl IntoIterator<Item = (PlaceId, Vec2)>,
) -> Selection {
    let reach = layout.token_radius + 1.0;
    let token = tokens
        .into_iter()
        .map(|(place, token, at)| (place, token, at.distance(world)))
        .filter(|(_, _, distance)| *distance <= reach)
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

    for (place, at) in places {
        if at.distance(world) <= layout.place_radius {
            return Selection::Place(place);
        }
    }
    for (place, at) in ghosts {
        if at.distance(world) <= layout.ghost_radius {
            return Selection::Place(place);
        }
    }
    Selection::None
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
}
