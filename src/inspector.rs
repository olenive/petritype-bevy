//! The inspector: a read-only panel down the right-hand side describing the
//! net, or the place, transition or token in [`Selection`], and a ring
//! around whatever is selected. After a click in the side panel it
//! describes the side panel's inner net, or what is selected in it, until
//! the next click on the canvas; a token that holds nets lists each of
//! them, with Descend, Window and Panel buttons of its own, and what a peek
//! into the one the side panel shows found (DESIGN §3.5, §6). Under a
//! projection a place's count says how many of its tokens match, `N of M`
//! (§3.6). While the canvas's drawing follows the history, a selected place
//! or token of the canvas is shown as the history has it at the moment
//! shown: a place's count and the tokens the history names in it with the
//! labels they had, a token's label and colour then and the nets it held
//! (or, for a token its place did not hold then, where it was by its net's
//! log: in flight with the transition whose launch took it, taken by a
//! firing or removed before then, or put there later, [`token_fate`]),
//! under a first row saying `history` in the history frame's colour, and a
//! last one saying that a token's full value is shown only for the live
//! net, which the history never keeps. A place or a token selected in the
//! side panel is shown the same way, from the side panel's net's own fold
//! at the moment (DESIGN §3.14). The net as a whole and a transition are
//! shown live then, under a first row saying `live`, except in a net the
//! canvas shows from the history.
//!
//! Bevy UI, so this needs `DefaultPlugins`; it is added by
//! [`RenderPlugin`](crate::RenderPlugin). The panel is a column of text rows
//! from a pool that only grows: a refresh rewrites the rows' text and hides
//! the ones it does not need, and happens only when something it shows
//! could have changed. It never writes to the net, and never shows a token
//! the [`TokenFilter`] hides: a place lists its matching tokens and says how
//! many are hidden.

use std::collections::HashMap;

use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::prelude::*;
use petritype::{EdgeInfo, EdgeKind, Filter, PlaceId, Stepping, TokenId, TransitionId};
use petritype_activity::Roster;
use petritype_layout::PlaceKind;

use crate::camera::{CanvasEdges, INSPECTOR_WIDTH, InspectorRoot, UiPointer};
use crate::controls::{BAR_HEIGHT, state_label, truncate};
use crate::convert::ToBevy;
use crate::filter::{TokenFilter, filter_text};
use crate::groups::{group_count, group_members};
use crate::histories::{Histories, NetHistory};
use crate::inner_nets::{InnerNets, InnerNetsMut, Inners, Peeked, Shield};
use crate::inner_views::{InnerWindows, SidePanel};
use crate::mirror::{LayoutRes, MirrorSystems};
use crate::pane::{Pane, fired_text};
use crate::reader::{Epoch, NetReader, NetView, PlaceSummary};
use crate::remote::{GONE, InnerViewId, RemoteNet, TokenValue, path_text};
use crate::render::{group_outline, place_outline, reach_text};
use crate::run::{Executor, RunMode};
use crate::selection::{FiringStats, Inspector, Selection};
use crate::theme::{Paint, Theme};
use crate::thumbnail::{Activities, DrawingSource, History, ThumbnailSystems};
use crate::view::{
    FilteredOut, GhostView, TokenOverflow, TransitionState, TransitionView, ViewIndex,
};

/// How many of a place's tokens the panel lists.
const TOKEN_ROWS: usize = 50;
/// The longest token label in the place listing.
const ROW_LABEL_CHARS: usize = 120;
/// The longest type name shown.
const TYPE_CHARS: usize = 200;
/// The longest label, or JSON rendering, shown for a selected token.
const BLOCK_CHARS: usize = 2000;
/// How far one line of the wheel scrolls the panel, the settings window or
/// the filter bar, in logical pixels.
const SCROLL_LINE: f32 = 24.0;

/// The panel, its scrolling, and the selection ring.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct InspectorPlugin;

impl Plugin for InspectorPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, setup_panel).add_systems(
            Update,
            (
                press_net_buttons
                    .after(MirrorSystems::Build)
                    .before(MirrorSystems::Step),
                (
                    (show_panel, refresh_panel, scroll_panel)
                        .chain()
                        .after(ThumbnailSystems),
                    style_net_buttons.after(refresh_panel),
                    draw_selection,
                )
                    .after(MirrorSystems::Refresh),
            ),
        );
    }
}

/// One row of the panel, from a pool, by position: a line of text and,
/// for a net a token holds, the buttons that act on that net.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
struct PanelRow(usize);

/// The text of a [`PanelRow`].
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
struct PanelText;

/// The buttons of a row about one net a token holds, which they act on
/// (DESIGN §3.5).
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
struct NetButtons(usize);

/// What a button of a net's row does, to the net numbered by it (in the
/// token's own order, from 0) of the token selected on the canvas.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NetButton {
    /// Shows it on the canvas, one level down.
    Descend(usize),
    /// Opens it in a window of its own.
    Window(usize),
    /// Chooses it for the side panel, and unfolds the panel.
    Panel(usize),
}

impl NetButton {
    /// The net it acts on.
    fn net(self) -> usize {
        match self {
            NetButton::Descend(net) | NetButton::Window(net) | NetButton::Panel(net) => net,
        }
    }
}

/// How a row is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowKind {
    /// `live`, over the rest while the canvas's drawing follows the
    /// history: what the panel shows is the live net.
    Live,
    /// What the panel is about.
    Title,
    /// A section heading.
    Heading,
    /// An ordinary line.
    Body,
    /// A long block: a label or JSON.
    Block,
    /// One net a token holds, numbered in the token's own order, with its
    /// buttons when they can act on it.
    Net(usize, bool),
}

impl RowKind {
    fn font_size(self) -> f32 {
        match self {
            RowKind::Title => 17.0,
            RowKind::Heading => 14.0,
            RowKind::Live | RowKind::Body | RowKind::Net(..) => 13.0,
            RowKind::Block => 12.0,
        }
    }

    fn margin(self) -> UiRect {
        match self {
            RowKind::Title => UiRect::bottom(Val::Px(4.0)),
            RowKind::Heading => UiRect::top(Val::Px(8.0)),
            RowKind::Live | RowKind::Body | RowKind::Net(..) => UiRect::DEFAULT,
            RowKind::Block => UiRect::left(Val::Px(8.0)),
        }
    }

    /// The role its text is painted in: the history frame's colour for
    /// `live`, the text's for the rest.
    fn paint(self) -> Paint {
        match self {
            RowKind::Live => Paint::Active,
            _ => Paint::Text,
        }
    }

    /// The net whose buttons the row carries.
    fn buttons(self) -> Option<usize> {
        match self {
            RowKind::Net(net, true) => Some(net),
            _ => None,
        }
    }
}

/// A row's content.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    kind: RowKind,
    text: String,
}

impl Row {
    fn new(kind: RowKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
        }
    }
}

/// Everything the panel's content depends on besides [`FiringStats`],
/// compared each frame to decide whether to refresh.
#[derive(Debug, Clone, PartialEq)]
struct PanelKey {
    selection: Selection,
    /// The side panel's inner view, while the inspector shows its
    /// selection.
    inner: Option<InnerViewId>,
    epoch: Epoch,
    version: u64,
    fired: u64,
    view_state: Option<TransitionState>,
    mode: RunMode,
    executor: Executor,
    /// The inner views' revision: for a remote net its phase, heartbeat,
    /// token values and peeks; for a net in process its views.
    remote: Option<u64>,
    /// The net the side panel shows for the selected token.
    chosen: usize,
    /// For a net in process, which answers peeks on the spot: its state.
    local: Option<u64>,
    /// Whether the canvas's drawing follows the history, which puts `live`
    /// over the rows.
    follows: bool,
    /// Where the history stands while the drawing follows it: its moment,
    /// and whether at a log's base.
    moment: Option<(Option<u64>, bool)>,
}

/// The panel's root: a scrolling column on the right, below the bar,
/// hidden until opened, [`INSPECTOR_WIDTH`] wide until `show_panel` gives
/// it the width it is drawn at.
fn setup_panel(mut commands: Commands, theme: Res<Theme>) {
    let palette = theme.palette();
    commands.spawn((
        InspectorRoot,
        Node {
            position_type: PositionType::Absolute,
            top: Val::Px(BAR_HEIGHT),
            right: Val::Px(0.0),
            bottom: Val::Px(0.0),
            width: Val::Px(INSPECTOR_WIDTH),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            row_gap: Val::Px(3.0),
            padding: UiRect::all(Val::Px(12.0)),
            overflow: Overflow::scroll_y(),
            ..default()
        },
        ScrollPosition::default(),
        BackgroundColor(palette.bar),
        Paint::Bar,
        // So that the pointer over the panel is known to be over UI, and the
        // wheel scrolls the panel instead of zooming.
        Interaction::None,
        Name::new("petritype inspector"),
    ));
}

/// Shows or hides the panel to match [`Inspector::open`], as wide as it is
/// drawn ([`PanelWidths`](crate::PanelWidths)).
pub(crate) fn show_panel(
    inspector: Res<Inspector>,
    edges: CanvasEdges,
    mut panel: Query<&mut Node, With<InspectorRoot>>,
) {
    let wanted = if inspector.open {
        Display::Flex
    } else {
        Display::None
    };
    let width = Val::Px(edges.get().inspector);
    for mut node in &mut panel {
        if node.display != wanted {
            node.display = wanted;
        }
        if node.width != width {
            node.width = width;
        }
    }
}

/// Rewrites the panel when something it shows may have changed, growing
/// the row pool if it is too short and hiding the rows it does not use. A
/// row about a net a token holds carries that net's buttons.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn refresh_panel(
    mut commands: Commands,
    net: NetReader,
    selection: Res<Selection>,
    inspector: Res<Inspector>,
    stats: Res<FiringStats>,
    (mode, executor, theme, source): (Res<RunMode>, Res<Executor>, Res<Theme>, DrawingSource),
    (histories, activities, history, folds): (
        Option<Res<Histories>>,
        Option<Res<Activities>>,
        Option<Res<History>>,
        Option<Res<crate::pane_history::PaneFolds>>,
    ),
    index: Res<ViewIndex>,
    token_filter: Res<TokenFilter>,
    (side_panel, inner_nets, panes): (Res<SidePanel>, InnerNets, Query<&Pane>),
    views: Query<&TransitionView>,
    roots: Query<Entity, With<InspectorRoot>>,
    mut rows: Query<(Entity, &PanelRow, &mut Node, &Children), Without<InspectorRoot>>,
    mut texts: Query<(&mut Text, &mut TextFont, &mut TextColor, &mut Paint), With<PanelText>>,
    buttons: Query<&NetButtons>,
    mut shown: Local<Option<PanelKey>>,
) {
    if !inspector.open {
        // Refresh from scratch when it opens again.
        *shown = None;
        return;
    }
    let Ok(root) = roots.single() else {
        return;
    };
    let inner_views = inner_nets.get();
    // The side panel's net, while the last click was in it.
    let inner = side_panel
        .view()
        .filter(|_| side_panel.inspecting)
        .and_then(|view| Some((view, inner_views?.net_view(view)?)));
    let pane_index = side_panel
        .pane()
        .and_then(|pane| panes.get(pane).ok())
        .map(Pane::index);
    let (net, selection, index) = match (inner, pane_index) {
        (Some((_, net)), Some(pane_index)) => (net, side_panel.selection.clone(), pane_index),
        _ => (net.view(), selection.clone(), &*index),
    };
    let inner = inner.map(|(view, _)| view);
    let state_of = |t: TransitionId| {
        index
            .transitions
            .get(&t)
            .and_then(|&e| views.get(e).ok())
            .map(|view| view.state)
    };
    let view_state = match selection {
        Selection::Transition(t) => state_of(t),
        _ => None,
    };
    let chosen = match selection {
        Selection::Token { place, token } => side_panel.chosen(place, token),
        _ => 0,
    };
    let key = PanelKey {
        selection: selection.clone(),
        inner,
        epoch: net.epoch(),
        version: net.version(),
        fired: net.fired_count(),
        view_state,
        mode: *mode,
        executor: *executor,
        remote: inner_views.map(Inners::revision),
        chosen,
        local: inner_views
            .filter(|views| views.is_local())
            .map(|_| net.version()),
        follows: source.follows_history(),
        moment: (source.follows_history()
            || folds
                .as_deref()
                .is_some_and(crate::pane_history::PaneFolds::following))
        .then(|| {
            let history = history.as_deref();
            (
                history.and_then(History::moment),
                history.is_some_and(History::at_base),
            )
        }),
    };
    if shown.as_ref() == Some(&key) && !stats.is_changed() && !token_filter.is_changed() {
        return;
    }
    let follows = key.follows;
    *shown = Some(key);

    // While the drawing follows the history, a place or a token of the
    // canvas as the history has it.
    let past = match (&selection, inner, source.history()) {
        (Selection::Place(_) | Selection::Token { .. }, None, Some(fold)) => {
            let held_by = activities
                .as_deref()
                .and_then(Activities::canvas_name)
                .and_then(|name| histories.as_deref()?.get(name.as_deref()));
            let moment = history.as_deref().and_then(History::moment);
            Some(history_rows(
                &net,
                &selection,
                fold,
                source.tokens(),
                held_by,
                histories.as_deref().zip(moment),
            ))
        }
        // The side panel's net at the moment, from its own fold, while
        // the panes follow the history (DESIGN §3.14).
        (Selection::Place(_) | Selection::Token { .. }, Some(view), _) => folds
            .as_deref()
            .and_then(|folds| folds.of_view(view))
            .map(|fold| {
                let held_by = histories.as_deref().and_then(|h| h.get(Some(&fold.net)));
                let moment = history.as_deref().and_then(History::moment);
                history_rows(
                    &net,
                    &selection,
                    &fold.activity,
                    Some(&fold.tokens),
                    held_by,
                    histories.as_deref().zip(moment),
                )
            }),
        _ => None,
    };
    if let Some(mut content) = past {
        content.insert(0, Row::new(RowKind::Live, "history"));
        content.push(Row::new(RowKind::Heading, "Values"));
        content.push(Row::new(RowKind::Body, FULL_VALUE_LIVE));
        write_rows(
            &mut commands,
            root,
            &content,
            &theme,
            &mut rows,
            &mut texts,
            &buttons,
        );
        return;
    }
    // The net the canvas shows from the history, as a whole or by a part
    // the history's own rows do not cover: nothing of it is live.
    if inner.is_none() && inner_views.is_some_and(Inners::canvas_is_kept) {
        let content = kept_rows(&net, &selection, canvas_shield(inner_views));
        write_rows(
            &mut commands,
            root,
            &content,
            &theme,
            &mut rows,
            &mut texts,
            &buttons,
        );
        return;
    }
    // The canvas's firing statistics and token filter are not the inner
    // net's.
    let none = TokenFilter::default();
    let mut content = panel_rows(
        &net,
        selection,
        &stats,
        view_state,
        *mode,
        *executor,
        if inner.is_some() {
            &none
        } else {
            &token_filter
        },
        inner,
        inner_views,
        chosen,
    );
    if follows {
        content.insert(0, Row::new(RowKind::Live, "live"));
    }
    write_rows(
        &mut commands,
        root,
        &content,
        &theme,
        &mut rows,
        &mut texts,
        &buttons,
    );
}

/// What the inspector's last rows say of token values while it shows the
/// history: the history keeps labels, never a token's full value.
pub(crate) const FULL_VALUE_LIVE: &str =
    "a token's full value is shown only for the live net: the history keeps its label alone";

/// The rows for the net the canvas shows from the history (DESIGN §3.14)
/// where the history's own rows do not apply: the net as a whole by its
/// shape, or a transition, a group, a place or a token by name, under a
/// first row saying `history`, and a last saying that nothing in it is
/// live, which is why its counts, its firings and its tokens' values are
/// not shown here.
fn kept_rows(net: &NetView, selection: &Selection, shield: Shield) -> Vec<Row> {
    let body = |text: String| Row::new(RowKind::Body, text);
    let mut rows = vec![Row::new(RowKind::Live, "history")];
    match selection {
        Selection::Transition(transition) => {
            let name = net
                .transitions()
                .into_iter()
                .find(|info| info.id == *transition)
                .map_or_else(|| "<unknown>".to_string(), |info| info.name);
            rows.push(Row::new(RowKind::Title, format!("Transition: {name}")));
        }
        Selection::Group(group) => {
            rows.push(Row::new(RowKind::Title, format!("Group: {group}")));
            let (places, transitions) = group_members(net, group);
            rows.push(body(format!("places: {places}")));
            rows.push(body(format!("transitions: {transitions}")));
        }
        Selection::Place(place) | Selection::Token { place, .. } => {
            let name = net
                .place(*place)
                .map_or_else(|| "<unknown>".to_string(), |info| info.name);
            rows.push(Row::new(RowKind::Title, format!("Place: {name}")));
        }
        Selection::None => {
            rows.push(Row::new(RowKind::Title, "Inner net"));
            rows.push(body(format!("places: {}", net.places().len())));
            rows.push(body(format!("transitions: {}", net.transitions().len())));
            rows.push(body(format!("edges: {}", net.edges().len())));
            rows.push(body(closed_row(net).to_string()));
            rows.extend(shield_row(shield).map(body));
        }
    }
    rows.push(body(crate::local_views::FROM_HISTORY.to_string()));
    rows
}

/// The rows for a place or a token of the canvas as the history has it at
/// the moment shown: `fold`'s count of the place and the tokens `tokens`
/// names in it with their labels then, the rest counted as not named; a
/// token's place, label and colour then, and the nets it held, as
/// `held_by`, its net's history, knows them, with how many tokens they held
/// then where the histories in `at` tell it.
fn history_rows(
    net: &NetView,
    selection: &Selection,
    fold: &petritype_activity::Activity,
    tokens: Option<&Roster>,
    held_by: Option<&NetHistory>,
    at: Option<(&Histories, u64)>,
) -> Vec<Row> {
    let body = |text: String| Row::new(RowKind::Body, text);
    let place_name = |place: PlaceId| {
        net.place(place)
            .map_or_else(|| "<unknown>".to_string(), |info| info.name)
    };
    let mut rows = Vec::new();
    match *selection {
        Selection::Place(place) => {
            rows.push(Row::new(
                RowKind::Title,
                format!("Place: {}", place_name(place)),
            ));
            let count = fold.place(place).map_or(0, |p| p.count);
            rows.push(body(format!("count: {count}")));
            let named = tokens.map_or(&[][..], |tokens| tokens.tokens(place));
            rows.push(Row::new(RowKind::Heading, "Tokens"));
            if count == 0 {
                rows.push(body("none".to_string()));
            }
            for &token in named.iter().take(count.min(TOKEN_ROWS)) {
                let label = tokens
                    .and_then(|tokens| tokens.look(token))
                    .map_or_else(|| "(no label kept)".to_string(), |look| look.label.clone());
                rows.push(body(format!(
                    "{} {}",
                    token_number(token),
                    truncate(&label, ROW_LABEL_CHARS)
                )));
            }
            let unnamed = count.saturating_sub(named.len().min(count));
            if unnamed > 0 {
                rows.push(body(format!("{unnamed} more the history does not name")));
            }
        }
        Selection::Token { place, token } => {
            rows.push(Row::new(
                RowKind::Title,
                format!("Token {}", token_number(token)),
            ));
            rows.push(body(format!("place: {}", place_name(place))));
            let named = tokens.is_some_and(|tokens| tokens.tokens(place).contains(&token));
            if !named {
                let fate = match (held_by, at) {
                    (Some(history), Some((_, moment))) => token_fate(history.log(), moment, token),
                    _ => TokenFate::Unnamed,
                };
                let transition = |id: TransitionId| {
                    fold.transition_name(id)
                        .map_or_else(|| format!("transition {}", id.index()), str::to_owned)
                };
                rows.push(body(fate_text(fate, &place_name(place), transition)));
                return rows;
            }
            let look = tokens.and_then(|tokens| tokens.look(token));
            if let Some(colour) = look.and_then(|look| look.colour) {
                rows.push(body(format!("colour: {colour}")));
            }
            let nets = held_by.map_or(&[][..], |history| history.carried(token));
            if !nets.is_empty() {
                let inside = at.and_then(|(histories, moment)| {
                    nets.iter()
                        .map(|id| histories.count_at(id, moment))
                        .sum::<Option<usize>>()
                });
                if let Some(count) = inside {
                    rows.push(body(format!(
                        "inside: {}",
                        crate::filter::count_text(count)
                    )));
                }
            }
            rows.push(Row::new(RowKind::Heading, "Label"));
            rows.push(Row::new(
                RowKind::Block,
                look.map_or_else(
                    || "(no label kept)".to_string(),
                    |look| truncate(&look.label, BLOCK_CHARS),
                ),
            ));
            if !nets.is_empty() {
                rows.push(Row::new(RowKind::Heading, "Inner nets"));
                for id in nets {
                    rows.push(body(format!("net {id}")));
                }
            }
        }
        _ => {}
    }
    rows
}

/// What the inspector says of a token the history cannot name at the
/// moment shown, past the first page of a place read by pages or after a
/// correction of its count.
pub(crate) const NOT_NAMED: &str = "The history does not name this token at this moment.";

/// Where a token the history does not name in its place at the moment
/// shown is then, by its net's log: what the inspector says of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenFate {
    /// A launch of this transition took it, and it had not landed.
    InFlight(TransitionId),
    /// A firing of this transition took it, or for `None` it was removed,
    /// before then.
    Taken(Option<TransitionId>),
    /// It was put down after then.
    NotYet,
    /// The log does not say: the history cannot name it.
    Unnamed,
}

/// What the inspector says of a token the history does not name in
/// `place` at the moment shown, by its `fate`, a transition named by
/// `transition`: in flight with it, taken by it or removed before then,
/// put there later, or that the history cannot name it.
pub(crate) fn fate_text(
    fate: TokenFate,
    place: &str,
    transition: impl Fn(TransitionId) -> String,
) -> String {
    match fate {
        TokenFate::InFlight(id) => format!(
            "In flight at this moment, with {}: taken from {place} and not yet put down.",
            transition(id)
        ),
        TokenFate::Taken(Some(id)) => format!(
            "Not in {place} at this moment: {} took it before then.",
            transition(id)
        ),
        TokenFate::Taken(None) => {
            format!("Not in {place} at this moment: it was removed before then.")
        }
        TokenFate::NotYet => format!("Not in {place} yet at this moment: it is put there later."),
        TokenFate::Unnamed => NOT_NAMED.to_string(),
    }
}

/// Where `token` stood at `moment` by `log`, the history of its net: each
/// entry up to the moment that names it, in order, says where it went; a
/// launch that took it keeps it in flight until that transition lands or
/// fails; one put down only after the moment is not there yet. A token's
/// id is never reused within a net, so its place does not matter.
pub(crate) fn token_fate(
    log: &petritype_activity::EventLog,
    moment: u64,
    token: TokenId,
) -> TokenFate {
    use petritype_activity::Entry;
    let has = |tokens: &[(PlaceId, TokenId)]| tokens.iter().any(|(_, t)| *t == token);
    let mut fate: Option<TokenFate> = None;
    let mut present = false;
    for logged in log.iter() {
        if logged.seq > moment {
            let put = match &logged.entry {
                Entry::Fired { produced, .. } | Entry::Distributed { produced, .. } => {
                    has(produced)
                }
                Entry::Added { token: t, .. } => *t == token,
                _ => false,
            };
            if fate.is_none() && !present && put {
                return TokenFate::NotYet;
            }
            continue;
        }
        match &logged.entry {
            Entry::Launched {
                transition,
                consumed,
            } if has(consumed) => fate = Some(TokenFate::InFlight(*transition)),
            Entry::Fired {
                transition,
                consumed,
                produced,
            } => {
                if has(consumed) {
                    fate = Some(TokenFate::Taken(Some(*transition)));
                } else if has(produced) {
                    (fate, present) = (None, true);
                }
            }
            Entry::Distributed {
                transition,
                produced,
            } => {
                if fate == Some(TokenFate::InFlight(*transition)) {
                    fate = Some(TokenFate::Taken(Some(*transition)));
                } else if has(produced) {
                    (fate, present) = (None, true);
                }
            }
            Entry::Failed {
                transition,
                consumed,
                restored,
                ..
            } if has(consumed) || fate == Some(TokenFate::InFlight(*transition)) => {
                if *restored {
                    (fate, present) = (None, true);
                } else {
                    fate = Some(TokenFate::Taken(Some(*transition)));
                }
            }
            Entry::Added { token: t, .. } | Entry::Mutated { token: t, .. } if *t == token => {
                (fate, present) = (None, true);
            }
            Entry::Removed { token: t, .. } if *t == token => {
                fate = Some(TokenFate::Taken(None));
            }
            _ => {}
        }
    }
    fate.unwrap_or(TokenFate::Unnamed)
}

/// Writes `content` into the panel's rows: each row's text, size, colour,
/// margin and buttons, the rows it needs made and the rest hidden.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn write_rows(
    commands: &mut Commands,
    root: Entity,
    content: &[Row],
    theme: &Theme,
    rows: &mut Query<(Entity, &PanelRow, &mut Node, &Children), Without<InspectorRoot>>,
    texts: &mut Query<(&mut Text, &mut TextFont, &mut TextColor, &mut Paint), With<PanelText>>,
    buttons: &Query<&NetButtons>,
) {
    let palette = theme.palette();
    let mut used = vec![false; content.len()];
    for (entity, row, mut node, children) in rows.iter_mut() {
        let Some(wanted) = content.get(row.0) else {
            if node.display != Display::None {
                node.display = Display::None;
            }
            continue;
        };
        used[row.0] = true;
        for child in children {
            if let Ok((mut text, mut font, mut colour, mut paint)) = texts.get_mut(*child) {
                if text.0 != wanted.text {
                    text.0.clone_from(&wanted.text);
                }
                let size = bevy::text::FontSize::Px(wanted.kind.font_size());
                if font.font_size != size {
                    font.font_size = size;
                }
                if *paint != wanted.kind.paint() {
                    *paint = wanted.kind.paint();
                    colour.0 = palette.of(*paint);
                }
            }
        }
        if node.display != Display::Flex {
            node.display = Display::Flex;
        }
        if node.margin != wanted.kind.margin() {
            node.margin = wanted.kind.margin();
        }
        // A net's buttons, for the net the row is about now.
        let held = children
            .iter()
            .find_map(|child| buttons.get(child).ok().map(|net| (child, net.0)));
        match (held, wanted.kind.buttons()) {
            (Some((_, had)), Some(net)) if had == net => {}
            (held, wanted) => {
                if let Some((child, _)) = held {
                    commands.entity(child).despawn();
                }
                if let Some(net) = wanted {
                    spawn_net_buttons(commands, entity, net, &palette);
                }
            }
        }
    }
    for (k, wanted) in content.iter().enumerate() {
        if used[k] {
            continue;
        }
        let row = commands
            .spawn((
                PanelRow(k),
                Node {
                    width: Val::Percent(100.0),
                    flex_shrink: 0.0,
                    flex_direction: FlexDirection::Column,
                    margin: wanted.kind.margin(),
                    ..default()
                },
                ChildOf(root),
            ))
            .id();
        commands.spawn((
            PanelText,
            Text::new(wanted.text.clone()),
            TextFont::from_font_size(wanted.kind.font_size()),
            // Wrap at words, and inside a word too long for the panel (a
            // type path, a JSON string), rather than overflow.
            TextLayout::new(Justify::Left, LineBreak::WordOrCharacter),
            TextColor(palette.of(wanted.kind.paint())),
            wanted.kind.paint(),
            Node {
                width: Val::Percent(100.0),
                ..default()
            },
            ChildOf(row),
        ));
        if let Some(net) = wanted.kind.buttons() {
            spawn_net_buttons(commands, row, net, &palette);
        }
    }
}

/// The Descend, Window and Panel buttons of a net's row, under its text.
fn spawn_net_buttons(
    commands: &mut Commands,
    row: Entity,
    net: usize,
    palette: &crate::theme::Palette,
) {
    let strip = commands
        .spawn((
            NetButtons(net),
            Node {
                flex_direction: FlexDirection::Row,
                column_gap: Val::Px(4.0),
                margin: UiRect::vertical(Val::Px(2.0)),
                ..default()
            },
            ChildOf(row),
        ))
        .id();
    for (button, label) in [
        (NetButton::Descend(net), "Descend"),
        (NetButton::Window(net), "Window"),
        (NetButton::Panel(net), "Panel"),
    ] {
        commands
            .spawn((
                Button,
                button,
                Node {
                    padding: UiRect::axes(Val::Px(8.0), Val::Px(3.0)),
                    ..default()
                },
                BackgroundColor(palette.button_idle),
                ChildOf(strip),
            ))
            .with_children(|b| {
                b.spawn((
                    Text::new(label),
                    TextFont::from_font_size(12.0),
                    TextColor(palette.button_text),
                    Paint::ButtonText,
                ));
            });
    }
}

/// Acts on a net's buttons, for the token selected on the canvas: Descend
/// shows that net on the canvas, Window opens it in a window of its own,
/// Panel unfolds the side panel on it; each chooses it for the side panel
/// (DESIGN §3.5).
fn press_net_buttons(
    buttons: Query<(&Interaction, &NetButton), Changed<Interaction>>,
    selection: Res<Selection>,
    mut panel: ResMut<SidePanel>,
    mut windows: ResMut<InnerWindows>,
    mut inner: InnerNetsMut,
) {
    // A subnet place's one net, its subnet (DESIGN §3.12): the side panel
    // follows the selection to it.
    if let Selection::Place(place) = *selection {
        for (interaction, button) in &buttons {
            if *interaction != Interaction::Pressed {
                continue;
            }
            match *button {
                NetButton::Descend(_) => {
                    if let Some(mut inner) = inner.get() {
                        inner.descend_subnet(place);
                    }
                }
                NetButton::Window(_) => windows.ask_subnet(place),
                NetButton::Panel(_) => panel.open = true,
            }
        }
        return;
    }
    let Selection::Token { place, token } = *selection else {
        return;
    };
    for (interaction, button) in &buttons {
        if *interaction != Interaction::Pressed {
            continue;
        }
        panel.choose(place, token, button.net());
        match *button {
            NetButton::Descend(net) => {
                if let Some(mut inner) = inner.get() {
                    inner.descend(place, token, net);
                }
            }
            NetButton::Window(net) => windows.ask(place, token, net),
            NetButton::Panel(_) => panel.open = true,
        }
    }
}

/// Colours a net's buttons: Panel lit while the side panel shows that net,
/// Descend and Window dim when they would do nothing.
fn style_net_buttons(
    theme: Res<Theme>,
    selection: Res<Selection>,
    panel: Res<SidePanel>,
    inner: InnerNets,
    mut buttons: Query<(&Interaction, &NetButton, &mut BackgroundColor)>,
) {
    let palette = theme.palette();
    let selected = selection.clone();
    if !matches!(selected, Selection::Token { .. } | Selection::Place(_)) {
        return;
    }
    let inner = inner.get();
    for (interaction, button, mut background) in &mut buttons {
        let net = button.net();
        // Whether it would do nothing, and whether the panel shows its net:
        // a token's net by its number, or a subnet place's subnet.
        let (blocked, shown) = match selected {
            Selection::Token { place, token } => (
                inner.is_none_or(|inner| inner.descend_blocker(place, token, net).is_some()),
                panel.chosen(place, token) == net && panel.following() == Some((place, token)),
            ),
            Selection::Place(place) => (
                inner.is_none_or(|inner| inner.subnet_blocker(place).is_some()),
                panel.following_subnet() == Some(place),
            ),
            _ => (true, false),
        };
        let dim = match button {
            NetButton::Panel(_) => false,
            _ => blocked,
        };
        let lit = matches!(button, NetButton::Panel(_)) && panel.open && shown;
        let colour = match interaction {
            _ if dim => palette.button_idle.with_alpha(0.35),
            Interaction::Pressed => palette.button_active,
            _ if lit => palette.button_active,
            Interaction::Hovered => palette.button_hover,
            Interaction::None => palette.button_idle,
        };
        if background.0 != colour {
            background.0 = colour;
        }
    }
}

/// The wheel scrolls the panel while the pointer is over it.
fn scroll_panel(
    mut wheel: MessageReader<MouseWheel>,
    pointer: Res<UiPointer>,
    mut panel: Query<(&mut ScrollPosition, &ComputedNode), With<InspectorRoot>>,
) {
    scroll_with_wheel(&mut wheel, panel.iter_mut().filter(|_| pointer.over_panel));
}

/// Scrolls each of `nodes`, nodes that scroll their content, by the wheel's
/// messages this frame: a line of the wheel is [`SCROLL_LINE`] logical
/// pixels, positive up, and a node scrolls from the top of its content to
/// as far as the content goes past its visible height. Reads every message,
/// so that none waits for the next frame, and goes through `nodes` only
/// when the wheel moved, so that a caller can filter them by where the
/// pointer is. The inspector, the settings window and the filter bar all
/// scroll with it.
pub(crate) fn scroll_with_wheel<'a>(
    wheel: &mut MessageReader<MouseWheel>,
    nodes: impl IntoIterator<Item = (Mut<'a, ScrollPosition>, &'a ComputedNode)>,
) {
    let delta: f32 = wheel
        .read()
        .map(|e| match e.unit {
            MouseScrollUnit::Line => e.y * SCROLL_LINE,
            MouseScrollUnit::Pixel => e.y,
        })
        .sum();
    if delta == 0.0 {
        return;
    }
    for (mut scroll, computed) in nodes {
        let visible = computed.size().y * computed.inverse_scale_factor();
        let content = computed.content_size().y * computed.inverse_scale_factor();
        let max = (content - visible).max(0.0);
        scroll.y = (scroll.y - delta).clamp(0.0, max);
    }
}

/// A ring around the selected place, transition or token, in the
/// palette's selection colour.
fn draw_selection(
    mut gizmos: Gizmos,
    selection: Res<Selection>,
    index: Res<ViewIndex>,
    layout: Res<LayoutRes>,
    theme: Res<Theme>,
    nodes: Query<(&GlobalTransform, Has<TokenOverflow>, Has<FilteredOut>)>,
    ghosts: Query<(&GhostView, &GlobalTransform)>,
) {
    let colour = theme.palette().of(Paint::Selection);
    // The ghosts of a selected place are ringed too: they are it.
    if let Selection::Place(place) = *selection {
        for (ghost, at) in &ghosts {
            if ghost.place == place {
                for k in 0..2 {
                    gizmos.circle_2d(
                        at.translation().truncate(),
                        layout.ghost_radius + 3.0 + k as f32,
                        colour,
                    );
                }
            }
        }
    }
    // A group is ringed round its closed box or its open frame (DESIGN
    // §3.13).
    if let Selection::Group(group) = &*selection {
        if index.by_group.contains_key(group) {
            for k in 0..3 {
                group_outline(
                    &mut gizmos,
                    &layout,
                    group,
                    Vec2::ZERO,
                    5.0 + k as f32,
                    colour,
                );
            }
        }
        return;
    }
    // A node hidden in a closed group's box: the box, which stands for it.
    let node = match *selection {
        Selection::Place(place) | Selection::Token { place, .. } => {
            Some(crate::LayoutNode::Place(place))
        }
        Selection::Transition(transition) => Some(crate::LayoutNode::Transition(transition)),
        Selection::None | Selection::Group(_) => None,
    };
    if let Some(group) = node.and_then(|node| layout.hidden_in(node)) {
        for k in 0..3 {
            group_outline(
                &mut gizmos,
                &layout,
                group,
                Vec2::ZERO,
                5.0 + k as f32,
                colour,
            );
        }
        return;
    }
    let entity = match *selection {
        Selection::None | Selection::Group(_) => None,
        Selection::Place(p) => index.places.get(&p),
        Selection::Transition(t) => index.transitions.get(&t),
        Selection::Token { token, .. } => index.tokens.get(&token),
    };
    let Some((at, overflow, filtered)) = entity.and_then(|&e| nodes.get(e).ok()) else {
        return;
    };
    if overflow || filtered {
        return;
    }
    let centre = at.translation().truncate();
    // Three lines a unit apart, for a ring that reads as thicker than an
    // outline.
    for k in 0..3 {
        let k = k as f32;
        match *selection {
            Selection::Place(place) => {
                place_outline(&mut gizmos, &layout, place, centre, 5.0 + k, colour);
            }
            Selection::Transition(_) => {
                gizmos.rect_2d(
                    centre,
                    layout.transition_size.to_bevy() + Vec2::splat(10.0 + 2.0 * k),
                    colour,
                );
            }
            Selection::Token { .. } => {
                gizmos
                    .circle_2d(centre, layout.token_radius + 2.0 + k, colour)
                    .resolution(32);
            }
            Selection::None | Selection::Group(_) => {}
        }
    }
}

/// `yes` or `no`.
fn yes_no(flag: bool) -> &'static str {
    if flag { "yes" } else { "no" }
}

/// A token's number, as `#7`.
fn token_number(token: TokenId) -> String {
    format!("#{token}")
}

/// How an input edge reads its place, as the panel says it: its kind's
/// name (`Take`, `Read`, or `Drain`, `Survey` and `ReadAll` for the three
/// that accept an empty place), and for a keyed edge its filter too,
/// `TakeWhere class in {Bird}`, or for one that chooses by another input of
/// the firing `MutateWhere name = Orders.courier` and `ReadWhere leader =
/// Inspections.leader`, its places named by `place_name`. Last, after a
/// comma, the ports of its tokens' nets the edge says it reaches, as the
/// canvas writes them beside it ([`reach_text`]): `Mutate, reaches Orders
/// In`.
fn edge_kind_text(
    kind: EdgeKind,
    filter: Option<&Filter>,
    reaches: &[String],
    place_name: impl Fn(PlaceId) -> String,
) -> String {
    let text = match filter {
        Some(filter) => format!("{kind:?} {}", filter_text(filter, place_name)),
        None => format!("{kind:?}"),
    };
    match reach_text(reaches) {
        Some(reach) => format!("{text}, {reach}"),
        None => text,
    }
}

/// Everything the panel says, row by row: about the net `net` views, the
/// canvas's or, with `inner`, the side panel's inner view's. `views` are
/// the source's inner views, and `chosen` the net of a selected token the
/// side panel shows.
#[allow(clippy::too_many_arguments)]
fn panel_rows(
    net: &NetView,
    selection: Selection,
    stats: &FiringStats,
    view_state: Option<TransitionState>,
    mode: RunMode,
    executor: Executor,
    token_filter: &TokenFilter,
    inner: Option<InnerViewId>,
    views: Option<Inners>,
    chosen: usize,
) -> Vec<Row> {
    let places = net.places();
    let transitions = net.transitions();
    let place_names: HashMap<PlaceId, &str> = places
        .iter()
        .map(|info| (info.id, info.name.as_str()))
        .collect();
    let transition_names: HashMap<TransitionId, &str> = transitions
        .iter()
        .map(|info| (info.id, info.name.as_str()))
        .collect();
    let place_name = |p: PlaceId| place_names.get(&p).copied().unwrap_or("<unknown>");
    // A place as a keyed edge's filter names it: a port by its pair,
    // `Yard/Bay`, as petritype-dot writes it, its own name being unique only
    // among its subnet place's ports.
    let filter_place_name = |p: PlaceId| match places.iter().find(|info| info.id == p) {
        Some(PlaceSummary {
            kind: PlaceKind::Port(subnet),
            name,
            ..
        }) => format!("{}/{name}", place_name(*subnet)),
        _ => place_name(p).to_string(),
    };
    let transition_name =
        |t: TransitionId| transition_names.get(&t).copied().unwrap_or("<unknown>");
    let body = |text: String| Row::new(RowKind::Body, text);
    let filtering = token_filter.is_active();
    let effective = token_filter.effective();
    let mut rows = Vec::new();

    match selection {
        Selection::None if inner.is_some() => {
            rows.push(Row::new(RowKind::Title, "Inner net"));
            rows.push(body(format!("places: {}", places.len())));
            rows.push(body(format!("transitions: {}", transitions.len())));
            rows.push(body(closed_row(net).to_string()));
            if let (Some(views), Some(view)) = (views, inner) {
                rows.extend(shield_row(views.shield_of(view)).map(body));
                rows.extend(inner_rows(views, view).into_iter().map(body));
            }
            rows.push(Row::new(
                RowKind::Heading,
                "Click a place or transition in the panel.",
            ));
        }
        Selection::None => {
            rows.push(Row::new(RowKind::Title, "Net"));
            rows.push(body(format!("places: {}", places.len())));
            rows.push(body(format!("transitions: {}", transitions.len())));
            rows.push(body(format!("edges: {}", net.edges().len())));
            rows.push(body(closed_row(net).to_string()));
            rows.extend(shield_row(canvas_shield(views)).map(body));
            rows.push(body(format!("fired: {}", net.fired_count())));
            // What only a net in process can say.
            let local = net.local();
            if let Some(local) = local {
                rows.push(body(format!("tie-break: {:?}", local.tie_break())));
                rows.push(body(format!("resettable: {}", yes_no(net.is_resettable()))));
            }
            rows.push(body(format!("run mode: {}", mode.label())));
            if local.is_some() {
                let executor = match executor {
                    Executor::Threads => "threads",
                    Executor::Inline => "inline",
                };
                rows.push(body(format!("executor: {executor}")));
            }
            // What only a remote net can say.
            if let Some(remote) = net.remote() {
                rows.extend(remote_rows(remote).into_iter().map(body));
            }
            // A net in process's inner net shown on the canvas.
            if let Some(views) = views.filter(|views| views.is_local())
                && let Some(view) = views.shown()
            {
                rows.push(body("source: in process".to_string()));
                rows.extend(inner_rows(views, view).into_iter().map(body));
                rows.push(body("Backspace: up".to_string()));
            }
            if filtering {
                rows.push(body(format!(
                    "token filter: {}",
                    filter_text(&effective, |p| place_name(p).to_string())
                )));
            }
            rows.push(Row::new(RowKind::Heading, "Click a place or transition."));
        }
        // A group, open or closed (DESIGN §3.13): what it gathers, and what
        // its box counts.
        Selection::Group(group) => {
            rows.push(Row::new(RowKind::Title, format!("Group: {group}")));
            if !net.groups().contains(&group) {
                rows.push(body("This group is not in the net.".to_string()));
                return rows;
            }
            let (places, transitions) = group_members(net, &group);
            rows.push(body(format!("places: {places}")));
            rows.push(body(format!("transitions: {transitions}")));
            rows.push(body(format!(
                "inside: {}",
                crate::filter::count_text(group_count(net, &group))
            )));
            rows.push(Row::new(
                RowKind::Heading,
                "O or a double-click opens or closes it.",
            ));
        }
        Selection::Place(place) => {
            let Some(info) = places.iter().find(|info| info.id == place) else {
                rows.push(Row::new(RowKind::Title, "Place"));
                rows.push(body("This place is not in the net.".to_string()));
                return rows;
            };
            if info.kind == PlaceKind::Subnet {
                rows.extend(subnet_rows(net, info, views, inner));
                return rows;
            }
            match info.kind {
                // A port is named by its pair: its subnet place, and its own
                // name, unique among that place's ports (DESIGN §3.12).
                PlaceKind::Port(subnet) => {
                    rows.push(Row::new(RowKind::Title, format!("Port: {}", info.name)));
                    rows.push(body(format!("of: {}", place_name(subnet))));
                    rows.push(body(
                        "its tokens are its subnet's, numbered by the subnet".to_string(),
                    ));
                }
                _ => {
                    rows.push(Row::new(RowKind::Title, format!("Place: {}", info.name)));
                    // Any net may mark a port, the loaded net too, which
                    // has no net around it but the program and the runner
                    // outside it.
                    if info.port {
                        rows.push(body(PORT_ROW.to_string()));
                    }
                }
            }
            rows.push(body(format!(
                "token type: {}",
                truncate(&info.type_name, TYPE_CHARS)
            )));
            // Only the tokens the token filter lets through are listed; the
            // rest are counted, never shown.
            let (matching, hidden): (Vec<TokenId>, Vec<TokenId>) = net
                .tokens(place)
                .into_iter()
                .partition(|&token| !filtering || net.matches(&effective, place, token));
            // Under a projection, the process says how many match: the
            // rest are not listed at all (DESIGN §3.6).
            let projected = net.projected_matching(place);
            if let Some(matching) = projected {
                rows.push(body(format!(
                    "count: {matching} of {} match, projected",
                    info.count
                )));
            } else if filtering {
                rows.push(body(format!(
                    "count: {} ({} hidden by the token filter)",
                    info.count,
                    hidden.len()
                )));
            } else {
                rows.push(body(format!("count: {}", info.count)));
            }
            if !info.key_names.is_empty() {
                rows.push(body(format!("keys: {}", info.key_names.join(", "))));
            }
            if info.nested || info.stepping.is_some() {
                rows.push(body("holds nets: yes".to_string()));
            }
            if let Some(stepping) = info.stepping {
                rows.push(body(format!("stepping: {}", stepping_text(stepping))));
            }
            rows.push(body(
                "order: FIFO, the oldest token is taken first".to_string(),
            ));

            let hidden_count = match projected {
                Some(matching) => info.count.saturating_sub(matching),
                None => hidden.len(),
            };
            rows.push(Row::new(
                RowKind::Heading,
                if filtering || projected.is_some() {
                    format!("Tokens ({hidden_count} hidden)")
                } else {
                    "Tokens".to_string()
                },
            ));
            if matching.is_empty() {
                rows.push(body("none".to_string()));
            }
            for &token in matching.iter().take(TOKEN_ROWS) {
                let label = net.label(place, token).unwrap_or_default();
                rows.push(body(format!(
                    "{} {}",
                    token_number(token),
                    truncate(&label, ROW_LABEL_CHARS)
                )));
            }
            // Past what is listed: the matching tokens beyond the rows, and
            // for a remote place, the tokens the mirror does not know.
            let rest = info.count - hidden_count.min(info.count);
            if rest > TOKEN_ROWS.min(matching.len()) {
                rows.push(body(format!(
                    "... and {} more",
                    rest - TOKEN_ROWS.min(matching.len())
                )));
            }

            let mut takers = Vec::new();
            let mut fillers = Vec::new();
            for edge in net.edges() {
                match edge {
                    EdgeInfo::Input {
                        place: p,
                        transition,
                        kind,
                        filter,
                        reaches,
                        ..
                    } if p == place => {
                        takers.push(format!(
                            "{} ({})",
                            transition_name(transition),
                            edge_kind_text(kind, filter.as_ref(), &reaches, filter_place_name)
                        ));
                    }
                    EdgeInfo::Output {
                        transition,
                        place: p,
                        slot,
                    } if p == place => {
                        fillers.push(format!("{} (output {slot})", transition_name(transition)));
                    }
                    _ => {}
                }
            }
            rows.push(Row::new(RowKind::Heading, "Read or taken by"));
            if takers.is_empty() {
                rows.push(body("none".to_string()));
            }
            rows.extend(takers.into_iter().map(body));
            rows.push(Row::new(RowKind::Heading, "Filled by"));
            if fillers.is_empty() {
                rows.push(body("none".to_string()));
            }
            rows.extend(fillers.into_iter().map(body));
        }
        Selection::Transition(transition) => {
            let Some(info) = transitions.iter().find(|info| info.id == transition) else {
                rows.push(Row::new(RowKind::Title, "Transition"));
                rows.push(body("This transition is not in the net.".to_string()));
                return rows;
            };
            rows.push(Row::new(
                RowKind::Title,
                format!("Transition: {}", info.name),
            ));
            if let Some(state) = view_state {
                rows.push(body(format!("state: {}", state_label(state))));
            }
            match net.priority_of(transition) {
                // No choice ranks a `NaN`, so a step by priority fails.
                Some(priority) if priority.is_nan() => rows.push(body(
                    "priority: NaN, which ranks nowhere: a step by priority fails while it is \
                     fireable"
                        .to_string(),
                )),
                Some(priority) => rows.push(body(format!("priority: {priority}"))),
                None => {}
            }
            rows.push(body(format!("enabled: {}", yes_no(info.enabled))));
            rows.push(body(format!("in flight: {}", yes_no(info.in_flight))));
            if let Some(detachable) = info.detachable {
                rows.push(body(format!("detachable: {}", yes_no(detachable))));
            }
            let record = stats.of(transition);
            rows.push(body(format!("times fired: {}", record.fired)));
            rows.push(body(format!(
                "last failure: {}",
                record
                    .last_failure
                    .as_deref()
                    .map_or_else(|| "none".to_string(), |e| truncate(e, BLOCK_CHARS))
            )));

            rows.push(Row::new(RowKind::Heading, "Inputs"));
            if info.inputs.is_empty() {
                rows.push(body("none".to_string()));
            }
            // A keyed edge's filter and the ports an edge reaches, from the
            // edges: the summary's inputs carry the kind alone.
            let edges = net.edges();
            for &(place, kind) in &info.inputs {
                let (filter, reaches) = edges
                    .iter()
                    .find_map(|edge| match edge {
                        EdgeInfo::Input {
                            place: p,
                            transition: t,
                            filter,
                            reaches,
                            ..
                        } if *p == place && *t == transition => {
                            Some((filter.as_ref(), reaches.as_slice()))
                        }
                        _ => None,
                    })
                    .unwrap_or((None, &[]));
                rows.push(body(format!(
                    "{} ({})",
                    place_name(place),
                    edge_kind_text(kind, filter, reaches, filter_place_name)
                )));
            }
            rows.push(Row::new(RowKind::Heading, "Outputs"));
            if info.outputs.is_empty() {
                rows.push(body("none".to_string()));
            }
            for &place in &info.outputs {
                rows.push(body(place_name(place).to_string()));
            }
            if let Some(params) = &info.params {
                rows.push(Row::new(RowKind::Heading, "Params"));
                if params.is_empty() {
                    rows.push(body("none".to_string()));
                }
                for param in params {
                    rows.push(body(truncate(param, TYPE_CHARS)));
                }
            }
            if !info.detail.is_empty() {
                rows.push(Row::new(RowKind::Heading, "Detail"));
                for (key, value) in &info.detail {
                    rows.push(body(format!("{key}: {}", truncate(value, BLOCK_CHARS))));
                }
            }
            if inner.is_some() {
                rows.push(body("times fired counts the canvas's net only".to_string()));
            }
        }
        Selection::Token { place, token } => {
            rows.push(Row::new(
                RowKind::Title,
                format!("Token {}", token_number(token)),
            ));
            rows.push(body(format!("place: {}", place_name(place))));
            let Some(label) = net.label(place, token) else {
                rows.push(body(
                    "This token is no longer in the net: a firing took it.".to_string(),
                ));
                return rows;
            };
            // Never shown: the selection refuses such a token, and this says
            // nothing of it in the frame before it does.
            if filtering && !net.matches(&effective, place, token) {
                rows.push(body(
                    "This token is hidden by the token filter.".to_string(),
                ));
                return rows;
            }
            // The tokens its nets hold between them, which its badge shows,
            // as a subnet place's and a group's are said.
            if let Some(count) = net.inner_count(place, token) {
                rows.push(body(format!(
                    "inside: {}",
                    crate::filter::count_text(count)
                )));
            }
            if let Some(keys) = net.keys(place, token).filter(|keys| !keys.is_empty()) {
                rows.push(Row::new(RowKind::Heading, "Keys"));
                for (name, value) in keys.iter() {
                    rows.push(body(format!("{name}: {value}")));
                }
            }
            // Its colour, which it is drawn in: a remote runtime's, or the
            // style its place is declared with in process; a token without
            // one keeps the theme's, and says nothing.
            if let Some(colour) = net.colour(place, token) {
                let [r, g, b, _] = colour.to_srgba().to_u8_array();
                rows.push(body(format!("colour: #{r:02x}{g:02x}{b:02x}")));
            }
            rows.push(Row::new(RowKind::Heading, "Label"));
            rows.push(Row::new(RowKind::Block, truncate(&label, BLOCK_CHARS)));
            if let Some(nets) = net.inner_nets(place, token) {
                rows.push(Row::new(RowKind::Heading, "Inner nets"));
                // The canvas's token: its nets can be descended into, opened
                // in a window and shown in the panel, each on its own. The
                // side panel's token is the canvas's to descend from.
                let blocker = match (views, inner) {
                    (Some(_), Some(_)) => Some("descend into it from the canvas".to_string()),
                    (Some(views), None) => views.descend_blocker(place, token, 0),
                    (None, _) => Some("no inner views here".to_string()),
                };
                let several = nets.len() > 1;
                for (k, held) in nets.iter().enumerate() {
                    let name = if held.name.is_empty() {
                        "(unnamed)"
                    } else {
                        held.name.as_str()
                    };
                    let noun = if held.count == 1 { "token" } else { "tokens" };
                    let mut text = match &held.template {
                        Some(template) => {
                            format!("{name}: {} {noun}, template {template}", held.count)
                        }
                        None => format!("{name}: {} {noun}", held.count),
                    };
                    if several && k == chosen {
                        text.push_str(" (the panel's)");
                    }
                    let buttons = views.is_some() && inner.is_none();
                    rows.push(Row::new(RowKind::Net(k, buttons), text));
                }
                rows.push(body(match &blocker {
                    None => "Enter: descend".to_string(),
                    Some(why) => why.clone(),
                }));
                if let (Some(views), None, Some(peeked)) = (views, inner, nets.get(chosen)) {
                    rows.extend(peek_rows(
                        views,
                        place,
                        token,
                        &peeked.name,
                        &peeked.nested_id,
                    ));
                }
            }
            // A token of a serializable place in process: its JSON, or why
            // it has none, a `NaN` it holds or a `Serialize` that refused.
            #[cfg(feature = "serde")]
            match net.local().and_then(|local| local.json(place, token)) {
                Some(Ok(json)) => {
                    rows.push(Row::new(RowKind::Heading, "JSON"));
                    rows.push(Row::new(
                        RowKind::Block,
                        truncate(&format!("{json:#}"), BLOCK_CHARS),
                    ));
                }
                Some(Err(none)) => {
                    rows.push(Row::new(RowKind::Heading, "JSON"));
                    rows.push(body(none.to_string()));
                }
                None => {}
            }
            // A remote token's full value, fetched with `get_token` when it
            // was selected.
            if net.remote().is_some() {
                match net.token_value(token) {
                    Some(TokenValue::Json(value)) => {
                        let pretty = serde_json::to_string_pretty(value)
                            .unwrap_or_else(|_| value.to_string());
                        rows.push(Row::new(RowKind::Heading, "JSON"));
                        rows.push(Row::new(RowKind::Block, truncate(&pretty, BLOCK_CHARS)));
                    }
                    Some(TokenValue::Text(text)) => {
                        rows.push(Row::new(RowKind::Heading, "Value"));
                        rows.push(Row::new(RowKind::Block, truncate(text, BLOCK_CHARS)));
                    }
                    None if net.token_unfetchable(token) => {
                        rows.push(body("the full value could not be fetched".to_string()));
                    }
                    None => rows.push(body("fetching the full value...".to_string())),
                }
            }
        }
    }
    rows
}

/// The rows for a subnet place (DESIGN §3.12): its name, its template's,
/// its stepping rule, the count inside, each port with its count, and the
/// subnet itself with the Descend, Window and Panel buttons a token's net
/// has, on the canvas's net, then `Enter: descend` or why not.
fn subnet_rows(
    net: &NetView,
    info: &PlaceSummary,
    views: Option<Inners>,
    inner: Option<InnerViewId>,
) -> Vec<Row> {
    let body = |text: String| Row::new(RowKind::Body, text);
    let mut rows = vec![Row::new(
        RowKind::Title,
        format!("Subnet place: {}", info.name),
    )];
    let subnet = net.subnet(info.id);
    rows.push(body(
        match subnet.as_ref().and_then(|s| s.template.as_deref()) {
            Some(template) => format!("template: {template}"),
            None => "template: none known".to_string(),
        },
    ));
    if let Some(stepping) = info.stepping {
        rows.push(body(format!("stepping: {}", stepping_text(stepping))));
    }
    let count = subnet.as_ref().map_or(0, |subnet| subnet.count);
    rows.push(body(format!(
        "inside: {}",
        crate::filter::count_text(count)
    )));
    rows.push(Row::new(RowKind::Heading, "Ports"));
    let ports = net.ports(info.id);
    if ports.is_empty() {
        rows.push(body("none".to_string()));
    }
    for port in ports {
        let name = net.place(port).map(|port| port.name).unwrap_or_default();
        rows.push(body(format!(
            "{name}: {}",
            crate::filter::count_text(net.count(port))
        )));
    }
    rows.push(Row::new(RowKind::Heading, "Subnet"));
    // The canvas's place: its subnet can be descended into, opened in a
    // window and shown in the panel. The side panel's is the canvas's to
    // descend from.
    let blocker = match (views, inner) {
        (Some(_), Some(_)) => Some("descend into it from the canvas".to_string()),
        (Some(views), None) => views.subnet_blocker(info.id),
        (None, _) => Some("no inner views here".to_string()),
    };
    let buttons = views.is_some() && inner.is_none();
    rows.push(Row::new(
        RowKind::Net(0, buttons),
        format!("{}: {}", info.name, crate::filter::count_text(count)),
    ));
    rows.push(body(match blocker {
        None => "Enter: descend".to_string(),
        Some(why) => why,
    }));
    rows
}

/// A place's stepping rule in plain words, as the inspector shows it: when
/// the nets the place holds fire, beside the net around them (protocol
/// §12.3).
fn stepping_text(stepping: Stepping) -> &'static str {
    match stepping {
        Stepping::InnerFirst => "inner first: its nets fire until they rest, then this net",
        Stepping::TakeTurns => "take turns: its nets and this net fire in turn",
        Stepping::OuterFirst => "outer first: its nets fire when this net has nothing to fire",
        Stepping::Passive => "passive: only a body or the program steps its nets",
        _ => "a rule this viewer does not know",
    }
}

/// What a peek into the token's net the side panel shows (its first by
/// default) found, under `Inside cabin`: each place with its count, and the
/// fireable transitions; `peeking inside...` until a remote answer comes.
fn peek_rows(
    views: Inners,
    place: PlaceId,
    token: TokenId,
    name: &str,
    nested_id: &str,
) -> Vec<Row> {
    let name = if name.is_empty() { "its net" } else { name };
    let mut rows = vec![Row::new(RowKind::Heading, format!("Inside {name}"))];
    let peek = match views.peek(place, token, nested_id) {
        Peeked::Gone => {
            rows.push(Row::new(RowKind::Body, GONE));
            return rows;
        }
        Peeked::Asking => {
            rows.push(Row::new(RowKind::Body, "peeking inside..."));
            return rows;
        }
        Peeked::Found(peek) => peek,
    };
    for (place, count) in &peek.places {
        rows.push(Row::new(RowKind::Body, format!("{place}: {count}")));
    }
    rows.push(Row::new(
        RowKind::Body,
        if peek.fireable.is_empty() {
            "fireable: none".to_string()
        } else {
            format!("fireable: {}", peek.fireable.join(", "))
        },
    ));
    rows.push(Row::new(
        RowKind::Body,
        closed_text(peek.closed, peek.marks_port),
    ));
    // The peeked net is held by the net the canvas shows.
    if let Some(shield) = shield_row(views.shield_within(views.canvas_view())) {
        rows.push(Row::new(RowKind::Body, shield));
    }
    rows
}

/// The row of a place its net marks a port, which the program, a runner
/// and a net around it reach from outside, the net closed or open (DESIGN
/// §3.16, §3.17).
const PORT_ROW: &str = "port: yes, reached from outside this net";

/// Whether tokens from outside a net land only at its ports, in plain
/// words (DESIGN §3.17): the row of a peek, where `closed` is what
/// [`NetView::is_closed`] says and `marks_port` whether the net marks one
/// of its own places a port. A net is closed unless it declares itself
/// open, and a closed net that marks no port takes nothing from outside.
fn closed_text(closed: bool, marks_port: bool) -> &'static str {
    match (closed, marks_port) {
        (true, true) => "closed: writes from outside land only at its ports",
        (true, false) => "closed: it marks no port, so nothing from outside can be put into it",
        (false, _) => "open: declared open, writes from outside land at any place",
    }
}

/// The row after a net's own rule when a closed net around it shields it
/// (DESIGN §3.17): the program, its drivers and the runner write nothing
/// into it, at a port or not, as the library refuses them
/// (`ClosedRefusal::Around`), naming the nearest closed net around as the
/// breadcrumb does. `None` when every net around is declared open, or
/// none is around.
fn shield_row(shield: Shield) -> Option<String> {
    match shield {
        Shield::None => None,
        Shield::By(net) => Some(format!(
            "shielded by {net}, closed: the program and the runner write nothing into it"
        )),
        Shield::Unknown => Some(SHIELD_UNKNOWN.to_string()),
    }
}

/// The shield row's words when a net around the one shown is one the views
/// have not read, or cannot place.
const SHIELD_UNKNOWN: &str = "shield: not known, a net around it is not read";

/// What shields the net the canvas shows: the nets around the view it
/// shows, or nothing for the loaded net or the net in process.
fn canvas_shield(views: Option<Inners>) -> Shield {
    views
        .and_then(|views| views.canvas_view().map(|view| views.shield_of(view)))
        .unwrap_or(Shield::None)
}

/// [`closed_text`] for a net shown: the row of the overview, of the side
/// panel's net and of the net the canvas shows from the history.
fn closed_row(net: &NetView) -> &'static str {
    closed_text(net.is_closed(), net.places().iter().any(|place| place.port))
}

/// The overview's rows for an inner view's net: where it is and what has
/// fired. A net in process's has no address but the levels it is at.
fn inner_rows(views: Inners, view: InnerViewId) -> Vec<String> {
    let mut rows = Vec::new();
    match views.remote() {
        Some(remote) => {
            if let Some(address) = remote.inner_address(view) {
                if let Some(outer) = remote.outer_net_name() {
                    rows.push(format!("inside: {outer}"));
                }
                rows.push(format!("address: {}", path_text(&address.path)));
                rows.push(format!("nested id: {}", address.nested_id));
            }
        }
        None => {
            if let Some(crumb) = views.breadcrumb(view) {
                rows.push(format!("inside: {crumb}"));
            }
        }
    }
    if let Some((inner, outer)) = views.fired(view) {
        rows.push(fired_text(inner, outer));
    }
    rows
}

/// The overview's rows for a remote net: where it comes from and how the
/// connection is.
fn remote_rows(remote: &RemoteNet) -> Vec<String> {
    let mut rows = vec!["source: remote".to_string()];
    if let Some(runtime) = remote.runtime() {
        rows.push(match remote.runtime_version() {
            Some(version) => format!("runtime: {runtime} {version}"),
            None => format!("runtime: {runtime}"),
        });
    }
    if let Some(name) = remote.net_name() {
        rows.push(format!("net: {name}"));
    }
    if let Some(address) = remote.address() {
        if let Some(outer) = remote.outer_net_name() {
            rows.push(format!("inside: {outer}"));
        }
        rows.push(format!("address: {}", path_text(&address.path)));
        rows.push(format!("nested id: {}", address.nested_id));
        if let Some(template) = remote.template() {
            rows.push(format!("template: {template}"));
        }
        rows.push("Backspace: up".to_string());
    }
    rows.push(format!("generation: {}", remote.generation()));
    rows.push(format!("version: {}", remote.marking_version()));
    rows.push(format!("connection: {}", remote.status()));
    if let Some((started, Some(transition))) = remote.heartbeat() {
        rows.push(match started {
            Some(started) => format!("executing: {transition} since {started}"),
            None => format!("executing: {transition}"),
        });
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::{Phase, ScriptedTransport};

    #[test]
    fn the_overview_of_a_remote_net_shows_the_connection() {
        let (transport, _handle) = ScriptedTransport::new();
        let remote = RemoteNet::connect(transport, None, serde_json::json!({}));
        assert_eq!(
            remote_rows(&remote),
            [
                "source: remote",
                "generation: 0",
                "version: 0",
                "connection: describing"
            ]
        );
        let rows = panel_rows(
            &NetView::of_remote(&remote),
            Selection::None,
            &FiringStats::default(),
            None,
            RunMode::Idle,
            Executor::Threads,
            &TokenFilter::default(),
            None,
            None,
            0,
        );
        let texts: Vec<&str> = rows.iter().map(|row| row.text.as_str()).collect();
        assert!(texts.contains(&"connection: describing"), "{texts:?}");
        assert!(
            !texts.iter().any(|t| t.starts_with("executor")),
            "{texts:?}"
        );
    }

    fn texts(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|row| row.text.as_str()).collect()
    }

    /// The panel's rows as drawn, in order, the hidden ones left out.
    fn drawn_rows(app: &mut App) -> Vec<String> {
        let mut rows = app.world_mut().query::<(&PanelRow, &Node, &Children)>();
        let mut found: Vec<(usize, Entity, bool)> = rows
            .iter(app.world())
            .map(|(row, node, children)| (row.0, children[0], node.display != Display::None))
            .collect();
        found.sort_by_key(|(k, _, _)| *k);
        found
            .into_iter()
            .filter(|(_, _, shown)| *shown)
            .filter_map(|(_, text, _)| app.world().get::<Text>(text).map(|text| text.0.clone()))
            .collect()
    }

    #[test]
    fn the_inspector_shows_the_historys_tokens_while_the_history_is_on_and_the_live_ones_when_off()
    {
        use std::time::Duration;

        use bevy::time::TimeUpdateStrategy;
        use petritype::{NetBuilder, TakeEdge};

        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::{Pace, Stepper};
        use crate::thumbnail::{History, HistoryMode, ThumbnailPlugin};

        let mut b = NetBuilder::new();
        let door = b.place::<String>("Door");
        let seats = b.place::<String>("Seats");
        b.seed(door, ["ann".to_string(), "bob".to_string()]);
        b.transition("Sit", (TakeEdge(door),), (seats,), |p: String| (p,));
        let net = b.build().expect("it builds");
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                16,
            )))
            .add_plugins((MirrorPlugin, ThumbnailPlugin))
            .insert_resource(NetRes(net))
            .insert_resource(Executor::Inline)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            })
            .init_resource::<Theme>()
            .add_systems(Update, refresh_panel.after(ThumbnailSystems));
        app.world_mut().spawn((InspectorRoot, Node::default()));
        app.insert_resource(Inspector { open: true });
        app.update();
        // Ann sits, and the door holds bob alone.
        app.world_mut().resource_mut::<Stepper>().request_step();
        for _ in 0..8 {
            app.update();
        }
        *app.world_mut().resource_mut::<Selection>() = Selection::Place(door.id());
        app.update();
        let live = drawn_rows(&mut app);
        assert!(live.contains(&"Place: Door".to_string()), "{live:?}");
        assert!(live.contains(&"count: 1".to_string()), "{live:?}");
        assert!(!live.iter().any(|row| row.contains("ann")), "{live:?}");

        // The history by event, at its base: both at the door, with the
        // labels they had, under `history`, and the line on full values.
        {
            let mut history = app.world_mut().resource_mut::<History>();
            assert_eq!(history.mode(), HistoryMode::Events, "by event at first");
            history.toggle();
        }
        app.update();
        {
            let mut history = app.world_mut().resource_mut::<History>();
            history.jump_oldest();
            history.step_back();
        }
        app.update();
        app.update();
        let past = drawn_rows(&mut app);
        assert_eq!(
            past.first().map(String::as_str),
            Some("history"),
            "{past:?}"
        );
        assert!(past.contains(&"count: 2".to_string()), "{past:?}");
        assert!(past.iter().any(|row| row.ends_with("\"ann\"")), "{past:?}");
        assert!(past.iter().any(|row| row.ends_with("\"bob\"")), "{past:?}");
        assert_eq!(past.last().map(String::as_str), Some(FULL_VALUE_LIVE));

        // Off: the live net again.
        app.world_mut().resource_mut::<History>().toggle();
        app.update();
        app.update();
        let again = drawn_rows(&mut app);
        assert!(again.contains(&"count: 1".to_string()), "{again:?}");
        assert_ne!(again.first().map(String::as_str), Some("history"));
        let _ = seats;
    }

    #[test]
    fn a_token_that_holds_nets_lists_them_and_how_to_descend() {
        use crate::remote::testing::live_city;
        let (remote, _handle) = live_city(3);
        let rows = panel_rows(
            &NetView::of_remote(&remote),
            Selection::Token {
                place: PlaceId::new(0),
                token: TokenId::new(1),
            },
            &FiringStats::default(),
            None,
            RunMode::Idle,
            Executor::Threads,
            &TokenFilter::default(),
            None,
            Some(Inners::Remote(&remote)),
            0,
        );
        let shown = texts(&rows);
        assert_eq!(
            shown[..3],
            ["Token #1", "place: Depot", "inside: 3 tokens"],
            "the count its badge shows"
        );
        let at = shown
            .iter()
            .position(|t| *t == "Inner nets")
            .unwrap_or_else(|| panic!("no inner nets: {shown:?}"));
        assert_eq!(
            shown[at + 1..at + 3],
            ["cabin: 3 tokens, template Cabin", "Enter: descend"]
        );
        assert_eq!(
            rows[at + 1].kind,
            RowKind::Net(0, true),
            "the net's row carries its buttons"
        );
        // A passenger holds none.
        let rows = panel_rows(
            &NetView::of_remote(&remote),
            Selection::Token {
                place: PlaceId::new(1),
                token: TokenId::new(2),
            },
            &FiringStats::default(),
            None,
            RunMode::Idle,
            Executor::Threads,
            &TokenFilter::default(),
            None,
            None,
            0,
        );
        assert!(!texts(&rows).contains(&"Inner nets"));
        assert!(
            !texts(&rows).iter().any(|t| t.starts_with("inside:")),
            "{rows:?}"
        );
    }

    #[test]
    fn the_overview_of_an_inner_net_shows_where_it_is() {
        use crate::remote::testing::{answer, cabin, live_city};
        let (mut remote, handle) = live_city(3);
        assert!(remote.descend(PlaceId::new(0), TokenId::new(1)));
        answer(&handle, cabin(3));
        remote.pump();
        let rows = remote_rows(&remote);
        for row in [
            "net: cabin",
            "inside: transit",
            "address: Depot/#1/cabin",
            "nested id: 7",
            "template: Cabin",
            "Backspace: up",
        ] {
            assert!(rows.iter().any(|r| r == row), "no {row:?} in {rows:?}");
        }
        // A level further down is a token of the cabin that holds nets: a
        // passenger holds none.
        assert_eq!(
            remote
                .descend_blocker(PlaceId::new(0), TokenId::new(1))
                .as_deref(),
            Some("this token holds no nets")
        );
    }

    #[test]
    fn a_token_in_process_that_holds_nets_lists_them_and_peeks_inside() {
        use crate::local_views::LocalViews;
        use petritype::{Net, NetBuilder};
        let mut inner = NetBuilder::new();
        let cargo = inner.place::<u32>("Cargo");
        inner.seed(cargo, [1, 2]);
        let inner = inner.build().expect("the inner net builds");
        let mut b = NetBuilder::new();
        let yard = b.place_nested::<Net>("Yard");
        b.seed(yard, [inner]);
        let net = b.build().expect("the net builds");
        let token = net.tokens(yard.id()).next().expect("a token").0;
        let views = LocalViews::default();
        let rows = panel_rows(
            &NetView::of_local(&net),
            Selection::Token {
                place: yard.id(),
                token,
            },
            &FiringStats::default(),
            None,
            RunMode::Idle,
            Executor::Threads,
            &TokenFilter::default(),
            None,
            Some(Inners::Local {
                views: &views,
                net: &net,
            }),
            0,
        );
        let shown = texts(&rows);
        assert!(shown.contains(&"inside: 2 tokens"), "{shown:?}");
        assert!(shown.contains(&"(unnamed): 2 tokens"), "{shown:?}");
        assert!(shown.contains(&"Enter: descend"), "{shown:?}");
        assert!(
            !shown.iter().any(|row| row.starts_with("colour:")),
            "a token of a place without a style keeps the theme's colour: {shown:?}"
        );
        // A net in process is peeked into on the spot.
        let at = shown
            .iter()
            .position(|t| *t == "Inside its net")
            .unwrap_or_else(|| panic!("no peek: {shown:?}"));
        assert_eq!(shown[at + 1..at + 2], ["Cargo: 2"]);
    }

    /// The rows the panel shows for `place` of `net`.
    fn place_rows(net: &NetView, place: PlaceId) -> Vec<String> {
        let rows = panel_rows(
            net,
            Selection::Place(place),
            &FiringStats::default(),
            None,
            RunMode::Idle,
            Executor::Threads,
            &TokenFilter::default(),
            None,
            None,
            0,
        );
        texts(&rows).into_iter().map(str::to_string).collect()
    }

    #[test]
    fn a_group_shows_its_name_its_places_and_transitions_and_the_tokens_inside() {
        use petritype::{NetBuilder, TakeEdge};
        // `Walk`: `Trail`, `Paid` and `Fund`, and the subnet place `Hut`
        // whose port `Bed` holds one token; `Energy` in no group.
        let mut hut = NetBuilder::new();
        let bed = hut.place::<u32>("Bed");
        hut.port(bed);
        hut.seed(bed, [9]);
        let hut = hut.build().expect("the hut");
        let mut b = NetBuilder::new();
        let walk = b.group("Walk");
        let trail = b.place::<u32>("Trail");
        let paid = b.place::<u32>("Paid");
        let energy = b.place::<u32>("Energy");
        let hut = b.subnet_place("Hut", hut);
        b.port_of::<u32>(hut, "Bed");
        for place in [trail, paid] {
            b.in_group(walk, place);
        }
        b.in_group(walk, hut);
        b.seed(trail, [1, 2]);
        b.seed(energy, [3]);
        b.transition("Fund", (TakeEdge(trail),), (paid,), |n: u32| (n,))
            .group(walk);
        let net = b.build().expect("the walk");
        let view = NetView::of_local(&net);
        let rows = panel_rows(
            &view,
            Selection::Group("Walk".into()),
            &FiringStats::default(),
            None,
            RunMode::Idle,
            Executor::Threads,
            &TokenFilter::default(),
            None,
            None,
            0,
        );
        assert_eq!(rows[0].kind, RowKind::Title);
        // Three places, the hut one of them and its port not; the two in
        // the trail and the one in the hut's port inside, not the energy.
        assert_eq!(
            texts(&rows),
            [
                "Group: Walk",
                "places: 3",
                "transitions: 1",
                "inside: 3 tokens",
                "O or a double-click opens or closes it."
            ]
        );
        assert_eq!(view.group_count("Walk"), 3);
        let rows = panel_rows(
            &view,
            Selection::Group("Nope".into()),
            &FiringStats::default(),
            None,
            RunMode::Idle,
            Executor::Threads,
            &TokenFilter::default(),
            None,
            None,
            0,
        );
        assert_eq!(
            texts(&rows),
            ["Group: Nope", "This group is not in the net."]
        );
    }

    /// The net the canvas shows from the history (DESIGN §3.14), as a whole
    /// or by a transition, a group or a place the history's own rows do not
    /// cover: under `history`, its shape by name, never a live count, and
    /// a last row saying why.
    #[test]
    fn a_net_shown_from_the_history_says_by_name_what_is_selected_and_that_nothing_is_live() {
        use petritype::{NetBuilder, TakeEdge};
        let mut b = NetBuilder::new();
        let hall = b.group("Hall");
        let door = b.place::<u32>("Door");
        let seats = b.place::<u32>("Seats");
        b.in_group(hall, door);
        b.seed(door, [1, 2]);
        b.transition("Sit", (TakeEdge(door),), (seats,), |n: u32| (n,));
        let net = b.build().expect("a net");
        let view = NetView::of_local(&net);
        let from_history = crate::local_views::FROM_HISTORY;
        assert_eq!(
            texts(&kept_rows(&view, &Selection::None, Shield::None)),
            [
                "history",
                "Inner net",
                "places: 2",
                "transitions: 1",
                "edges: 2",
                "closed: it marks no port, so nothing from outside can be put into it",
                from_history
            ]
        );
        assert_eq!(
            texts(&kept_rows(
                &view,
                &Selection::Transition(TransitionId::new(0)),
                Shield::None
            )),
            ["history", "Transition: Sit", from_history]
        );
        assert_eq!(
            texts(&kept_rows(
                &view,
                &Selection::Group("Hall".into()),
                Shield::None
            )),
            [
                "history",
                "Group: Hall",
                "places: 1",
                "transitions: 0",
                from_history
            ]
        );
        assert_eq!(
            texts(&kept_rows(
                &view,
                &Selection::Place(door.id()),
                Shield::None
            )),
            ["history", "Place: Door", from_history]
        );
    }

    #[test]
    fn a_subnet_place_shows_its_rule_template_ports_and_count_inside_and_a_port_whose_it_is() {
        use petritype::{NetBuilder, Stepping, TakeEdge};
        let mut level = NetBuilder::new();
        let lobby = level.place::<u32>("Lobby");
        let arena = level.place::<u32>("Arena");
        level.port(lobby);
        level.seed(arena, [1, 2]);
        let level = level.build().expect("a level");
        let mut b = NetBuilder::new();
        let door = b.place::<u32>("Door");
        let level_1 = b.subnet_place("Level 1", level);
        let lobby = b.port_of::<u32>(level_1, "Lobby");
        b.stepping(level_1, Stepping::TakeTurns);
        b.transition("Enter", (TakeEdge(door),), (lobby,), |n: u32| (n,));
        let net = b.build().expect("a world");
        let view = NetView::of_local(&net);
        let rows = place_rows(&view, level_1.id());
        for row in [
            "Subnet place: Level 1",
            "template: none known",
            "stepping: take turns: its nets and this net fire in turn",
            "inside: 2 tokens",
            "Ports",
            "Lobby: 0 tokens",
            "Level 1: 2 tokens",
            "no inner views here",
        ] {
            assert!(rows.iter().any(|r| r == row), "{row}: {rows:?}");
        }
        let rows = place_rows(&view, lobby.id());
        for row in [
            "Port: Lobby",
            "of: Level 1",
            "its tokens are its subnet's, numbered by the subnet",
            "Filled by",
            "Enter (output 0)",
        ] {
            assert!(rows.iter().any(|r| r == row), "{row}: {rows:?}");
        }
        // Inside, the lobby is a port, seen from in there.
        let inside = NetView::of_local(net.subnet(level_1.id()).expect("a subnet"));
        let rows = place_rows(&inside, PlaceId::new(0));
        assert!(
            rows.iter()
                .any(|r| r == "port: yes, reached from outside this net"),
            "{rows:?}"
        );
    }

    #[test]
    fn a_place_that_holds_nets_shows_its_stepping_rule_in_plain_words() {
        use crate::remote::testing::{city, live_on};
        use petritype::{Net, NetBuilder, Stepping};
        let has = |rows: &[String], row: &str| rows.iter().any(|r| r == row);
        // A remote place, each rule by its protocol name.
        for (name, text) in [
            (
                "inner_first",
                "stepping: inner first: its nets fire until they rest, then this net",
            ),
            (
                "take_turns",
                "stepping: take turns: its nets and this net fire in turn",
            ),
            (
                "outer_first",
                "stepping: outer first: its nets fire when this net has nothing to fire",
            ),
            (
                "passive",
                "stepping: passive: only a body or the program steps its nets",
            ),
        ] {
            let mut state = city(3);
            state["topology"]["places"][0]["stepping"] = serde_json::json!(name);
            let (remote, _handle) = live_on(state);
            let view = NetView::of_remote(&remote);
            let rows = place_rows(&view, PlaceId::new(0));
            assert!(has(&rows, "holds nets: yes"), "{rows:?}");
            assert!(has(&rows, text), "{name}: {rows:?}");
            // `Platform@Depot` holds no nets and has no rule.
            let rows = place_rows(&view, PlaceId::new(1));
            assert!(
                !rows
                    .iter()
                    .any(|r| r.starts_with("holds nets") || r.starts_with("stepping")),
                "{rows:?}"
            );
        }
        // A rule this viewer does not know: the place holds nets, and no
        // rule is shown.
        let mut state = city(3);
        state["topology"]["places"][0]["stepping"] = serde_json::json!("whenever");
        let (remote, _handle) = live_on(state);
        let rows = place_rows(&NetView::of_remote(&remote), PlaceId::new(0));
        assert!(has(&rows, "holds nets: yes"), "{rows:?}");
        assert!(!rows.iter().any(|r| r.starts_with("stepping")), "{rows:?}");

        // In process: the default rule, and one the net states.
        let mut b = NetBuilder::new();
        let desk = b.place_nested::<Net>("Desk");
        let shelf = b.place_nested::<Net>("Shelf");
        b.stepping(shelf, Stepping::Passive);
        let net = b.build().expect("the net builds");
        let view = NetView::of_local(&net);
        let rows = place_rows(&view, desk.id());
        assert!(
            has(
                &rows,
                "stepping: inner first: its nets fire until they rest, then this net"
            ),
            "{rows:?}"
        );
        let rows = place_rows(&view, shelf.id());
        assert!(
            has(
                &rows,
                "stepping: passive: only a body or the program steps its nets"
            ),
            "{rows:?}"
        );
    }

    #[test]
    fn a_token_that_holds_several_nets_lists_each_with_its_buttons_and_peeks_the_chosen() {
        use crate::remote::testing::{city_with_hold, live_on};
        let (mut remote, _handle) = live_on(city_with_hold(3, 2));
        let bus = Selection::Token {
            place: PlaceId::new(0),
            token: TokenId::new(1),
        };
        remote.peek("9");
        let rows = |remote: &RemoteNet, chosen| {
            panel_rows(
                &NetView::of_remote(remote),
                bus.clone(),
                &FiringStats::default(),
                None,
                RunMode::Idle,
                Executor::Threads,
                &TokenFilter::default(),
                None,
                Some(Inners::Remote(remote)),
                chosen,
            )
        };
        let first = rows(&remote, 0);
        assert!(
            texts(&first).contains(&"inside: 5 tokens"),
            "both nets' tokens, as the badge counts them: {first:?}"
        );
        let at = texts(&first)
            .iter()
            .position(|t| *t == "Inner nets")
            .expect("inner nets");
        assert_eq!(
            texts(&first)[at + 1..at + 4],
            [
                "cabin: 3 tokens, template Cabin (the panel's)",
                "hold: 2 tokens, template Hold",
                "Enter: descend"
            ]
        );
        assert_eq!(first[at + 1].kind, RowKind::Net(0, true));
        assert_eq!(first[at + 2].kind, RowKind::Net(1, true));
        assert!(texts(&first).contains(&"Inside cabin"));
        // The panel's choice: the hold is the one marked, and peeked.
        let second = rows(&remote, 1);
        let shown = texts(&second);
        assert!(shown.contains(&"hold: 2 tokens, template Hold (the panel's)"));
        assert!(shown.contains(&"Inside hold"), "{shown:?}");
        assert!(!shown.contains(&"Inside cabin"), "{shown:?}");
    }

    #[test]
    fn a_projected_place_says_how_many_match_of_how_many() {
        use crate::remote::testing::{answer, live_zoo, zoo};
        let (mut remote, handle) = live_zoo();
        let mut mammals = TokenFilter::default();
        mammals.toggle("class", "Mammal".into());
        remote.project(Some(&mammals.effective()));
        // The state under the projection: the fox alone listed, two in all.
        let mut state = zoo();
        state["marking_version"] = serde_json::json!(4);
        state["marking"]["places"]["Forest"] = serde_json::json!({
            "count": 2, "matching": 1,
            "tokens": [{"id": "1", "label": "Fox", "keys": {"class": "Mammal", "species": "Fox"}}]
        });
        answer(&handle, state);
        remote.pump();
        assert!(remote.is_projected());
        let rows = panel_rows(
            &NetView::of_remote(&remote),
            Selection::Place(PlaceId::new(0)),
            &FiringStats::default(),
            None,
            RunMode::Idle,
            Executor::Threads,
            &mammals,
            None,
            Some(Inners::Remote(&remote)),
            0,
        );
        let shown = texts(&rows);
        assert!(
            shown.contains(&"count: 1 of 2 match, projected"),
            "{shown:?}"
        );
        assert!(shown.contains(&"Tokens (1 hidden)"), "{shown:?}");
        assert!(shown.contains(&"#1 Fox"), "{shown:?}");
    }

    /// Whether the panel shows every one of `expected` for `selection`.
    #[track_caller]
    fn assert_rows(net: &NetView, selection: Selection, expected: &[&str]) {
        let rows = panel_rows(
            net,
            selection,
            &FiringStats::default(),
            None,
            RunMode::Idle,
            Executor::Threads,
            &TokenFilter::default(),
            None,
            None,
            0,
        );
        let shown = texts(&rows);
        for row in expected {
            assert!(shown.contains(row), "no {row:?} in {shown:?}");
        }
    }

    #[test]
    fn drain_and_survey_edges_are_named_by_their_kinds_with_no_filter() {
        use crate::remote::testing::live_on;
        use petritype::{DrainEdge, NetBuilder, SnapshotEdge, SurveyEdge, TakeEdge};

        // The shop's reader of `Promotions`, the survey, in process and
        // remote.
        let mut b = NetBuilder::new();
        let orders = b.place::<String>("Orders");
        let promotions = b.place::<String>("Promotions");
        let priced = b.place::<String>("Priced");
        b.transition(
            "Price Order",
            (TakeEdge(orders), SurveyEdge(promotions)),
            (priced,),
            |order: String, _: Vec<String>| (order,),
        );
        let shop = b.build().expect("the shop builds");
        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 2, "runtime": "rust", "net": "shop", "generation": 1,
            "marking_version": 3, "running": false,
            "topology": {
                "places": [{"name": "Orders"}, {"name": "Promotions"}, {"name": "Priced"}],
                "transitions": [{"name": "Price Order"}],
                "edges": [
                    {"place": "Orders", "transition": "Price Order", "direction": "in", "kind": "take"},
                    {"place": "Promotions", "transition": "Price Order", "direction": "in",
                     "kind": "survey"},
                    {"place": "Priced", "transition": "Price Order", "direction": "out"},
                ],
            },
        }));
        for net in [NetView::of_local(&shop), NetView::of_remote(&remote)] {
            assert_rows(
                &net,
                Selection::Place(promotions.id()),
                &["Price Order (Survey)"],
            );
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(0)),
                &["Orders (Take)", "Promotions (Survey)"],
            );
        }

        // The traffic light's readers of `Waiting` and `Light`: `Go`'s
        // drain, sent with a filter that is not shown, and its plain
        // snapshot beside it, in process and remote. The light is one place whose
        // token is its colour, and `Change` takes it and writes it back;
        // the guard that holds `Go` is not on the wire and plays no part in
        // the rows.
        let mut b = NetBuilder::new();
        let light = b.place::<String>("Light");
        let waiting = b.place::<String>("Waiting");
        let passed = b.place::<String>("Passed");
        b.transition(
            "Go",
            (DrainEdge(waiting), SnapshotEdge(light)),
            (passed,),
            |cars: Vec<String>, _: String| (cars,),
        );
        b.transition("Change", (TakeEdge(light),), (light,), |light: String| {
            (light,)
        });
        let traffic_light = b.build().expect("the traffic light builds");
        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 2, "runtime": "rust", "net": "traffic-light", "generation": 1,
            "marking_version": 3, "running": false,
            "topology": {
                "places": [{"name": "Light"}, {"name": "Waiting"}, {"name": "Passed"}],
                "transitions": [{"name": "Go"}, {"name": "Change"}],
                "edges": [
                    {"place": "Waiting", "transition": "Go", "direction": "in",
                     "kind": "drain", "filter": {"clauses": [{"key": "k", "values": ["v"]}]}},
                    {"place": "Light", "transition": "Go", "direction": "in",
                     "kind": "snapshot"},
                    {"place": "Passed", "transition": "Go", "direction": "out"},
                    {"place": "Light", "transition": "Change", "direction": "in", "kind": "take"},
                    {"place": "Light", "transition": "Change", "direction": "out"},
                ],
            },
        }));
        for net in [
            NetView::of_local(&traffic_light),
            NetView::of_remote(&remote),
        ] {
            assert_rows(&net, Selection::Place(waiting.id()), &["Go (Drain)"]);
            // Read by the one transition, taken and filled by the other.
            assert_rows(
                &net,
                Selection::Place(light.id()),
                &["Go (Snapshot)", "Change (Take)", "Change (output 0)"],
            );
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(0)),
                &["Waiting (Drain)", "Light (Snapshot)"],
            );
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(1)),
                &["Light (Take)"],
            );
        }
    }

    #[test]
    fn read_edges_are_named_by_their_kinds_and_a_read_where_with_its_filter() {
        use crate::remote::testing::live_on;
        use petritype::{Filter, NetBuilder, ReadAllEdge, ReadEdge, ReadWhereEdge, TakeEdge};

        // The roll call's readers of `Barracks`, in process and remote: `Call
        // the Roll` reads every squad, `Check the Front` the front one, and
        // `Inspect` the one whose leader the inspection it takes names.
        let mut b = NetBuilder::new();
        let barracks = b.place::<String>("Barracks");
        let calls = b.place::<String>("Calls");
        let checks = b.place::<String>("Checks");
        let inspections = b.place::<String>("Inspections");
        let roll = b.place::<String>("Roll");
        b.keys(barracks, ["leader"], |leader: &String| {
            [leader.as_str().into()]
        });
        b.keys(inspections, ["leader"], |leader: &String| {
            [leader.as_str().into()]
        });
        b.transition(
            "Call the Roll",
            (TakeEdge(calls), ReadAllEdge(barracks)),
            (roll,),
            |caller: String, squads: Vec<&String>| (format!("{caller}: {}", squads.len()),),
        );
        b.transition(
            "Check the Front",
            (TakeEdge(checks), ReadEdge(barracks)),
            (roll,),
            |checker: String, squad: &String| (format!("{checker}: {squad}"),),
        );
        b.transition(
            "Inspect",
            (
                TakeEdge(inspections),
                ReadWhereEdge(
                    barracks,
                    Filter::new().key_is_input("leader", inspections, "leader"),
                ),
            ),
            (roll,),
            |_: String, squad: &String| (squad.clone(),),
        );
        let roll_call = b.build().expect("the roll call builds");
        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 2, "runtime": "rust", "net": "roll-call", "generation": 1,
            "marking_version": 3, "running": false,
            "topology": {
                "places": [
                    {"name": "Barracks", "key_names": ["leader"]},
                    {"name": "Calls"},
                    {"name": "Checks"},
                    {"name": "Inspections", "key_names": ["leader"]},
                    {"name": "Roll"},
                ],
                "transitions": [{"name": "Call the Roll"}, {"name": "Check the Front"},
                                {"name": "Inspect"}],
                "edges": [
                    {"place": "Calls", "transition": "Call the Roll", "direction": "in",
                     "kind": "take"},
                    {"place": "Barracks", "transition": "Call the Roll", "direction": "in",
                     "kind": "read_all"},
                    {"place": "Roll", "transition": "Call the Roll", "direction": "out"},
                    {"place": "Checks", "transition": "Check the Front", "direction": "in",
                     "kind": "take"},
                    {"place": "Barracks", "transition": "Check the Front", "direction": "in",
                     "kind": "read"},
                    {"place": "Roll", "transition": "Check the Front", "direction": "out"},
                    {"place": "Inspections", "transition": "Inspect", "direction": "in",
                     "kind": "take"},
                    {"place": "Barracks", "transition": "Inspect", "direction": "in",
                     "kind": "read_where",
                     "filter": {"clauses": [
                         {"key": "leader", "input": {"place": "Inspections", "key": "leader"}}]}},
                    {"place": "Roll", "transition": "Inspect", "direction": "out"},
                ],
            },
        }));
        for net in [NetView::of_local(&roll_call), NetView::of_remote(&remote)] {
            assert_rows(
                &net,
                Selection::Place(barracks.id()),
                &[
                    "Call the Roll (ReadAll)",
                    "Check the Front (Read)",
                    "Inspect (ReadWhere leader = Inspections.leader)",
                ],
            );
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(0)),
                &["Calls (Take)", "Barracks (ReadAll)"],
            );
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(1)),
                &["Checks (Take)", "Barracks (Read)"],
            );
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(2)),
                &[
                    "Inspections (Take)",
                    "Barracks (ReadWhere leader = Inspections.leader)",
                ],
            );
        }
    }

    #[test]
    fn the_ports_an_edge_reaches_follow_its_kind_and_filter() {
        use crate::remote::testing::live_on;
        use petritype::{
            Filter, KeyValue, MutateEdge, MutateWhereEdge, Net, NetBuilder, ReadEdge, TakeEdge,
        };

        // The trays, in process and remote: `Hand Over` hands an order into
        // a unit's `Orders In`, `Collect` takes the shots of an idle unit
        // from `Shots Out` and says it may put an order back, and `Count`
        // reads a unit and names nothing.
        let mut b = NetBuilder::new();
        let orders = b.place::<String>("Orders");
        let field = b.place_nested::<Net>("Field");
        let reports = b.place::<String>("Reports");
        b.keys(field, ["busy"], |_: &Net| [KeyValue::Bool(false)]);
        b.transition(
            "Hand Over",
            (TakeEdge(orders), MutateEdge(field).reaching(["Orders In"])),
            (),
            |_: String, _: &mut Net| {},
        );
        b.transition(
            "Collect",
            (
                MutateWhereEdge(field, Filter::new().key_in("busy", [false]))
                    .reaching(["Shots Out", "Orders In"]),
            ),
            (reports,),
            |_: &mut Net| (String::new(),),
        );
        b.transition("Count", (ReadEdge(field),), (reports,), |_: &Net| {
            (String::new(),)
        });
        let trays = b.build().expect("the trays build");
        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 2, "runtime": "rust", "net": "trays", "generation": 1,
            "marking_version": 0, "running": false,
            "topology": {
                "places": [
                    {"name": "Orders"},
                    {"name": "Field", "nested": true, "key_names": ["busy"]},
                    {"name": "Reports"},
                ],
                "transitions": [{"name": "Hand Over"}, {"name": "Collect"}, {"name": "Count"}],
                "edges": [
                    {"place": "Orders", "transition": "Hand Over", "direction": "in",
                     "kind": "take"},
                    {"place": "Field", "transition": "Hand Over", "direction": "in",
                     "kind": "mutate", "reaches": ["Orders In"]},
                    {"place": "Field", "transition": "Collect", "direction": "in",
                     "kind": "mutate_where", "reaches": ["Shots Out", "Orders In"],
                     "filter": {"clauses": [{"key": "busy", "values": [false]}]}},
                    {"place": "Reports", "transition": "Collect", "direction": "out"},
                    {"place": "Field", "transition": "Count", "direction": "in",
                     "kind": "read"},
                    {"place": "Reports", "transition": "Count", "direction": "out"},
                ],
            },
        }));
        let collect = "MutateWhere busy in {false}, reaches Shots Out, Orders In";
        for net in [NetView::of_local(&trays), NetView::of_remote(&remote)] {
            assert_rows(
                &net,
                Selection::Place(field.id()),
                &[
                    "Hand Over (Mutate, reaches Orders In)",
                    &format!("Collect ({collect})"),
                    "Count (Read)",
                ],
            );
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(0)),
                &["Orders (Take)", "Field (Mutate, reaches Orders In)"],
            );
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(1)),
                &[&format!("Field ({collect})")],
            );
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(2)),
                &["Field (Read)"],
            );
        }
    }

    #[test]
    fn an_edge_that_chooses_by_another_input_names_its_source_and_its_key() {
        use crate::remote::testing::live_on;
        use petritype::{
            Filter, MutateWhereEdge, NetBuilder, SnapshotEdge, TakeEdge, TakeWhereEdge,
        };

        // `Load` takes an order and gives its body the courier the order
        // names; `Send` reads a courier in the yard's bay, a port, and takes
        // the order that names it. In process and remote.
        let mut yard = NetBuilder::new();
        let bay = yard.place::<String>("Bay");
        yard.keys(bay, ["name"], |name: &String| [name.as_str().into()]);
        yard.port(bay);
        let yard = yard.build().expect("a yard");
        let mut b = NetBuilder::new();
        let couriers = b.place::<String>("Couriers");
        let orders = b.place::<(String, String)>("Orders");
        let done = b.place::<String>("Done");
        b.keys(couriers, ["name"], |name: &String| [name.as_str().into()]);
        b.keys(orders, ["courier"], |(_, courier): &(String, String)| {
            [courier.as_str().into()]
        });
        let yard = b.subnet_place("Yard", yard);
        let bay = b.port_of::<String>(yard, "Bay");
        b.transition(
            "Load",
            (
                TakeEdge(orders),
                MutateWhereEdge(
                    couriers,
                    Filter::new().key_is_input("name", orders, "courier"),
                ),
            ),
            (done,),
            |(item, _): (String, String), _: &mut String| (item,),
        );
        b.transition(
            "Send",
            (
                SnapshotEdge(bay),
                TakeWhereEdge(orders, Filter::new().key_is_input("courier", bay, "name")),
            ),
            (done,),
            |_: String, (item, _): (String, String)| (item,),
        );
        let depot = b.build().expect("the depot builds");
        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 2, "runtime": "rust", "net": "depot", "generation": 1,
            "marking_version": 3, "running": false,
            "topology": {
                "places": [
                    {"name": "Couriers", "key_names": ["name"]},
                    {"name": "Orders", "key_names": ["courier"]},
                    {"name": "Done"},
                    {"name": "Yard", "subnet": true,
                     "ports": [{"name": "Bay", "key_names": ["name"]}]},
                ],
                "transitions": [{"name": "Load"}, {"name": "Send"}],
                "edges": [
                    {"place": "Orders", "transition": "Load", "direction": "in", "kind": "take"},
                    {"place": "Couriers", "transition": "Load", "direction": "in",
                     "kind": "mutate_where",
                     "filter": {"clauses": [
                         {"key": "name", "input": {"place": "Orders", "key": "courier"}}]}},
                    {"place": "Done", "transition": "Load", "direction": "out"},
                    {"place": "Yard", "port": "Bay", "transition": "Send", "direction": "in",
                     "kind": "snapshot"},
                    {"place": "Orders", "transition": "Send", "direction": "in",
                     "kind": "take_where",
                     "filter": {"clauses": [
                         {"key": "courier",
                          "input": {"place": "Yard", "port": "Bay", "key": "name"}}]}},
                    {"place": "Done", "transition": "Send", "direction": "out"},
                ],
            },
        }));
        for net in [NetView::of_local(&depot), NetView::of_remote(&remote)] {
            // The source a place of the net's own, by its name; a port by
            // its pair.
            assert_rows(
                &net,
                Selection::Place(couriers.id()),
                &["Load (MutateWhere name = Orders.courier)"],
            );
            assert_rows(
                &net,
                Selection::Place(orders.id()),
                &["Load (Take)", "Send (TakeWhere courier = Yard/Bay.name)"],
            );
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(0)),
                &[
                    "Orders (Take)",
                    "Couriers (MutateWhere name = Orders.courier)",
                ],
            );
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(1)),
                &[
                    "Bay (Snapshot)",
                    "Orders (TakeWhere courier = Yard/Bay.name)",
                ],
            );
        }
    }

    #[test]
    fn a_place_lists_only_its_matching_tokens_and_a_token_shows_its_keys() {
        use crate::remote::testing::live_zoo;
        let (remote, _handle) = live_zoo();
        let (forest, robin, fox) = (PlaceId::new(0), TokenId::new(0), TokenId::new(1));
        let mut mammals = TokenFilter::default();
        mammals.toggle("class", "Mammal".into());
        let rows = |selection, filter: &TokenFilter| {
            panel_rows(
                &NetView::of_remote(&remote),
                selection,
                &FiringStats::default(),
                None,
                RunMode::Idle,
                Executor::Threads,
                filter,
                None,
                Some(Inners::Remote(&remote)),
                0,
            )
        };

        let unfiltered = rows(Selection::Place(forest), &TokenFilter::default());
        let shown = texts(&unfiltered);
        for row in [
            "count: 2",
            "keys: species, class",
            "Tokens",
            "#0 Robin",
            "#1 Fox",
            "Migrate (TakeWhere class in {Bird})",
        ] {
            assert!(shown.contains(&row), "no {row:?} in {shown:?}");
        }

        let filtered = rows(Selection::Place(forest), &mammals);
        let shown = texts(&filtered);
        for row in [
            "count: 2 (1 hidden by the token filter)",
            "Tokens (1 hidden)",
            "#1 Fox",
        ] {
            assert!(shown.contains(&row), "no {row:?} in {shown:?}");
        }
        assert!(!shown.contains(&"#0 Robin"), "{shown:?}");

        let token = rows(
            Selection::Token {
                place: forest,
                token: fox,
            },
            &mammals,
        );
        let shown = texts(&token);
        let at = shown.iter().position(|t| *t == "Keys").expect("keys");
        assert_eq!(
            shown[at + 1..at + 4],
            ["species: Fox", "class: Mammal", "Label"],
            "the keys above the label, in declaration order"
        );
        let hidden = rows(
            Selection::Token {
                place: forest,
                token: robin,
            },
            &mammals,
        );
        let shown = texts(&hidden);
        assert!(
            shown.contains(&"This token is hidden by the token filter."),
            "{shown:?}"
        );
        assert!(!shown.contains(&"Robin") && !shown.contains(&"Label"));

        let transition = rows(Selection::Transition(TransitionId::new(0)), &mammals);
        assert!(texts(&transition).contains(&"Forest (TakeWhere class in {Bird})"));
        let overview = rows(Selection::None, &mammals);
        assert!(texts(&overview).contains(&"token filter: class in {Mammal}"));
    }

    #[test]
    fn a_token_that_holds_nets_shows_what_a_peek_found_inside() {
        use crate::remote::testing::{CABIN, answer, cabin, live_city};
        let (mut remote, handle) = live_city(3);
        let bus = Selection::Token {
            place: PlaceId::new(0),
            token: TokenId::new(1),
        };
        let rows = |remote: &RemoteNet| {
            panel_rows(
                &NetView::of_remote(remote),
                bus.clone(),
                &FiringStats::default(),
                None,
                RunMode::Idle,
                Executor::Threads,
                &TokenFilter::default(),
                None,
                Some(Inners::Remote(remote)),
                0,
            )
        };
        let before = rows(&remote);
        let shown = texts(&before);
        let at = shown
            .iter()
            .position(|t| *t == "Inside cabin")
            .unwrap_or_else(|| panic!("no peek: {shown:?}"));
        assert_eq!(shown[at + 1], "peeking inside...");

        remote.peek(CABIN);
        let (_, method, params) = handle.sent_requests().pop().expect("asked");
        assert_eq!(
            (method.as_str(), params),
            (
                "get_state",
                serde_json::json!({"nested_id": CABIN, "token_limit": 0})
            )
        );
        answer(&handle, cabin(3));
        remote.pump();
        let after = rows(&remote);
        let shown = texts(&after);
        let at = shown
            .iter()
            .position(|t| *t == "Inside cabin")
            .expect("peek");
        assert_eq!(
            shown[at + 1..at + 4],
            ["Door: 3", "Seats: 0", "fireable: none"]
        );
    }

    #[test]
    fn the_overview_of_the_side_panels_net_says_where_it_is_and_what_fired() {
        use crate::remote::testing::{answer, cabin, live_city};
        let (mut remote, handle) = live_city(3);
        let view = remote
            .open_inner(PlaceId::new(0), TokenId::new(1))
            .expect("opens");
        answer(&handle, cabin(2));
        remote.pump();
        let net = remote.inner_net_view(view).expect("live");
        let rows = panel_rows(
            &net,
            Selection::None,
            &FiringStats::default(),
            None,
            RunMode::Idle,
            Executor::Threads,
            &TokenFilter::default(),
            Some(view),
            Some(Inners::Remote(&remote)),
            0,
        );
        let shown = texts(&rows);
        for row in [
            "Inner net",
            "inside: transit",
            "address: Depot/#1/cabin",
            "nested id: 7",
            "fired: 0 inner | 0 outer",
            "Click a place or transition in the panel.",
        ] {
            assert!(shown.contains(&row), "no {row:?} in {shown:?}");
        }
        let token = panel_rows(
            &net,
            Selection::Token {
                place: PlaceId::new(0),
                token: TokenId::new(1),
            },
            &FiringStats::default(),
            None,
            RunMode::Idle,
            Executor::Threads,
            &TokenFilter::default(),
            Some(view),
            Some(Inners::Remote(&remote)),
            0,
        );
        let shown = texts(&token);
        assert!(shown.contains(&"place: Door"), "{shown:?}");
        assert!(
            shown.contains(&"fetching the full value..."),
            "the inner token's value, asked by its nested id: {shown:?}"
        );
    }

    /// The overview's rows for `net`, nothing selected, the canvas's.
    fn overview(net: &NetView) -> Vec<String> {
        let rows = panel_rows(
            net,
            Selection::None,
            &FiringStats::default(),
            None,
            RunMode::Idle,
            Executor::Threads,
            &TokenFilter::default(),
            None,
            None,
            0,
        );
        texts(&rows).into_iter().map(str::to_string).collect()
    }

    /// The row that says whether a net is closed (DESIGN §3.17), right
    /// after the counts in the overview: for a net in process from the
    /// core's answers, for a remote one from its topology, `port` and
    /// `open`. A net is closed unless it declares itself open: a post that
    /// marks its inbox a port is closed, the same declared open is open,
    /// and a net that marks no port is closed, nothing from outside put
    /// into it.
    #[test]
    fn the_overview_says_whether_the_net_is_closed_or_open() {
        use crate::remote::testing::{city, live_on};
        use petritype::NetBuilder;

        const CLOSED: &str = "closed: writes from outside land only at its ports";
        const OPEN: &str = "open: declared open, writes from outside land at any place";
        const NO_PORT: &str =
            "closed: it marks no port, so nothing from outside can be put into it";
        let after_edges = |rows: &[String]| -> String {
            let at = rows
                .iter()
                .position(|row| row.starts_with("edges: "))
                .unwrap_or_else(|| panic!("no edges row: {rows:?}"));
            rows[at + 1].clone()
        };

        // In process.
        let post = |port: bool, open: bool| {
            let mut b = NetBuilder::new();
            let inbox = b.place::<String>("Inbox");
            b.place::<String>("Ledger");
            if port {
                b.port(inbox);
            }
            if open {
                b.open();
            }
            b.build().expect("a post")
        };
        for (port, open, row) in [
            (true, false, CLOSED),
            (true, true, OPEN),
            (false, false, NO_PORT),
            (false, true, OPEN),
        ] {
            let net = post(port, open);
            assert_eq!(
                after_edges(&overview(&NetView::of_local(&net))),
                row,
                "port {port}, open {open}"
            );
        }

        // Over a connection: the platform a port, then declared open too,
        // then neither.
        let mut state = city(0);
        state["topology"]["places"][1]["port"] = serde_json::json!(true);
        let (closed, _handle) = live_on(state.clone());
        assert_eq!(after_edges(&overview(&NetView::of_remote(&closed))), CLOSED);
        state["topology"]["open"] = serde_json::json!(true);
        let (open, _handle) = live_on(state);
        assert_eq!(after_edges(&overview(&NetView::of_remote(&open))), OPEN);
        let (plain, _handle) = live_on(city(0));
        assert_eq!(after_edges(&overview(&NetView::of_remote(&plain))), NO_PORT);

        // The net the canvas shows from the history says it too, from the
        // kept shape.
        let kept = texts(&kept_rows(
            &NetView::of_remote(&closed),
            &Selection::None,
            Shield::None,
        ))
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
        assert_eq!(after_edges(&kept), CLOSED);
    }

    /// The side panel's net and a peek into a token's net say whether that
    /// net is closed, each from the net's own topology over a connection
    /// and from the core in process: the bus's cabin, its door a port, is
    /// closed, and without the port closed with nothing from outside put
    /// into it; a yard's three posts, one closed, one declared open and one
    /// that marks no port, peeked into in process.
    #[test]
    fn the_side_panels_net_and_a_peek_say_whether_the_net_inside_is_closed() {
        use crate::local_views::LocalViews;
        use crate::remote::testing::{CABIN, answer, cabin, live_city};
        use petritype::{Net, NetBuilder};

        const CLOSED: &str = "closed: writes from outside land only at its ports";
        const OPEN: &str = "open: declared open, writes from outside land at any place";
        const NO_PORT: &str =
            "closed: it marks no port, so nothing from outside can be put into it";
        let closed_cabin = || {
            let mut cabin = cabin(2);
            cabin["topology"]["places"][0]["port"] = serde_json::json!(true);
            cabin
        };

        // The side panel's cabin, under its counts.
        let (mut remote, handle) = live_city(2);
        let view = remote
            .open_inner(PlaceId::new(0), TokenId::new(1))
            .expect("opens");
        answer(&handle, closed_cabin());
        remote.pump();
        let net = remote.inner_net_view(view).expect("live");
        assert!(net.is_closed() && !net.is_open());
        let rows = panel_rows(
            &net,
            Selection::None,
            &FiringStats::default(),
            None,
            RunMode::Idle,
            Executor::Threads,
            &TokenFilter::default(),
            Some(view),
            Some(Inners::Remote(&remote)),
            0,
        );
        let shown = texts(&rows);
        assert_eq!(
            shown[..4],
            ["Inner net", "places: 2", "transitions: 1", CLOSED],
            "{shown:?}"
        );

        // A peek into the bus's cabin, last after what can fire: with its
        // door a port, and as it comes, marking none.
        for (state, row) in [(closed_cabin(), CLOSED), (cabin(2), NO_PORT)] {
            let (mut remote, handle) = live_city(2);
            remote.peek(CABIN);
            answer(&handle, state);
            remote.pump();
            let rows = panel_rows(
                &NetView::of_remote(&remote),
                Selection::Token {
                    place: PlaceId::new(0),
                    token: TokenId::new(1),
                },
                &FiringStats::default(),
                None,
                RunMode::Idle,
                Executor::Threads,
                &TokenFilter::default(),
                None,
                Some(Inners::Remote(&remote)),
                0,
            );
            let shown = texts(&rows);
            let at = shown
                .iter()
                .position(|t| *t == "Inside cabin")
                .unwrap_or_else(|| panic!("no peek: {shown:?}"));
            assert_eq!(
                shown[at + 1..at + 5],
                ["Door: 2", "Seats: 0", "fireable: none", row]
            );
        }

        // In process: a yard of three posts, each peeked on the spot.
        let post = |port: bool, open: bool| {
            let mut b = NetBuilder::new();
            let inbox = b.place::<String>("Inbox");
            b.place::<String>("Ledger");
            if port {
                b.port(inbox);
            }
            if open {
                b.open();
            }
            b.build().expect("a post")
        };
        let mut b = NetBuilder::new();
        let yard = b.place_nested::<Net>("Yard");
        b.seed(
            yard,
            [post(true, false), post(true, true), post(false, false)],
        );
        let net = b.build().expect("the net builds");
        let views = LocalViews::default();
        let tokens: Vec<TokenId> = net.tokens(yard.id()).map(|(token, _)| token).collect();
        assert_eq!(tokens.len(), 3);
        for (token, row) in tokens.into_iter().zip([CLOSED, OPEN, NO_PORT]) {
            let rows = panel_rows(
                &NetView::of_local(&net),
                Selection::Token {
                    place: yard.id(),
                    token,
                },
                &FiringStats::default(),
                None,
                RunMode::Idle,
                Executor::Threads,
                &TokenFilter::default(),
                None,
                Some(Inners::Local {
                    views: &views,
                    net: &net,
                }),
                0,
            );
            let shown = texts(&rows);
            let at = shown
                .iter()
                .position(|t| *t == "Inside its net")
                .unwrap_or_else(|| panic!("no peek: {shown:?}"));
            assert_eq!(
                shown[at + 1..at + 4],
                ["Inbox: 0", "Ledger: 0", "fireable: none"],
            );
            assert_eq!(shown[at + 4], row, "{token:?}");
        }
    }

    /// The row right after a net's own rule in `rows`, which say it once.
    fn after_own_rule(rows: &[Row]) -> Option<String> {
        let texts = texts(rows);
        let at = texts
            .iter()
            .position(|row| row.starts_with("closed: ") || row.starts_with("open: "))
            .unwrap_or_else(|| panic!("no rule row: {texts:?}"));
        texts.get(at + 1).map(|row| row.to_string())
    }

    /// The shield row naming `net`.
    fn shield_by(net: &str) -> String {
        format!("shielded by {net}, closed: the program and the runner write nothing into it")
    }

    /// How an inner net of the nested test worlds is declared.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Kind {
        /// Closed, its `Inbox` a port.
        Port,
        /// Closed, marking no port.
        NoPort,
        /// Declared open.
        Open,
    }

    /// A world of three levels in process: the net in process, open or
    /// not, holds in `Yard` a net, open or not, that holds in `Bay` a post
    /// of `kind`, with an `Inbox` and a `Ledger`.
    fn three_levels(outer_open: bool, middle_open: bool, kind: Kind) -> petritype::Net {
        use petritype::{Net, NetBuilder};
        let mut post = NetBuilder::new();
        let inbox = post.place::<String>("Inbox");
        let ledger = post.place::<String>("Ledger");
        post.serializable(inbox);
        post.serializable(ledger);
        if kind == Kind::Port {
            post.port(inbox);
        }
        if kind == Kind::Open {
            post.open();
        }
        let post = post.build().expect("the post builds");
        let mut middle = NetBuilder::new();
        let bay = middle.place_nested::<Net>("Bay");
        middle.seed(bay, [post]);
        if middle_open {
            middle.open();
        }
        let middle = middle.build().expect("the middle builds");
        let mut b = NetBuilder::new();
        let yard = b.place_nested::<Net>("Yard");
        b.seed(yard, [middle]);
        if outer_open {
            b.open();
        }
        b.build().expect("the world builds")
    }

    /// The shield row of a net in process, after its own rule, wherever
    /// the inspector shows that rule: the canvas descended into the middle
    /// net, the side panel on the post inside it, and a peek into the post
    /// from the canvas; and none for the net in process. Each is the
    /// nearest closed net around, as the library refuses the program: where
    /// the row names a net, a write into the post through `nested_scope` is
    /// `ClosedRefusal::Around` naming the same net, and where there is no
    /// row the write lands (at its port, or anywhere for an open post), a
    /// closed post that marks no port refusing it by its own rule.
    #[cfg(feature = "serde")]
    #[test]
    fn the_shield_row_names_the_nearest_closed_net_around_as_the_library_refuses_the_program() {
        use crate::local_views::LocalViews;
        use petritype::{ClosedRefusal, NetError};

        let (yard, bay) = (PlaceId::new(0), PlaceId::new(0));
        fn rows(
            net: &NetView,
            selection: Selection,
            inner: Option<InnerViewId>,
            views: Inners,
        ) -> Vec<Row> {
            panel_rows(
                net,
                selection,
                &FiringStats::default(),
                None,
                RunMode::Idle,
                Executor::Threads,
                &TokenFilter::default(),
                inner,
                Some(views),
                0,
            )
        }
        for outer_open in [false, true] {
            for middle_open in [false, true] {
                for kind in [Kind::Port, Kind::NoPort, Kind::Open] {
                    let case =
                        format!("outer open {outer_open}, middle open {middle_open}, {kind:?}");
                    let mut net = three_levels(outer_open, middle_open, kind);
                    let middle_token = net.tokens(yard).next().expect("the middle").0;
                    let (middle_id, post_token) = {
                        let middle = &net.nested(yard, middle_token).expect("nets")[0].1;
                        (middle.id(), middle.tokens(bay).next().expect("the post").0)
                    };
                    let mut views = LocalViews::default();
                    views.follow(&net);
                    // The net in process never has one.
                    let loaded = after_own_rule(&rows(
                        &NetView::of_local(&net),
                        Selection::None,
                        None,
                        Inners::Local {
                            views: &views,
                            net: &net,
                        },
                    ));
                    assert_eq!(loaded.as_deref(), Some("fired: 0"), "{case}");
                    assert!(views.descend(&net, yard, middle_token, 0), "{case}");
                    let middle_view = views.canvas_view().expect("descended");
                    let post_view = views
                        .open(&net, Some(middle_view), bay, post_token, 0)
                        .expect("the post opens");
                    let inners = Inners::Local {
                        views: &views,
                        net: &net,
                    };
                    let middle_name = views.breadcrumb(&net, middle_view).expect("a name");
                    // The canvas on the middle net: shielded by a closed net
                    // in process.
                    let canvas = inners.canvas();
                    let expected = (!outer_open).then(|| shield_by("the net in process"));
                    assert_eq!(
                        after_own_rule(&rows(&canvas, Selection::None, None, inners)),
                        Some(expected.clone().unwrap_or_else(|| "fired: 0".to_string())),
                        "the canvas, {case}"
                    );
                    // The post: shielded by the middle net if it is closed,
                    // else by the net in process if that is.
                    let around = if !middle_open {
                        Some((middle_name.clone(), format!("{middle_id:?}")))
                    } else if !outer_open {
                        Some(("the net in process".to_string(), format!("{:?}", net.id())))
                    } else {
                        None
                    };
                    let post = inners.net_view(post_view).expect("the post's view");
                    let panel =
                        after_own_rule(&rows(&post, Selection::None, Some(post_view), inners));
                    assert_eq!(
                        panel.as_deref().filter(|row| row.starts_with("shielded")),
                        around.as_ref().map(|(name, _)| shield_by(name)).as_deref(),
                        "the side panel, {case}"
                    );
                    let peek = after_own_rule(&rows(
                        &canvas,
                        Selection::Token {
                            place: bay,
                            token: post_token,
                        },
                        None,
                        inners,
                    ));
                    assert_eq!(
                        peek.as_deref().filter(|row| row.starts_with("shielded")),
                        around.as_ref().map(|(name, _)| shield_by(name)).as_deref(),
                        "the peek, {case}"
                    );

                    drop(views);
                    // The library agrees. The program's put into the post,
                    // at its port, or at a place of an open one: refused
                    // with `Around` naming the net the row names, or taken.
                    // A closed post that marks no port refuses every put by
                    // its own rule first, so its import, which writes every
                    // place, is what the shield refuses there.
                    let target = if kind == Kind::Open {
                        "Ledger"
                    } else {
                        "Inbox"
                    };
                    let (put, import) = net
                        .nested_scope(yard, middle_token, |middles| {
                            middles[0].1.nested_scope(bay, post_token, |posts| {
                                let post = &mut posts[0].1;
                                let place = post.place_ref::<String>(target).expect("a place");
                                let put = post.try_put(place, "note".to_string());
                                let marking = post.export_marking().expect("a marking");
                                (put, post.import_marking(&marking))
                            })
                        })
                        .flatten()
                        .expect("both scopes reach the post");
                    let around_of = |error: &NetError| match error {
                        NetError::ClosedNet {
                            why: ClosedRefusal::Around { net },
                            ..
                        } => Some(net.clone()),
                        _ => None,
                    };
                    let imported = import.as_ref().err().map(|error| match error {
                        petritype::CommandError::Net(error) => around_of(error),
                        other => panic!("{case}: {other}"),
                    });
                    match &around {
                        Some((_, library)) => {
                            assert_eq!(imported, Some(Some(library.clone())), "the import, {case}");
                            match (&put, kind) {
                                (
                                    Err(NetError::ClosedNet {
                                        why: ClosedRefusal::NotAPort,
                                        ..
                                    }),
                                    Kind::NoPort,
                                ) => {}
                                (Err(error), _) => {
                                    assert_eq!(around_of(error).as_ref(), Some(library), "{case}")
                                }
                                (Ok(_), _) => panic!("{case}: the put landed"),
                            }
                        }
                        None => {
                            assert_eq!(imported, None, "the import lands, {case}");
                            match (&put, kind) {
                                (
                                    Err(NetError::ClosedNet {
                                        why: ClosedRefusal::NotAPort,
                                        ..
                                    }),
                                    Kind::NoPort,
                                ) => {}
                                (Ok(_), Kind::Port | Kind::Open) => {}
                                (got, _) => panic!("{case}: {got:?}"),
                            }
                        }
                    }
                }
            }
        }
    }

    /// The top of a three-level world over a connection: `transit`,
    /// declared open or not, holding in `Depot` the bus (token 1) that
    /// carries `cabin` (nested id 7), which holds in `Racks` a bag (token
    /// 3) that carries `luggage` (nested id 9).
    fn remote_levels(outer_open: bool) -> serde_json::Value {
        let mut state = crate::remote::testing::city(1);
        if outer_open {
            state["topology"]["open"] = serde_json::json!(true);
        }
        state
    }

    /// The cabin of [`remote_levels`], declared open or not, its bag in
    /// `Racks` carrying the luggage.
    fn remote_cabin(open: bool) -> serde_json::Value {
        use serde_json::json;
        let mut cabin = json!({
            "protocol_version": 2, "runtime": "rust", "net": "cabin", "generation": 1,
            "marking_version": 5, "running": false,
            "path": [{"place": "Depot", "token": "1", "net": "cabin"}],
            "nested_id": "7", "template": "Cabin",
            "topology": {
                "places": [{"name": "Racks", "nested": true, "stepping": "inner_first"}],
                "transitions": [],
                "edges": [],
            },
            "marking": {"places": {"Racks": {"count": 1, "tokens": [{"id": "3", "label": "Bag",
                "nets": [{"name": "luggage", "nested_id": "9",
                          "path": [{"place": "Depot", "token": "1", "net": "cabin"},
                                   {"place": "Racks", "token": "3", "net": "luggage"}],
                          "count": 0}]}]}}},
        });
        if open {
            cabin["topology"]["open"] = json!(true);
        }
        cabin
    }

    /// The luggage of [`remote_levels`], of `kind`.
    fn remote_luggage(kind: Kind) -> serde_json::Value {
        use serde_json::json;
        let mut luggage = json!({
            "protocol_version": 2, "runtime": "rust", "net": "luggage", "generation": 1,
            "marking_version": 2, "running": false,
            "path": [{"place": "Depot", "token": "1", "net": "cabin"},
                     {"place": "Racks", "token": "3", "net": "luggage"}],
            "nested_id": "9",
            "topology": {"places": [{"name": "Inbox", "port": kind == Kind::Port},
                                    {"name": "Ledger"}],
                         "transitions": [], "edges": []},
            "marking": {"places": {}},
        });
        if kind == Kind::Open {
            luggage["topology"]["open"] = json!(true);
        }
        luggage
    }

    /// The shield row over a connection, from each net's own topology: the
    /// canvas descended into the cabin, shielded by `transit` when that is
    /// closed; the luggage in the side panel and peeked into from the
    /// cabin, after its own row, shielded by the cabin when it is closed,
    /// by `transit` two levels up when only the cabin is open, and not at
    /// all when both are open; and `transit` itself never.
    #[test]
    fn over_a_connection_the_shield_row_names_the_nearest_closed_net_around() {
        use crate::remote::testing::{answer, live_on};
        let (racks, bag) = (PlaceId::new(0), TokenId::new(3));
        let rows = |net: &NetView, selection, inner, remote: &RemoteNet| {
            panel_rows(
                net,
                selection,
                &FiringStats::default(),
                None,
                RunMode::Idle,
                Executor::Threads,
                &TokenFilter::default(),
                inner,
                Some(Inners::Remote(remote)),
                0,
            )
        };
        for outer_open in [false, true] {
            for middle_open in [false, true] {
                for kind in [Kind::Port, Kind::NoPort, Kind::Open] {
                    let case =
                        format!("outer open {outer_open}, middle open {middle_open}, {kind:?}");
                    let (mut remote, handle) = live_on(remote_levels(outer_open));
                    let loaded = after_own_rule(&rows(
                        &NetView::of_remote(&remote),
                        Selection::None,
                        None,
                        &remote,
                    ));
                    assert_eq!(loaded.as_deref(), Some("fired: 0"), "transit, {case}");

                    assert!(remote.descend(PlaceId::new(0), TokenId::new(1)), "{case}");
                    answer(&handle, remote_cabin(middle_open));
                    remote.pump();
                    let cabin_view = remote.canvas_net().expect("descended");
                    let canvas = after_own_rule(&rows(
                        &NetView::of_remote(&remote),
                        Selection::None,
                        None,
                        &remote,
                    ));
                    let expected = (!outer_open).then(|| shield_by("transit"));
                    assert_eq!(
                        canvas,
                        Some(expected.unwrap_or_else(|| "fired: 0".to_string())),
                        "the canvas, {case}"
                    );

                    let around = if !middle_open {
                        Some(shield_by("Depot/#1/cabin"))
                    } else if !outer_open {
                        Some(shield_by("transit"))
                    } else {
                        None
                    };
                    let luggage = remote
                        .open_inner_net(Some(cabin_view), racks, bag, 0)
                        .expect("the luggage opens");
                    answer(&handle, remote_luggage(kind));
                    remote.pump();
                    let net = remote.inner_net_view(luggage).expect("live");
                    let panel =
                        after_own_rule(&rows(&net, Selection::None, Some(luggage), &remote));
                    assert_eq!(
                        panel.filter(|row| row.starts_with("shielded")),
                        around.clone(),
                        "the side panel, {case}"
                    );

                    remote.peek("9");
                    answer(&handle, remote_luggage(kind));
                    remote.pump();
                    let peek = after_own_rule(&rows(
                        &NetView::of_remote(&remote),
                        Selection::Token {
                            place: racks,
                            token: bag,
                        },
                        None,
                        &remote,
                    ));
                    assert_eq!(
                        peek.filter(|row| row.starts_with("shielded")),
                        around,
                        "the peek, {case}"
                    );
                }
            }
        }
    }

    /// A view opened by its nested id alone, as one shown from the history
    /// comes back live: one level down its holder is the loaded net, and
    /// the row names it; two levels down the views have not read the net
    /// around it, and the row says that it is not known.
    #[test]
    fn a_view_reached_by_its_nested_id_below_the_first_level_has_a_shield_not_known() {
        use crate::remote::testing::{answer, cabin, live_city};
        let (mut remote, handle) = live_city(1);
        let cabin_view = remote.open_by_id("7", "cabin");
        answer(&handle, cabin(1));
        remote.pump();
        let luggage = remote.open_by_id("9", "luggage");
        answer(&handle, remote_luggage(Kind::Port));
        remote.pump();
        let inners = Inners::Remote(&remote);
        assert_eq!(
            inners.shield_of(cabin_view),
            Shield::By("transit".to_string())
        );
        assert_eq!(inners.shield_of(luggage), Shield::Unknown);
        let net = remote.inner_net_view(luggage).expect("live");
        let rows = panel_rows(
            &net,
            Selection::None,
            &FiringStats::default(),
            None,
            RunMode::Idle,
            Executor::Threads,
            &TokenFilter::default(),
            Some(luggage),
            Some(inners),
            0,
        );
        assert_eq!(after_own_rule(&rows).as_deref(), Some(SHIELD_UNKNOWN));
    }

    /// The rows of `selection` on a net in process, as text.
    fn local_rows(net: &petritype::Net, selection: Selection) -> Vec<String> {
        let rows = panel_rows(
            &NetView::of_local(net),
            selection,
            &FiringStats::default(),
            None,
            RunMode::Idle,
            Executor::Threads,
            &TokenFilter::default(),
            None,
            None,
            0,
        );
        texts(&rows).into_iter().map(str::to_string).collect()
    }

    /// A transition's priority as the net in process gives it: a number as
    /// it is, an infinity too, and a `NaN`, which no choice can rank, with
    /// what it does to a step.
    #[test]
    fn a_nan_priority_says_that_a_step_by_priority_fails() {
        use petritype::{NetBuilder, TakeEdge};
        let mut b = NetBuilder::new();
        let inbox = b.place::<u32>("Inbox");
        let out = b.place::<u32>("Out");
        for (name, priority) in [("Two", 2.0), ("Top", f64::INFINITY), ("Odd", f64::NAN)] {
            b.transition(name, (TakeEdge(inbox),), (out,), |n: u32| (n,))
                .priority(move |_| priority);
        }
        let net = b.build().expect("the net builds");
        let priority = |k: u32| {
            local_rows(&net, Selection::Transition(TransitionId::new(k)))
                .into_iter()
                .find(|row| row.starts_with("priority: "))
        };
        assert_eq!(priority(0).as_deref(), Some("priority: 2"));
        assert_eq!(priority(1).as_deref(), Some("priority: inf"));
        assert_eq!(
            priority(2).as_deref(),
            Some(
                "priority: NaN, which ranks nowhere: a step by priority fails while it is fireable"
            )
        );
    }

    /// A token of a serializable place in process shows its JSON, or, for
    /// one that has none (a reading that holds a `NaN`, which JSON has no
    /// number for), why, in the core's words.
    #[cfg(feature = "serde")]
    #[test]
    fn a_token_with_no_json_form_says_why() {
        use petritype::NetBuilder;
        let mut b = NetBuilder::new();
        let readings = b.place::<f64>("Readings");
        b.serializable(readings);
        b.seed(readings, [1.5, f64::NAN]);
        let net = b.build().expect("the net builds");
        let tokens: Vec<TokenId> = net.tokens(readings.id()).map(|(token, _)| token).collect();
        let json = |token| {
            let rows = local_rows(
                &net,
                Selection::Token {
                    place: readings.id(),
                    token,
                },
            );
            let at = rows
                .iter()
                .position(|row| row == "JSON")
                .unwrap_or_else(|| panic!("no JSON heading: {rows:?}"));
            rows[at + 1].clone()
        };
        assert_eq!(json(tokens[0]), "1.5");
        let why = json(tokens[1]);
        assert!(why.starts_with("the token has no JSON form: "), "{why}");
        assert!(why.contains("NaN"), "{why}");
    }

    #[test]
    fn a_phase_is_labelled_for_the_status_line() {
        assert_eq!(Phase::Loading.label(), "loading");
        assert_eq!(
            Phase::Closed("load failed: boom".into()).label(),
            "closed: load failed: boom"
        );
    }
}
