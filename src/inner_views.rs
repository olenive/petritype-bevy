//! The presentations of inner views beside the canvas, headless (DESIGN
//! §3.5): the side panel that follows the selection, the registry of inner
//! windows, the clicks in a pane, the peek the inspector shows, and what
//! the pointer is over.
//!
//! Everything here is state and systems kept by
//! [`MirrorPlugin`](crate::MirrorPlugin), so it runs, and is tested,
//! without a window: the side panel opens and releases inner views and
//! owns its [`Pane`], the registry opens one inner view and one pane per
//! window and closes them when the window is closed or its net is gone,
//! and a [`PaneClick`] selects within a pane. What is drawn (the panel's
//! frame and camera, each window and its camera) is `pane_render`'s, under
//! [`RenderPlugin`](crate::RenderPlugin): the actual window is spawned
//! there, in one thin system.

use bevy::prelude::*;
use bevy::window::Window;
use petritype::{PlaceId, TokenId};
use petritype_layout::PlaceKind;

use crate::histories::{Histories, open_from_history};
use crate::history_view::{HiddenForHistory, HistoryDisc, HistoryToken};
use crate::inner_nets::{Holder, InnerNetsMut, Inners, InnersMut};
use crate::pane::{OuterNotes, Pane, PaneSlots, inner_status_line, spawn_pane};
use crate::reader::NetView;
use crate::remote::{GONE, InnerStatus, InnerViewId, RemoteNet};
use crate::selection::{CanvasClick, Inspector, Selection, pick};
use crate::thumbnail::{Activities, DrawingSource};
use crate::view::{CountShown, InPane, PlaceView, TokenOverflow, TokenView, TransitionView};

/// What the side panel says while no token that holds nets is selected.
pub(crate) const NOTHING_TO_SHOW: &str = "Select a token that holds nets to see inside it.";
/// The same, on a net that has a subnet place (DESIGN §3.12).
pub(crate) const NOTHING_TO_SHOW_SUBNETS: &str =
    "Select a token that holds nets, or a subnet place, to see inside it.";

/// The side panel: a second view of an inner net beside the canvas, on its
/// right, as a notebook shows a city beside a cabin (DESIGN §3.5).
///
/// Folded at first; `P` and the Panel button unfold and fold it. Unfolded,
/// it shows an inner net of the token selected on the canvas, when that
/// token holds nets, or the subnet of the subnet place selected (DESIGN
/// §3.12), and follows the selection: an inner view is opened for
/// it ([`RemoteNet::open_inner_net`], or a net in process's own) and
/// released when the selection moves on or the panel folds. It shows the
/// net the inspector last chose for that token ([`choose`](SidePanel::choose)),
/// the first by default, at whatever level the canvas is. While the token
/// stays selected the panel stays on its net, which the view follows as the
/// token moves. With no such token selected it says so in one line; when
/// the view cannot be opened (over a transport that cannot name an inner
/// net) it says why, and when its net is gone, that it is gone.
///
/// Its drawing has its own layout, with the inner net's own groups framed
/// as the canvas frames its net's, and its own fit: the view filter
/// ([`ViewFilter`](crate::ViewFilter)) and the token filter
/// ([`TokenFilter`](crate::TokenFilter)) apply to the canvas only. A click
/// in it selects within the inner net, [`selection`](SidePanel::selection),
/// and the inspector shows that selection until the next click on the
/// canvas ([`inspecting`](SidePanel::inspecting)).
#[derive(Resource, Debug, Default)]
pub struct SidePanel {
    /// Whether it is unfolded.
    pub open: bool,
    /// What is selected in the inner net it shows.
    pub selection: Selection,
    /// Whether the inspector shows [`selection`](SidePanel::selection)
    /// rather than the canvas's: the last click was in the panel.
    pub inspecting: bool,
    /// Its pane, spawned the first time it unfolds.
    pane: Option<Entity>,
    /// The place on the canvas it follows, and what there holds the net it
    /// shows: which of a token's nets, or the place's subnet.
    following: Option<(PlaceId, Holder)>,
    /// The net the inspector last chose for a token.
    chosen: Option<((PlaceId, TokenId), usize)>,
    /// The views it holds: the one opened on what it follows, its root, and
    /// the ones it went down to from there.
    drill: Option<Drill>,
    /// Why it shows nothing, when there is more to say than that nothing
    /// is selected.
    reason: Option<String>,
    /// What its status line says of the last move down or up that did
    /// nothing, until the next move: why not.
    notice: Option<String>,
    /// A move down asked for, to the net a token holds or a subnet place's
    /// subnet in the net it shows, made in the next frame.
    down: Option<(PlaceId, Option<TokenId>)>,
    /// A move up asked for, made in the next frame.
    up: bool,
}

/// What the side panel's Up says, dim, at its root, and its status line
/// when asked to go up from there: it never goes above the net it was
/// opened on.
pub(crate) const AT_ROOT: &str = "the side panel is at the net it was opened on";

/// A view of nets that goes down from a root and back up to it, never
/// above: the view opened on what a presentation follows, its **root**, and
/// the views opened below it, one level at a time, each in the net of the
/// one above (DESIGN §3.5). Each is held once. What the side panel shows;
/// an inner window could hold one too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Drill {
    root: InnerViewId,
    below: Vec<InnerViewId>,
}

impl Drill {
    /// At `root`, with nothing below it.
    pub(crate) fn new(root: InnerViewId) -> Self {
        Self {
            root,
            below: Vec::new(),
        }
    }

    /// The view shown: the deepest it went down to, or its root.
    pub(crate) fn shown(&self) -> InnerViewId {
        self.below.last().copied().unwrap_or(self.root)
    }

    /// The view it was opened on.
    pub(crate) fn root(&self) -> InnerViewId {
        self.root
    }

    /// Whether it shows its root.
    pub(crate) fn at_root(&self) -> bool {
        self.below.is_empty()
    }

    /// Goes down to `view`, opened in the net of the one shown.
    pub(crate) fn down(&mut self, view: InnerViewId) {
        self.below.push(view);
    }

    /// Goes one level back up, handing back the view left, for its holder
    /// to let go; `None` at the root, which it never leaves.
    pub(crate) fn up(&mut self) -> Option<InnerViewId> {
        self.below.pop()
    }

    /// Every view it holds, the deepest first: the order to let them go.
    pub(crate) fn deepest_first(&self) -> impl Iterator<Item = InnerViewId> + '_ {
        self.below
            .iter()
            .rev()
            .copied()
            .chain(std::iter::once(self.root))
    }

    /// Whether it holds `view` without showing it: its root or a level
    /// above the one shown.
    pub(crate) fn hides(&self, view: InnerViewId) -> bool {
        view != self.shown() && (view == self.root || self.below.contains(&view))
    }
}

impl SidePanel {
    /// The inner view it shows, if any: the net it was opened on, or the
    /// one it went down to from there.
    pub fn view(&self) -> Option<InnerViewId> {
        self.drill.as_ref().map(Drill::shown)
    }

    /// The inner view it was opened on, for what it follows on the canvas:
    /// its root, above which it never goes.
    pub fn root(&self) -> Option<InnerViewId> {
        self.drill.as_ref().map(Drill::root)
    }

    /// Whether it shows the net it was opened on, or nothing: Up then does
    /// nothing.
    pub fn at_root(&self) -> bool {
        self.drill.as_ref().is_none_or(Drill::at_root)
    }

    /// Asks it to go down, in the next frame, to the net `token` holds in
    /// `place` of the net it shows, or for `None` to the subnet of `place`:
    /// what a double-click in it and `Enter` over it ask.
    pub fn request_down(&mut self, place: PlaceId, token: Option<TokenId>) {
        self.down = Some((place, token));
    }

    /// Asks it to go one level back up, in the next frame: what its Up and
    /// `Backspace` over it ask. At its root it stays, and says why.
    pub fn request_up(&mut self) {
        self.up = true;
    }

    /// Whether it holds `view` without showing it: a level it went down
    /// from.
    pub(crate) fn hides(&self, view: InnerViewId) -> bool {
        self.drill.as_ref().is_some_and(|drill| drill.hides(view))
    }

    /// Lets go of every view it holds, the deepest first.
    fn let_go(&mut self, inner: &mut InnersMut) {
        if let Some(drill) = self.drill.take() {
            for view in drill.deepest_first() {
                inner.close(view);
            }
        }
    }

    /// Its pane, once it has unfolded.
    pub fn pane(&self) -> Option<Entity> {
        self.pane
    }

    /// The token on the canvas whose net it shows, or tried to.
    pub fn following(&self) -> Option<(PlaceId, TokenId)> {
        match self.following {
            Some((place, Holder::Token { token, .. })) => Some((place, token)),
            _ => None,
        }
    }

    /// The subnet place on the canvas whose subnet it shows, or tried to
    /// (DESIGN §3.12).
    pub fn following_subnet(&self) -> Option<PlaceId> {
        match self.following {
            Some((place, Holder::Subnet)) => Some(place),
            _ => None,
        }
    }

    /// Chooses the net numbered `net` (in the token's own order, from 0) of
    /// `token`, in `place` of the net the canvas shows, for the panel to show
    /// while that token is selected: what the inspector's row for that net
    /// does (DESIGN §3.5).
    pub fn choose(&mut self, place: PlaceId, token: TokenId, net: usize) {
        self.chosen = Some(((place, token), net));
    }

    /// The net the panel shows for `token`: the one last chosen for it,
    /// the first otherwise.
    pub fn chosen(&self, place: PlaceId, token: TokenId) -> usize {
        match self.chosen {
            Some((chosen, net)) if chosen == (place, token) => net,
            _ => 0,
        }
    }

    /// What its status line says for a remote net: the inner view's line
    /// (where it is, the outer firing that touched it, its firings, its
    /// marking stamp), or why it shows nothing, in one line.
    pub fn status_line(&self, remote: Option<&RemoteNet>, notes: &OuterNotes) -> String {
        self.line(remote.map(Inners::Remote), notes, None)
    }

    /// Whether a view it holds shows its net from the history.
    pub(crate) fn holds_kept(&self, inner: Inners) -> bool {
        self.drill
            .as_ref()
            .is_some_and(|drill| drill.deepest_first().any(|view| inner.is_kept(view)))
    }

    /// Once the history is off (DESIGN §3.14): the net it shows, if it shows
    /// it from the history, is let go for a live view of that net where it
    /// lives now ([`InnersMut::relive`]), which becomes its root, every
    /// level above let go; when it lives no more the panel says so, as it
    /// does of any net gone.
    pub(crate) fn relive(&mut self, inner: &mut InnersMut) {
        let Some(drill) = self.drill.as_mut() else {
            return;
        };
        let shown = drill.shown();
        if !drill
            .deepest_first()
            .any(|view| inner.as_ref().is_kept(view))
        {
            return;
        }
        // The levels above the one shown go first.
        let above: Vec<InnerViewId> = drill.deepest_first().skip(1).collect();
        self.drill = None;
        let relived = inner.relive(shown);
        for view in above {
            inner.close(view);
        }
        match relived {
            Ok(live) => self.drill = Some(Drill::new(live)),
            Err(reason) => {
                self.following = None;
                self.reason = Some(reason);
                self.selection = Selection::None;
                self.inspecting = false;
            }
        }
    }

    /// Goes down to the net `token` holds in `place` of the net it shows,
    /// or for `None` to the subnet of `place`: from the history while a
    /// descent opens nets from it, or the net shown is one shown from it
    /// (`from_history`, DESIGN §3.14), otherwise live; or says why not.
    fn go_down(
        &mut self,
        inner: &mut InnersMut,
        (histories, follows): (Option<&Histories>, bool),
        place: PlaceId,
        token: Option<TokenId>,
    ) {
        let Some(within) = self.view() else {
            return;
        };
        let opened = match histories {
            Some(histories) if follows || inner.as_ref().is_kept(within) => {
                let held_by = inner
                    .as_ref()
                    .nested_id(within)
                    .and_then(|net| histories.get(Some(&net)));
                open_from_history(inner, Some(within), histories, held_by, place, token)
            }
            _ => {
                let holder = match token {
                    Some(token) => Holder::Token { token, net: 0 },
                    None => Holder::Subnet,
                };
                inner.open_within(Some(within), place, holder)
            }
        };
        match opened {
            Ok(view) => {
                if let Some(drill) = self.drill.as_mut() {
                    drill.down(view);
                }
                self.notice = None;
                self.selection = Selection::None;
                self.inspecting = false;
            }
            Err(why) => self.notice = Some(why),
        }
    }

    /// Goes one level back up, letting go of the view it leaves; at its
    /// root it stays, and says why.
    fn go_up(&mut self, inner: &mut InnersMut) {
        match self.drill.as_mut().and_then(Drill::up) {
            Some(left) => {
                inner.close(left);
                self.notice = None;
                self.selection = Selection::None;
                self.inspecting = false;
            }
            None => self.notice = Some(AT_ROOT.to_string()),
        }
    }

    /// Its status line, from either source's views, at the history's moment
    /// while the panes follow it (`folds`), and why its last move down or up
    /// did nothing.
    pub(crate) fn line(
        &self,
        inner: Option<Inners>,
        notes: &OuterNotes,
        folds: Option<&crate::pane_history::PaneFolds>,
    ) -> String {
        let mut line = match (self.view(), &self.reason, inner) {
            (Some(view), _, Some(inner)) => inner_status_line(inner, view, notes, folds),
            (_, Some(reason), _) => reason.clone(),
            (_, _, Some(inner))
                if inner
                    .canvas()
                    .places()
                    .iter()
                    .any(|place| place.kind == PlaceKind::Subnet) =>
            {
                NOTHING_TO_SHOW_SUBNETS.to_string()
            }
            _ => NOTHING_TO_SHOW.to_string(),
        };
        if let Some(notice) = &self.notice {
            line.push_str("   ");
            line.push_str(notice);
        }
        line
    }
}

/// A click in a pane, as opposed to a drag, at a point in the pane's own
/// coordinates (its layout's, the pane's origin taken off). Picks whatever
/// is there in the side panel into [`SidePanel::selection`]; an inner
/// window is read-only and takes no clicks.
#[derive(Message, Debug, Clone, Copy, PartialEq)]
pub struct PaneClick {
    /// The pane's root.
    pub pane: Entity,
    /// Where the click landed, relative to the pane's origin.
    pub at: Vec2,
}

/// What the pointer is over on the canvas, as the hover tooltip picks it:
/// the Descend and Window buttons light up over a token they would act on,
/// so that a user learns the net allows it, and a token that holds nets
/// shows its badge. Kept by the tooltip under
/// [`RenderPlugin`](crate::RenderPlugin); `Selection::None` otherwise.
#[derive(Resource, Debug, Clone, PartialEq, Eq, Default)]
pub struct Hovered(pub Selection);

/// Asks for an inner window on the first net of `token`, in `place` of the
/// loaded net (or the net in process): a window of its own titled with the
/// net's path, showing it read-only. A second ask for the same net focuses
/// the window already open (DESIGN §3.5). The Window buttons ask for a
/// token of whatever net the canvas shows, at any depth.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenInnerWindow {
    /// The place of the loaded net holding the token.
    pub place: PlaceId,
    /// The token.
    pub token: TokenId,
}

/// Asks for an inner window on the subnet of the subnet place `place` of
/// the loaded net (or the net in process), as [`OpenInnerWindow`] does for
/// a token's net (DESIGN §3.12): a window of its own titled with where the
/// subnet is, read-only, focused again by a second ask.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenSubnetWindow {
    /// The subnet place of the loaded net.
    pub place: PlaceId,
}

/// Whether the viewer opens windows of the operating system's: on a
/// desktop it does, and in a page it does not, since a page draws on the
/// one canvas it was given. Where it does not, nothing offers a window on
/// an inner net: the bar has no Window button, and a net's row in the
/// inspector has none.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OpensWindows(pub(crate) bool);

#[allow(
    clippy::derivable_impls,
    reason = "the same as the derived one only on a target that opens no windows"
)]
impl Default for OpensWindows {
    fn default() -> Self {
        Self(cfg!(not(target_arch = "wasm32")))
    }
}

/// The inner windows open: one per inner net, each holding an inner view
/// and a [`Pane`] of its own (DESIGN §3.5). A net in process's inner nets
/// have windows as a remote net's do.
///
/// An [`OpenInnerWindow`] adds one, or focuses the one already open for
/// that net. A window closes when the user closes it, and by itself when
/// its net is gone; either way its view and its pane go with it. The
/// windows are spawned by [`RenderPlugin`](crate::RenderPlugin); headless,
/// an entry has no window and the rest works the same.
#[derive(Resource, Debug, Default)]
pub struct InnerWindows {
    windows: Vec<InnerWindow>,
    /// Windows asked for by the buttons and the inspector, on a net held in
    /// a place of the net the canvas shows.
    asked: Vec<(PlaceId, Holder)>,
}

/// One inner window.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct InnerWindow {
    /// The inner view it holds.
    pub view: InnerViewId,
    /// Its pane's root.
    pub pane: Entity,
    /// The `Window` entity, once `RenderPlugin` has spawned it.
    pub window: Option<Entity>,
    /// Whether a second ask for its net wants it focused.
    pub focus: bool,
}

impl InnerWindows {
    /// Every window open, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &InnerWindow> {
        self.windows.iter()
    }

    /// How many are open.
    pub fn len(&self) -> usize {
        self.windows.len()
    }

    /// Whether none is.
    pub fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }

    /// The window holding `view`, if any.
    pub fn of_view(&self, view: InnerViewId) -> Option<&InnerWindow> {
        self.windows.iter().find(|window| window.view == view)
    }

    /// Every window open, to spawn, focus or title.
    pub(crate) fn iter_mut(&mut self) -> impl Iterator<Item = &mut InnerWindow> {
        self.windows.iter_mut()
    }

    /// Whether a window holds a view of a net shown from the history.
    pub(crate) fn hold_kept(&self, inner: Inners) -> bool {
        self.windows.iter().any(|window| inner.is_kept(window.view))
    }

    /// Once the history is off (DESIGN §3.14): each window on a net shown
    /// from the history shows that net live where it lives now
    /// ([`InnersMut::relive`]); one whose net lives no more closes, as a
    /// window whose net is gone does, and the canvas's status line says so
    /// unless it says something already.
    pub(crate) fn relive(&mut self, inner: &mut InnersMut, panes: &mut Query<&mut Pane>) {
        for window in &mut self.windows {
            if !inner.as_ref().is_kept(window.view) {
                continue;
            }
            match inner.relive(window.view) {
                Ok(live) => {
                    window.view = live;
                    if let Ok(mut pane) = panes.get_mut(window.pane) {
                        pane.show(Some(live));
                    }
                }
                Err(reason) => {
                    if inner.as_ref().notice().is_none() {
                        inner.set_notice(reason);
                    }
                }
            }
        }
    }

    /// Asks for a window on the net numbered `net` of `token`, in `place`
    /// of the net the canvas shows, as an [`OpenInnerWindow`] does for the
    /// first.
    pub(crate) fn ask(&mut self, place: PlaceId, token: TokenId, net: usize) {
        self.asked.push((place, Holder::Token { token, net }));
    }

    /// Asks for a window on the subnet of the subnet place `place` of the
    /// net the canvas shows (DESIGN §3.12).
    pub(crate) fn ask_subnet(&mut self, place: PlaceId) {
        self.asked.push((place, Holder::Subnet));
    }
}

/// Adds the side panel, the window registry, the pane clicks and the hover
/// to the mirror. Called from [`MirrorPlugin`](crate::MirrorPlugin), which
/// orders the systems.
pub(crate) fn build(app: &mut App) {
    app.init_resource::<SidePanel>()
        .init_resource::<InnerWindows>()
        .init_resource::<OpensWindows>()
        .init_resource::<Hovered>()
        .init_resource::<PaneSlots>()
        .init_resource::<OuterNotes>()
        .add_message::<PaneClick>()
        .add_message::<OpenInnerWindow>()
        .add_message::<OpenSubnetWindow>();
}

/// Keeps the side panel on the inner net of the token selected on the
/// canvas: opens an inner view when a token that holds nets is selected
/// while the panel is unfolded, releases it when the selection moves on or
/// the panel folds, and says why when the view cannot be opened or its net
/// is gone. Spawns the panel's pane the first time it unfolds, and points
/// it at the view.
#[allow(clippy::too_many_arguments)]
pub(crate) fn follow_selection(
    mut commands: Commands,
    mut panel: ResMut<SidePanel>,
    selection: Res<Selection>,
    mut inner: InnerNetsMut,
    mut slots: ResMut<PaneSlots>,
    mut panes: Query<&mut Pane>,
    (source, histories, activities): (
        DrawingSource,
        Option<Res<Histories>>,
        Option<Res<Activities>>,
    ),
) {
    let Some(mut inner) = inner.get() else {
        return;
    };
    let panel = &mut *panel;
    // While a descent opens a net as it stood at the moment shown, so does
    // the panel (DESIGN §3.14).
    let from_history = histories
        .as_deref()
        .filter(|_| source.descends_from_history());
    let held_by = activities
        .as_deref()
        .and_then(Activities::canvas_name)
        .and_then(|name| histories.as_deref()?.get(name.as_deref()));
    // The net it shows went: a level it went down to goes back up to the
    // one above, saying why; its root lets go of everything, and says why
    // until the selection moves on.
    if let Some(view) = panel.view() {
        let gone = match inner.as_ref().status(view) {
            Some(InnerStatus::Gone(reason)) => Some(reason),
            None => Some(GONE.to_string()),
            Some(_) => None,
        };
        if let Some(reason) = gone {
            match panel.drill.as_mut().and_then(Drill::up) {
                Some(left) => {
                    inner.close(left);
                    panel.notice = Some(reason);
                }
                None => {
                    panel.let_go(&mut inner);
                    panel.reason = Some(reason);
                }
            }
            panel.selection = Selection::None;
            panel.inspecting = false;
        }
    }
    let wanted = match *selection {
        _ if !panel.open => None,
        Selection::Token { place, token } => {
            let holds_nets = match from_history {
                Some(_) => crate::histories::held_net(inner.as_ref(), held_by, place, Some(token))
                    .is_some(),
                None => inner.as_ref().canvas().inner_count(place, token).is_some(),
            };
            // The token it follows may have moved on, its net with it.
            let held = panel.following() == Some((place, token));
            let net = panel.chosen(place, token);
            (holds_nets || held).then_some((place, Holder::Token { token, net }))
        }
        // A subnet place holds its subnet for as long as it lives.
        Selection::Place(place)
            if inner
                .as_ref()
                .canvas()
                .place(place)
                .is_some_and(|info| info.kind == PlaceKind::Subnet) =>
        {
            Some((place, Holder::Subnet))
        }
        _ => None,
    };
    // A new selection takes it to that net, its new root, whatever it went
    // down to from the last.
    if wanted != panel.following {
        panel.let_go(&mut inner);
        panel.following = wanted;
        panel.selection = Selection::None;
        panel.inspecting = false;
        panel.reason = None;
        panel.notice = None;
        panel.down = None;
        panel.up = false;
        if let Some((place, holder)) = wanted {
            let within = inner.as_ref().canvas_view();
            let opened = match (from_history, holder) {
                (Some(histories), Holder::Token { token, .. }) => {
                    open_from_history(&mut inner, within, histories, held_by, place, Some(token))
                }
                (Some(histories), Holder::Subnet) => {
                    open_from_history(&mut inner, within, histories, held_by, place, None)
                }
                (None, holder) => inner.open_at(place, holder),
            };
            match opened {
                Ok(view) => panel.drill = Some(Drill::new(view)),
                Err(reason) => panel.reason = Some(reason),
            }
        }
    }
    if panel.open && panel.pane.is_none() {
        panel.pane = Some(spawn_pane(
            &mut commands,
            &mut slots,
            panel.view(),
            "petritype side panel",
        ));
    }
    if let Some(pane) = panel.pane
        && let Ok(mut pane) = panes.get_mut(pane)
        && pane.view() != panel.view()
    {
        pane.show(panel.view());
    }
}

/// Makes the moves the side panel was asked for (DESIGN §3.5): down, to the
/// net a token holds or a subnet place's subnet in the net it shows, from
/// the history while a descent opens nets from it (DESIGN §3.14); and up,
/// one level, never above the net it was opened on. Its pane shows the net
/// it then shows, and its status line names the path. The canvas does not
/// move. A frame with nothing asked marks nothing changed.
pub(crate) fn drill_panel(
    mut panel: ResMut<SidePanel>,
    mut inner: InnerNetsMut,
    (source, histories): (DrawingSource, Option<Res<Histories>>),
) {
    if panel.down.is_none() && !panel.up {
        return;
    }
    let Some(mut inner) = inner.get() else {
        return;
    };
    let panel = &mut *panel;
    if std::mem::take(&mut panel.up) {
        panel.go_up(&mut inner);
    }
    if let Some((place, token)) = panel.down.take() {
        let follows = source.descends_from_history();
        panel.go_down(&mut inner, (histories.as_deref(), follows), place, token);
    }
}

/// Turns each [`PaneClick`] in the side panel into its
/// [`selection`](SidePanel::selection), and has the inspector show it,
/// opening the inspector when the click picked something. A click on the
/// canvas has the inspector show the canvas's selection again. A second
/// click on the same group of the panel within
/// [`DOUBLE_CLICK`](crate::DOUBLE_CLICK), its open frame's title or its
/// closed box, opens or closes it in the panel, as `O` does with the
/// pointer over the panel (DESIGN §3.13).
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn select_in_panes(
    mut clicks: MessageReader<PaneClick>,
    mut canvas_clicks: MessageReader<CanvasClick>,
    time: Res<Time>,
    mut panel: ResMut<SidePanel>,
    mut inspector: ResMut<Inspector>,
    mut panes: Query<&mut Pane>,
    tokens: Query<
        (&TokenView, &Transform, &InPane, Has<CountShown>),
        (Without<TokenOverflow>, Without<HiddenForHistory>),
    >,
    discs: Query<(&HistoryDisc, &HistoryToken, &Transform, &InPane)>,
    transitions: Query<(&TransitionView, &Transform, &InPane)>,
    places: Query<(&PlaceView, &Transform, &InPane)>,
    mut last: Local<Option<(std::time::Duration, Selection)>>,
    inner: crate::inner_nets::InnerNets,
) {
    if canvas_clicks.read().count() > 0 && panel.inspecting {
        panel.inspecting = false;
    }
    for click in clicks.read() {
        if Some(click.pane) != panel.pane {
            continue;
        }
        let Ok(mut pane) = panes.get_mut(click.pane) else {
            continue;
        };
        let here = |in_pane: &InPane| in_pane.0 == click.pane;
        let picked =
            pick(
                pane.layout(),
                click.at,
                tokens
                    .iter()
                    .filter(|(_, _, p, _)| here(p))
                    .map(|(view, at, _, counted)| {
                        (view.place, view.id, at.translation.truncate(), counted)
                    })
                    // While the pane follows the history, the discs that stand
                    // for its tokens at the moment (DESIGN §3.14).
                    .chain(discs.iter().filter(|(_, _, _, p)| here(p)).map(
                        |(disc, named, at, _)| {
                            (disc.place, named.token, at.translation.truncate(), false)
                        },
                    )),
                transitions
                    .iter()
                    .filter(|(_, _, p)| here(p))
                    .map(|(view, at, _)| (view.id, at.translation.truncate())),
                places
                    .iter()
                    .filter(|(_, _, p)| here(p))
                    .map(|(view, at, _)| (view.id, at.translation.truncate())),
                std::iter::empty(),
            );
        if picked != Selection::None && !inspector.open {
            inspector.open = true;
        }
        let now = time.elapsed();
        let double = last.as_ref().is_some_and(|(at, before)| {
            *before == picked && now.saturating_sub(*at) <= crate::DOUBLE_CLICK
        });
        *last = Some((now, picked.clone()));
        if let (true, Selection::Group(group)) = (double, &picked) {
            pane.closed_groups_mut().toggle(group);
            *last = None;
        }
        // A double-click on a token that holds nets, a disc that stands for
        // one while the history is on, or a subnet place's box: down to
        // that net in the panel (DESIGN §3.5).
        if double {
            match picked {
                Selection::Token { place, token } => {
                    let holds = tokens.iter().any(|(view, _, p, _)| {
                        here(p) && view.id == token && view.inner_count.is_some()
                    }) || discs.iter().any(|(_, named, _, p)| {
                        here(p) && named.token == token && !named.nets.is_empty()
                    });
                    if holds {
                        panel.request_down(place, Some(token));
                        *last = None;
                    }
                }
                Selection::Place(place)
                    if inner
                        .get()
                        .and_then(|inner| inner.net_view(pane.view()?))
                        .and_then(|net| net.place(place))
                        .is_some_and(|info| info.kind == PlaceKind::Subnet) =>
                {
                    panel.request_down(place, None);
                    *last = None;
                }
                _ => {}
            }
        }
        panel.selection = picked;
        panel.inspecting = true;
    }
}

/// Fetches the full value of a token selected in the side panel, with
/// `get_token {nested_id}`, once per token.
pub(crate) fn fetch_panel_token(panel: Res<SidePanel>, mut remote: ResMut<RemoteNet>) {
    if let (true, Some(view), Selection::Token { token, .. }) =
        (panel.inspecting, panel.view(), &panel.selection)
    {
        remote.fetch_inner_token(view, *token);
    }
}

/// Peeks into the net of the token selected on the canvas that the
/// inspector chose, the first by default, at whatever level the canvas is:
/// one `get_state {nested_id, token_limit: 0}`, asked again only when that
/// net's marking stamp has moved past the answer's ([`RemoteNet::peek`]).
pub(crate) fn peek_selected(
    selection: Res<Selection>,
    panel: Res<SidePanel>,
    mut remote: ResMut<RemoteNet>,
) {
    let Selection::Token { place, token } = *selection else {
        return;
    };
    let nested_id = NetView::of_remote(&remote)
        .inner_nets(place, token)
        .and_then(|nets| nets.into_iter().nth(panel.chosen(place, token)))
        .map(|net| net.nested_id);
    if let Some(nested_id) = nested_id {
        remote.peek(&nested_id);
    }
}

/// Opens an inner window for each [`OpenInnerWindow`] and
/// [`OpenSubnetWindow`]: an inner view and a pane of its own, or, for a net
/// a window already shows, that window focused. A refusal is the canvas's
/// notice, on its status line.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_inner_windows(
    mut commands: Commands,
    mut requests: MessageReader<OpenInnerWindow>,
    mut subnets: MessageReader<OpenSubnetWindow>,
    mut inner: InnerNetsMut,
    mut windows: ResMut<InnerWindows>,
    mut slots: ResMut<PaneSlots>,
    (source, histories, activities): (
        DrawingSource,
        Option<Res<Histories>>,
        Option<Res<Activities>>,
    ),
) {
    let Some(mut inner) = inner.get() else {
        requests.clear();
        subnets.clear();
        windows.asked.clear();
        return;
    };
    // A message names a place of the loaded net; the buttons, a place of
    // the net the canvas shows.
    let asked: Vec<(bool, PlaceId, Holder)> = requests
        .read()
        .map(|request| {
            let holder = Holder::Token {
                token: request.token,
                net: 0,
            };
            (true, request.place, holder)
        })
        .chain(
            subnets
                .read()
                .map(|request| (true, request.place, Holder::Subnet)),
        )
        .chain(
            windows
                .asked
                .drain(..)
                .map(|(place, holder)| (false, place, holder)),
        )
        .collect();
    // While a descent opens a net as it stood at the moment shown, so does a
    // window on a net of the canvas's net (DESIGN §3.14).
    let from_history = histories
        .as_deref()
        .filter(|_| source.descends_from_history());
    let held_by = activities
        .as_deref()
        .and_then(Activities::canvas_name)
        .and_then(|name| histories.as_deref()?.get(name.as_deref()));
    for (outer, place, holder) in asked {
        let opened = match (outer, holder, from_history) {
            (true, Holder::Token { token, net }, _) => inner.open_outer(place, token, net),
            (true, Holder::Subnet, _) => inner.open_outer_subnet(place),
            (false, Holder::Token { token, .. }, Some(histories)) => {
                let within = inner.as_ref().canvas_view();
                open_from_history(&mut inner, within, histories, held_by, place, Some(token))
            }
            (false, Holder::Subnet, Some(histories)) => {
                let within = inner.as_ref().canvas_view();
                open_from_history(&mut inner, within, histories, held_by, place, None)
            }
            (false, holder, None) => inner.open_at(place, holder),
        };
        match opened {
            Err(reason) => inner.set_notice(reason),
            Ok(view) => {
                if let Some(open) = windows.windows.iter_mut().find(|w| w.view == view) {
                    // One hold per window.
                    inner.close(view);
                    open.focus = true;
                } else {
                    let pane = spawn_pane(
                        &mut commands,
                        &mut slots,
                        Some(view),
                        "petritype inner window",
                    );
                    windows.windows.push(InnerWindow {
                        view,
                        pane,
                        window: None,
                        focus: false,
                    });
                }
            }
        }
    }
}

/// Closes the inner windows the user closed (their `Window` entity is
/// gone) and the ones whose net is gone, despawning the window if it is
/// still there, and its pane, and releasing its view.
pub(crate) fn close_inner_windows(
    mut commands: Commands,
    mut inner: InnerNetsMut,
    mut windows: ResMut<InnerWindows>,
    open: Query<(), With<Window>>,
) {
    let Some(mut inner) = inner.get() else {
        return;
    };
    windows.windows.retain(|entry| {
        let gone = !matches!(
            inner.as_ref().status(entry.view),
            Some(InnerStatus::Live | InnerStatus::Opening)
        );
        let closed = entry.window.is_some_and(|window| !open.contains(window));
        if !gone && !closed {
            return true;
        }
        if let Some(window) = entry.window
            && open.contains(window)
        {
            commands.entity(window).despawn();
        }
        commands.entity(entry.pane).despawn();
        inner.close(entry.view);
        false
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mirror::MirrorPlugin;
    use crate::remote::testing::{answer, cabin, live_city};

    #[test]
    fn a_window_the_user_closes_lets_go_of_its_view_and_its_pane() {
        let (remote, handle) = live_city(3);
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(MirrorPlugin)
            .insert_resource(remote);
        app.update();
        app.world_mut().write_message(OpenInnerWindow {
            place: PlaceId::new(0),
            token: TokenId::new(1),
        });
        app.update();
        answer(&handle, cabin(2));
        app.update();
        let entry = app
            .world()
            .resource::<InnerWindows>()
            .iter()
            .next()
            .cloned()
            .expect("an entry");
        assert_eq!(
            app.world().resource::<RemoteNet>().inner_status(entry.view),
            Some(InnerStatus::Live)
        );
        // What `RenderPlugin` does: a window for it.
        let window = app.world_mut().spawn(Window::default()).id();
        for open in app.world_mut().resource_mut::<InnerWindows>().iter_mut() {
            open.window = Some(window);
        }
        app.update();
        assert_eq!(app.world().resource::<InnerWindows>().len(), 1);
        // The user closes it.
        app.world_mut().despawn(window);
        app.update();
        assert!(app.world().resource::<InnerWindows>().is_empty());
        assert_eq!(
            app.world().resource::<RemoteNet>().inner_status(entry.view),
            None
        );
        assert!(app.world().get_entity(entry.pane).is_err());
    }
}
