//! Panes: an inner view drawn beside the canvas, headless (DESIGN §3.5).
//!
//! A pane is a root entity carrying [`Pane`]: the inner view it draws, and
//! its own index, layout and dirty places, as the canvas has its
//! [`ViewIndex`], [`Layout`] and dirty places as resources. The side panel
//! has one and every inner window has one. Its drawing's entities are the
//! root's children, marked [`InPane`], and the root sits far from the
//! canvas and from every other pane ([`PANE_SPACING`] apart), so that the
//! camera looking at one sees nothing else.
//!
//! The systems here keep each pane's entities equal to its view's mirror as
//! the canvas's are kept equal to the net shown: rebuilt when the view's
//! epoch moves, its events applied as they come, tokens laid out and
//! transitions styled. A pane reads its view's events in the frame they
//! were applied without draining them, since the canvas and several panes
//! may draw one view. What is drawn (meshes, text, gizmos, cameras) is
//! `pane_render`'s, under `RenderPlugin`.
//!
//! The outer firings that touch a view are noted here too, for whatever
//! shows it: [`OuterNotes`] keeps `outer: Alight Central` for a moment, and
//! the inner places they touched carry an [`OuterFlash`] on the canvas, if
//! it shows the view, and in every pane that does.

use std::collections::HashMap;
use std::time::Duration;

use bevy::prelude::*;
use petritype::PlaceId;
use petritype_layout::Layout;

use crate::arcs::ghost_gap;
use crate::groups::{ClosedGroups, GroupsAtStart, shown_net};
use crate::inner_nets::{InnerNets, Inners};
use crate::marked::Said;
use crate::mirror::{
    Apply, DirtyPlaces, SlottedTokens, StaleLabel, TakenDiscs, ends_one_of, launched_in, light_up,
    place_tokens, refresh_label, spawn_view, transition_state,
};
use crate::reader::Epoch;
use crate::remote::{InnerStatus, InnerViewId};
use crate::run::{Pace, RunMode};
use crate::view::{
    Flash, HeldMark, InPane, PlaceView, TokenView, TransitionView, Tween, ViewFilter, ViewIndex,
};
use crate::waiting::Ready;

/// How far apart the panes' drawings sit in the world, and the canvas's
/// from the first: far beyond any net's extent, so that each pane's camera
/// sees its own drawing alone.
pub const PANE_SPACING: f32 = 100_000.0;
/// How long the status line of a presentation names the outer firing that
/// touched the inner net it shows.
pub const OUTER_NOTE_DURATION: Duration = Duration::from_secs(3);
/// How long an inner place an outer firing touched flashes.
pub const OUTER_FLASH_DURATION: Duration = Duration::from_millis(1200);

/// A drawing of an inner view beside the canvas: the side panel's or an
/// inner window's (DESIGN §3.5). Its entities are its root's children,
/// marked [`InPane`].
#[derive(Component, Debug)]
pub struct Pane {
    /// The inner view drawn, if any.
    view: Option<InnerViewId>,
    /// Which entity stands for which part of the view's net.
    index: ViewIndex,
    /// The pane's own layout of that net: the defaults, with the ghost gap
    /// an arc to a ghost needs ([`ghost_gap`]), the groups the net
    /// declares, those of [`closed`](Pane::closed_groups) each a box and
    /// the rest in their frames (DESIGN §3.13), and no filter.
    layout: Layout,
    /// The groups the pane draws closed, its own.
    closed: ClosedGroups,
    /// The places whose tokens must be laid out again.
    dirty: DirtyPlaces,
    /// The view and the epoch the drawing was built from.
    built: Option<(InnerViewId, Epoch)>,
    /// Which place in the world it has.
    slot: u32,
}

impl Pane {
    /// A pane in world slot `slot`, drawing `view`.
    fn new(slot: u32, view: Option<InnerViewId>) -> Self {
        let mut layout = Layout::default();
        layout.ghost_gap = ghost_gap();
        Self {
            view,
            index: ViewIndex::default(),
            layout,
            closed: ClosedGroups::default(),
            dirty: DirtyPlaces::default(),
            built: None,
            slot,
        }
    }

    /// The inner view it draws, if any.
    pub fn view(&self) -> Option<InnerViewId> {
        self.view
    }

    /// The inner view its drawing is built from, once it is.
    pub fn built(&self) -> Option<InnerViewId> {
        self.built.map(|(view, _)| view)
    }

    /// Which entity stands for which part of the view's net.
    pub fn index(&self) -> &ViewIndex {
        &self.index
    }

    /// Its layout of the view's net.
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The groups it draws closed (DESIGN §3.13): its own, apart from the
    /// canvas's and every other pane's. Every group of a view it starts
    /// showing is closed, unless [`GroupsAtStart`] says otherwise.
    pub fn closed_groups(&self) -> &ClosedGroups {
        &self.closed
    }

    /// The same, to close or open its groups: the pane is laid out again in
    /// place in the next frame.
    pub fn closed_groups_mut(&mut self) -> &mut ClosedGroups {
        &mut self.closed
    }

    /// Where its drawing sits in the world: its root's translation, which
    /// the layout's positions are relative to.
    pub fn origin(&self) -> Vec2 {
        origin_of(self.slot)
    }

    /// Draws another view, or none; rebuilt in the next frame.
    pub(crate) fn show(&mut self, view: Option<InnerViewId>) {
        self.view = view;
    }
}

/// Where the pane in world slot `slot` sits: below the canvas, a spacing
/// per slot to the right.
fn origin_of(slot: u32) -> Vec2 {
    Vec2::new(PANE_SPACING * (slot as f32 + 1.0), -PANE_SPACING)
}

/// The world slots handed out so far.
#[derive(Resource, Debug, Default)]
pub(crate) struct PaneSlots(u32);

/// Spawns the root of a pane drawing `view`, in a world slot of its own.
pub(crate) fn spawn_pane(
    commands: &mut Commands,
    slots: &mut PaneSlots,
    view: Option<InnerViewId>,
    name: &str,
) -> Entity {
    let slot = slots.0;
    slots.0 += 1;
    commands
        .spawn((
            Pane::new(slot, view),
            Transform::from_translation(origin_of(slot).extend(0.0)),
            Visibility::default(),
            Name::new(name.to_string()),
        ))
        .id()
}

/// A place an outer firing touched, flashing in the theme's firing colour
/// until its timer runs out (DESIGN §3.5).
#[derive(Component, Debug)]
pub struct OuterFlash(
    /// The countdown, ticked with `Time::delta`.
    pub Timer,
);

impl Default for OuterFlash {
    fn default() -> Self {
        Self(Timer::new(OUTER_FLASH_DURATION, TimerMode::Once))
    }
}

/// The outer firings that touched the inner views lately, for the status
/// lines of whatever shows them: each view's last touch, named for
/// [`OUTER_NOTE_DURATION`].
///
/// It keeps two more notes, of no inner view, on the canvas's status line
/// for as long: the answer to the last press of a control the net did
/// nothing for or refused, or whose firing failed, with the control's label
/// (`Change: Change is not enabled: no binding`, DESIGN §3.11), and the
/// last launch a net refused under Fire, Step, Repeat Fire or Activate
/// whatever it would launch (DESIGN §5). A refusal of a net in process
/// that says why a transition cannot launch is composed from its fields,
/// with the library's words on the hover ([`Said`]); any other is in the
/// words it came in.
#[derive(Resource, Debug, Default)]
pub struct OuterNotes {
    notes: HashMap<InnerViewId, OuterNote>,
    /// The last press's note, while it lasts.
    press: Option<TimedNote>,
    /// The last refused launch's note, while it lasts.
    launch: Option<TimedNote>,
}

/// A note of the canvas's status line, while it lasts.
#[derive(Debug, Clone)]
struct TimedNote {
    /// What it says.
    said: Said,
    /// Its line as text.
    text: String,
    /// How long it is said still.
    left: Timer,
}

impl TimedNote {
    fn new(said: Said) -> Self {
        TimedNote {
            text: said.line.text(),
            said,
            left: Timer::new(OUTER_NOTE_DURATION, TimerMode::Once),
        }
    }

    /// The note, unless its time is up.
    fn lasting(note: &Option<TimedNote>) -> Option<&TimedNote> {
        note.as_ref().filter(|note| !note.left.is_finished())
    }
}

/// One view's last outer touch, while it lasts.
#[derive(Debug, Clone)]
struct OuterNote {
    /// The outer transition, or `None` for a change from outside a firing.
    transition: Option<String>,
    /// The touch's stamp, so that a new one is told from it.
    stamp: u64,
    /// How long it is named still.
    left: Timer,
}

impl OuterNotes {
    /// Whether a note still runs: one of them goes when its time is up.
    pub(crate) fn is_running(&self) -> bool {
        [&self.press, &self.launch]
            .into_iter()
            .any(|note| TimedNote::lasting(note).is_some())
            || self.notes.values().any(|note| !note.left.is_finished())
    }

    /// What a status line says of the last outer touch of `view`, while it
    /// lasts: `outer: Alight Central`, or `outer: from outside` for one no
    /// firing made.
    pub fn text(&self, view: InnerViewId) -> Option<String> {
        let note = self
            .notes
            .get(&view)
            .filter(|note| !note.left.is_finished())?;
        Some(match &note.transition {
            Some(transition) => format!("outer: {transition}"),
            None => "outer: from outside".to_string(),
        })
    }

    /// What the status line says of the last press of a control the net
    /// did nothing for or refused, for [`OUTER_NOTE_DURATION`] after it
    /// was answered: the control's label and the reason, `Change: Change
    /// is not enabled: no binding`.
    pub fn press_note(&self) -> Option<&str> {
        TimedNote::lasting(&self.press).map(|note| note.text.as_str())
    }

    /// The same, as the status line draws it.
    pub(crate) fn press_said(&self) -> Option<&Said> {
        TimedNote::lasting(&self.press).map(|note| &note.said)
    }

    /// Notes an answer to a press, replacing the last.
    pub(crate) fn note_press(&mut self, said: impl Into<Said>) {
        self.press = Some(TimedNote::new(said.into()));
    }

    /// What the status line says of the last launch a net refused whatever
    /// it would launch, for [`OUTER_NOTE_DURATION`] after it (`nothing
    /// launches until the function of firing 1 of Dry returns`).
    #[cfg(test)]
    pub(crate) fn launch_note(&self) -> Option<&str> {
        TimedNote::lasting(&self.launch).map(|note| note.text.as_str())
    }

    /// The same, as the status line draws it.
    pub(crate) fn launch_said(&self) -> Option<&Said> {
        TimedNote::lasting(&self.launch).map(|note| &note.said)
    }

    /// Notes a refused launch, replacing the last.
    pub(crate) fn note_launch(&mut self, said: impl Into<Said>) {
        self.launch = Some(TimedNote::new(said.into()));
    }
}

/// What a presentation of an inner view says on its status line: where
/// the view is, the outer firing that touched it while it is named, and
/// its firings, inner and outer (`transit > Depot/#1/cabin   outer: Board
/// Depot   fired: 3 inner | 5 outer   state: 9`); `syncing` before its
/// state is in, and why it went once it is gone. ASCII: `|` stands for the
/// `·` the bundled font does not have.
///
/// While the panes follow the history (`folds`, DESIGN §3.14), where the
/// view's net stands in its own log at the moment, `transit >
/// Depot/#1/cabin   history: net event 3`, with the caption's words when it had
/// not begun or has ended there; or, for a net the history kept nothing of,
/// that it is shown as it stands.
pub(crate) fn inner_status_line(
    inner: Inners,
    view: InnerViewId,
    notes: &OuterNotes,
    folds: Option<&crate::pane_history::PaneFolds>,
) -> String {
    let fold = folds.and_then(|folds| folds.of_view(view));
    let following = folds.is_some_and(crate::pane_history::PaneFolds::following);
    match inner.status(view) {
        None => String::new(),
        Some(InnerStatus::Gone(reason)) => reason,
        Some(InnerStatus::Opening) => {
            format!("{}   syncing", inner.breadcrumb(view).unwrap_or_default())
        }
        Some(InnerStatus::Live) if fold.is_some() || following => {
            let mut line = inner.breadcrumb(view).unwrap_or_default();
            match fold {
                Some(fold) => {
                    line.push_str("   history: ");
                    line.push_str(&fold.text);
                    if let Some(edge) = fold.edge {
                        line.push_str("   ");
                        line.push_str(edge);
                    }
                }
                None => {
                    line.push_str("   ");
                    line.push_str(crate::pane_history::NOTHING_KEPT_LIVE);
                }
            }
            line
        }
        Some(InnerStatus::Live) => {
            let mut line = inner.breadcrumb(view).unwrap_or_default();
            if let Some(note) = notes.text(view) {
                line.push_str("   ");
                line.push_str(&note);
            }
            let (own, outer) = inner.fired(view).unwrap_or_default();
            let version = inner.net_view(view).map_or(0, |net| net.version());
            line.push_str(&format!("   {}   state: {version}", fired_text(own, outer)));
            line
        }
    }
}

/// `fired: 3 inner | 5 outer`: an inner view's own firings, and the outer
/// firings that touched it since it opened.
pub(crate) fn fired_text(inner: u64, outer: u64) -> String {
    format!("fired: {inner} inner | {outer} outer")
}

/// Rebuilds a pane's drawing when the view it draws, that view's epoch, or
/// the groups the pane closes, are not the ones it was built from: every
/// child of its root despawned, the view's net laid out with the pane's own
/// layout and closed groups, and an entity spawned per place, transition,
/// arc, group and token drawn, as the canvas's `build_view` does. A view
/// the pane had not shown before starts with its groups as
/// [`GroupsAtStart`] says. A pane whose view is not live draws nothing.
pub(crate) fn build_panes(
    mut commands: Commands,
    inner: InnerNets,
    start: Res<GroupsAtStart>,
    mut panes: Query<(Entity, &mut Pane, Option<&Children>)>,
) {
    let Some(remote) = inner.get() else {
        return;
    };
    for (root, mut pane, children) in &mut panes {
        let wanted = pane
            .view
            .and_then(|id| remote.net_view(id).map(|net| (id, net.epoch())));
        // A pane with nothing to draw has no groups to close.
        if wanted == pane.built && (wanted.is_none() || pane.index.closed == *pane.closed.closed())
        {
            continue;
        }
        for child in children.into_iter().flatten() {
            commands.entity(*child).despawn();
        }
        let pane = &mut *pane;
        pane.index = ViewIndex::default();
        pane.dirty.0.clear();
        if let Some((id, epoch)) = wanted
            && let Some(net) = remote.net_view(id)
        {
            pane.closed
                .follow(shown_net(epoch, Some(id)), net.groups(), *start);
            pane.index = spawn_view(
                &mut commands,
                &net,
                &mut pane.layout,
                Layout::default().transition_size,
                &ViewFilter::All,
                pane.closed.closed(),
                Some(root),
            );
            pane.index.epoch = Some(epoch);
        }
        pane.built = wanted;
    }
}

/// Applies to every pane the events its view's net applied in this frame,
/// as the canvas's `mirror_events` does: tokens travel in and out, places
/// light up, a failure flashes. The tokens a firing sends out, when its
/// landing comes in the same frame as its launch (as an inner firing's
/// does), wait for its inputs to arrive, so that it plays as in, then out;
/// those a failure gives back always do, and it flashes when they are in.
/// Nothing is re-emitted as a
/// [`PetritypeEvent`](crate::PetritypeEvent): those are the canvas's.
#[allow(clippy::too_many_arguments)]
pub(crate) fn mirror_panes(
    mut commands: Commands,
    inner: InnerNets,
    mode: Res<RunMode>,
    pace: Res<Pace>,
    transforms: Query<(&'static Transform, Option<&'static Tween>)>,
    taken_discs: TakenDiscs,
    mut places: Query<&mut PlaceView>,
    mut panes: Query<(Entity, &mut Pane)>,
) {
    let Some(remote) = inner.get() else {
        return;
    };
    let tween = pace.tween_for(*mode);
    for (root, mut pane) in &mut panes {
        let Some((id, epoch)) = pane.built else {
            continue;
        };
        let Some(net) = remote.net_view(id) else {
            continue;
        };
        // Rebuilt next frame from the state these events led to.
        if net.epoch() != epoch {
            continue;
        }
        let events = remote.events(id);
        let touched = remote.touched(id);
        let inside = net.subnet_activity();
        if events.is_empty() && touched.is_empty() && inside.is_empty() {
            continue;
        }
        let pane = &mut *pane;
        for token in touched {
            if let Some(&entity) = pane.index.tokens.get(token) {
                commands.entity(entity).insert(StaleLabel);
            }
        }
        let mut apply = Apply {
            commands: &mut commands,
            index: &mut pane.index,
            dirty: &mut pane.dirty,
            layout: &pane.layout,
            view: &net,
            transforms: &transforms,
            highlights: Vec::new(),
            spawned: HashMap::new(),
            departed: HashMap::new(),
            taken_discs: &taken_discs,
            sent_in: Vec::new(),
            tween,
            hold: Duration::ZERO,
            root: Some(root),
        };
        let launched = launched_in(events);
        for event in events {
            apply.hold = if ends_one_of(event, &launched) {
                tween
            } else {
                Duration::ZERO
            };
            apply.event(event);
        }
        // What the subnets of a remote view's subnet places did.
        for activity in inside {
            apply.subnet_activity(activity);
        }
        let highlights = std::mem::take(&mut apply.highlights);
        light_up(&mut commands, &pane.index, &mut places, highlights);
    }
}

/// Re-reads the label and the inner count of every pane token its net
/// changed under it.
pub(crate) fn refresh_pane_labels(
    mut commands: Commands,
    inner: InnerNets,
    panes: Query<&Pane>,
    mut tokens: Query<(Entity, &mut TokenView, &InPane), With<StaleLabel>>,
) {
    let Some(remote) = inner.get() else {
        return;
    };
    for (entity, mut view, in_pane) in &mut tokens {
        let net = panes
            .get(in_pane.0)
            .ok()
            .and_then(|pane| pane.view)
            .and_then(|id| remote.net_view(id));
        match net {
            Some(net) => refresh_label(&mut commands, &net, entity, &mut view),
            None => {
                commands.entity(entity).remove::<StaleLabel>();
            }
        }
    }
}

/// Sends every token of every pane place whose contents changed to its
/// slot, as the canvas's `layout_tokens` does.
pub(crate) fn layout_pane_tokens(
    mut commands: Commands,
    inner: InnerNets,
    mode: Res<RunMode>,
    pace: Res<Pace>,
    mut panes: Query<&mut Pane>,
    mut tokens: SlottedTokens,
) {
    let Some(remote) = inner.get() else {
        return;
    };
    for mut pane in &mut panes {
        if pane.dirty.0.is_empty() {
            continue;
        }
        let places: Vec<PlaceId> = pane.dirty.0.drain().collect();
        let Some(net) = pane.built.and_then(|(id, _)| remote.net_view(id)) else {
            continue;
        };
        place_tokens(
            &mut commands,
            &net,
            &pane.layout,
            &pane.index,
            places,
            pace.tween_for(*mode),
            &mut tokens,
        );
    }
}

/// Works out how each pane transition is drawn, from its view's net: a
/// failure flash, in flight, its switch, whether it is enabled and not
/// launching, whether it is firable. The step a
/// pane's transition was chosen by is the canvas's to show.
pub(crate) fn derive_pane_states(
    inner: InnerNets,
    panes: Query<&Pane>,
    mut transitions: Query<(&mut TransitionView, Has<Flash>, &InPane)>,
) {
    let Some(remote) = inner.get() else {
        return;
    };
    let mut ready: HashMap<Entity, Ready> = HashMap::new();
    for (mut view, failed, in_pane) in &mut transitions {
        let Some(net) = panes
            .get(in_pane.0)
            .ok()
            .and_then(|pane| pane.built)
            .and_then(|(id, _)| remote.net_view(id))
        else {
            continue;
        };
        let ready = ready.entry(in_pane.0).or_insert_with(|| Ready::of(&net));
        let state = transition_state(&net, view.id, failed, &[], ready);
        if view.state != state {
            view.state = state;
        }
    }
}

/// Marks each pane token a firing holds, and unmarks one no longer held
/// ([`HeldMark`]), from its view's net, as the canvas's tokens are marked:
/// a pane rings and counts its held tokens and lights their holders as the
/// canvas does (DESIGN §3.19).
pub(crate) fn mark_pane_held_tokens(
    mut commands: Commands,
    inner: InnerNets,
    panes: Query<&Pane>,
    tokens: Query<(Entity, &TokenView, &InPane, Option<&HeldMark>)>,
) {
    let Some(remote) = inner.get() else {
        return;
    };
    // The transitions of each pane's net by name, which a holder names.
    let mut names: HashMap<Entity, HashMap<String, petritype::TransitionId>> = HashMap::new();
    for (entity, view, in_pane, marked) in &tokens {
        let Some(net) = panes
            .get(in_pane.0)
            .ok()
            .and_then(|pane| pane.built)
            .and_then(|(id, _)| remote.net_view(id))
        else {
            continue;
        };
        let names = names.entry(in_pane.0).or_insert_with(|| {
            net.transitions()
                .into_iter()
                .map(|summary| (summary.name, summary.id))
                .collect()
        });
        let holders = net.token_holders(view.place, view.id);
        let mark = HeldMark::of(&holders, |name| names.get(name).copied());
        if mark.as_ref() == marked {
            continue;
        }
        match mark {
            Some(mark) => commands.entity(entity).insert(mark),
            None => commands.entity(entity).remove::<HeldMark>(),
        };
    }
}

/// Notes each new outer touch of an open inner view: its note on the
/// status lines that show the view, and an [`OuterFlash`] on the inner
/// places it touched, on the canvas when it shows the view and in every
/// pane that does. Ticks both down, and forgets the notes of views no
/// longer open.
pub(crate) fn note_outer_touches(
    mut commands: Commands,
    time: Res<Time>,
    inner: InnerNets,
    index: Res<ViewIndex>,
    mut notes: ResMut<OuterNotes>,
    panes: Query<&Pane>,
    mut flashes: Query<(Entity, &mut OuterFlash)>,
) {
    for (entity, mut flash) in &mut flashes {
        flash.0.tick(time.delta());
        if flash.0.is_finished() {
            commands.entity(entity).remove::<OuterFlash>();
        }
    }
    let canvas = &mut *notes;
    for note in [&mut canvas.press, &mut canvas.launch]
        .into_iter()
        .flatten()
    {
        note.left.tick(time.delta());
    }
    let Some(remote) = inner.get() else {
        return;
    };
    let notes = &mut *notes;
    // A note is kept, run out, while its view is open: its stamp says which
    // touch was noted last.
    notes.notes.retain(|view, note| {
        note.left.tick(time.delta());
        remote.status(*view).is_some()
    });
    for view in remote.views() {
        let Some(touch) = remote.outer_touch(view) else {
            continue;
        };
        let seen = notes.notes.get(&view).map_or(0, |note| note.stamp);
        if touch.stamp <= seen {
            continue;
        }
        notes.notes.insert(
            view,
            OuterNote {
                transition: touch.transition.clone(),
                stamp: touch.stamp,
                left: Timer::new(OUTER_NOTE_DURATION, TimerMode::Once),
            },
        );
        let mut indexes: Vec<&ViewIndex> = panes
            .iter()
            .filter(|pane| pane.built() == Some(view))
            .map(|pane| &pane.index)
            .collect();
        if remote.canvas_view() == Some(view) {
            indexes.push(&index);
        }
        for index in indexes {
            for place in &touch.places {
                if let Some(&entity) = index.places.get(place) {
                    commands.entity(entity).insert(OuterFlash::default());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mirror::LayoutRes;

    /// A pane and the canvas, unless its app gives it a layout of its own,
    /// keep their ghosts as far from their transitions as an arc to one
    /// needs, further than the layout's own default.
    #[test]
    fn a_pane_and_the_canvas_keep_their_ghosts_as_far_off_as_an_arc_needs() {
        let gap = ghost_gap();
        assert!(gap > Layout::default().ghost_gap, "{gap}");
        assert_eq!(Pane::new(0, None).layout().ghost_gap, gap);
        assert_eq!(LayoutRes::default().ghost_gap, gap);
    }
}
