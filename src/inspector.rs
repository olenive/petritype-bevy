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
//! labels they had, a token's label and fill then and the nets it held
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
//! could have changed. It writes to the net only through a transition's
//! Launch, which launches its oldest reservation, and never shows a token
//! the [`TokenFilter`] hides: a place lists its matching tokens and says how
//! many are hidden.

use std::collections::HashMap;

use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::prelude::*;
use petritype::{Count, FiringId, Net, PlaceId, Removal, Stepping, TokenId, TransitionId};
use petritype_activity::Roster;
use petritype_layout::PlaceKind;

use crate::abandoned::{Abandoned, Within};
use crate::camera::{CanvasEdges, INSPECTOR_WIDTH, InspectorRoot, UiPointer};
use crate::clock::LaunchTime;
use crate::controls::{BAR_HEIGHT, state_line_of, truncate};
use crate::convert::ToBevy;
use crate::filter::{TokenFilter, binding_text, filter_label, guard_label, key_text, query_text};
use crate::groups::{group_count, group_members};
use crate::histories::{Histories, NetHistory};
use crate::inner_nets::{InnerNets, InnerNetsMut, Inners, Peeked, Shield};
use crate::inner_views::{InnerWindows, OpensWindows, SidePanel};
use crate::mirror::{LayoutRes, MirrorSystems, placed, taken};
use crate::pane::{Pane, fired_text};
use crate::reader::{
    ArcSummary, Epoch, FilterSummary, NetEvents, NetReader, NetView, PlaceSummary, ReachSummary,
    ThreadLimit,
};
use crate::remote::wire::may_stand;
use crate::remote::{GONE, InnerViewId, RemoteNet, TokenValue, path_text};
use crate::render::{group_outline, place_outline};
use crate::run::{Executor, RunMode, ViewMode};
use crate::selection::{FiringStats, Inspector, Selection};
use crate::theme::{Paint, Theme};
use crate::thumbnail::{Activities, DrawingSource, History, ThumbnailSystems};
use crate::view::{FilteredOut, GhostView, InputDoes, TokenOverflow, TransitionView, ViewIndex};
use crate::viewer_log::ViewerLog;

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
                (press_net_buttons, press_launch_buttons)
                    .after(MirrorSystems::Build)
                    .before(MirrorSystems::Step),
                (
                    (show_panel, refresh_panel, scroll_panel)
                        .chain()
                        .after(ThumbnailSystems),
                    (style_net_buttons, style_launch_buttons).after(refresh_panel),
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

/// The buttons of a row, and what they act on: one net a token holds
/// (DESIGN §3.5), or a transition's oldest reservation.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
enum RowButtons {
    /// Descend, Window where the viewer opens windows of the operating
    /// system's (`window`), and Panel, for the net numbered `net`.
    Net { net: usize, window: bool },
    /// Launch, for the transition of the net of the inner view, or of the
    /// loaded net or the net in process for `None`.
    Launch(Option<InnerViewId>, TransitionId),
}

/// A transition's Launch button: it launches the oldest reservation of the
/// transition in the net of the inner view, or of the loaded net or the
/// net in process for `None`, handing it no value.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
struct LaunchButton(Option<InnerViewId>, TransitionId);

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
    /// A transition's reservations, with its Launch button: of the net of
    /// the inner view, or for `None` of the net the canvas shows.
    Launch(Option<InnerViewId>, TransitionId),
}

impl RowKind {
    fn font_size(self) -> f32 {
        match self {
            RowKind::Title => 17.0,
            RowKind::Heading => 14.0,
            RowKind::Live | RowKind::Body | RowKind::Net(..) | RowKind::Launch(..) => 13.0,
            RowKind::Block => 12.0,
        }
    }

    fn margin(self) -> UiRect {
        match self {
            RowKind::Title => UiRect::bottom(Val::Px(4.0)),
            RowKind::Heading => UiRect::top(Val::Px(8.0)),
            RowKind::Live | RowKind::Body | RowKind::Net(..) | RowKind::Launch(..) => {
                UiRect::DEFAULT
            }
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

    /// The buttons the row carries: a net's with Window where the viewer
    /// opens windows of the operating system's (`windows`).
    fn buttons(self, windows: bool) -> Option<RowButtons> {
        match self {
            RowKind::Net(net, true) => Some(RowButtons::Net {
                net,
                window: windows,
            }),
            RowKind::Launch(within, transition) => Some(RowButtons::Launch(within, transition)),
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
    /// The net's firings reserved, launched, landed and failed.
    counts: petritype::Counts,
    /// What the panel says of a selected transition's state, why it waits
    /// included.
    state_line: Option<String>,
    /// What the panel says of a selected transition whose abandoned
    /// function has not returned.
    still: Option<String>,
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
    (mode, executor, theme, source, abandoned): (
        Res<RunMode>,
        Res<Executor>,
        Res<Theme>,
        DrawingSource,
        Res<Abandoned>,
    ),
    (histories, activities, history, folds): (
        Option<Res<Histories>>,
        Option<Res<Activities>>,
        Option<Res<History>>,
        Option<Res<crate::pane_history::PaneFolds>>,
    ),
    index: Res<ViewIndex>,
    token_filter: Res<TokenFilter>,
    (side_panel, inner_nets, panes, opens_windows): (
        Res<SidePanel>,
        InnerNets,
        Query<&Pane>,
        Res<OpensWindows>,
    ),
    views: Query<&TransitionView>,
    roots: Query<Entity, With<InspectorRoot>>,
    mut rows: Query<(Entity, &PanelRow, &mut Node, &Children), Without<InspectorRoot>>,
    mut texts: Query<(&mut Text, &mut TextFont, &mut TextColor, &mut Paint), With<PanelText>>,
    buttons: Query<&RowButtons>,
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
    // A waiting transition's state is why it waits.
    let state_line = match selection {
        Selection::Transition(t) => state_of(t).map(|state| {
            let why = crate::controls::said_why(state)
                .then(|| crate::waiting::reason(&net, t))
                .flatten();
            state_line_of(&net, t, state, why.as_ref())
        }),
        _ => None,
    };
    // Where the panel's net is: the side panel's inner view's, or the
    // canvas's.
    let within = match inner {
        Some(view) => Within::of(inner_views, Some(view)),
        None => Within::canvas(inner_views),
    };
    let still = match selection {
        Selection::Transition(t) => within
            .as_ref()
            .and_then(|within| abandoned.not_returned(within, t)),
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
        counts: net.counts(),
        state_line: state_line.clone(),
        still: still.clone(),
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
            opens_windows.0,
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
            opens_windows.0,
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
        (state_line.as_deref(), still.as_deref()),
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
    // A Launch acts on the net shown: the side panel's, else the canvas's,
    // which may be a net inside.
    let canvas = inner_views.and_then(Inners::canvas_view);
    for row in &mut content {
        if let RowKind::Launch(within @ None, _) = &mut row.kind {
            *within = canvas;
        }
    }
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
        opens_windows.0,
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
            rows.push(body(format!("arcs: {}", net.arcs().len())));
            rows.push(body(encapsulated_row(net).to_string()));
            rows.extend(shield_row(shield).map(body));
        }
    }
    rows.push(body(crate::local_views::FROM_HISTORY.to_string()));
    rows
}

/// The rows for a place or a token of the canvas as the history has it at
/// the moment shown: `fold`'s count of the place and the tokens `tokens`
/// names in it with their labels then, the rest counted as not named; a
/// token's place, label and fill then, and the nets it held, as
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
            let named = tokens.map_or_else(Vec::new, |tokens| tokens.tokens(place));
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
            if let Some(colour) = look.and_then(|look| look.fill) {
                rows.push(body(format!("fill: {colour}")));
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
    /// A firing of this transition reserved it, and had not been launched.
    Reserved(TransitionId),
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
        TokenFate::Reserved(id) => format!(
            "Reserved at this moment by {}: taken from {place}, its firing waiting for its launch.",
            transition(id)
        ),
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
/// launch that took it, not one that only read it, keeps it in flight
/// until the landing or failure with that firing's id; one put down only
/// after the moment is not there yet. A token's id is never reused within
/// a net, so its place does not matter.
pub(crate) fn token_fate(
    log: &petritype_activity::EventLog,
    moment: u64,
    token: TokenId,
) -> TokenFate {
    use petritype_activity::Entry;
    let has = |tokens: &[(PlaceId, TokenId)]| tokens.iter().any(|(_, t)| *t == token);
    let mut fate: Option<TokenFate> = None;
    // The firing that has the token in flight, while one does.
    let mut flying: Option<FiringId> = None;
    let mut present = false;
    for logged in log.iter() {
        if logged.seq > moment {
            let put = match &logged.entry {
                Entry::Landed { produced, .. } => has(&placed(produced)),
                Entry::Added { token: t, .. } => *t == token,
                _ => false,
            };
            if fate.is_none() && !present && put {
                return TokenFate::NotYet;
            }
            continue;
        }
        match &logged.entry {
            Entry::Reserved {
                firing,
                transition,
                tokens,
                ..
            } if has(&taken(tokens)) => {
                fate = Some(TokenFate::Reserved(*transition));
                flying = Some(*firing);
            }
            Entry::Launched {
                firing,
                transition,
                tokens: Some(tokens),
                ..
            } if has(&taken(tokens)) => {
                fate = Some(TokenFate::InFlight(*transition));
                flying = Some(*firing);
            }
            // The launch of a firing reserved: what it reserved is in
            // flight with it now.
            Entry::Launched {
                firing,
                transition,
                tokens: None,
                ..
            } if flying == Some(*firing) => {
                fate = Some(TokenFate::InFlight(*transition));
            }
            Entry::Landed {
                firing,
                transition,
                produced,
                ..
            } => {
                if flying == Some(*firing) {
                    fate = Some(TokenFate::Taken(Some(*transition)));
                    flying = None;
                } else if has(&placed(produced)) {
                    (fate, present, flying) = (None, true, None);
                }
            }
            // A failed firing puts back what it took.
            Entry::Failed {
                firing, put_back, ..
            } if has(&placed(put_back)) || flying == Some(*firing) => {
                (fate, present, flying) = (None, true, None);
            }
            Entry::Added { token: t, .. } | Entry::Mutated { token: t, .. } if *t == token => {
                (fate, present, flying) = (None, true, None);
            }
            Entry::Removed { token: t, .. } if *t == token => {
                (fate, flying) = (Some(TokenFate::Taken(None)), None);
            }
            _ => {}
        }
    }
    fate.unwrap_or(TokenFate::Unnamed)
}

/// Writes `content` into the panel's rows: each row's text, size, colour,
/// margin and buttons, the rows it needs made and the rest hidden. A net's
/// row has Window where the viewer opens windows of the operating system's
/// (`windows`).
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn write_rows(
    commands: &mut Commands,
    root: Entity,
    content: &[Row],
    theme: &Theme,
    rows: &mut Query<(Entity, &PanelRow, &mut Node, &Children), Without<InspectorRoot>>,
    texts: &mut Query<(&mut Text, &mut TextFont, &mut TextColor, &mut Paint), With<PanelText>>,
    buttons: &Query<&RowButtons>,
    windows: bool,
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
        // A row's buttons, for what the row is about now.
        let held = children
            .iter()
            .find_map(|child| buttons.get(child).ok().map(|had| (child, *had)));
        match (held, wanted.kind.buttons(windows)) {
            (Some((_, had)), Some(wanted)) if had == wanted => {}
            (held, wanted) => {
                if let Some((child, _)) = held {
                    commands.entity(child).despawn();
                }
                if let Some(wanted) = wanted {
                    spawn_row_buttons(commands, entity, wanted, &palette);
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
        if let Some(buttons) = wanted.kind.buttons(windows) {
            spawn_row_buttons(commands, row, buttons, &palette);
        }
    }
}

/// The buttons of a row, under its text: a net's Descend, Window and
/// Panel, with no Window where the viewer opens no window of the operating
/// system's, or a transition's Launch.
fn spawn_row_buttons(
    commands: &mut Commands,
    row: Entity,
    buttons: RowButtons,
    palette: &crate::theme::Palette,
) {
    let strip = commands
        .spawn((
            buttons,
            Node {
                flex_direction: FlexDirection::Row,
                column_gap: Val::Px(4.0),
                margin: UiRect::vertical(Val::Px(2.0)),
                ..default()
            },
            ChildOf(row),
        ))
        .id();
    match buttons {
        RowButtons::Net { net, window } => {
            let offered = [
                (true, "Descend", NetButton::Descend(net)),
                (window, "Window", NetButton::Window(net)),
                (true, "Panel", NetButton::Panel(net)),
            ];
            for (_, label, button) in offered.into_iter().filter(|(on, _, _)| *on) {
                spawn_row_button(commands, strip, label, palette).insert(button);
            }
        }
        RowButtons::Launch(within, transition) => {
            spawn_row_button(commands, strip, "Launch", palette)
                .insert(LaunchButton(within, transition));
        }
    }
}

/// One button of a row's strip, with its label; the caller says what it
/// does.
fn spawn_row_button<'a>(
    commands: &'a mut Commands,
    strip: Entity,
    label: &str,
    palette: &crate::theme::Palette,
) -> EntityCommands<'a> {
    let mut button = commands.spawn((
        Button,
        Node {
            padding: UiRect::axes(Val::Px(8.0), Val::Px(3.0)),
            ..default()
        },
        BackgroundColor(palette.button_idle),
        ChildOf(strip),
    ));
    button.with_children(|b| {
        b.spawn((
            Text::new(label),
            TextFont::from_font_size(12.0),
            TextColor(palette.button_text),
            Paint::ButtonText,
        ));
    });
    button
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

/// Acts on a transition's Launch: launches its oldest reservation, with no
/// value, in the net the inspector shows ([`NetEvents::launch`]); nothing in
/// a read-only view, as for every request that changes the net. A refusal,
/// at once or with a later answer of a remote net, is said on the line
/// under the status line in the net's words, as a refused press of a control is.
fn press_launch_buttons(
    buttons: Query<(&Interaction, &LaunchButton), Changed<Interaction>>,
    view_mode: Res<ViewMode>,
    mut net: NetEvents,
    mut log: ResMut<ViewerLog>,
) {
    let mut refused = net.launch_refusals();
    if !view_mode.is_read_only() {
        for (interaction, button) in &buttons {
            if *interaction == Interaction::Pressed {
                ViewerLog::clear_refusal(&mut log);
                refused.extend(net.launch(button.0, button.1));
            }
        }
    }
    for refusal in refused {
        let became = if may_stand(&refusal.code) {
            "failed"
        } else {
            "was refused"
        };
        info!("a launch {became}: {}: {}", refusal.code, refusal.message);
        log.tell(
            crate::marked::Said::composed(refusal.line, refusal.message),
            may_stand(&refusal.code),
            refusal.within,
        );
    }
}

/// Colours a transition's Launch as the bar's buttons are, dim in a
/// read-only view, where it sends nothing.
fn style_launch_buttons(
    theme: Res<Theme>,
    view_mode: Res<ViewMode>,
    mut buttons: Query<(&Interaction, &mut BackgroundColor), With<LaunchButton>>,
) {
    let palette = theme.palette();
    for (interaction, mut background) in &mut buttons {
        let colour = match interaction {
            _ if view_mode.is_read_only() => palette.button_idle.with_alpha(0.35),
            Interaction::Pressed => palette.button_active,
            Interaction::Hovered => palette.button_hover,
            Interaction::None => palette.button_idle,
        };
        if background.0 != colour {
            background.0 = colour;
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
/// How a transition's function runs, in plain words: what of the run's
/// thread limit it uses, and where.
fn runs_text(runs: petritype::Runs) -> &'static str {
    match runs {
        petritype::Runs::Thread => "on a thread of its own",
        petritype::Runs::Inline => "inline, on the thread of the call that launches it",
        petritype::Runs::Async => "async, as a task of an executor, using no thread",
    }
}

fn yes_no(flag: bool) -> &'static str {
    if flag { "yes" } else { "no" }
}

/// A token's number, as `#7`.
fn token_number(token: TokenId) -> String {
    format!("#{token}")
}

/// What an input arc does, as the panel says it, in plain words from what
/// it declares: what it does and how many, `takes one`, `takes a list of
/// 3`, `reads all` or `inhibits at 2`; its filter as a reader writes it
/// ([`filter_label`]), `where priority in {"routine"}`; a least above 0,
/// `at least 2`; the places of its tokens' nets that its transition
/// function reaches, each with what the function removes there where its
/// entry states it ([`reach_text`]),
/// `reaches Orders In, Shots Out (removes 1 or more)`; for an arc
/// that cancels what is reserved in those nets, the libraries' words for
/// it, `cancels reserved`; and, for one whose tokens its transition's
/// binding function chooses, `chosen by its binding function`. An arc that
/// takes or reads one token without a list is `one`, one that declares a
/// list of a number `a list of` it, a 1 included, and an inhibitor's count
/// of 1 `one`.
fn input_arc_text(
    does: InputDoes,
    count: Count,
    filter: Option<&FilterSummary>,
    reaches: &[ReachSummary],
    (cancels_reserved, chosen): (bool, bool),
) -> String {
    let verb = match does {
        InputDoes::Take => "takes",
        InputDoes::Read => "reads",
        InputDoes::Inhibit => "inhibits at",
        InputDoes::Unknown => return "does what this viewer does not know".to_string(),
    };
    let (many, least) = match count {
        Count::One => ("one".to_string(), 0),
        Count::Number(1) if does == InputDoes::Inhibit => ("one".to_string(), 0),
        Count::Number(count) if does == InputDoes::Inhibit => (count.to_string(), 0),
        Count::Number(count) => (format!("a list of {count}"), 0),
        Count::All { at_least } => ("all".to_string(), at_least),
    };
    let mut text = format!("{verb} {many}");
    if let Some(filter) = filter {
        text.push_str(&format!(" where {}", filter_label(filter)));
    }
    if least > 0 {
        text.push_str(&format!(", at least {least}"));
    }
    if !reaches.is_empty() {
        let places: Vec<String> = reaches.iter().map(reach_text).collect();
        text.push_str(&format!(", reaches {}", places.join(", ")));
    }
    if cancels_reserved {
        text.push_str(", cancels reserved");
    }
    if chosen {
        text.push_str(", chosen by its binding function");
    }
    text
}

/// One entry of an arc's reach as the panel says it: the place's name,
/// then, where the entry states a removal, what the transition function
/// removes there, in the rules' words: an exact number, `Door (removes 1)`;
/// a least and a most, `Log (removes 0 to 2)`; a least alone,
/// `Shots Out (removes 1 or more)`; or none needed,
/// `Doors Closed (removes any number)`.
fn reach_text(reach: &ReachSummary) -> String {
    let Some(removal) = reach.removes else {
        return reach.place.clone();
    };
    let removes = match removal {
        Removal::Exactly(count) => count.to_string(),
        Removal::Range {
            at_least,
            at_most: Some(most),
        } => format!("{at_least} to {most}"),
        Removal::Range {
            at_least: 0,
            at_most: None,
        } => "any number".to_string(),
        Removal::Range {
            at_least,
            at_most: None,
        } => format!("{at_least} or more"),
        // A form a later library adds, in a drawing's words.
        other => other.to_string(),
    };
    format!("{} (removes {removes})", reach.place)
}

/// What the panel says of a net's thread limit: how much of it is in use,
/// `threads: 1.5 of 4 in use`; while a function runs on a thread, how many
/// at each share of a thread, `functions on threads: 1 at 1 per thread, 2
/// at 4 per thread`; and while the system refuses a thread, so that every
/// function on a thread waits for one, `the system refuses a thread`.
pub(crate) fn thread_limit_rows(threads: &ThreadLimit) -> Vec<String> {
    let used = format!("{:.3}", threads.threads_in_use());
    let used = used.trim_end_matches('0').trim_end_matches('.');
    let mut rows = vec![format!("threads: {used} of {} in use", threads.limit)];
    if !threads.in_use.is_empty() {
        let shares: Vec<String> = threads
            .in_use
            .iter()
            .map(|(per_thread, calls)| format!("{calls} at {per_thread} per thread"))
            .collect();
        rows.push(format!("functions on threads: {}", shares.join(", ")));
    }
    if threads.refused {
        rows.push("the system refuses a thread".to_string());
    }
    rows
}

/// Everything the panel says, row by row: about the net `net` views, the
/// canvas's or, with `inner`, the side panel's inner view's. A selected
/// transition's state is said as `state_line`, and `still` under it while its
/// abandoned function has not returned. `views` are the source's inner views,
/// and `chosen` the net of a selected token the side panel shows.
#[allow(clippy::too_many_arguments)]
fn panel_rows(
    net: &NetView,
    selection: Selection,
    stats: &FiringStats,
    (state_line, still): (Option<&str>, Option<&str>),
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
            rows.push(body(encapsulated_row(net).to_string()));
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
            rows.push(body(format!("arcs: {}", net.arcs().len())));
            rows.push(body(encapsulated_row(net).to_string()));
            rows.extend(shield_row(canvas_shield(views)).map(body));
            rows.push(body(format!("fired: {}", net.counts().landed)));
            if let Some(threads) = net.thread_limit() {
                rows.extend(thread_limit_rows(&threads).into_iter().map(body));
            }
            // What only a net in process can say.
            let local = net.local();
            if let Some(local) = local {
                rows.push(body(format!("tie-break: {:?}", local.tie_break())));
                rows.push(body(format!("resettable: {}", yes_no(net.is_resettable()))));
            }
            rows.push(body(format!("run mode: {}", mode.label())));
            if let Some(local) = local {
                let executor = match executor {
                    Executor::Threads => "threads",
                    Executor::Blocking => "blocking",
                };
                rows.push(body(format!("executor: {executor}")));
                rows.extend(observer_rows(local).into_iter().map(body));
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
            // An inner net a firing holds, through the token that carries
            // it: who holds it, until it lands.
            for holder in net.held_by() {
                rows.push(body(format!("held by {holder}")));
            }
            if filtering {
                rows.push(body(format!(
                    "token filter: {}",
                    query_text(&effective, |p| place_name(p).to_string())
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
            if !info.keys.is_empty() {
                let keys: Vec<String> = info.keys.iter().map(|key| key.text()).collect();
                rows.push(body(format!("keys: {}", keys.join(", "))));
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
            for arc in net.arcs() {
                match arc {
                    ArcSummary::Input {
                        name,
                        place: p,
                        transition,
                        does,
                        count,
                        filter,
                        reaches,
                        cancels_reserved,
                        chosen,
                    } if p == place => {
                        takers.push(format!(
                            "{name} to {}: {}",
                            transition_name(transition),
                            input_arc_text(
                                does,
                                count,
                                filter.as_ref(),
                                &reaches,
                                (cancels_reserved, chosen)
                            )
                        ));
                    }
                    ArcSummary::Output {
                        name,
                        transition,
                        place: p,
                        ..
                    } if p == place => {
                        fillers.push(format!("{name} from {}", transition_name(transition)));
                    }
                    _ => {}
                }
            }
            rows.push(Row::new(RowKind::Heading, "Arcs to transitions"));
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
            // Its guard in the drawing's words, without the brackets the
            // drawing sets it in under the name; its binding function, with
            // the arcs it names; and its placement function by its name.
            if let Some(guard) = &info.guard {
                rows.push(body(format!("guard: {}", guard_label(guard))));
            }
            if let Some(binding) = &info.binding_function {
                rows.push(body(format!("binding: {}", binding_text(binding))));
            }
            if let Some(placement) = &info.placement_function {
                rows.push(body(format!("placement: {placement}")));
            }
            if let Some(state) = state_line {
                rows.push(body(format!("state: {state}")));
            }
            rows.extend(still.map(|still| body(still.to_string())));
            match net.priority_of(transition) {
                // No choice ranks a `NaN`, so a step by priority fails.
                Some(priority) if priority.is_nan() => rows.push(body(
                    "priority: NaN, which ranks nowhere: a step by priority fails while it is \
                     enabled"
                        .to_string(),
                )),
                // A priority is a finite number, so a step fails on an
                // infinity too; the core does not say which sign it had.
                Some(priority) if priority.is_infinite() => rows.push(body(
                    "priority: infinite, which is not a finite number: a step by priority fails \
                     while it is enabled"
                        .to_string(),
                )),
                Some(priority) => rows.push(body(format!("priority: {priority}"))),
                None => {}
            }
            rows.push(body(format!("switched on: {}", yes_no(info.switched_on))));
            if let Some(runs) = info.runs {
                rows.push(body(format!("function runs: {}", runs_text(runs))));
            }
            // Lengths since an instant of the net are counted on its clock.
            let now = net.reading();
            // A timed transition enabled: since when, the start its due
            // instant is worked out from, and that instant.
            if let Some(since) = net.enabled_since(transition) {
                let mut row = format!("enabled since {}", crate::clock::instant_words(since, now));
                if let Some(due) = net.due(transition) {
                    row.push_str(&format!(", {}", crate::clock::due_words(due, now)));
                }
                rows.push(body(row));
            }
            // A firing chosen for it is reserved, until a launch starts it.
            let reserved = reserved_text(net, transition, now);
            if info.waits_for_launch {
                rows.push(body(WAITS_FOR_LAUNCH_ROW.to_string()));
            }
            match reserved {
                Some(text) => rows.push(Row::new(RowKind::Launch(inner, transition), text)),
                None if info.waits_for_launch => rows.push(body("reserved: no".to_string())),
                None => {}
            }
            if let Some(text) = between_tries_text(net, (transition, info.tries), now) {
                rows.push(body(text));
            }
            rows.push(body(in_flight_text(net, (transition, info.tries), now)));
            // What it reads outside the net, its timing and its net-time
            // deadline, as its box and its hover say them.
            rows.extend(
                crate::render::rows_of(info)
                    .into_iter()
                    .filter(|row| crate::render::INSPECTED_ROWS.contains(&row.name))
                    .map(|row| body(format!("{}: {}", row.text, row.what))),
            );
            rows.push(body(counts_text(net.transition_counts(transition))));
            let record = stats.of(transition);
            rows.extend(
                landing_rows(record.last_landing.as_ref())
                    .into_iter()
                    .map(body),
            );
            rows.push(body(format!(
                "last failure: {}",
                record
                    .last_failure
                    .as_deref()
                    .map_or_else(|| "none".to_string(), |e| truncate(e, BLOCK_CHARS))
            )));

            // Each arc of the transition by its name, in declaration order:
            // an input from its place, its inhibitor arcs last among them,
            // and an output to its place. Two arcs on one place each show
            // their own.
            let mut inputs = Vec::new();
            let mut outputs = Vec::new();
            for arc in net.arcs() {
                match arc {
                    ArcSummary::Input {
                        name,
                        place,
                        transition: t,
                        does,
                        count,
                        filter,
                        reaches,
                        cancels_reserved,
                        chosen,
                    } if t == transition => {
                        inputs.push(format!(
                            "{name} from {}: {}",
                            place_name(place),
                            input_arc_text(
                                does,
                                count,
                                filter.as_ref(),
                                &reaches,
                                (cancels_reserved, chosen)
                            )
                        ));
                    }
                    ArcSummary::Output {
                        name,
                        transition: t,
                        place,
                        ..
                    } if t == transition => {
                        outputs.push(format!("{name} to {}", place_name(place)));
                    }
                    _ => {}
                }
            }
            rows.push(Row::new(RowKind::Heading, "Inputs"));
            if info.inputs.is_empty() {
                rows.push(body("none".to_string()));
            }
            rows.extend(inputs.into_iter().map(body));
            rows.push(Row::new(RowKind::Heading, "Outputs"));
            if info.outputs.is_empty() {
                rows.push(body("none".to_string()));
            }
            rows.extend(outputs.into_iter().map(body));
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
                rows.push(body(
                    "last landing and failure are said for the canvas's net only".to_string(),
                ));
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
            // The firings that hold it, which it is in use by: a token a
            // firing reads, or an abandoned function keeps, is never free.
            for holder in net.token_holders(place, token) {
                rows.push(body(format!("held by {holder}")));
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
                    rows.push(body(format!("{name}: {}", key_text(value))));
                }
            }
            // Its fill, which it is drawn in: a remote runtime's, or the
            // style its place is declared with in process; a token without
            // one keeps the theme's, and says nothing.
            if let Some(colour) = net.fill(place, token) {
                let [r, g, b, _] = colour.to_srgba().to_u8_array();
                rows.push(body(format!("fill: #{r:02x}{g:02x}{b:02x}")));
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
        Stepping::Passive => "passive: only the program steps its nets",
        _ => "a rule this viewer does not know",
    }
}

/// What a peek into the token's net the side panel shows (its first by
/// default) found, under `Inside cabin`: each place with its count, and the
/// enabled transitions; `peeking inside...` until a remote answer comes.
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
        if peek.enabled.is_empty() {
            "enabled: none".to_string()
        } else {
            format!("enabled: {}", peek.enabled.join(", "))
        },
    ));
    rows.push(Row::new(
        RowKind::Body,
        encapsulated_text(peek.encapsulated, peek.marks_port),
    ));
    // The peeked net is held by the net the canvas shows.
    if let Some(shield) = shield_row(views.shield_within(views.canvas_view())) {
        rows.push(Row::new(RowKind::Body, shield));
    }
    rows
}

/// The row of a place its net marks a port, which the program, a runner
/// and a net around it reach from outside, the net encapsulated or exposed
/// (DESIGN §3.16, §3.17).
const PORT_ROW: &str = "port: yes, reached from outside this net";

/// Whether tokens from outside a net land only at its ports, in plain
/// words (DESIGN §3.17): the row of a peek, where `encapsulated` is what
/// [`NetView::is_encapsulated`] says and `marks_port` whether the net marks one
/// of its own places a port. A net is encapsulated unless it declares itself
/// exposed, and an encapsulated net that marks no port takes nothing from
/// outside.
fn encapsulated_text(encapsulated: bool, marks_port: bool) -> &'static str {
    match (encapsulated, marks_port) {
        (true, true) => "encapsulated: writes from outside land only at its ports",
        (true, false) => {
            "encapsulated: it marks no port, so nothing from outside can be put into it"
        }
        (false, _) => "exposed: declared exposed, writes from outside land at any place",
    }
}

/// The row after a net's own rule when an encapsulated net around it shields it
/// (DESIGN §3.17): the program, its drivers and the runner write nothing
/// into it, at a port or not, as the library refuses them
/// (`EncapsulatedRefusal::Around`), naming the nearest encapsulated net around
/// as the breadcrumb does. `None` when every net around is declared exposed, or
/// none is around.
fn shield_row(shield: Shield) -> Option<String> {
    match shield {
        Shield::None => None,
        Shield::By(net) => Some(format!(
            "shielded by {net}, encapsulated: the program and the runner write nothing into it"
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

/// The overview's rows for a net in process whose observers have failed:
/// how many times, and the library's words for the last failure, which
/// name the net, the event and the panic. None while none has failed. The
/// net carries on, and so does the viewer; what an observer draws may be
/// wrong from the failure on.
fn observer_rows(net: &Net) -> Vec<String> {
    let failures = net.observer_failures();
    if failures == 0 {
        return Vec::new();
    }
    let mut rows = vec![format!(
        "observers failed: {failures} (what an observer draws may be wrong)"
    )];
    rows.extend(
        net.last_observer_failure()
            .map(|last| format!("last observer failure: {last}")),
    );
    rows
}

/// [`encapsulated_text`] for a net shown: the row of the overview, of the side
/// panel's net and of the net the canvas shows from the history.
fn encapsulated_row(net: &NetView) -> &'static str {
    encapsulated_text(
        net.is_encapsulated(),
        net.places().iter().any(|place| place.port),
    )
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

/// What the inspector says of a transition that waits for its launch.
const WAITS_FOR_LAUNCH_ROW: &str =
    "waits for its launch: yes, a firing chosen is reserved until a launch starts it";

/// A firing reserved, in flight or between tries as the inspector names
/// it: by its id, and for a batch firing how many times it does its
/// transition, `firing 7, 3 times`.
fn firing_words(net: &NetView, firing: FiringId) -> String {
    match net.times(firing) {
        Some(times) => format!("firing {}, {times} times", firing.get()),
        None => format!("firing {}", firing.get()),
    }
}

/// What the inspector says of a transition's firings reserved at `now`, the
/// net's clock's reading, each named ([`firing_words`]), with how long it
/// has been reserved and its instants ([`firing_times_text`]), oldest
/// first: `reserved: firing 4, 12 s, due 06:30; firing 6, 3 times, 0.5 s`;
/// `None` while it has none.
pub(crate) fn reserved_text(
    net: &NetView,
    transition: TransitionId,
    now: LaunchTime,
) -> Option<String> {
    let firings: Vec<String> = net
        .firings_reserved()
        .into_iter()
        .filter(|(_, t, _)| *t == transition)
        .map(|(firing, _, reserved_at)| {
            let mut text = firing_words(net, firing);
            if let Some(reserved_at) = reserved_at {
                text.push_str(&format!(
                    ", {}",
                    crate::abandoned::seconds(crate::clock::between(reserved_at, now))
                ));
            }
            text.push_str(&firing_times_text(net.firing_times(firing), now));
            text
        })
        .collect();
    (!firings.is_empty()).then(|| format!("reserved: {}", firings.join("; ")))
}

/// What a firing reserved or in flight tells of time beside how long it has
/// been so, each part only where it has one: `, due 06:30` for a firing of a
/// timed transition, with `, late by 15s` where it was chosen after that;
/// `, lands by 06:35` where it has a net-time deadline. The instants are
/// written against `now`, the net's clock's reading.
pub(crate) fn firing_times_text(times: crate::reader::FiringTimes, now: LaunchTime) -> String {
    let mut text = String::new();
    if let Some(due_at) = times.due_at {
        text.push_str(&format!(", {}", crate::clock::due_words(due_at, now)));
        if let Some(late) = times
            .chosen_at
            .and_then(|chosen| chosen.duration_since(due_at).ok())
            .filter(|late| !late.is_zero())
        {
            text.push_str(&format!(
                ", late by {}",
                petritype::Timing::length_words(late)
            ));
        }
    }
    if let Some(deadline_at) = times.deadline_at {
        text.push_str(&format!(
            ", lands by {}",
            crate::clock::instant_words(deadline_at, now)
        ));
    }
    text
}

/// What the inspector says of a transition's last landing seen:
/// `last landing: firing 7`, then the note its transition function handed
/// back, as text, `note: held for the parade`, when it handed one;
/// `last landing: none` before any.
fn landing_rows(landing: Option<&crate::selection::Landing>) -> Vec<String> {
    let Some(landing) = landing else {
        return vec!["last landing: none".to_string()];
    };
    let mut rows = vec![format!("last landing: firing {}", landing.firing.get())];
    if let Some(note) = &landing.note {
        rows.push(format!("note: {}", truncate(note, BLOCK_CHARS)));
    }
    rows
}

/// What the inspector says of a transition's four counts, in the order a
/// firing passes them: `firings: 3 reserved, 2 launched, 1 landed, 0
/// failed`. A firing of a transition that does not wait for its launch is
/// reserved and launched at one moment.
fn counts_text(counts: petritype::Counts) -> String {
    format!(
        "firings: {} reserved, {} launched, {} landed, {} failed",
        counts.reserved, counts.launched, counts.landed, counts.failed
    )
}

/// What the inspector says of a transition's firings in flight at `now`,
/// the net's clock's reading: `in flight: no`, or each named
/// ([`firing_words`]), with its try where past its first, `try 2 of 3`,
/// and its time so far, counted from its first launch, with its instants
/// ([`firing_times_text`]), `in flight: firing 7, 3.2 s, lands by 06:35;
/// firing 9, 3 times, try 2 of 3, 0.4 s`.
pub(crate) fn in_flight_text(
    net: &NetView,
    (transition, tries): (TransitionId, u32),
    now: LaunchTime,
) -> String {
    let firings: Vec<String> = net
        .firings_in_flight()
        .into_iter()
        .filter(|(_, t, _)| *t == transition)
        .map(|(firing, _, launched_at)| {
            let mut text = firing_words(net, firing);
            let try_number = net.try_number(firing);
            if try_number > 1 {
                text.push_str(&format!(", try {try_number} of {tries}"));
            }
            if let Some(launched_at) = launched_at {
                text.push_str(&format!(
                    ", {}",
                    crate::abandoned::seconds(crate::clock::between(launched_at, now))
                ));
            }
            text.push_str(&firing_times_text(net.firing_times(firing), now));
            text
        })
        .collect();
    if firings.is_empty() {
        "in flight: no".to_string()
    } else {
        format!("in flight: {}", firings.join("; "))
    }
}

/// What the inspector says of a transition's firings between tries at
/// `now`, the net's clock's reading: `None` when it has none, else each
/// named ([`firing_words`]), with the try that failed and when the next is
/// due, with its instants ([`firing_times_text`]), `between tries: firing
/// 7, 3 times, try 1 of 3 failed, next due 06:30:01`.
pub(crate) fn between_tries_text(
    net: &NetView,
    (transition, tries): (TransitionId, u32),
    now: LaunchTime,
) -> Option<String> {
    let firings: Vec<String> = net
        .firings_between_tries()
        .into_iter()
        .filter(|each| each.transition == transition)
        .map(|each| {
            let mut text = format!(
                "{}, try {} of {tries} failed",
                firing_words(net, each.firing),
                each.try_number
            );
            if let Some(next) = each.next_try_at {
                text.push_str(&format!(", next {}", crate::clock::due_words(next, now)));
            }
            text.push_str(&firing_times_text(net.firing_times(each.firing), now));
            text
        })
        .collect();
    (!firings.is_empty()).then(|| format!("between tries: {}", firings.join("; ")))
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
    rows.push(format!("version: {}", remote.marking_stamp()));
    rows.push(format!("connection: {}", remote.status()));
    if let Some(beat) = remote.heartbeat() {
        let now = NetView::of_outer(remote).reading();
        rows.extend(heartbeat_rows(beat, now));
    }
    rows
}

/// What the overview says of a remote net's last heartbeat at `now`, its
/// clock's reading: the firings reserved, those in flight, those between
/// tries and the abandoned functions in the whole tree, `reserved: 0, in
/// flight: 3, between tries: 1, abandoned: 1`, and the firing that has
/// run longest, `longest: firing 7 of Sort in Depot/#17/cabin, 12 s`, its
/// time counted from its launch.
fn heartbeat_rows(beat: &crate::remote::Heartbeat, now: LaunchTime) -> Vec<String> {
    let mut rows = vec![format!(
        "reserved: {}, in flight: {}, between tries: {}, abandoned: {}",
        beat.reserved, beat.in_flight, beat.between_tries, beat.abandoned
    )];
    if let Some(longest) = &beat.longest {
        let mut row = format!(
            "longest: firing {} of {}",
            longest.firing.get(),
            longest.transition
        );
        match (&longest.path, &longest.nested_id) {
            (Some(path), _) if !path.is_empty() => {
                row.push_str(&format!(" in {}", path_text(path)));
            }
            (_, Some(nested_id)) => row.push_str(&format!(" in net {nested_id}")),
            _ => {}
        }
        if let Some(launched_at) = longest.launched_at {
            row.push_str(&format!(
                ", {}",
                crate::abandoned::seconds(crate::clock::between(launched_at, now))
            ));
        }
        rows.push(row);
    }
    rows
}

/// The shop as petritype-rs defines it, for its runner and the viewer
/// alike (protocol §11). It belongs to petritype-rs, so `cargo fmt` here
/// leaves it alone, as it does the traffic light.
#[cfg(all(test, feature = "serde"))]
#[path = "../../petritype-rs/petritype/examples/shop/net.rs"]
#[allow(dead_code, unreachable_pub)]
#[rustfmt::skip]
mod shop_net;

/// The traffic light as petritype-rs defines it (protocol §11).
#[cfg(all(test, feature = "serde"))]
#[path = "../../petritype-rs/petritype/examples/traffic_light/net.rs"]
#[allow(dead_code, unreachable_pub)]
#[rustfmt::skip]
mod traffic_light_net;

/// What the panel says of `transition` of `net`, for the crate's tests.
#[cfg(test)]
pub(crate) fn rows_for_test(net: &NetView, transition: TransitionId) -> Vec<String> {
    panel_rows(
        net,
        Selection::Transition(transition),
        &FiringStats::default(),
        (None, None),
        RunMode::Idle,
        Executor::Threads,
        &TokenFilter::default(),
        None,
        None,
        0,
    )
    .into_iter()
    .map(|row| row.text)
    .collect()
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
            (None, None),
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

    /// A transition's last landing is said with the note its transition
    /// function handed back, as text; a later landing whose function handed
    /// none says none. Before any landing, none.
    #[test]
    fn a_transitions_last_landing_is_said_with_its_note() {
        use std::time::Duration;

        use petritype::{AskFiring, FiringInfo, Launch, Lent, NetBuilder, TakeArc};

        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::{Executor, Pace};

        let mut b = NetBuilder::new();
        let reasons = b.place::<String>("Reasons");
        let held = b.place::<String>("Held");
        b.seed(reasons, ["parade".to_string(), String::new()]);
        let hold = b
            .transition(
                "Hold",
                (TakeArc::new(reasons).named("reason"), AskFiring),
                (held.named("held").passing_on("reason"),),
                |reason: Lent<String>, firing: FiringInfo| {
                    if !reason.is_empty() {
                        firing.note(&format!("held for the {}", *reason));
                    }
                    (reason.pass_on(),)
                },
            )
            .id();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(MirrorPlugin)
            .insert_resource(NetRes(b.build().expect("it builds")))
            .insert_resource(Executor::Blocking)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            });
        app.update();
        let rows = |app: &App| -> Vec<String> {
            let rows = panel_rows(
                &NetView::of_local(&app.world().resource::<NetRes>().0),
                Selection::Transition(hold),
                app.world().resource::<FiringStats>(),
                (None, None),
                RunMode::Idle,
                Executor::Threads,
                &TokenFilter::default(),
                None,
                None,
                0,
            );
            texts(&rows)
                .into_iter()
                .filter(|row| row.starts_with("last landing: ") || row.starts_with("note: "))
                .map(str::to_string)
                .collect()
        };
        let land = |app: &mut App| {
            app.world_mut()
                .resource_mut::<NetRes>()
                .0
                .fire_with(hold, Launch::WAIT)
                .expect("launches")
                .expect("named");
            app.update();
        };
        assert_eq!(rows(&app), ["last landing: none"]);
        land(&mut app);
        assert_eq!(
            rows(&app),
            ["last landing: firing 1", "note: held for the parade"]
        );
        land(&mut app);
        assert_eq!(rows(&app), ["last landing: firing 2"], "no note");
    }

    /// A selected transition that is enabled and not launching says why as
    /// its state: outranked, by the transition the library would name and
    /// its priority, or waiting for a free token.
    #[test]
    fn a_waiting_transitions_state_says_why_it_waits() {
        use std::time::Duration;

        use petritype::{Lent, NetBuilder, ReadArc, TakeArc};

        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::{Executor, Pace};
        use crate::thumbnail::{ThumbnailPlugin, ThumbnailSystems};

        let mut b = NetBuilder::new();
        let jobs = b.place::<u32>("Jobs");
        let calls = b.place::<u32>("Calls");
        let light = b.place::<u32>("Light");
        let looks = b.place::<()>("Looks");
        b.seed(jobs, [3]);
        b.seed(calls, [1]);
        b.seed(light, [1]);
        b.seed(looks, [()]);
        let work = b
            .transition(
                "Work",
                (TakeArc::new(jobs).named("job"),),
                (),
                |_: Lent<u32>| {},
            )
            .id();
        b.transition(
            "Dismiss",
            (TakeArc::new(calls).named("call"),),
            (),
            |_: Lent<u32>| {},
        )
        .priority(1.0);
        // Look waits at the gate, so that it stays in flight while the
        // viewer lands what has returned every frame.
        let gate = crate::gate::Gate::default();
        let looking = gate.clone();
        let look = b
            .transition(
                "Look",
                (
                    TakeArc::new(looks).named("look"),
                    ReadArc::new(light).named("light"),
                ),
                (),
                move |_: Lent<()>, _: &u32| looking.wait(),
            )
            .priority(1.0)
            .id();
        let change = b
            .transition(
                "Change",
                (TakeArc::new(light).named("light"),),
                (),
                |_: Lent<u32>| {},
            )
            .priority(1.0)
            .id();
        let mut net = b.build().expect("it builds");
        net.fire(look).expect("Look launches").expect("named");
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins((MirrorPlugin, ThumbnailPlugin))
            .insert_resource(NetRes(net))
            .insert_resource(Executor::Blocking)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            })
            .init_resource::<Theme>()
            .add_systems(Update, refresh_panel.after(ThumbnailSystems));
        app.world_mut().spawn((InspectorRoot, Node::default()));
        app.insert_resource(Inspector { open: true });
        let state_row = |app: &mut App, transition| {
            *app.world_mut().resource_mut::<Selection>() = Selection::Transition(transition);
            app.update();
            app.update();
            drawn_rows(app)
                .into_iter()
                .find(|row| row.starts_with("state: "))
        };
        assert_eq!(
            state_row(&mut app, work).as_deref(),
            Some("state: outranked by Dismiss (priority 1)")
        );
        assert_eq!(
            state_row(&mut app, change).as_deref(),
            Some("state: waiting for a free token")
        );
        assert_eq!(state_row(&mut app, look).as_deref(), Some("state: running"));
        gate.open();
    }

    /// A net in process whose `Broken` has a guard that fails each time it
    /// is asked, beside `Work`, which can fire: the viewer reads the net
    /// through the library's statuses, so the failure goes no further.
    /// `Broken` is drawn idle and its state says its guard or a filter
    /// failed, as one whose priority function failed says that; `Work` is
    /// lit.
    #[test]
    fn a_transition_whose_guard_fails_says_so_as_its_state() {
        use std::time::Duration;

        use petritype::{Guard, Lent, NetBuilder, TakeArc};

        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::{Executor, Pace};
        use crate::thumbnail::{ThumbnailPlugin, ThumbnailSystems};
        use crate::view::{TransitionState, TransitionView};

        let mut b = NetBuilder::new();
        let odd = b.place::<u32>("Odd");
        let jobs = b.place::<u32>("Jobs");
        b.seed(odd, [7]);
        b.seed(jobs, [1]);
        let broken = b
            .transition(
                "Broken",
                (TakeArc::new(odd).named("odd"),),
                (),
                |_: Lent<u32>| {},
            )
            .guard(Guard::function("broken", ("odd",), |_: &u32| -> bool {
                panic!("the guard fails")
            }))
            .id();
        let work = b
            .transition(
                "Work",
                (TakeArc::new(jobs).named("job"),),
                (),
                |_: Lent<u32>| {},
            )
            .id();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins((MirrorPlugin, ThumbnailPlugin))
            .insert_resource(NetRes(b.build().expect("it builds")))
            .insert_resource(Executor::Blocking)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            })
            .init_resource::<Theme>()
            .add_systems(Update, refresh_panel.after(ThumbnailSystems));
        app.world_mut().spawn((InspectorRoot, Node::default()));
        app.insert_resource(Inspector { open: true });
        let state_row = |app: &mut App, transition| {
            *app.world_mut().resource_mut::<Selection>() = Selection::Transition(transition);
            app.update();
            app.update();
            drawn_rows(app)
                .into_iter()
                .find(|row| row.starts_with("state: "))
        };
        assert_eq!(
            state_row(&mut app, broken).as_deref(),
            Some("state: its guard or a filter failed")
        );
        assert_eq!(state_row(&mut app, work).as_deref(), Some("state: enabled"));
        let mut views = app.world_mut().query::<&TransitionView>();
        let mut drawn: Vec<_> = views
            .iter(app.world())
            .map(|view| (view.id, view.state))
            .collect();
        drawn.sort_by_key(|(id, _)| *id);
        assert_eq!(
            drawn,
            [
                (broken, TransitionState::Idle),
                (work, TransitionState::Enabled)
            ]
        );
    }

    /// A guard that fails is asked, and its panic printed, once for each
    /// change of the net in process and question of the library, whatever
    /// the viewer's systems read, the inspector open on its transition among
    /// them: never while the net stands, and on a change once for the net's
    /// statuses, which every system shares, and once for what the net waits
    /// for, which the status line says; each is a piece of work of its own,
    /// in which a guard that failed is asked again.
    #[test]
    fn a_guard_that_fails_is_asked_once_for_each_change_of_the_net() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        use bevy::input::ButtonInput;
        use petritype::{Guard, Lent, NetBuilder, TakeArc};

        use crate::camera::{UiPointer, ViewCamera};
        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::{Executor, Pace, ViewMode};
        use crate::thumbnail::{ThumbnailPlugin, ThumbnailSystems};

        let asked = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&asked);
        let mut b = NetBuilder::new();
        // Exposed, so that the test changes it from outside.
        b.exposed();
        let odd = b.place::<u32>("Odd");
        let jobs = b.place::<u32>("Jobs");
        b.seed(odd, [7]);
        b.seed(jobs, [1]);
        let broken = b
            .transition(
                "Broken",
                (TakeArc::new(odd).named("odd"),),
                (),
                |_: Lent<u32>| {},
            )
            .guard(Guard::function(
                "broken",
                ("odd",),
                move |_: &u32| -> bool {
                    counted.fetch_add(1, Ordering::SeqCst);
                    panic!("the guard fails")
                },
            ))
            .id();
        b.transition(
            "Work",
            (TakeArc::new(jobs).named("job"),),
            (),
            |_: Lent<u32>| {},
        );
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins((
                MirrorPlugin,
                ThumbnailPlugin,
                crate::legend::LegendPlugin,
                crate::redraw::DrawOnChangePlugin::default(),
            ))
            .insert_resource(NetRes(b.build().expect("it builds")))
            .insert_resource(Executor::Blocking)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            })
            .insert_resource(ViewMode::Interactive)
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<Theme>()
            .init_resource::<ViewCamera>()
            .init_resource::<UiPointer>()
            .add_systems(Update, refresh_panel.after(ThumbnailSystems));
        crate::controls::build(&mut app);
        app.world_mut().spawn((InspectorRoot, Node::default()));
        app.insert_resource(Inspector { open: true });
        *app.world_mut().resource_mut::<Selection>() = Selection::Transition(broken);
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(
            drawn_rows(&mut app)
                .into_iter()
                .find(|row| row.starts_with("state: "))
                .as_deref(),
            Some("state: its guard or a filter failed"),
            "the inspector reads it"
        );

        asked.store(0, Ordering::SeqCst);
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(asked.load(Ordering::SeqCst), 0, "while the net stands");

        let net = &mut app.world_mut().resource_mut::<NetRes>().into_inner().0;
        let odd = net.place_ref::<u32>("Odd").expect("Odd");
        net.put(odd, 9);
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(
            asked.load(Ordering::SeqCst),
            2,
            "a change: the statuses, and what the net waits for"
        );
    }

    /// A transition whose firing timed out says so under its state while
    /// its abandoned function has not returned, and no more once it returns.
    #[test]
    fn a_transition_says_its_function_has_not_returned_after_its_time_out() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;

        use bevy::time::TimeUpdateStrategy;
        use petritype::{Lent, NetBuilder, TakeArc};

        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::{Pace, Stepper};
        use crate::thumbnail::ThumbnailPlugin;

        let gate = Arc::new(AtomicBool::new(false));
        let held = Arc::clone(&gate);
        let mut b = NetBuilder::new();
        let rack = b.place::<u32>("Rack");
        let shelf = b.place::<u32>("Shelf");
        b.seed(rack, [1]);
        let dry = b
            .transition(
                "Dry",
                (TakeArc::new(rack).named("pot"),),
                (shelf.named("pot").passing_on("pot"),),
                move |pot: Lent<u32>| {
                    while !held.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    (pot.pass_on(),)
                },
            )
            .real_time_limit(Duration::from_millis(20))
            .id();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                16,
            )))
            .add_plugins((MirrorPlugin, ThumbnailPlugin))
            .insert_resource(NetRes(b.build().expect("it builds")))
            .insert_resource(Executor::Threads)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            })
            .init_resource::<Theme>()
            .add_systems(Update, refresh_panel.after(ThumbnailSystems));
        app.world_mut().spawn((InspectorRoot, Node::default()));
        app.insert_resource(Inspector { open: true });
        *app.world_mut().resource_mut::<Selection>() = Selection::Transition(dry);
        app.update();
        let said = "ran out of time (limit 0.02 s); its function has not returned".to_string();
        assert!(!drawn_rows(&mut app).contains(&said));

        app.world_mut().resource_mut::<Stepper>().request_fire();
        let started = std::time::Instant::now();
        while app.world().resource::<NetRes>().0.counts().failed == 0 {
            assert!(started.elapsed() < Duration::from_secs(2), "no time-out");
            app.update();
            std::thread::sleep(Duration::from_millis(1));
        }
        app.update();
        let rows = drawn_rows(&mut app);
        let at = rows
            .iter()
            .position(|row| row.starts_with("state: "))
            .unwrap_or_else(|| panic!("no state: {rows:?}"));
        assert_eq!(rows.get(at + 1), Some(&said), "{rows:?}");

        gate.store(true, Ordering::SeqCst);
        let started = std::time::Instant::now();
        while !app.world().resource::<NetRes>().0.abandoned().is_empty() {
            assert!(started.elapsed() < Duration::from_secs(2), "no return");
            app.update();
            std::thread::sleep(Duration::from_millis(1));
        }
        app.update();
        assert!(!drawn_rows(&mut app).contains(&said), "returned");
    }

    #[test]
    fn the_inspector_shows_the_historys_tokens_while_the_history_is_on_and_the_live_ones_when_off()
    {
        use std::time::Duration;

        use bevy::time::TimeUpdateStrategy;
        use petritype::{Lent, NetBuilder, TakeArc};

        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::{Pace, Stepper};
        use crate::thumbnail::{History, HistoryMode, ThumbnailPlugin};

        let mut b = NetBuilder::new();
        let door = b.place::<String>("Door");
        let seats = b.place::<String>("Seats");
        b.seed(door, ["ann".to_string(), "bob".to_string()]);
        b.transition(
            "Sit",
            (TakeArc::new(door).named("p"),),
            (seats.named("seats").passing_on("p"),),
            |p: Lent<String>| (p.pass_on(),),
        );
        let net = b.build().expect("it builds");
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                16,
            )))
            .add_plugins((MirrorPlugin, ThumbnailPlugin))
            .insert_resource(NetRes(net))
            .insert_resource(Executor::Blocking)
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
        app.world_mut().resource_mut::<Stepper>().request_fire();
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
            (None, None),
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
            (None, None),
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

    /// A remote token's full value is shown as `get_token` read it until a
    /// `mutated` names the token: from then the panel says it is being
    /// fetched, never the value from before the change, and once asked
    /// again it shows the new one, as a net in process is read afresh.
    #[test]
    fn a_remote_tokens_value_from_before_a_change_is_not_shown_as_current() {
        use crate::remote::testing::{answer, live_city};
        use serde_json::json;
        let (mut remote, handle) = live_city(3);
        handle.take_sent();
        let dan = TokenId::new(2);
        let value = |name: &str| {
            json!({"id": "2", "place": "Platform@Depot", "type_name": "Passenger",
                   "marking_stamp": 3, "running": false, "running_stamp": 0, "kind": "json", "value": {"name": name, "ticket": 7}})
        };
        let pretty = |name: &str| {
            serde_json::to_string_pretty(&json!({"name": name, "ticket": 7})).expect("JSON")
        };
        let shown = |remote: &RemoteNet| -> Vec<String> {
            let rows = panel_rows(
                &NetView::of_remote(remote),
                Selection::Token {
                    place: PlaceId::new(1),
                    token: dan,
                },
                &FiringStats::default(),
                (None, None),
                RunMode::Idle,
                Executor::Threads,
                &TokenFilter::default(),
                None,
                None,
                0,
            );
            texts(&rows).into_iter().map(str::to_string).collect()
        };
        let asked = |handle: &crate::remote::ScriptedHandle| {
            let sent: Vec<(String, serde_json::Value)> = handle
                .sent_requests()
                .into_iter()
                .map(|(_, method, params)| (method, params))
                .collect();
            sent
        };

        remote.fetch_token(dan);
        assert_eq!(asked(&handle), [("get_token".into(), json!({"id": "2"}))]);
        answer(&handle, value("Dan"));
        remote.pump();
        let before = shown(&remote);
        let at = before.iter().position(|row| row == "JSON").expect("JSON");
        assert_eq!(before[at + 1], pretty("Dan"));

        // Dan's ticket is replaced in place, his name with it.
        handle.push(
            json!({"method": "mutated", "params": {"place": "Platform@Depot", "id": "2",
                                                   "label": "\"Daniel\"",
                                                   "marking_stamp": 4, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        remote.pump();
        let meanwhile = shown(&remote);
        assert!(
            !meanwhile.contains(&"JSON".to_string()) && !meanwhile.contains(&pretty("Dan")),
            "the value from before the change: {meanwhile:?}"
        );
        assert!(
            meanwhile.contains(&"fetching the full value...".to_string()),
            "{meanwhile:?}"
        );

        // The selection asks again, as it does every frame.
        remote.fetch_token(dan);
        assert_eq!(asked(&handle), [("get_token".into(), json!({"id": "2"}))]);
        answer(&handle, value("Daniel"));
        remote.pump();
        let after = shown(&remote);
        let at = after.iter().position(|row| row == "JSON").expect("JSON");
        assert_eq!(after[at + 1], pretty("Daniel"));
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

    /// A net's row offers Descend, Window and Panel where the viewer opens
    /// windows of the operating system's, and Descend and Panel where it
    /// opens none, as in a page, each button under its own label.
    #[test]
    fn a_nets_row_offers_no_window_where_the_viewer_opens_none() {
        use std::time::Duration;

        use petritype::{Net, NetBuilder};

        use crate::inner_views::OpensWindows;
        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::Pace;
        use crate::thumbnail::{ThumbnailPlugin, ThumbnailSystems};

        let offered = |opens_windows: bool| -> Vec<Vec<(String, NetButton)>> {
            let mut inner = NetBuilder::new();
            let cargo = inner.place::<u32>("Cargo");
            inner.seed(cargo, [1, 2]);
            let inner = inner.build().expect("the inner net builds");
            let mut b = NetBuilder::new();
            let yard = b.place_nested::<Net>("Yard");
            b.seed(yard, [inner]);
            let net = b.build().expect("the net builds");
            let token = net.tokens(yard.id()).next().expect("a token").0;
            let mut app = App::new();
            app.add_plugins(MinimalPlugins)
                .insert_resource(OpensWindows(opens_windows))
                .add_plugins((MirrorPlugin, ThumbnailPlugin))
                .insert_resource(NetRes(net))
                .insert_resource(Executor::Blocking)
                .insert_resource(Pace {
                    step_tween: Duration::ZERO,
                    activate_tween: Duration::ZERO,
                })
                .init_resource::<Theme>()
                .add_systems(Update, refresh_panel.after(ThumbnailSystems));
            app.world_mut().spawn((InspectorRoot, Node::default()));
            app.insert_resource(Inspector { open: true });
            *app.world_mut().resource_mut::<Selection>() = Selection::Token {
                place: yard.id(),
                token,
            };
            app.update();
            app.update();
            let mut strips = app.world_mut().query::<(&RowButtons, &Children)>();
            strips
                .iter(app.world())
                .map(|(_, buttons)| {
                    buttons
                        .iter()
                        .filter_map(|button| {
                            let kind = *app.world().get::<NetButton>(button)?;
                            let label = app.world().get::<Children>(button)?[0];
                            Some((app.world().get::<Text>(label)?.0.clone(), kind))
                        })
                        .collect()
                })
                .collect()
        };
        assert_eq!(
            offered(true),
            [vec![
                ("Descend".to_string(), NetButton::Descend(0)),
                ("Window".to_string(), NetButton::Window(0)),
                ("Panel".to_string(), NetButton::Panel(0)),
            ]],
            "on a desktop"
        );
        assert_eq!(
            offered(false),
            [vec![
                ("Descend".to_string(), NetButton::Descend(0)),
                ("Panel".to_string(), NetButton::Panel(0)),
            ]],
            "in a page"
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
            (None, None),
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
            !shown.iter().any(|row| row.starts_with("fill:")),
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
            (None, None),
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
        use petritype::{Lent, NetBuilder, TakeArc};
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
        b.transition(
            "Fund",
            (TakeArc::new(trail).named("n"),),
            (paid.named("paid").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        )
        .group(walk);
        let net = b.build().expect("the walk");
        let view = NetView::of_local(&net);
        let rows = panel_rows(
            &view,
            Selection::Group("Walk".into()),
            &FiringStats::default(),
            (None, None),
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
            (None, None),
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
        use petritype::{Lent, NetBuilder, TakeArc};
        let mut b = NetBuilder::new();
        let hall = b.group("Hall");
        let door = b.place::<u32>("Door");
        let seats = b.place::<u32>("Seats");
        b.in_group(hall, door);
        b.seed(door, [1, 2]);
        b.transition(
            "Sit",
            (TakeArc::new(door).named("n"),),
            (seats.named("seats").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        );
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
                "arcs: 2",
                "encapsulated: it marks no port, so nothing from outside can be put into it",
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
        use petritype::{Lent, NetBuilder, Stepping, TakeArc};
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
        b.transition(
            "Enter",
            (TakeArc::new(door).named("n"),),
            (lobby.named("lobby").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        );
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
            "lobby from Enter",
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
                "stepping: passive: only the program steps its nets",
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
            has(&rows, "stepping: passive: only the program steps its nets"),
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
                (None, None),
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
        state["marking_stamp"] = serde_json::json!(4);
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
            (None, None),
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
            (None, None),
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

    /// A transition says how its function runs in plain words, alike in
    /// process and over the wire: on a thread of its own, inline, or async
    /// using no thread; one whose source says a word the protocol does not
    /// name says nothing of it.
    #[test]
    fn a_transition_says_how_its_function_runs_in_plain_words() {
        use crate::remote::testing::{live_on, no_progress, place, transition, transition_with};
        use petritype::{Lent, Loan, NetBuilder, TakeArc};
        let mut b = NetBuilder::new();
        let rack = b.place::<u32>("Rack");
        b.transition(
            "Dry",
            (TakeArc::new(rack).named("pot"),),
            (),
            |_: Lent<u32>| {},
        );
        b.transition(
            "Glaze",
            (TakeArc::new(rack).named("pot"),),
            (),
            |_: Lent<u32>| {},
        )
        .inline();
        b.transition_async(
            "Ship",
            (TakeArc::new(rack).named("pot"),),
            (),
            |_: Loan<u32>| async {},
        );
        let workshop = b.build().expect("the workshop builds");
        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 4, "runtime": "rust", "net": "workshop", "generation": 1,
            "marking_stamp": 0, "running": false, "running_stamp": 0,
            "topology": {
                "places": [place("Rack")],
                "tie_break": "first_declared",
                "transitions": [
                    transition("Dry"),
                    transition_with("Glaze", serde_json::json!({"runs": "inline"})),
                    transition_with("Ship", serde_json::json!({"runs": "async"})),
                    transition_with("Fly", serde_json::json!({"runs": "by air"})),
                ],
                "arcs": [],
            },
            "marking": {"places": {}},
            "transitions": {}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        }));
        let said = |net: &NetView, transition: u32| -> Vec<String> {
            rows_of(net, Selection::Transition(TransitionId::new(transition)))
                .into_iter()
                .filter(|row| row.starts_with("function runs: "))
                .collect()
        };
        for net in [NetView::of_local(&workshop), NetView::of_remote(&remote)] {
            assert_eq!(said(&net, 0), ["function runs: on a thread of its own"]);
            assert_eq!(
                said(&net, 1),
                ["function runs: inline, on the thread of the call that launches it"]
            );
            assert_eq!(
                said(&net, 2),
                ["function runs: async, as a task of an executor, using no thread"]
            );
        }
        assert!(said(&NetView::of_remote(&remote), 3).is_empty());
    }

    /// Two input arcs of one transition on one place each show their own
    /// filter among the transition's inputs: the ballroom's `Dance` takes a
    /// lady and a gentleman from `Floor`, in process and remote.
    #[test]
    fn two_arcs_on_one_place_each_show_their_own_filter() {
        use crate::remote::testing::{live_on, no_progress, place, transition};
        use petritype::{Filter, Lent, NetBuilder, TakeArc};

        let mut b = NetBuilder::new();
        let floor = b.place::<(String, String)>("Floor");
        let couples = b.place::<String>("Couples");
        b.key(floor, "role", |(_, role): &(String, String)| role.clone());
        let role = |role: &str| Filter::equal("role", role);
        b.transition(
            "Dance",
            (
                TakeArc::new(floor).filter(role("lady")).named("lady"),
                TakeArc::new(floor)
                    .filter(role("gentleman"))
                    .named("gentleman"),
            ),
            (couples.named("couple"),),
            |lady: Lent<(String, String)>, gentleman: Lent<(String, String)>| {
                (format!("{} and {}", lady.0, gentleman.0),)
            },
        );
        let ballroom = b.build().expect("the ballroom builds");
        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 4, "runtime": "rust", "net": "ballroom", "generation": 1,
            "marking_stamp": 0, "running": false, "running_stamp": 0,
            "topology": {
                "places": [{"name": "Floor", "type_name": null, "serializable": false,
                            "keys": [{"name": "role", "kind": "string"}]}, place("Couples")],
                "tie_break": "first_declared",
                "transitions": [transition("Dance")],
                "arcs": [
                    {"name": "lady", "place": "Floor", "transition": "Dance", "direction": "in",
                     "does": "take",
                     "filter": {"function": "equal", "key": "role", "value": "lady"}},
                    {"name": "gentleman", "place": "Floor", "transition": "Dance",
                     "direction": "in", "does": "take",
                     "filter": {"function": "equal", "key": "role", "value": "gentleman"}},
                    {"name": "couple", "place": "Couples", "transition": "Dance",
                     "direction": "out", "count": 1},
                ],
            },
            "marking": {"places": {}},
            "transitions": {}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        }));
        for net in [NetView::of_local(&ballroom), NetView::of_remote(&remote)] {
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(0)),
                &[
                    "lady from Floor: takes one where role = \"lady\"",
                    "gentleman from Floor: takes one where role = \"gentleman\"",
                ],
            );
        }
    }

    /// Each output arc of a transition is said by its name, to its place,
    /// as each input arc is by its name, from its place, so two arcs into
    /// one place each show their own: the kitchen's `Taste` takes two
    /// plates from `Pass` and passes both back along `second_back` and
    /// `first_back`, declared in that order, and writes a note into `Log`,
    /// in process and remote.
    #[test]
    fn two_arcs_into_one_place_are_each_said_by_their_name() {
        use crate::remote::testing::{live_on, no_progress, place, transition};
        use petritype::{Lent, NetBuilder, PassOn, TakeArc};

        let mut b = NetBuilder::new();
        let checks = b.place::<String>("Checks");
        let pass = b.place::<String>("Pass");
        let log = b.place::<String>("Log");
        b.transition(
            "Taste",
            (
                TakeArc::new(checks).named("check"),
                TakeArc::new(pass).named("first"),
                TakeArc::new(pass).named("second"),
            ),
            (
                pass.named("second_back").passing_on("second"),
                pass.named("first_back").passing_on("first"),
                log.named("note"),
            ),
            |_: Lent<String>,
             first: Lent<String>,
             second: Lent<String>|
             -> (PassOn<String>, PassOn<String>, String) {
                (second.pass_on(), first.pass_on(), String::new())
            },
        );
        let kitchen = b.build().expect("the kitchen builds");
        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 4, "runtime": "rust", "net": "kitchen", "generation": 1,
            "marking_stamp": 0, "running": false, "running_stamp": 0,
            "topology": {
                "places": [place("Checks"), place("Pass"), place("Log")],
                "tie_break": "first_declared",
                "transitions": [transition("Taste")],
                "arcs": [
                    {"name": "check", "place": "Checks", "transition": "Taste",
                     "direction": "in", "does": "take"},
                    {"name": "first", "place": "Pass", "transition": "Taste",
                     "direction": "in", "does": "take"},
                    {"name": "second", "place": "Pass", "transition": "Taste",
                     "direction": "in", "does": "take"},
                    {"name": "second_back", "place": "Pass", "transition": "Taste",
                     "direction": "out", "count": {"as_many_as": "second"},
                     "passes_on": "second"},
                    {"name": "first_back", "place": "Pass", "transition": "Taste",
                     "direction": "out", "count": {"as_many_as": "first"},
                     "passes_on": "first"},
                    {"name": "note", "place": "Log", "transition": "Taste",
                     "direction": "out", "count": 1},
                ],
            },
            "marking": {"places": {}},
            "transitions": {}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        }));
        // The rows under `heading`, up to the next heading or the end.
        let under = |rows: &[Row], heading: &str| -> Vec<String> {
            let from = rows
                .iter()
                .position(|row| row.kind == RowKind::Heading && row.text == heading)
                .unwrap_or_else(|| panic!("no {heading:?} in {rows:?}"));
            rows[from + 1..]
                .iter()
                .take_while(|row| row.kind != RowKind::Heading)
                .map(|row| row.text.clone())
                .collect()
        };
        for net in [NetView::of_local(&kitchen), NetView::of_remote(&remote)] {
            let rows = panel_rows(
                &net,
                Selection::Transition(TransitionId::new(0)),
                &FiringStats::default(),
                (None, None),
                RunMode::Idle,
                Executor::Threads,
                &TokenFilter::default(),
                None,
                None,
                0,
            );
            assert_eq!(
                under(&rows, "Inputs"),
                [
                    "check from Checks: takes one",
                    "first from Pass: takes one",
                    "second from Pass: takes one",
                ]
            );
            assert_eq!(
                under(&rows, "Outputs"),
                ["second_back to Pass", "first_back to Pass", "note to Log"]
            );
            assert_rows(
                &net,
                Selection::Place(pass.id()),
                &[
                    "Filled by",
                    "second_back from Taste",
                    "first_back from Taste",
                ],
            );
        }
    }

    /// Each form of arc in plain words from what it declares, its name
    /// first: from its place among its transition's inputs, to its
    /// transition among its place's arcs. One token is `one`, a list `a
    /// list of` its number, a 1 included, an inhibitor arc's count its
    /// number, every token `all` with a least above 0 after it, a filter
    /// after `where`; an inhibitor arc is listed
    /// after the transition's other inputs; and an arc whose `does` this
    /// viewer does not know says so. The kitchen (protocol §11), in process
    /// and remote, and an unknown arc remote.
    #[test]
    fn each_form_of_arc_is_said_in_plain_words() {
        use crate::remote::testing::{live_on, no_progress, place, transition};
        use petritype::{
            Filter, InhibitorArc, Lent, NetBuilder, ReadArc, ResetArc, SurveyArc, TakeArc,
        };

        let mut b = NetBuilder::new();
        let eggs = b.place::<String>("Eggs");
        let recipes = b.place::<String>("Recipes");
        let closed = b.place::<String>("Closed");
        let orders = b.place::<(String, String)>("Orders");
        let crates = b.place::<String>("Crates");
        let scraps = b.place::<(String, String)>("Scraps");
        let staff = b.place::<String>("Staff");
        let log = b.place::<String>("Log");
        let pans = b.place::<String>("Pans");
        b.key(orders, "priority", |(_, priority): &(String, String)| {
            priority.clone()
        });
        b.key(scraps, "kind", |(_, kind): &(String, String)| kind.clone());
        let priority = |value: &str| Filter::equal("priority", value);
        b.transition(
            "Cook",
            (
                TakeArc::new(eggs).list_of(3).named("eggs"),
                ReadArc::new(recipes).list_of(2).named("recipes"),
                TakeArc::new(pans).list_of(1).named("pan"),
            ),
            (log.named("omelette"),),
            |_: Vec<Lent<String>>, _: Vec<&String>, _: Vec<Lent<String>>| (String::new(),),
        )
        .inhibitor(InhibitorArc::new(closed).named("closed"));
        b.transition(
            "Serve Routine",
            (TakeArc::new(orders)
                .filter(priority("routine"))
                .named("order"),),
            (log.named("meal"),),
            |order: Lent<(String, String)>| (order.0.clone(),),
        )
        .inhibitor(
            InhibitorArc::new(orders)
                .count(2)
                .filter(priority("urgent"))
                .named("urgent"),
        );
        b.transition(
            "Clear Crates",
            (ResetArc::new(crates).at_least(2).named("crates"),),
            (log.named("stack"),),
            |_: Vec<Lent<String>>| (String::new(),),
        );
        b.transition(
            "Compost",
            (ResetArc::new(scraps)
                .at_least(1)
                .filter(Filter::equal("kind", "food"))
                .named("food"),),
            (log.named("compost"),),
            |_: Vec<Lent<(String, String)>>| (String::new(),),
        );
        b.transition(
            "Brief Staff",
            (SurveyArc::new(staff).named("staff"),),
            (log.named("briefing"),),
            |_: Vec<&String>| (String::new(),),
        );
        let kitchen = b.build().expect("the kitchen builds");
        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 4, "runtime": "rust", "net": "kitchen", "generation": 1,
            "marking_stamp": 0, "running": false, "running_stamp": 0,
            "topology": {
                "places": [place("Eggs"), place("Recipes"), place("Closed"),
                           {"name": "Orders", "type_name": null, "serializable": false, "keys": [{"name": "priority", "kind": "string"}]},
                           place("Crates"),
                           {"name": "Scraps", "type_name": null, "serializable": false, "keys": [{"name": "kind", "kind": "string"}]},
                           place("Staff"), place("Log"), place("Pans")],
                "tie_break": "first_declared",
                "transitions": [transition("Cook"), transition("Serve Routine"),
                                transition("Clear Crates"), transition("Compost"),
                                transition("Brief Staff"), transition("Mystery")],
                "arcs": [
                    {"name": "eggs", "place": "Eggs", "transition": "Cook", "direction": "in",
                     "does": "take", "list_of": 3},
                    {"name": "recipes", "place": "Recipes", "transition": "Cook",
                     "direction": "in", "does": "read", "list_of": 2},
                    {"name": "pan", "place": "Pans", "transition": "Cook",
                     "direction": "in", "does": "take", "list_of": 1},
                    {"name": "closed", "place": "Closed", "transition": "Cook",
                     "direction": "in", "does": "inhibit", "count": 1},
                    {"name": "omelette", "place": "Log", "transition": "Cook",
                     "direction": "out", "count": 1},
                    {"name": "order", "place": "Orders", "transition": "Serve Routine",
                     "direction": "in", "does": "take",
                     "filter": {"function": "equal", "key": "priority", "value": "routine"}},
                    {"name": "urgent", "place": "Orders", "transition": "Serve Routine",
                     "direction": "in", "does": "inhibit", "count": 2,
                     "filter": {"function": "equal", "key": "priority", "value": "urgent"}},
                    {"name": "crates", "place": "Crates", "transition": "Clear Crates",
                     "direction": "in", "does": "take", "list_of": "all", "at_least": 2},
                    {"name": "food", "place": "Scraps", "transition": "Compost",
                     "direction": "in", "does": "take", "list_of": "all", "at_least": 1,
                     "filter": {"function": "equal", "key": "kind", "value": "food"}},
                    {"name": "staff", "place": "Staff", "transition": "Brief Staff",
                     "direction": "in", "does": "read", "list_of": "all", "at_least": 0},
                    {"name": "thing", "place": "Scraps", "transition": "Mystery",
                     "direction": "in", "does": "consume", "count": 1},
                ],
            },
            "marking": {"places": {}},
            "transitions": {}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        }));
        let t = TransitionId::new;
        for net in [NetView::of_local(&kitchen), NetView::of_remote(&remote)] {
            let inputs = |transition| {
                let rows = panel_rows(
                    &net,
                    Selection::Transition(transition),
                    &FiringStats::default(),
                    (None, None),
                    RunMode::Idle,
                    Executor::Threads,
                    &TokenFilter::default(),
                    None,
                    None,
                    0,
                );
                let shown: Vec<String> = texts(&rows).into_iter().map(str::to_string).collect();
                let from = shown
                    .iter()
                    .position(|row| row == "Inputs")
                    .expect("Inputs");
                let to = shown
                    .iter()
                    .position(|row| row == "Outputs")
                    .expect("Outputs");
                shown[from + 1..to].to_vec()
            };
            assert_eq!(
                inputs(t(0)),
                [
                    "eggs from Eggs: takes a list of 3",
                    "recipes from Recipes: reads a list of 2",
                    "pan from Pans: takes a list of 1",
                    "closed from Closed: inhibits at one",
                ]
            );
            assert_eq!(
                inputs(t(1)),
                [
                    "order from Orders: takes one where priority = \"routine\"",
                    "urgent from Orders: inhibits at 2 where priority = \"urgent\"",
                ]
            );
            assert_eq!(inputs(t(2)), ["crates from Crates: takes all, at least 2"]);
            assert_eq!(
                inputs(t(3)),
                ["food from Scraps: takes all where kind = \"food\", at least 1"]
            );
            assert_eq!(inputs(t(4)), ["staff from Staff: reads all"]);
            assert_rows(
                &net,
                Selection::Place(orders.id()),
                &[
                    "Arcs to transitions",
                    "order to Serve Routine: takes one where priority = \"routine\"",
                    "urgent to Serve Routine: inhibits at 2 where priority = \"urgent\"",
                ],
            );
        }
        let remote = NetView::of_remote(&remote);
        assert_rows(
            &remote,
            Selection::Transition(t(5)),
            &["thing from Scraps: does what this viewer does not know"],
        );
        assert_rows(
            &remote,
            Selection::Place(scraps.id()),
            &["thing to Mystery: does what this viewer does not know"],
        );
    }

    /// Every form of filter in the words a reader writes it, as the
    /// drawings write it, from what each arc declares: a comparison with a
    /// fixed value and with a net parameter, `all_of`, `present`, `one_of` on
    /// an inhibitor arc, a designer's filter by its name and a filter over
    /// all with `over all`; a place's keys, the one a token may lack marked
    /// so; and a token that lacks it listing no value for it. A part of the
    /// conformance net `depot`, in process and remote.
    #[test]
    fn every_form_of_filter_is_said_as_a_reader_writes_it() {
        use crate::remote::testing::{live_on, no_progress, place, transition};
        use petritype::{
            Filter, InhibitorArc, Lent, NetBuilder, Parameter, PassOnAll, ResetArc, TakeArc,
        };

        #[derive(Debug, Clone)]
        struct Parcel {
            weight: f64,
            zone: i64,
            courier: Option<String>,
        }
        let mut b = NetBuilder::new();
        let dock = b.place::<Parcel>("Dock");
        let heavy = b.place::<Parcel>("Heavy");
        let held = b.place::<Parcel>("Held");
        let out = b.place::<Parcel>("Out");
        for place in [dock, heavy, held] {
            b.key(place, "weight", |p: &Parcel| p.weight);
            b.key(place, "zone", |p: &Parcel| p.zone);
            b.key(place, "courier", |p: &Parcel| p.courier.clone());
        }
        b.param("limit", 20.0);
        b.seed(
            dock,
            [Parcel {
                weight: 12.5,
                zone: 2,
                courier: None,
            }],
        );
        b.transition(
            "weigh_light",
            (TakeArc::new(dock)
                .filter(Filter::all_of([
                    Filter::at_most("weight", Parameter::named("limit")),
                    Filter::present("courier"),
                ]))
                .named("parcel"),),
            (out.named("light").passing_on("parcel"),),
            |parcel: Lent<Parcel>| (parcel.pass_on(),),
        );
        b.transition(
            "lift",
            (ResetArc::new(heavy)
                .at_least(1)
                .filter_all("two_heaviest", |parcels: &[&Parcel]| {
                    parcels.iter().take(2).copied().collect()
                })
                .named("parcels"),),
            (out.named("lifted").passing_on("parcels"),),
            |parcels: Vec<Lent<Parcel>>| (parcels.pass_on(),),
        );
        b.transition(
            "load_truck",
            (TakeArc::new(held)
                .filter(Filter::greater_than("weight", 20.5))
                .named("parcel"),),
            (out.named("loaded").passing_on("parcel"),),
            |parcel: Lent<Parcel>| (parcel.pass_on(),),
        )
        .inhibitor(
            InhibitorArc::new(dock)
                .filter(Filter::one_of("zone", [7, 9]))
                .named("rush"),
        );
        b.transition(
            "claim",
            (TakeArc::new(held)
                .filter(Filter::function("even_zone", |parcel: &Parcel| {
                    parcel.zone % 2 == 0
                }))
                .named("parcel"),),
            (out.named("claimed").passing_on("parcel"),),
            |parcel: Lent<Parcel>| (parcel.pass_on(),),
        );
        let depot = b.build().expect("the depot builds");
        let keys = serde_json::json!([
            {"name": "weight", "kind": "real"}, {"name": "zone", "kind": "whole"},
            {"name": "courier", "kind": "string", "optional": true}]);
        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 4, "runtime": "rust", "net": "depot", "generation": 1,
            "marking_stamp": 1, "running": false, "running_stamp": 0,
            "topology": {
                "places": [{"name": "Dock", "type_name": null, "serializable": false, "keys": keys}, {"name": "Heavy", "type_name": null, "serializable": false, "keys": keys},
                           {"name": "Held", "type_name": null, "serializable": false, "keys": keys}, place("Out")],
                "tie_break": "first_declared",
                "transitions": [transition("weigh_light"), transition("lift"), transition("load_truck"),
                                transition("claim")],
                "arcs": [
                    {"name": "parcel", "place": "Dock", "transition": "weigh_light",
                     "direction": "in", "does": "take",
                     "filter": {"function": "all_of", "filters": [
                         {"function": "at_most", "key": "weight", "parameter": "limit"},
                         {"function": "present", "key": "courier"}]}},
                    {"name": "light", "place": "Out", "transition": "weigh_light",
                     "direction": "out", "count": 1},
                    {"name": "parcels", "place": "Heavy", "transition": "lift", "direction": "in",
                     "does": "take", "list_of": "all", "at_least": 1,
                     "filter": {"function": "two_heaviest", "over": "all"}},
                    {"name": "lifted", "place": "Out", "transition": "lift", "direction": "out", "count": 1},
                    {"name": "parcel", "place": "Held", "transition": "load_truck",
                     "direction": "in", "does": "take",
                     "filter": {"function": "greater_than", "key": "weight", "value": 20.5}},
                    {"name": "rush", "place": "Dock", "transition": "load_truck",
                     "direction": "in", "does": "inhibit", "count": 1,
                     "filter": {"function": "one_of", "key": "zone", "values": [7, 9]}},
                    {"name": "loaded", "place": "Out", "transition": "load_truck",
                     "direction": "out", "count": 1},
                    {"name": "parcel", "place": "Held", "transition": "claim", "direction": "in",
                     "does": "take", "filter": {"function": "even_zone"}},
                    {"name": "claimed", "place": "Out", "transition": "claim", "direction": "out", "count": 1},
                ],
            },
            "marking": {"places": {"Dock": {"count": 1, "tokens": [
                {"id": "0", "label": "Parcel", "keys": {"weight": 12.5, "zone": 2}}]}}},
            "transitions": {}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        }));
        let t = TransitionId::new;
        for net in [NetView::of_local(&depot), NetView::of_remote(&remote)] {
            assert_rows(
                &net,
                Selection::Transition(t(0)),
                &["parcel from Dock: takes one where weight <= $limit and courier present"],
            );
            assert_rows(
                &net,
                Selection::Transition(t(1)),
                &["parcels from Heavy: takes all where two_heaviest over all, at least 1"],
            );
            assert_rows(
                &net,
                Selection::Transition(t(2)),
                &[
                    "parcel from Held: takes one where weight > 20.5",
                    "rush from Dock: inhibits at one where zone in {7, 9}",
                ],
            );
            assert_rows(
                &net,
                Selection::Transition(t(3)),
                &["parcel from Held: takes one where even_zone"],
            );
            assert_rows(
                &net,
                Selection::Place(dock.id()),
                &[
                    "keys: weight, zone, courier (may be absent)",
                    "parcel to weigh_light: takes one where weight <= $limit and courier present",
                    "rush to load_truck: inhibits at one where zone in {7, 9}",
                ],
            );
            // The parcel that has no courier lists none: its keys, then
            // its label.
            let rows = panel_rows(
                &net,
                Selection::Token {
                    place: dock.id(),
                    token: TokenId::new(0),
                },
                &FiringStats::default(),
                (None, None),
                RunMode::Idle,
                Executor::Threads,
                &TokenFilter::default(),
                None,
                None,
                0,
            );
            let shown = texts(&rows);
            let at = shown.iter().position(|t| *t == "Keys").expect("keys");
            assert_eq!(
                shown[at + 1..at + 4],
                ["weight: 12.5", "zone: 2", "Label"],
                "{shown:?}"
            );
            assert!(
                !shown.iter().any(|row| row.starts_with("courier")),
                "{shown:?}"
            );
        }
    }

    /// The shop's survey and the traffic light's reset arc and read, each
    /// net as the library defines it in process and as its runner sends it:
    /// what each arc takes or reads, how many, and its filter.
    #[cfg(feature = "serde")]
    #[test]
    fn reset_survey_and_read_arcs_say_what_they_take_or_read_and_their_filter() {
        use super::{shop_net, traffic_light_net};
        use crate::remote::testing::{live_on, no_progress, place, transition, transition_with};

        // The shop's reader of `Promotions`, the survey.
        let shop = shop_net::build_shop().expect("the shop builds");
        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 4, "runtime": "rust", "net": "shop", "generation": 1,
            "marking_stamp": 3, "running": false, "running_stamp": 0,
            "topology": {
                "places": [{"name": "Orders", "type_name": null, "serializable": false, "port": true}, {"name": "Promotions", "type_name": null, "serializable": false, "port": true},
                           place("Priced"), place("Savings")],
                "tie_break": "first_declared",
                "transitions": [transition("Price Order")],
                "arcs": [
                    {"name": "order", "place": "Orders", "transition": "Price Order",
                     "direction": "in", "does": "take"},
                    {"name": "promotions", "place": "Promotions", "transition": "Price Order",
                     "direction": "in", "does": "read", "list_of": "all", "at_least": 0},
                    {"name": "priced", "place": "Priced", "transition": "Price Order",
                     "direction": "out", "count": 1},
                    {"name": "savings", "place": "Savings", "transition": "Price Order",
                     "direction": "out", "count": 1},
                ],
            },
            "transitions": {}, "marking": {"places": {}}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        }));
        for net in [NetView::of_local(&shop.net), NetView::of_remote(&remote)] {
            assert_rows(
                &net,
                Selection::Place(shop.promotions.id()),
                &["promotions to Price Order: reads all"],
            );
            assert_rows(
                &net,
                Selection::Transition(shop.price_order),
                &[
                    "order from Orders: takes one",
                    "promotions from Promotions: reads all",
                ],
            );
        }

        // The traffic light's readers of `Waiting` and `Light`: `Go`'s
        // reset arc, sent over the wire with a filter, which is shown, and
        // its read of the light. The light is one place whose token is its
        // colour, and `Change` takes it and writes the next one back; `Go`
        // says the guard that holds it.
        let light = traffic_light_net::build_traffic_light().expect("the traffic light builds");
        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 4, "runtime": "rust", "net": "traffic-light", "generation": 1,
            "marking_stamp": 3, "running": false, "running_stamp": 0,
            "topology": {
                "places": [place("Light"), {"name": "Waiting", "type_name": null, "serializable": false, "port": true},
                           place("Passed")],
                "tie_break": "first_declared",
                "transitions": [transition_with("Go", serde_json::json!({"guard": {"function": "green_and_waiting"}})),
                                transition("Change")],
                "arcs": [
                    {"name": "cars", "place": "Waiting", "transition": "Go", "direction": "in",
                     "does": "take", "list_of": "all", "at_least": 0,
                     "filter": {"function": "equal", "key": "k", "value": "v"}},
                    {"name": "light", "place": "Light", "transition": "Go", "direction": "in",
                     "does": "read"},
                    {"name": "passed", "place": "Passed", "transition": "Go", "direction": "out", "count": 1},
                    {"name": "light", "place": "Light", "transition": "Change", "direction": "in",
                     "does": "take"},
                    {"name": "light", "place": "Light", "transition": "Change", "direction": "out", "count": 1},
                ],
            },
            "transitions": {}, "marking": {"places": {}}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        }));
        for (net, cars) in [
            (NetView::of_local(&light.net), "takes all"),
            (NetView::of_remote(&remote), "takes all where k = \"v\""),
        ] {
            assert_rows(
                &net,
                Selection::Place(light.waiting.id()),
                &[&format!("cars to Go: {cars}")],
            );
            // Read by the one transition, taken and filled by the other.
            assert_rows(
                &net,
                Selection::Place(light.light.id()),
                &[
                    "light to Go: reads one",
                    "light to Change: takes one",
                    "light from Change",
                ],
            );
            assert_rows(
                &net,
                Selection::Transition(light.go),
                &[
                    "guard: green_and_waiting",
                    &format!("cars from Waiting: {cars}"),
                    "light from Light: reads one",
                ],
            );
            assert_rows(
                &net,
                Selection::Transition(light.change),
                &["light from Light: takes one"],
            );
        }
    }

    #[test]
    fn read_arcs_are_named_by_their_kinds_and_inspect_says_its_guard() {
        use crate::remote::testing::{live_on, no_progress, place, transition, transition_with};
        use petritype::{Guard, Lent, NetBuilder, ReadArc, SurveyArc, TakeArc};

        // The roll call's readers of `Barracks`, in process and remote: `Call
        // the Roll` reads every squad, `Check the Front` the front one, and
        // `Inspect` the one whose leader the inspection it takes names.
        let mut b = NetBuilder::new();
        let barracks = b.place::<String>("Barracks");
        let calls = b.place::<String>("Calls");
        let checks = b.place::<String>("Checks");
        let inspections = b.place::<String>("Inspections");
        let roll = b.place::<String>("Roll");
        b.key(barracks, "leader", |leader: &String| leader.clone());
        b.key(inspections, "leader", |leader: &String| leader.clone());
        b.transition(
            "Call the Roll",
            (
                TakeArc::new(calls).named("caller"),
                SurveyArc::new(barracks).named("squads"),
            ),
            (roll.named("entry"),),
            |caller: Lent<String>, squads: Vec<&String>| (format!("{caller}: {}", squads.len()),),
        );
        b.transition(
            "Check the Front",
            (
                TakeArc::new(checks).named("checker"),
                ReadArc::new(barracks).named("squad"),
            ),
            (roll.named("entry"),),
            |checker: Lent<String>, squad: &String| (format!("{checker}: {squad}"),),
        );
        b.transition(
            "Inspect",
            (
                TakeArc::new(inspections).named("inspection"),
                ReadArc::new(barracks).named("squad"),
            ),
            (roll.named("entry"),),
            |_: Lent<String>, squad: &String| (squad.clone(),),
        )
        .guard(Guard::same_key(
            ("inspection", "leader"),
            ("squad", "leader"),
        ));
        let roll_call = b.build().expect("the roll call builds");
        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 4, "runtime": "rust", "net": "roll-call", "generation": 1,
            "marking_stamp": 3, "running": false, "running_stamp": 0,
            "topology": {
                "places": [
                    {"name": "Barracks", "type_name": null, "serializable": false, "keys": [{"name": "leader", "kind": "string"}]},
                    place("Calls"),
                    place("Checks"),
                    {"name": "Inspections", "type_name": null, "serializable": false, "keys": [{"name": "leader", "kind": "string"}]},
                    place("Roll"),
                ],
                "tie_break": "first_declared",
                "transitions": [transition("Call the Roll"), transition("Check the Front"),
                                transition_with("Inspect", serde_json::json!({"guard": {"function": "same_key", "arcs": [
                                    {"arc": "inspection", "key": "leader"},
                                    {"arc": "squad", "key": "leader"}]}}))],
                "arcs": [
                    {"name": "caller", "place": "Calls", "transition": "Call the Roll",
                     "direction": "in", "does": "take"},
                    {"name": "squads", "place": "Barracks", "transition": "Call the Roll",
                     "direction": "in", "does": "read", "list_of": "all", "at_least": 0},
                    {"name": "entry", "place": "Roll", "transition": "Call the Roll",
                     "direction": "out", "count": 1},
                    {"name": "checker", "place": "Checks", "transition": "Check the Front",
                     "direction": "in", "does": "take"},
                    {"name": "squad", "place": "Barracks", "transition": "Check the Front",
                     "direction": "in", "does": "read"},
                    {"name": "entry", "place": "Roll", "transition": "Check the Front",
                     "direction": "out", "count": 1},
                    {"name": "inspection", "place": "Inspections", "transition": "Inspect",
                     "direction": "in", "does": "take"},
                    {"name": "squad", "place": "Barracks", "transition": "Inspect",
                     "direction": "in", "does": "read"},
                    {"name": "entry", "place": "Roll", "transition": "Inspect", "direction": "out", "count": 1},
                ],
            },
            "transitions": {}, "marking": {"places": {}}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        }));
        for net in [NetView::of_local(&roll_call), NetView::of_remote(&remote)] {
            assert_rows(
                &net,
                Selection::Place(barracks.id()),
                &[
                    "squads to Call the Roll: reads all",
                    "squad to Check the Front: reads one",
                    "squad to Inspect: reads one",
                ],
            );
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(0)),
                &[
                    "caller from Calls: takes one",
                    "squads from Barracks: reads all",
                ],
            );
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(1)),
                &[
                    "checker from Checks: takes one",
                    "squad from Barracks: reads one",
                ],
            );
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(2)),
                &[
                    "guard: inspection.leader = squad.leader",
                    "inspection from Inspections: takes one",
                    "squad from Barracks: reads one",
                ],
            );
        }
    }

    /// A guarded transition says its guard under its title, in the words
    /// the drawing writes it in without its brackets: `same_key` as
    /// `arc.key = arc.key` in the order written, `all_of` joined by `and`
    /// with an inner one in brackets, a designer's guard by its name. One
    /// without a guard says nothing of one. In process and remote.
    #[test]
    fn a_guarded_transition_says_its_guard_in_the_drawings_words() {
        use crate::remote::testing::{live_on, no_progress, place, transition, transition_with};
        use petritype::{Guard, Lent, NetBuilder, TakeArc};

        // The couriers: `Load` takes an order and the courier it names,
        // `Dispatch` a call and the courier it names while the courier is
        // loaded, and `Rest` a courier.
        let mut b = NetBuilder::new();
        let couriers = b.place::<String>("Couriers");
        let orders = b.place::<String>("Orders");
        let calls = b.place::<String>("Calls");
        let road = b.place::<String>("On Road");
        b.key(couriers, "name", |name: &String| name.clone());
        b.key(orders, "courier", |courier: &String| courier.clone());
        b.key(calls, "courier", |courier: &String| courier.clone());
        b.transition(
            "Load",
            (
                TakeArc::new(orders).named("order"),
                TakeArc::new(couriers).named("courier"),
            ),
            (road.named("road").passing_on("courier"),),
            |_: Lent<String>, courier: Lent<String>| (courier.pass_on(),),
        )
        .guard(Guard::same_key(("order", "courier"), ("courier", "name")));
        b.transition(
            "Dispatch",
            (
                TakeArc::new(calls).named("call"),
                TakeArc::new(couriers).named("courier"),
            ),
            (road.named("road").passing_on("courier"),),
            |_: Lent<String>, courier: Lent<String>| (courier.pass_on(),),
        )
        .guard(Guard::all_of([
            Guard::same_key(("call", "courier"), ("courier", "name")),
            Guard::all_of([Guard::function("loaded", ("courier",), |_: &String| true)]),
        ]));
        b.transition(
            "Rest",
            (TakeArc::new(road).named("courier"),),
            (couriers.named("courier").passing_on("courier"),),
            |courier: Lent<String>| (courier.pass_on(),),
        );
        let couriers_net = b.build().expect("the couriers build");
        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 4, "runtime": "rust", "net": "couriers", "generation": 1,
            "marking_stamp": 0, "running": false, "running_stamp": 0,
            "topology": {
                "places": [
                    {"name": "Couriers", "type_name": null, "serializable": false, "keys": [{"name": "name", "kind": "string"}]},
                    {"name": "Orders", "type_name": null, "serializable": false, "keys": [{"name": "courier", "kind": "string"}]},
                    {"name": "Calls", "type_name": null, "serializable": false, "keys": [{"name": "courier", "kind": "string"}]},
                    place("On Road"),
                ],
                "tie_break": "first_declared",
                "transitions": [
                    transition_with("Load", serde_json::json!({"guard": {"function": "same_key", "arcs": [
                        {"arc": "order", "key": "courier"}, {"arc": "courier", "key": "name"}]}})),
                    transition_with("Dispatch", serde_json::json!({"guard": {"function": "all_of", "guards": [
                        {"function": "same_key", "arcs": [
                            {"arc": "call", "key": "courier"},
                            {"arc": "courier", "key": "name"}]},
                        {"function": "all_of", "guards": [{"function": "loaded"}]}]}})),
                    transition("Rest"),
                ],
                "arcs": [
                    {"name": "order", "place": "Orders", "transition": "Load", "direction": "in",
                     "does": "take"},
                    {"name": "courier", "place": "Couriers", "transition": "Load",
                     "direction": "in", "does": "take"},
                    {"name": "road", "place": "On Road", "transition": "Load", "direction": "out", "count": 1},
                    {"name": "call", "place": "Calls", "transition": "Dispatch",
                     "direction": "in", "does": "take"},
                    {"name": "courier", "place": "Couriers", "transition": "Dispatch",
                     "direction": "in", "does": "take"},
                    {"name": "road", "place": "On Road", "transition": "Dispatch",
                     "direction": "out", "count": 1},
                    {"name": "courier", "place": "On Road", "transition": "Rest",
                     "direction": "in", "does": "take"},
                    {"name": "courier", "place": "Couriers", "transition": "Rest",
                     "direction": "out", "count": 1},
                ],
            },
            "transitions": {}, "marking": {"places": {}}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        }));
        let guard_rows = |net: &NetView, transition: u32| -> Vec<String> {
            let rows = panel_rows(
                net,
                Selection::Transition(TransitionId::new(transition)),
                &FiringStats::default(),
                (None, None),
                RunMode::Idle,
                Executor::Threads,
                &TokenFilter::default(),
                None,
                None,
                0,
            );
            // The guard is the row under the title, when there is one.
            assert!(
                texts(&rows)[2..]
                    .iter()
                    .all(|row| !row.starts_with("guard:")),
                "{:?}",
                texts(&rows)
            );
            texts(&rows)[1..2]
                .iter()
                .filter(|row| row.starts_with("guard:"))
                .map(|row| row.to_string())
                .collect()
        };
        for net in [
            NetView::of_local(&couriers_net),
            NetView::of_remote(&remote),
        ] {
            assert_eq!(guard_rows(&net, 0), ["guard: order.courier = courier.name"]);
            assert_eq!(
                guard_rows(&net, 1),
                ["guard: call.courier = courier.name and (loaded)"]
            );
            assert!(guard_rows(&net, 2).is_empty(), "Rest has no guard");
        }
    }

    /// A transition with a placement function says it by its name under
    /// its guard, as the drawings have it after the guard row: `placement:
    /// route`. One without says nothing of one. In process and remote, and
    /// on the kitchen (protocol §11), whose `Line Up` alone has one, in
    /// process and over the Rust runner.
    #[test]
    fn a_transition_says_its_placement_function_by_its_name_under_its_guard() {
        use crate::remote::testing::{
            conformance_net, live_on, no_progress, place, transition, transition_with,
        };
        use petritype::{Guard, Lent, NetBuilder, Placement, PlacementFunction, TakeArc};

        // `Split` takes a number and puts it in `Out` as its placement
        // function `route` says, while its guard `positive` passes;
        // `Drain` takes one from `Out`.
        let mut b = NetBuilder::new();
        let inbox = b.place::<u32>("Inbox");
        let out = b.place::<u32>("Out");
        let to_out = out.named("out").at_most(1);
        let handle = to_out.arc_ref();
        b.transition(
            "Split",
            (TakeArc::new(inbox).named("inbox"),),
            (to_out,),
            (|n: Lent<u32>| *n)
                .placement_function("route", move |n: u32| Placement::new().along(&handle, n)),
        )
        .guard(Guard::function("positive", ("inbox",), |n: &u32| *n > 0));
        b.transition(
            "Drain",
            (TakeArc::new(out).named("out"),),
            (),
            |_: Lent<u32>| {},
        );
        let built = b.build().expect("the net builds");
        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 4, "runtime": "rust", "net": "split", "generation": 1,
            "marking_stamp": 0, "running": false, "running_stamp": 0,
            "topology": {
                "places": [place("Inbox"), place("Out")],
                "tie_break": "first_declared",
                "transitions": [
                    transition_with("Split", serde_json::json!({
                        "guard": {"function": "positive"},
                        "placement_function": {"function": "route"}})),
                    transition("Drain"),
                ],
                "arcs": [
                    {"name": "inbox", "place": "Inbox", "transition": "Split", "direction": "in",
                     "does": "take"},
                    {"name": "out", "place": "Out", "transition": "Split", "direction": "out",
                     "at_least": 0, "at_most": 1},
                    {"name": "out", "place": "Out", "transition": "Drain", "direction": "in",
                     "does": "take"},
                ],
            },
            "transitions": {}, "marking": {"places": {}}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        }));
        let rows = |net: &NetView, transition: TransitionId| -> Vec<String> {
            let rows = panel_rows(
                net,
                Selection::Transition(transition),
                &FiringStats::default(),
                (None, None),
                RunMode::Idle,
                Executor::Threads,
                &TokenFilter::default(),
                None,
                None,
                0,
            );
            texts(&rows).into_iter().map(str::to_string).collect()
        };
        let placements = |rows: &[String]| -> Vec<String> {
            rows.iter()
                .filter(|row| row.starts_with("placement"))
                .cloned()
                .collect()
        };
        for net in [NetView::of_local(&built), NetView::of_remote(&remote)] {
            let split = rows(&net, TransitionId::new(0));
            assert_eq!(
                split[..3],
                ["Transition: Split", "guard: positive", "placement: route"],
                "{split:?}"
            );
            assert_eq!(placements(&split), ["placement: route"], "{split:?}");
            let drain = rows(&net, TransitionId::new(1));
            assert!(placements(&drain).is_empty(), "{drain:?}");
        }

        let (kitchen, remote) = conformance_net("kitchen");
        for net in [NetView::of_local(&kitchen), NetView::of_remote(&remote)] {
            let transitions = net.transitions();
            assert!(
                transitions
                    .iter()
                    .any(|transition| transition.name == "Line Up")
            );
            for transition in transitions {
                let said = rows(&net, transition.id);
                if transition.name == "Line Up" {
                    assert_eq!(said[1], "placement: soup_salad_soup", "{said:?}");
                    assert_eq!(placements(&said).len(), 1, "{said:?}");
                } else {
                    assert!(
                        placements(&said).is_empty(),
                        "{}: {said:?}",
                        transition.name
                    );
                }
            }
        }
    }

    #[test]
    fn the_ports_an_arc_reaches_follow_its_kind_and_filter() {
        use crate::remote::testing::{live_on, no_progress, place, transition};
        use petritype::{Filter, Lent, Net, NetBuilder, NetError, PassOn, Reach, ReadArc, TakeArc};

        // The trays, in process and remote: `Hand Over` hands an order into
        // a unit's `Orders In`, its reach passing the order on, which is
        // written as the place's name alone, as the wire sends it; `Collect`
        // takes the shots of an idle unit from `Shots Out` and says it may
        // put an order back, each passing the unit on back to `Field`;
        // `Count` reads a unit and names nothing; and `Scrap` takes a unit
        // and cancels what is reserved in it, written last.
        let mut b = NetBuilder::new();
        let orders = b.place::<String>("Orders");
        let field = b.place_nested::<Net>("Field");
        let reports = b.place::<String>("Reports");
        b.key(field, "busy", |_: &Net| false);
        b.transition(
            "Hand Over",
            (
                TakeArc::new(orders).named("order"),
                TakeArc::new(field)
                    .reaching([Reach::new("Orders In").passing_on("order")])
                    .named("unit"),
            ),
            (field.named("unit").passing_on("unit"),),
            |order: Lent<String>, unit: Lent<Net>| -> Result<(PassOn<Net>,), NetError> {
                if let Some(tray) = unit.place_ref::<String>("Orders In") {
                    unit.net().put_lent(tray, order)?;
                }
                Ok((unit.pass_on(),))
            },
        );
        b.transition(
            "Collect",
            (TakeArc::new(field)
                .filter(Filter::equal("busy", false))
                .reaching(["Shots Out", "Orders In"])
                .named("unit"),),
            (
                reports.named("shots"),
                field.named("unit").passing_on("unit"),
            ),
            |unit: Lent<Net>| -> (String, PassOn<Net>) { (String::new(), unit.pass_on()) },
        );
        b.transition(
            "Count",
            (ReadArc::new(field).named("unit"),),
            (reports.named("report"),),
            |_: &Net| (String::new(),),
        );
        b.transition(
            "Scrap",
            (TakeArc::new(field).cancels_reserved().named("unit"),),
            (),
            |_: Lent<Net>| {},
        );
        let trays = b.build().expect("the trays build");
        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 4, "runtime": "rust", "net": "trays", "generation": 1,
            "marking_stamp": 0, "running": false, "running_stamp": 0,
            "topology": {
                "places": [
                    place("Orders"),
                    {"name": "Field", "type_name": null, "serializable": false, "nested": true, "stepping": "inner_first",
                     "keys": [{"name": "busy", "kind": "boolean"}]},
                    place("Reports"),
                ],
                "tie_break": "first_declared",
                "transitions": [transition("Hand Over"), transition("Collect"), transition("Count"),
                                transition("Scrap")],
                "arcs": [
                    {"name": "order", "place": "Orders", "transition": "Hand Over",
                     "direction": "in", "does": "take"},
                    {"name": "unit", "place": "Field", "transition": "Hand Over", "direction": "in",
                     "does": "take", "reaches": [{"place": "Orders In"}]},
                    {"name": "unit", "place": "Field", "transition": "Hand Over",
                     "direction": "out", "count": 1},
                    {"name": "unit", "place": "Field", "transition": "Collect", "direction": "in",
                     "does": "take", "reaches": [{"place": "Shots Out"}, {"place": "Orders In"}],
                     "filter": {"function": "equal", "key": "busy", "value": false}},
                    {"name": "shots", "place": "Reports", "transition": "Collect",
                     "direction": "out", "count": 1},
                    {"name": "unit", "place": "Field", "transition": "Collect",
                     "direction": "out", "count": 1},
                    {"name": "unit", "place": "Field", "transition": "Count", "direction": "in",
                     "does": "read"},
                    {"name": "report", "place": "Reports", "transition": "Count",
                     "direction": "out", "count": 1},
                    {"name": "unit", "place": "Field", "transition": "Scrap", "direction": "in",
                     "does": "take", "cancels_reserved": true},
                ],
            },
            "transitions": {}, "marking": {"places": {}}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        }));
        let collect = "takes one where busy = false, reaches Shots Out, Orders In";
        for net in [NetView::of_local(&trays), NetView::of_remote(&remote)] {
            assert_rows(
                &net,
                Selection::Place(field.id()),
                &[
                    "unit to Hand Over: takes one, reaches Orders In",
                    &format!("unit to Collect: {collect}"),
                    "unit to Count: reads one",
                    "unit to Scrap: takes one, cancels reserved",
                ],
            );
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(0)),
                &[
                    "order from Orders: takes one",
                    "unit from Field: takes one, reaches Orders In",
                ],
            );
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(1)),
                &[&format!("unit from Field: {collect}")],
            );
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(2)),
                &["unit from Field: reads one"],
            );
            assert_rows(
                &net,
                Selection::Transition(TransitionId::new(3)),
                &["unit from Field: takes one, cancels reserved"],
            );
        }
    }

    /// What a transition function removes in the nets its arc takes is said
    /// beside the place in the arc's reach, in process and over the Rust
    /// runner alike, on the conformance nets (protocol §5.1): in `trays`,
    /// `Collect` removes at least one shot from a unit's `Shots Out`, and
    /// `Change Order` exactly one order from its `Orders In` as it moves
    /// the change in; in `transit`, `Alight` removes exactly one passenger
    /// at a vehicle's `Door`, and `Arrive` any number from `Doors Closed`.
    /// An entry that states no removal is its place alone, as
    /// `Hand Over`'s.
    #[test]
    fn a_reach_says_what_its_transition_function_removes_in_process_and_over_the_wire() {
        use crate::remote::testing::conformance_net;

        let says = |name: &str, rows: &[(&str, &str)]| {
            let (built, remote) = conformance_net(name);
            for net in [NetView::of_local(&built), NetView::of_remote(&remote)] {
                for (transition, row) in rows {
                    let id = net
                        .transitions()
                        .into_iter()
                        .find(|summary| summary.name == *transition)
                        .unwrap_or_else(|| panic!("{name} declares {transition}"))
                        .id;
                    assert_rows(&net, Selection::Transition(id), &[row]);
                }
            }
        };
        says(
            "trays",
            &[
                ("Hand Over", "unit from Field: takes one, reaches Orders In"),
                (
                    "Collect",
                    "unit from Field: takes one, reaches Shots Out (removes 1 or more)",
                ),
                (
                    "Change Order",
                    "unit from Field: takes one, reaches Orders In (removes 1)",
                ),
            ],
        );
        says(
            "transit",
            &[
                (
                    "Alight Central",
                    "vehicle from Central: takes one, reaches Door (removes 1)",
                ),
                (
                    "Arrive",
                    "vehicle from In Transit: takes one, reaches Doors Closed (removes any \
                     number), Doors Open, Announcements",
                ),
            ],
        );
    }

    /// Every form a removal takes, in the panel's words: an exact number, a
    /// least and a most, a least alone, and none needed.
    #[test]
    fn a_removal_is_said_in_the_rules_words() {
        let entry = |removes| ReachSummary::new("Log", None, None, removes);
        let range = |at_least, at_most| Some(Removal::Range { at_least, at_most });
        let said: Vec<String> = [
            None,
            Some(Removal::Exactly(2)),
            range(0, Some(2)),
            range(1, None),
            range(0, None),
        ]
        .into_iter()
        .map(|removes| reach_text(&entry(removes)))
        .collect();
        assert_eq!(
            said,
            [
                "Log",
                "Log (removes 2)",
                "Log (removes 0 to 2)",
                "Log (removes 1 or more)",
                "Log (removes any number)",
            ]
        );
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
                (None, None),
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
            "species to Migrate: takes one where class = \"Bird\"",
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
        assert!(
            texts(&transition).contains(&"species from Forest: takes one where class = \"Bird\"")
        );
        let overview = rows(Selection::None, &mammals);
        assert!(texts(&overview).contains(&"token filter: class in {\"Mammal\"}"));
    }

    /// A key that is a number with a fraction is shown as a number with
    /// its point, as a filter's text writes one (`20.0`, never `20`), from
    /// a remote net as from a net in process.
    #[test]
    fn a_key_with_a_fraction_is_shown_as_a_number() {
        use crate::remote::testing::{live_on, zoo};
        use petritype::NetBuilder;
        use serde_json::json;

        let fox = Selection::Token {
            place: PlaceId::new(0),
            token: TokenId::new(1),
        };
        let rows = |net: &NetView, remote: Option<&RemoteNet>| {
            let rows = panel_rows(
                net,
                fox.clone(),
                &FiringStats::default(),
                (None, None),
                RunMode::Idle,
                Executor::Threads,
                &TokenFilter::default(),
                None,
                remote.map(Inners::Remote),
                0,
            );
            texts(&rows)
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        };

        for (weight, row) in [(6.5, "weight: 6.5"), (20.0, "weight: 20.0")] {
            let mut state = zoo();
            state["topology"]["places"][0]["keys"] = json!([
                {"name": "species", "kind": "string"}, {"name": "class", "kind": "string"},
                {"name": "weight", "kind": "real"},
            ]);
            state["marking"]["places"]["Forest"]["tokens"][1]["keys"]["weight"] = json!(weight);
            let (remote, _handle) = live_on(state);
            let shown = rows(&NetView::of_remote(&remote), Some(&remote));
            assert!(shown.contains(&row.to_string()), "{shown:?}");

            let mut b = NetBuilder::new();
            let forest = b.place::<(&'static str, f64)>("Forest");
            b.key(forest, "weight", |(_, weight): &(&'static str, f64)| {
                *weight
            });
            b.seed(forest, [("Robin", 0.02), ("Fox", weight)]);
            let net = b.build().expect("the forest builds");
            let shown = rows(&NetView::of_local(&net), None);
            assert!(shown.contains(&row.to_string()), "{shown:?}");
        }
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
                (None, None),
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
            ["Door: 3", "Seats: 0", "enabled: none"]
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
            (None, None),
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
            (None, None),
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
            (None, None),
            RunMode::Idle,
            Executor::Threads,
            &TokenFilter::default(),
            None,
            None,
            0,
        );
        texts(&rows).into_iter().map(str::to_string).collect()
    }

    /// The overview of a net in process whose observer has failed says so:
    /// how many times, and the library's words for the last failure. The
    /// net carries on, and nothing is said while none has failed. Its
    /// executor is named, `blocking` for one whose frames wait for their
    /// transition functions.
    #[test]
    fn the_overview_says_that_an_observer_of_the_net_in_process_failed() {
        use petritype::{Event, Launch, Lent, NetBuilder, TakeArc};
        let mut b = NetBuilder::new();
        let a = b.place::<u32>("A");
        let out = b.place::<u32>("B");
        b.seed(a, [1, 2]);
        let t = b
            .transition(
                "Move",
                (TakeArc::new(a).named("n"),),
                (out.named("out").passing_on("n"),),
                |n: Lent<u32>| (n.pass_on(),),
            )
            .id();
        let mut net = b.build().expect("the net builds");
        let said = |net: &Net| -> Vec<String> {
            overview(&NetView::of_local(net))
                .into_iter()
                .filter(|row| row.contains("observer"))
                .collect()
        };
        assert_eq!(said(&net), Vec::<String>::new(), "none has failed");

        net.observe(|event, _, _| {
            assert!(!matches!(event, Event::Landed { .. }), "the drawing broke");
        });
        for _ in 0..2 {
            net.fire_with(t, Launch::WAIT).expect("Move fires");
        }
        assert_eq!(net.count(out.id()), 2, "the net carries on");
        let rows = said(&net);
        assert_eq!(
            rows.first().map(String::as_str),
            Some("observers failed: 2 (what an observer draws may be wrong)")
        );
        assert!(
            rows.get(1)
                .is_some_and(|last| last.starts_with("last observer failure: ")
                    && last.contains("the drawing broke")),
            "{rows:?}"
        );

        let rows = panel_rows(
            &NetView::of_local(&net),
            Selection::None,
            &FiringStats::default(),
            (None, None),
            RunMode::Idle,
            Executor::Blocking,
            &TokenFilter::default(),
            None,
            None,
            0,
        );
        assert!(texts(&rows).contains(&"executor: blocking"));
    }

    /// The row that says whether a net is encapsulated (DESIGN §3.17), right
    /// after the counts in the overview: for a net in process from the
    /// core's answers, for a remote one from its topology, `port` and
    /// `exposed`. A net is encapsulated unless it declares itself exposed: a
    /// post that marks its inbox a port is encapsulated, the same declared
    /// exposed is exposed, and a net that marks no port is encapsulated,
    /// nothing from outside put into it.
    #[test]
    fn the_overview_says_whether_the_net_is_encapsulated_or_exposed() {
        use crate::remote::testing::{city, live_on};
        use petritype::NetBuilder;

        const ENCAPSULATED: &str = "encapsulated: writes from outside land only at its ports";
        const EXPOSED: &str = "exposed: declared exposed, writes from outside land at any place";
        const NO_PORT: &str =
            "encapsulated: it marks no port, so nothing from outside can be put into it";
        let after_arcs = |rows: &[String]| -> String {
            let at = rows
                .iter()
                .position(|row| row.starts_with("arcs: "))
                .unwrap_or_else(|| panic!("no arcs row: {rows:?}"));
            rows[at + 1].clone()
        };

        // In process.
        let post = |port: bool, exposed: bool| {
            let mut b = NetBuilder::new();
            let inbox = b.place::<String>("Inbox");
            b.place::<String>("Ledger");
            if port {
                b.port(inbox);
            }
            if exposed {
                b.exposed();
            }
            b.build().expect("a post")
        };
        for (port, exposed, row) in [
            (true, false, ENCAPSULATED),
            (true, true, EXPOSED),
            (false, false, NO_PORT),
            (false, true, EXPOSED),
        ] {
            let net = post(port, exposed);
            assert_eq!(
                after_arcs(&overview(&NetView::of_local(&net))),
                row,
                "port {port}, exposed {exposed}"
            );
        }

        // Over a connection: the platform a port, then declared exposed too,
        // then neither.
        let mut state = city(0);
        state["topology"]["places"][1]["port"] = serde_json::json!(true);
        let (encapsulated, _handle) = live_on(state.clone());
        assert_eq!(
            after_arcs(&overview(&NetView::of_remote(&encapsulated))),
            ENCAPSULATED
        );
        state["topology"]["exposed"] = serde_json::json!(true);
        let (exposed, _handle) = live_on(state);
        assert_eq!(
            after_arcs(&overview(&NetView::of_remote(&exposed))),
            EXPOSED
        );
        let (plain, _handle) = live_on(city(0));
        assert_eq!(after_arcs(&overview(&NetView::of_remote(&plain))), NO_PORT);

        // The net the canvas shows from the history says it too, from the
        // kept shape.
        let kept = texts(&kept_rows(
            &NetView::of_remote(&encapsulated),
            &Selection::None,
            Shield::None,
        ))
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
        assert_eq!(after_arcs(&kept), ENCAPSULATED);
    }

    /// The side panel's net and a peek into a token's net say whether that
    /// net is encapsulated, each from the net's own topology over a connection
    /// and from the core in process: the bus's cabin, its door a port, is
    /// encapsulated, and without the port encapsulated with nothing from
    /// outside put into it; a yard's three posts, one encapsulated, one
    /// declared exposed and one that marks no port, peeked into in process.
    #[test]
    fn the_side_panels_net_and_a_peek_say_whether_the_net_inside_is_encapsulated() {
        use crate::local_views::LocalViews;
        use crate::remote::testing::{CABIN, answer, cabin, live_city};
        use petritype::{Net, NetBuilder};

        const ENCAPSULATED: &str = "encapsulated: writes from outside land only at its ports";
        const EXPOSED: &str = "exposed: declared exposed, writes from outside land at any place";
        const NO_PORT: &str =
            "encapsulated: it marks no port, so nothing from outside can be put into it";
        let encapsulated_cabin = || {
            let mut cabin = cabin(2);
            cabin["topology"]["places"][0]["port"] = serde_json::json!(true);
            cabin
        };

        // The side panel's cabin, under its counts.
        let (mut remote, handle) = live_city(2);
        let view = remote
            .open_inner(PlaceId::new(0), TokenId::new(1))
            .expect("opens");
        answer(&handle, encapsulated_cabin());
        remote.pump();
        let net = remote.inner_net_view(view).expect("live");
        assert!(net.is_encapsulated() && !net.is_exposed());
        let rows = panel_rows(
            &net,
            Selection::None,
            &FiringStats::default(),
            (None, None),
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
            ["Inner net", "places: 2", "transitions: 1", ENCAPSULATED],
            "{shown:?}"
        );

        // A peek into the bus's cabin, last after what can fire: with its
        // door a port, and as it comes, marking none.
        for (state, row) in [(encapsulated_cabin(), ENCAPSULATED), (cabin(2), NO_PORT)] {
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
                (None, None),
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
                ["Door: 2", "Seats: 0", "enabled: none", row]
            );
        }

        // In process: a yard of three posts, each peeked on the spot.
        let post = |port: bool, exposed: bool| {
            let mut b = NetBuilder::new();
            let inbox = b.place::<String>("Inbox");
            b.place::<String>("Ledger");
            if port {
                b.port(inbox);
            }
            if exposed {
                b.exposed();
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
        for (token, row) in tokens.into_iter().zip([ENCAPSULATED, EXPOSED, NO_PORT]) {
            let rows = panel_rows(
                &NetView::of_local(&net),
                Selection::Token {
                    place: yard.id(),
                    token,
                },
                &FiringStats::default(),
                (None, None),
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
                ["Inbox: 0", "Ledger: 0", "enabled: none"],
            );
            assert_eq!(shown[at + 4], row, "{token:?}");
        }
    }

    /// The row right after a net's own rule in `rows`, which say it once.
    fn after_own_rule(rows: &[Row]) -> Option<String> {
        let texts = texts(rows);
        let at = texts
            .iter()
            .position(|row| row.starts_with("encapsulated: ") || row.starts_with("exposed: "))
            .unwrap_or_else(|| panic!("no rule row: {texts:?}"));
        texts.get(at + 1).map(|row| row.to_string())
    }

    /// The shield row naming `net`.
    fn shield_by(net: &str) -> String {
        format!("shielded by {net}, encapsulated: the program and the runner write nothing into it")
    }

    /// How an inner net of the nested test worlds is declared.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Kind {
        /// Encapsulated, its `Inbox` a port.
        Port,
        /// Encapsulated, marking no port.
        NoPort,
        /// Declared exposed.
        Exposed,
    }

    /// A world of three levels in process: the net in process, exposed or
    /// not, holds in `Yard` a net, exposed or not, that holds in `Bay` a post
    /// of `kind`, with an `Inbox` and a `Ledger`.
    #[cfg(feature = "serde")]
    fn three_levels(outer_exposed: bool, middle_exposed: bool, kind: Kind) -> petritype::Net {
        use petritype::{Net, NetBuilder};
        let mut post = NetBuilder::new();
        let inbox = post.place::<String>("Inbox");
        let ledger = post.place::<String>("Ledger");
        post.serializable(inbox);
        post.serializable(ledger);
        if kind == Kind::Port {
            post.port(inbox);
        }
        if kind == Kind::Exposed {
            post.exposed();
        }
        let post = post.build().expect("the post builds");
        let mut middle = NetBuilder::new();
        let bay = middle.place_nested::<Net>("Bay");
        middle.seed(bay, [post]);
        if middle_exposed {
            middle.exposed();
        }
        let middle = middle.build().expect("the middle builds");
        let mut b = NetBuilder::new();
        let yard = b.place_nested::<Net>("Yard");
        b.seed(yard, [middle]);
        if outer_exposed {
            b.exposed();
        }
        b.build().expect("the world builds")
    }

    /// The shield row of a net in process, after its own rule, wherever
    /// the inspector shows that rule: the canvas descended into the middle
    /// net, the side panel on the post inside it, and a peek into the post
    /// from the canvas; and none for the net in process. Each is the
    /// nearest encapsulated net around, as the library refuses the program:
    /// where the row names a net, a write into the post through `nested_scope`
    /// is `EncapsulatedRefusal::Around` naming the same net, and where there is
    /// no row the write lands (at its port, or anywhere for an exposed post),
    /// an encapsulated post that marks no port refusing it by its own rule.
    #[cfg(feature = "serde")]
    #[test]
    fn the_shield_row_names_the_nearest_encapsulated_net_around_as_the_library_refuses_the_program()
    {
        use crate::local_views::LocalViews;
        use petritype::{EncapsulatedRefusal, NetError};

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
                (None, None),
                RunMode::Idle,
                Executor::Threads,
                &TokenFilter::default(),
                inner,
                Some(views),
                0,
            )
        }
        for outer_exposed in [false, true] {
            for middle_exposed in [false, true] {
                for kind in [Kind::Port, Kind::NoPort, Kind::Exposed] {
                    let case = format!(
                        "outer exposed {outer_exposed}, middle exposed {middle_exposed}, {kind:?}"
                    );
                    let mut net = three_levels(outer_exposed, middle_exposed, kind);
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
                    // The canvas on the middle net: shielded by an encapsulated
                    // net in process.
                    let canvas = inners.canvas();
                    let expected = (!outer_exposed).then(|| shield_by("the net in process"));
                    assert_eq!(
                        after_own_rule(&rows(&canvas, Selection::None, None, inners)),
                        Some(expected.clone().unwrap_or_else(|| "fired: 0".to_string())),
                        "the canvas, {case}"
                    );
                    // The post: shielded by the middle net if it is
                    // encapsulated, else by the net in process if that is.
                    let around = if !middle_exposed {
                        Some((middle_name.clone(), format!("{middle_id:?}")))
                    } else if !outer_exposed {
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
                    // An encapsulated post that marks no port refuses every put
                    // by its own rule first, so its import, which writes every
                    // place, is what the shield refuses there.
                    let target = if kind == Kind::Exposed {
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
                        NetError::EncapsulatedNet {
                            why: EncapsulatedRefusal::Around { net },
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
                                    Err(NetError::EncapsulatedNet {
                                        why: EncapsulatedRefusal::NotAPort,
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
                                    Err(NetError::EncapsulatedNet {
                                        why: EncapsulatedRefusal::NotAPort,
                                        ..
                                    }),
                                    Kind::NoPort,
                                ) => {}
                                (Ok(_), Kind::Port | Kind::Exposed) => {}
                                (got, _) => panic!("{case}: {got:?}"),
                            }
                        }
                    }
                }
            }
        }
    }

    /// The top of a three-level world over a connection: `transit`,
    /// declared exposed or not, holding in `Depot` the bus (token 1) that
    /// carries `cabin` (nested id 7), which holds in `Racks` a bag (token
    /// 3) that carries `luggage` (nested id 9).
    fn remote_levels(outer_exposed: bool) -> serde_json::Value {
        let mut state = crate::remote::testing::city(1);
        if outer_exposed {
            state["topology"]["exposed"] = serde_json::json!(true);
        }
        state
    }

    /// The cabin of [`remote_levels`], declared exposed or not, its bag in
    /// `Racks` carrying the luggage.
    fn remote_cabin(exposed: bool) -> serde_json::Value {
        use crate::remote::testing::no_progress;
        use serde_json::json;
        let mut cabin = json!({
            "protocol_version": 4, "runtime": "rust", "net": "cabin", "generation": 1,
            "marking_stamp": 5, "running": false, "running_stamp": 0,
            "path": [{"place": "Depot", "token": "1", "net": "cabin"}],
            "nested_id": "7", "template": "Cabin",
            "topology": {
                "places": [{"name": "Racks", "type_name": null, "serializable": false,
                            "nested": true, "stepping": "inner_first"}],
                "transitions": [],
                "arcs": [],
                "tie_break": "first_declared",
            },
            "marking": {"places": {"Racks": {"count": 1, "tokens": [{"id": "3", "label": "Bag",
                "nets": [{"name": "luggage", "nested_id": "9",
                          "path": [{"place": "Depot", "token": "1", "net": "cabin"},
                                   {"place": "Racks", "token": "3", "net": "luggage"}],
                          "marking_stamp": 0, "count": 0}]}]}}},
            "transitions": {}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        });
        if exposed {
            cabin["topology"]["exposed"] = json!(true);
        }
        cabin
    }

    /// The luggage of [`remote_levels`], of `kind`.
    fn remote_luggage(kind: Kind) -> serde_json::Value {
        use crate::remote::testing::{no_progress, place};
        use serde_json::json;
        let mut luggage = json!({
            "protocol_version": 4, "runtime": "rust", "net": "luggage", "generation": 1,
            "marking_stamp": 2, "running": false, "running_stamp": 0,
            "path": [{"place": "Depot", "token": "1", "net": "cabin"},
                     {"place": "Racks", "token": "3", "net": "luggage"}],
            "nested_id": "9",
            "topology": {"places": [{"name": "Inbox", "type_name": null, "serializable": false,
                                     "port": kind == Kind::Port},
                                    place("Ledger")],
                         "transitions": [], "arcs": [], "tie_break": "first_declared"},
            "marking": {"places": {}},
            "transitions": {}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        });
        if kind == Kind::Exposed {
            luggage["topology"]["exposed"] = json!(true);
        }
        luggage
    }

    /// The shield row over a connection, from each net's own topology: the
    /// canvas descended into the cabin, shielded by `transit` when that is
    /// encapsulated; the luggage in the side panel and peeked into from the
    /// cabin, after its own row, shielded by the cabin when it is encapsulated,
    /// by `transit` two levels up when only the cabin is exposed, and not at
    /// all when both are exposed; and `transit` itself never.
    #[test]
    fn over_a_connection_the_shield_row_names_the_nearest_encapsulated_net_around() {
        use crate::remote::testing::{answer, live_on};
        let (racks, bag) = (PlaceId::new(0), TokenId::new(3));
        let rows = |net: &NetView, selection, inner, remote: &RemoteNet| {
            panel_rows(
                net,
                selection,
                &FiringStats::default(),
                (None, None),
                RunMode::Idle,
                Executor::Threads,
                &TokenFilter::default(),
                inner,
                Some(Inners::Remote(remote)),
                0,
            )
        };
        for outer_exposed in [false, true] {
            for middle_exposed in [false, true] {
                for kind in [Kind::Port, Kind::NoPort, Kind::Exposed] {
                    let case = format!(
                        "outer exposed {outer_exposed}, middle exposed {middle_exposed}, {kind:?}"
                    );
                    let (mut remote, handle) = live_on(remote_levels(outer_exposed));
                    let loaded = after_own_rule(&rows(
                        &NetView::of_remote(&remote),
                        Selection::None,
                        None,
                        &remote,
                    ));
                    assert_eq!(loaded.as_deref(), Some("fired: 0"), "transit, {case}");

                    assert!(remote.descend(PlaceId::new(0), TokenId::new(1)), "{case}");
                    answer(&handle, remote_cabin(middle_exposed));
                    remote.pump();
                    let cabin_view = remote.canvas_net().expect("descended");
                    let canvas = after_own_rule(&rows(
                        &NetView::of_remote(&remote),
                        Selection::None,
                        None,
                        &remote,
                    ));
                    let expected = (!outer_exposed).then(|| shield_by("transit"));
                    assert_eq!(
                        canvas,
                        Some(expected.unwrap_or_else(|| "fired: 0".to_string())),
                        "the canvas, {case}"
                    );

                    let around = if !middle_exposed {
                        Some(shield_by("Depot/#1/cabin"))
                    } else if !outer_exposed {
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
            (None, None),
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
    /// The rows of the panel for `selection` of `net`, from any source.
    fn rows_of(net: &NetView, selection: Selection) -> Vec<String> {
        let rows = panel_rows(
            net,
            selection,
            &FiringStats::default(),
            (None, None),
            RunMode::Idle,
            Executor::Threads,
            &TokenFilter::default(),
            None,
            None,
            0,
        );
        texts(&rows).into_iter().map(str::to_string).collect()
    }

    /// What the inspector and the tooltip say of who holds a token.
    fn held_rows(rows: &[String]) -> Vec<&str> {
        rows.iter()
            .map(String::as_str)
            .filter(|row| row.starts_with("held by "))
            .collect()
    }

    /// A token a firing in flight reads is never free: the inspector and the
    /// tooltip say which firing holds it, until it lands, in process and
    /// over the wire, a firing of another net named with its net.
    #[test]
    fn a_token_a_firing_holds_says_which_firing_holds_it() {
        use petritype::{Lent, NetBuilder, ReadArc, TakeArc};

        use crate::controls::token_tip;
        use crate::remote::testing::{city, live_on};

        // In process: Look reads the light, its transition function held at
        // a gate.
        let gate = crate::gate::Gate::default();
        let looking = gate.clone();
        let mut b = NetBuilder::new();
        let light = b.place::<u32>("Light");
        let looks = b.place::<u32>("Looks");
        b.seed(light, [1]);
        b.seed(looks, [2]);
        let look = b
            .transition(
                "Look",
                (
                    TakeArc::new(looks).named("look"),
                    ReadArc::new(light).named("light"),
                ),
                (),
                move |_: Lent<u32>, _: &u32| looking.wait(),
            )
            .id();
        let mut net = b.build().expect("the net builds");
        let token = net.tokens(light.id()).next().expect("the light").0;
        let selected = Selection::Token {
            place: light.id(),
            token,
        };
        assert!(
            held_rows(&local_rows(&net, selected.clone())).is_empty(),
            "free"
        );
        let firing = net.fire(look).expect("Look launches").expect("named");
        let held = format!("held by firing {} of Look", firing.id().get());
        assert_eq!(
            held_rows(&local_rows(&net, selected.clone())),
            [held.as_str()]
        );
        assert_eq!(
            token_tip(&NetView::of_local(&net), None, light.id(), token, "1"),
            format!("1\n{held}")
        );
        gate.open();
        net.wait(&[firing]).expect("of this net");
        assert!(
            held_rows(&local_rows(&net, selected)).is_empty(),
            "landed: free"
        );

        // Over the wire: as the state's token entry names its holders.
        let mut state = city(2);
        state["marking"]["places"]["Platform@Depot"]["tokens"][0]["held_by"] = serde_json::json!([{"firing": 4, "transition": "Board Depot"},
                               {"firing": 2, "transition": "Sit", "nested_id": "7"}]);
        let (remote, _handle) = live_on(state);
        let platform = Selection::Token {
            place: petritype::PlaceId::new(1),
            token: petritype::TokenId::new(2),
        };
        let rows = rows_of(&NetView::of_remote(&remote), platform);
        assert_eq!(
            held_rows(&rows),
            [
                "held by firing 4 of Board Depot",
                "held by firing 2 of Sit in net 7"
            ]
        );
        assert_eq!(
            token_tip(
                &NetView::of_remote(&remote),
                None,
                petritype::PlaceId::new(1),
                petritype::TokenId::new(2),
                "\"Dan\""
            ),
            "\"Dan\"\nheld by firing 4 of Board Depot (and 1 more)"
        );
    }

    /// What the hover and the inspector say a row of reading external state
    /// means.
    const READS_OUTSIDE: &str = "its guard, a filter, its priority or its binding function \
                                 reads what the net does not hold, so the net asks again rather \
                                 than keeping the answer";

    /// A transition's firings in flight are said each by its id with its
    /// time so far, counted from its launch as the state gives it, for a
    /// firing launched before the viewer joined too; and one that declares
    /// it reads external state says what and how often, in process and
    /// over the wire, in the words of its box's row and its hover.
    #[test]
    fn a_transition_says_its_firings_in_flight_with_their_time_and_what_external_it_reads() {
        use std::time::Duration;

        use petritype::{ExternalState, Lent, NetBuilder, TakeArc};

        use crate::remote::testing::{city, live_on};

        let mut state = city(2);
        state["transitions"]["Board Depot"]["in_flight"] = serde_json::json!([
            {"firing": 7, "launched_at": "2026-12-08T10:00:00.000Z", "tokens": []},
            {"firing": 9, "launched_at": "2026-12-08T10:00:02.800Z", "tokens": []}
        ]);
        state["topology"]["transitions"][0]["reads_external_state"] =
            serde_json::json!({"what": "the timetable", "recheck_every": 0.25});
        let (remote, _handle) = live_on(state);
        let view = NetView::of_remote(&remote);
        let board = TransitionId::new(0);
        let now = crate::clock::parse("2026-12-08T10:00:03.200Z").expect("a time");
        assert_eq!(
            in_flight_text(&view, (board, 1), now),
            "in flight: firing 7, 3.2 s; firing 9, 0.4 s"
        );
        let rows = rows_of(&view, Selection::Transition(board));
        assert!(
            rows.contains(&format!(
                "reads external state: the timetable, rechecked every 250ms: {READS_OUTSIDE}"
            )),
            "{rows:?}"
        );

        // In process: none in flight, and a declaration alone.
        let mut b = NetBuilder::new();
        let jobs = b.place::<u32>("Jobs");
        let tick = b
            .transition(
                "Tick",
                (TakeArc::new(jobs).named("job"),),
                (),
                |_: Lent<u32>| {},
            )
            .reads_external_state(ExternalState::new())
            .id();
        let net = b.build().expect("the net builds");
        let rows = local_rows(&net, Selection::Transition(tick));
        assert!(rows.contains(&"in flight: no".into()), "{rows:?}");
        assert!(
            rows.contains(&format!("reads external state: {READS_OUTSIDE}")),
            "{rows:?}"
        );
        let mut b = NetBuilder::new();
        let jobs = b.place::<u32>("Jobs");
        let tick = b
            .transition(
                "Tick",
                (TakeArc::new(jobs).named("job"),),
                (),
                |_: Lent<u32>| {},
            )
            .reads_external_state(ExternalState::new().recheck_every(Duration::from_secs(2)))
            .id();
        let net = b.build().expect("the net builds");
        assert!(
            local_rows(&net, Selection::Transition(tick)).contains(&format!(
                "reads external state, rechecked every 2s: {READS_OUTSIDE}"
            ))
        );
    }

    /// B3, C4: the inspector tells a timed transition since when it has
    /// been enabled and when it is due, its box's rows of timing and
    /// net-time deadline with what each means, as the hover does, and a
    /// firing reserved with the instant it was due, counted on the net's
    /// clock, which stands still.
    #[test]
    fn a_timed_transition_says_since_when_it_is_enabled_when_due_and_its_firings_instants() {
        use crate::remote::testing::bakery_net;

        let mut net = bakery_net(0.0);
        let stir = TransitionId::new(2);
        let rows = local_rows(&net, Selection::Transition(stir));
        for row in [
            "enabled since 06:00, due 06:10",
            "every 30min from 2026-12-12T06:10:00.000Z: timing: due then, counted from the \
             instant it became enabled, and firable no sooner",
        ] {
            assert!(rows.contains(&row.to_string()), "{row}: {rows:?}");
        }
        let proof = local_rows(&net, Selection::Transition(TransitionId::new(4)));
        assert!(
            proof.contains(
                &"lands by after <proving>: net-time deadline: each firing must have landed by \
                  then, counted from its launch, or it fails"
                    .to_string()
            ),
            "{proof:?}"
        );
        net.advance().expect("to 06:10");
        net.fire(None).expect("fires").expect("Stir");
        net.advance().expect("to 06:30");
        let open = net.fire(None).expect("fires").expect("Open");
        let rows = local_rows(&net, Selection::Transition(TransitionId::new(3)));
        let reserved = format!("reserved: firing {}, 0.0 s, due 06:30", open.id().get());
        assert!(rows.contains(&reserved), "{reserved}: {rows:?}");
    }

    /// A heartbeat is said by its four counts and the firing that has run
    /// longest, with its net when that is a net inside, its time counted
    /// from its launch.
    #[test]
    fn a_heartbeat_is_said_by_its_counts_and_its_longest_firing() {
        let beat = crate::remote::Heartbeat::of(
            (2, 3, 1),
            1,
            Some(
                serde_json::from_value(serde_json::json!({
                    "firing": 7, "transition": "Sort", "launched_at": "2026-12-08T10:00:00.000Z",
                    "path": [{"place": "Depot", "token": "17", "net": "cabin"}], "nested_id": "3"
                }))
                .expect("a longest firing"),
            ),
            42,
        );
        let now = crate::clock::parse("2026-12-08T10:00:12.000Z").expect("a time");
        assert_eq!(
            heartbeat_rows(&beat, now),
            [
                "reserved: 2, in flight: 3, between tries: 1, abandoned: 1",
                "longest: firing 7 of Sort in Depot/#17/cabin, 12 s"
            ]
        );
        let idle = crate::remote::Heartbeat::of((0, 0, 0), 0, None, 42);
        assert_eq!(
            heartbeat_rows(&idle, now),
            ["reserved: 0, in flight: 0, between tries: 0, abandoned: 0"]
        );
    }

    /// A transition that waits for its launch says so, and lists its
    /// firings reserved, each by its id with how long it has been reserved,
    /// counted from its reservation, as its firings in flight are listed;
    /// every transition says its four counts in place of the times it
    /// fired, in process and over the wire.
    #[test]
    fn a_transition_says_its_reservations_with_their_time_and_its_four_counts() {
        use petritype::control::Value;
        use petritype::{Launch, Lent, NetBuilder, TakeArc};

        use crate::remote::testing::{city, live_on};

        let mut b = NetBuilder::new();
        let inbox = b.place::<u32>("Inbox");
        b.seed(inbox, [1, 2, 3]);
        let approve = b
            .transition(
                "Approve",
                (TakeArc::new(inbox).named("job"),),
                (),
                |_: Lent<u32>| {},
            )
            .auto_concurrency(3)
            .waits_for_launch()
            .id();
        let work = b
            .transition(
                "Work",
                (TakeArc::new(inbox).named("job"),),
                (),
                |_: Lent<u32>| {},
            )
            .id();
        let mut net = b.build().expect("the net builds");
        let rows = local_rows(&net, Selection::Transition(approve));
        assert!(rows.contains(&WAITS_FOR_LAUNCH_ROW.into()), "{rows:?}");
        assert!(rows.contains(&"reserved: no".into()), "{rows:?}");
        let first = net.fire(approve).expect("reserves").expect("named");
        let second = net.fire(approve).expect("reserves").expect("named");
        net.launch_with(first.id(), Value::None, Launch::WAIT)
            .expect("launched");
        let rows = local_rows(&net, Selection::Transition(approve));
        let reserved = format!("reserved: firing {}, ", second.id().get());
        assert!(
            rows.iter()
                .any(|row| row.starts_with(&reserved) && row.ends_with(" s")),
            "{rows:?}"
        );
        assert!(rows.contains(&"in flight: no".into()), "{rows:?}");
        assert!(
            rows.contains(&"firings: 2 reserved, 1 launched, 1 landed, 0 failed".into()),
            "{rows:?}"
        );
        assert!(
            !rows.iter().any(|row| row.starts_with("times fired")),
            "{rows:?}"
        );
        let rows = local_rows(&net, Selection::Transition(work));
        assert!(
            !rows
                .iter()
                .any(|row| row.starts_with("waits for its launch") || row.starts_with("reserved")),
            "Work does not wait: {rows:?}"
        );
        assert!(
            rows.contains(&"firings: 0 reserved, 0 launched, 0 landed, 0 failed".into()),
            "{rows:?}"
        );

        // Over the wire, as the state lists them and counts them.
        let mut state = city(2);
        state["topology"]["transitions"][0]["waits_for_launch"] = serde_json::json!(true);
        state["transitions"]["Board Depot"]["reserved"] = serde_json::json!([
            {"firing": 4, "reserved_at": "2026-12-08T10:00:00.000Z", "tokens": []}
        ]);
        state["transitions"]["Board Depot"]["counts"] =
            serde_json::json!({"reserved": 5, "launched": 4, "landed": 3, "failed": 1});
        let (remote, _handle) = live_on(state);
        let view = NetView::of_remote(&remote);
        let board = TransitionId::new(0);
        let now = crate::clock::parse("2026-12-08T10:00:03.200Z").expect("a time");
        assert_eq!(
            reserved_text(&view, board, now).as_deref(),
            Some("reserved: firing 4, 3.2 s")
        );
        let rows = rows_of(&view, Selection::Transition(board));
        assert!(rows.contains(&WAITS_FOR_LAUNCH_ROW.into()), "{rows:?}");
        assert!(
            rows.contains(&"firings: 5 reserved, 4 launched, 3 landed, 1 failed".into()),
            "{rows:?}"
        );
    }

    /// A transition drawn with a firing reserved says so as its state, and
    /// offers Launch under its reservations, which launches the oldest of
    /// them with no value, in the net in process; a read-only view sends
    /// nothing. With nothing reserved there is no Launch, and a launch the
    /// net refuses is said in the library's words, with the protocol's code.
    #[test]
    fn launch_in_the_inspector_launches_the_oldest_reservation_and_a_read_only_view_sends_nothing()
    {
        use std::time::Duration;

        use bevy::ecs::system::RunSystemOnce;
        use petritype::{Lent, NetBuilder, TakeArc};

        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::Pace;
        use crate::thumbnail::{ThumbnailPlugin, ThumbnailSystems};

        let mut b = NetBuilder::new();
        let inbox = b.place::<u32>("Inbox");
        let done = b.place::<u32>("Done");
        b.seed(inbox, [1, 2]);
        let approve = b
            .transition(
                "Approve",
                (TakeArc::new(inbox).named("job"),),
                (done.named("done").passing_on("job"),),
                |job: Lent<u32>| (job.pass_on(),),
            )
            .auto_concurrency(2)
            .waits_for_launch()
            .id();
        let mut net = b.build().expect("the net builds");
        let first = net.fire(approve).expect("reserves").expect("named");
        let second = net.fire(approve).expect("reserves").expect("named");
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins((MirrorPlugin, ThumbnailPlugin))
            .insert_resource(NetRes(net))
            .insert_resource(Executor::Blocking)
            .insert_resource(ViewMode::ReadOnly)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            })
            .init_resource::<Theme>()
            .init_resource::<ViewerLog>()
            .add_systems(
                Update,
                (press_launch_buttons, refresh_panel.after(ThumbnailSystems)),
            );
        app.world_mut().spawn((InspectorRoot, Node::default()));
        app.insert_resource(Inspector { open: true });
        *app.world_mut().resource_mut::<Selection>() = Selection::Transition(approve);
        app.update();
        app.update();
        let rows = drawn_rows(&mut app);
        assert!(
            rows.contains(&format!("state: {}", crate::controls::RESERVED_LINE)),
            "{rows:?}"
        );
        let reserved = |app: &App| {
            app.world()
                .resource::<NetRes>()
                .0
                .firings_reserved()
                .into_iter()
                .map(|each| each.firing)
                .collect::<Vec<_>>()
        };
        let press = |app: &mut App| {
            let mut buttons = app
                .world_mut()
                .query_filtered::<&mut Interaction, With<LaunchButton>>();
            let mut pressed = 0;
            for mut interaction in buttons.iter_mut(app.world_mut()) {
                *interaction = Interaction::None;
                *interaction = Interaction::Pressed;
                pressed += 1;
            }
            app.update();
            app.update();
            pressed
        };
        let buttons = |app: &mut App| {
            app.world_mut()
                .query::<&LaunchButton>()
                .iter(app.world())
                .copied()
                .collect::<Vec<_>>()
        };
        assert_eq!(buttons(&mut app), [LaunchButton(None, approve)]);

        assert_eq!(press(&mut app), 1);
        assert_eq!(
            reserved(&app),
            [first.id(), second.id()],
            "read-only: nothing sent"
        );

        app.insert_resource(ViewMode::Interactive);
        assert_eq!(press(&mut app), 1);
        assert_eq!(reserved(&app), [second.id()], "the oldest launched");
        assert_eq!(app.world().resource::<NetRes>().0.count(done.id()), 1);
        assert_eq!(press(&mut app), 1);
        assert!(reserved(&app).is_empty());
        app.update();
        assert!(buttons(&mut app).is_empty(), "nothing reserved, no Launch");
        assert!(drawn_rows(&mut app).contains(&"reserved: no".into()));

        let refused = app
            .world_mut()
            .run_system_once(move |mut net: NetEvents| net.launch(None, approve))
            .expect("the system runs")
            .expect("refused");
        assert_eq!(refused.code, "not_reserved");
        assert!(
            refused.message.contains("transition \"Approve\"")
                && refused.message.contains("has no firing reserved"),
            "{}",
            refused.message
        );
    }

    /// The inspector's launch reaches a net inside as the program does: in
    /// process through the scopes to the net an inner view shows, refused
    /// `held_by_firing` while a firing holds that net's token; over the
    /// wire as `launch {transition}` with the view's nested id, a refusal
    /// handed over with the net's code and words, and nothing sent in a
    /// read-only view.
    #[test]
    fn a_launch_reaches_a_net_inside_through_its_view_in_process_and_over_the_wire() {
        use bevy::ecs::system::RunSystemOnce;
        use petritype::{Lent, Net, NetBuilder, TakeArc};

        use crate::local_views::LocalViews;
        use crate::mirror::NetRes;
        use crate::remote::testing::{CABIN, answer, cabin, live_city};

        let mut inner = NetBuilder::new();
        let todo = inner.place::<u32>("Todo");
        let done = inner.place::<u32>("Done");
        inner.seed(todo, [1]);
        let approve = inner
            .transition(
                "Approve",
                (TakeArc::new(todo).named("job"),),
                (done.named("done").passing_on("job"),),
                |job: Lent<u32>| (job.pass_on(),),
            )
            .waits_for_launch()
            .id();
        let mut b = NetBuilder::new();
        b.exposed();
        let desk = b.place_nested::<Net>("Desk");
        let shipped = b.place_nested::<Net>("Shipped");
        b.seed(desk, [inner.build().expect("the inner net builds")]);
        b.stepping(desk, petritype::Stepping::Passive);
        let ship = b
            .transition(
                "Ship",
                (TakeArc::new(desk).named("net"),),
                (shipped.named("shipped").passing_on("net"),),
                |net: Lent<Net>| (net.pass_on(),),
            )
            .waits_for_launch()
            .id();
        let mut net = b.build().expect("the net builds");
        let token = net.tokens(desk.id()).next().expect("the desk's net").0;
        net.nested_scope(desk.id(), token, |nets| nets[0].1.fire(approve))
            .expect("the desk's net")
            .expect("Approve reserves")
            .expect("named");
        let mut views = LocalViews::default();
        let view = views.open(&net, None, desk.id(), token, 0).expect("opens");
        let mut world = World::new();
        world.insert_resource(NetRes(net));
        world.insert_resource(views);
        world.insert_resource(Executor::Blocking);
        let launch = move |world: &mut World| {
            world
                .run_system_once(move |mut net: NetEvents| net.launch(Some(view), approve))
                .expect("the system runs")
        };
        assert_eq!(launch(&mut world), None, "launched inside");
        let inside = |world: &World| {
            let net = &world.resource::<NetRes>().0;
            let token = net.tokens(desk.id()).next()?.0;
            let nets = net.nested(desk.id(), token)?;
            Some((
                nets[0].1.firings_reserved().len(),
                nets[0].1.count(done.id()),
            ))
        };
        assert_eq!(inside(&world), Some((0, 1)), "landed inside");
        world
            .resource_mut::<NetRes>()
            .0
            .fire(ship)
            .expect("Ship reserves")
            .expect("named");
        let refused = launch(&mut world).expect("refused");
        assert_eq!(refused.code, "held_by_firing", "{}", refused.message);

        // Over the wire: the loaded net's transition by name, and a net
        // inside by its nested id.
        let (mut remote, handle) = live_city(2);
        let view = remote
            .open_inner(PlaceId::new(0), TokenId::new(1))
            .expect("the cabin opens");
        answer(&handle, cabin(1));
        remote.pump();
        handle.take_sent();
        let mut world = World::new();
        world.insert_resource(remote);
        let launch = |world: &mut World, within: Option<InnerViewId>| {
            world
                .run_system_once(move |mut net: NetEvents| net.launch(within, TransitionId::new(0)))
                .expect("the system runs")
        };
        assert_eq!(launch(&mut world, None), None);
        assert_eq!(launch(&mut world, Some(view)), None);
        let sent: Vec<(String, serde_json::Value)> = handle
            .sent_requests()
            .into_iter()
            .map(|(_, method, params)| (method, params))
            .collect();
        assert_eq!(
            sent,
            [
                (
                    "launch".to_string(),
                    serde_json::json!({"transition": "Board Depot"})
                ),
                (
                    "launch".to_string(),
                    serde_json::json!({"transition": "Sit", "nested_id": CABIN})
                )
            ]
        );
        let (id, _, _) = handle.sent_requests().pop().expect("the second launch");
        let words = "launching 'Sit' is refused: transition 'Sit' of net 'Cabin' (nested_id 7) \
                     does not wait for its launch; its firings launch as they are chosen";
        handle.push(
            serde_json::json!({"id": id, "error": {"code": "not_reserved", "message": words}})
                .to_string(),
        );
        world.resource_mut::<RemoteNet>().pump();
        let refusals = world
            .run_system_once(|mut net: NetEvents| net.launch_refusals())
            .expect("the system runs");
        assert_eq!(
            refusals
                .iter()
                .map(|refused| (refused.code.as_str(), refused.message.as_str()))
                .collect::<Vec<_>>(),
            [("not_reserved", words)]
        );
        // One launched, with a key that failed after it: the key, from the
        // answer's fields.
        let (first, _, _) = handle.sent_requests().remove(0);
        let data = serde_json::json!({"key": "aboard", "place": "Depot", "token": "1"});
        let error = serde_json::json!({"code": "key_failed", "message": "no one", "data": data});
        handle.push(serde_json::json!({"id": first, "error": error}).to_string());
        world.resource_mut::<RemoteNet>().pump();
        let failed = world
            .run_system_once(|mut net: NetEvents| net.launch_refusals())
            .expect("the system runs");
        let line = failed[0].line.as_ref().map(crate::marked::Marked::text);
        assert_eq!(
            line.as_deref(),
            Some("key aboard of token 1 at Depot failed")
        );
        handle.take_sent();
        world.insert_resource(ViewMode::ReadOnly);
        world
            .run_system_once(crate::remote::pump)
            .expect("the pump runs");
        let refused = launch(&mut world, None).expect("not sent");
        assert!(refused.message.contains("read-only"), "{}", refused.message);
        assert!(handle.sent_requests().is_empty(), "nothing sent");
    }

    fn local_rows(net: &petritype::Net, selection: Selection) -> Vec<String> {
        let rows = panel_rows(
            &NetView::of_local(net),
            selection,
            &FiringStats::default(),
            (None, None),
            RunMode::Idle,
            Executor::Threads,
            &TokenFilter::default(),
            None,
            None,
            0,
        );
        texts(&rows).into_iter().map(str::to_string).collect()
    }

    /// A transition's priority as the net in process gives it, asked of its
    /// binding: a number as it is; nothing for a transition with no
    /// binding; and an infinity and a `NaN`, which are not finite numbers
    /// and no choice can rank, each with what it does to a step.
    #[test]
    fn a_priority_that_is_not_a_finite_number_says_that_a_step_by_priority_fails() {
        use petritype::{Lent, NetBuilder, Priority, TakeArc};
        let mut b = NetBuilder::new();
        let inbox = b.place::<u32>("Inbox");
        let empty = b.place::<u32>("Empty");
        let out = b.place::<u32>("Out");
        b.seed(inbox, [7]);
        let take = |from| (TakeArc::new(from).named("n"),);
        let pass = |n: Lent<u32>| (n.pass_on(),);
        b.transition(
            "Two",
            take(inbox),
            (out.named("out").passing_on("n"),),
            pass,
        )
        .priority(Priority::function("two", ("n",), |n: &u32| {
            f64::from(*n) - 5.0
        }));
        b.transition(
            "Top",
            take(inbox),
            (out.named("out").passing_on("n"),),
            pass,
        )
        .priority(Priority::function("top", ("n",), |_: &u32| f64::INFINITY));
        b.transition(
            "Odd",
            take(inbox),
            (out.named("out").passing_on("n"),),
            pass,
        )
        .priority(Priority::function("odd", ("n",), |_: &u32| f64::NAN));
        b.transition(
            "Idle",
            take(empty),
            (out.named("out").passing_on("n"),),
            pass,
        )
        .priority(3.0);
        let net = b.build().expect("the net builds");
        let priority = |k: u32| {
            local_rows(&net, Selection::Transition(TransitionId::new(k)))
                .into_iter()
                .find(|row| row.starts_with("priority: "))
        };
        assert_eq!(priority(0).as_deref(), Some("priority: 2"), "of token 7");
        assert_eq!(
            priority(1).as_deref(),
            Some(
                "priority: infinite, which is not a finite number: a step by priority fails \
                 while it is enabled"
            )
        );
        assert_eq!(
            priority(2).as_deref(),
            Some(
                "priority: NaN, which ranks nowhere: a step by priority fails while it is enabled"
            )
        );
        assert_eq!(priority(3), None, "Empty is empty: no binding, no priority");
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
