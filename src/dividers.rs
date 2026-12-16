//! The lines between the canvas, the side panel and the inspector, which a
//! drag moves to set the panels' widths.
//!
//! Bevy UI, so this needs `DefaultPlugins`; it is added by
//! [`RenderPlugin`](crate::RenderPlugin). [`PanelWidths`] holds the widths
//! the side panel and the inspector are set to, for the session: a fold
//! and an unfold keep them. Each panel is drawn at its width where the
//! window has room for it beside [`LEAST_CANVAS_WIDTH`] of canvas, and
//! narrower where it has not, the side panel first, neither below its own
//! least width ([`LEAST_SIDE_PANEL_WIDTH`], [`LEAST_INSPECTOR_WIDTH`]). The
//! canvas has the rest, so a window made wider or narrower moves the
//! canvas's edge and leaves the panels as they are while there is room.
//! Everything placed from the canvas's edges reads them the one way, from
//! the camera's `Edges`: the canvas's fit, the side panel's frame and
//! viewport, the inspector, the history player, the thumbnail stack with
//! the settings window, the key sheet and the history's frame.
//!
//! Two lines stand under the bar: one at the side panel's left edge while
//! it is unfolded, and one at the inspector's left edge while it is open,
//! between it and the side panel, or the canvas with the panel folded. Each
//! is a node [`GRAB_WIDTH`] wide over the edge, above the panels, which
//! carries `Interaction` and blocks the pointer: the canvas's camera
//! neither pans nor clicks under it, and the panes leave it alone, so a
//! press on a line reaches nothing else. Over a line, and while it is
//! dragged, the edge is lit in the theme's active colour and the pointer
//! takes the shape for resizing a column.
//!
//! A press on a line and a drag moves it with the pointer, the views on
//! both sides following each frame. The line at the side panel sets the
//! side panel's width, the canvas taking up the difference. The line at
//! the inspector sets the inspector's width, and the side panel left of it
//! takes up the difference while it is unfolded, so that its other edge
//! stays where it is; with the panel folded the canvas does. A line stops
//! where a view on either side of it would go below its least width. A
//! double-click on a line, a second press within
//! [`DOUBLE_CLICK`](crate::DOUBLE_CLICK) of a press and release that moved
//! less than [`CLICK_SLOP`](crate::CLICK_SLOP), puts it back where it
//! stands by default.

use std::time::Duration;

use bevy::prelude::*;
use bevy::ui::{FocusPolicy, UiSystems};
use bevy::window::{CursorIcon, PrimaryWindow, SystemCursorIcon};

use crate::camera::{CLICK_SLOP, CanvasEdges, Edges, INSPECTOR_WIDTH};
use crate::controls::BAR_HEIGHT;
use crate::filter::FilterBar;
use crate::inner_views::SidePanel;
use crate::mirror::MirrorSystems;
use crate::pane_render::SIDE_PANEL_WIDTH;
use crate::player::CLOSED_WIDTH;
use crate::selection::{DOUBLE_CLICK, Inspector};
use crate::theme::Theme;
use crate::thumbnail_panel::MARGIN;

/// The canvas's least width, in logical pixels: room for the closed
/// history player and the margin each side of it, 120 pixels, so that the
/// way into the history stays whole. A wider player is cut at the canvas's
/// edge, as on any narrow canvas.
pub const LEAST_CANVAS_WIDTH: f32 = CLOSED_WIDTH + 2.0 * MARGIN;
/// The side panel's least width, in logical pixels: room for its drawing
/// to be read and for the first words of its status line.
pub const LEAST_SIDE_PANEL_WIDTH: f32 = 200.0;
/// The inspector's least width, in logical pixels: room for a net's
/// Descend, Window and Panel buttons side by side, some 186 pixels at the
/// bundled font's 12, and the panel's padding round them.
pub const LEAST_INSPECTOR_WIDTH: f32 = 220.0;
/// How wide a line takes the pointer, in logical pixels, centred on the
/// edge it stands on.
const GRAB_WIDTH: f32 = 8.0;
/// How wide a line is drawn while it is lit, in logical pixels: from the
/// edge rightwards, over the side panel's border or the inspector's first
/// pixels, since the side panel's drawing is rendered over the UI left of
/// the inspector.
const LINE_WIDTH: f32 = 2.0;

/// The widths the side panel and the inspector are set to, in logical
/// pixels: [`SIDE_PANEL_WIDTH`](crate::SIDE_PANEL_WIDTH) and
/// [`INSPECTOR_WIDTH`](crate::INSPECTOR_WIDTH) at first, and wherever the
/// lines beside them are dragged to since.
///
/// They hold for the session, through a fold and an unfold. Each panel is
/// drawn at its width where the window has room for it beside
/// [`LEAST_CANVAS_WIDTH`] of canvas, and narrower where it has not, the
/// side panel first, neither below its own least width; the canvas has the
/// rest. Insert one before the app runs to start the panels at other
/// widths. Kept by [`RenderPlugin`](crate::RenderPlugin).
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct PanelWidths {
    /// The side panel's width while it is unfolded.
    pub side: f32,
    /// The inspector's width while it is open.
    pub inspector: f32,
}

impl Default for PanelWidths {
    fn default() -> Self {
        Self {
            side: SIDE_PANEL_WIDTH,
            inspector: INSPECTOR_WIDTH,
        }
    }
}

impl PanelWidths {
    /// The widths the panels are drawn at in `room`, the window's width
    /// less the filter bar's while it is open, with the inspector and the
    /// side panel open or not: as set while the canvas keeps
    /// [`LEAST_CANVAS_WIDTH`], and where it would not, the side panel
    /// narrower first, then the inspector, neither below its least width.
    /// A folded side panel's width is the one it would unfold at beside
    /// the inspector as it is, and a closed inspector's the one it would
    /// open at beside the side panel as it is.
    pub(crate) fn fitted(self, room: f32, inspector_open: bool, side_open: bool) -> PanelWidths {
        let spare = room - LEAST_CANVAS_WIDTH;
        let inspector = self.inspector.max(LEAST_INSPECTOR_WIDTH);
        let beside = if inspector_open { inspector } else { 0.0 };
        let side = self.side.min(spare - beside).max(LEAST_SIDE_PANEL_WIDTH);
        let beside = if side_open { side } else { 0.0 };
        let inspector = inspector.min(spare - beside).max(LEAST_INSPECTOR_WIDTH);
        PanelWidths { side, inspector }
    }

    /// These widths with `line` moved to `x`, in logical pixels from the
    /// window's left edge, in a window `window` wide whose panels are drawn
    /// as `edges` says: the line at the side panel sets the side panel's
    /// width, and the line at the inspector the inspector's, the side panel
    /// taking up the difference while it is unfolded. The line stops where
    /// a view on either side would go below its least width. A width the
    /// move leaves as it is drawn is left as it is set, so that a line held
    /// still never takes the width the window squeezed a panel to for the
    /// width it is set to.
    pub(crate) fn dragged(self, line: Divider, x: f32, window: f32, edges: Edges) -> PanelWidths {
        let mut widths = self;
        match line {
            Divider::SidePanel => {
                // Its right edge stays, by the inspector or the window's.
                let right = window - edges.side_right();
                let most = right - edges.left - LEAST_CANVAS_WIDTH;
                let side = (right - x).min(most).max(LEAST_SIDE_PANEL_WIDTH);
                if moved(side, edges.side) {
                    widths.side = side;
                }
            }
            Divider::Inspector => {
                // The side panel's left edge stays while it is unfolded;
                // otherwise the canvas keeps its least width.
                let both = edges.side + edges.inspector;
                let most = if edges.side_open {
                    both - LEAST_SIDE_PANEL_WIDTH
                } else {
                    window - edges.left - LEAST_CANVAS_WIDTH
                };
                let inspector = (window - x).min(most).max(LEAST_INSPECTOR_WIDTH);
                if moved(inspector, edges.inspector) {
                    widths.inspector = inspector;
                    if edges.side_open {
                        widths.side = (both - inspector).max(LEAST_SIDE_PANEL_WIDTH);
                    }
                }
            }
        }
        widths
    }

    /// These widths with `line` put back where it stands by default, in a
    /// window `window` wide whose panels are drawn as `edges` says: the
    /// line at the side panel gives the side panel
    /// [`SIDE_PANEL_WIDTH`](crate::SIDE_PANEL_WIDTH) again, and the line at
    /// the inspector goes to [`INSPECTOR_WIDTH`](crate::INSPECTOR_WIDTH)
    /// from the window's right edge, as a drag there would take it with
    /// the side panel unfolded, and gives the inspector its width again
    /// with the panel folded. A width set back is drawn narrower where the
    /// window leaves less room, as any is.
    pub(crate) fn reset(self, line: Divider, window: f32, edges: Edges) -> PanelWidths {
        match line {
            Divider::SidePanel => PanelWidths {
                side: SIDE_PANEL_WIDTH,
                ..self
            },
            Divider::Inspector if edges.side_open => {
                self.dragged(line, window - INSPECTOR_WIDTH, window, edges)
            }
            Divider::Inspector => PanelWidths {
                inspector: INSPECTOR_WIDTH,
                ..self
            },
        }
    }
}

/// Whether a width moved from `before` to `after`, by more than the
/// rounding of the sums it came through.
fn moved(after: f32, before: f32) -> bool {
    (after - before).abs() > 1e-3
}

/// One of the two lines, by the panel whose left edge it stands on.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Divider {
    /// At the side panel's left edge, between it and the canvas, while it
    /// is unfolded.
    SidePanel,
    /// At the inspector's left edge, between it and the side panel or the
    /// canvas, while it is open.
    Inspector,
}

impl Divider {
    /// Whether the line is on screen: its panel is open.
    fn shown(self, edges: Edges) -> bool {
        match self {
            Divider::SidePanel => edges.side_open,
            Divider::Inspector => edges.inspector_open,
        }
    }

    /// How far the line stands in from the window's right edge, in logical
    /// pixels.
    fn inset(self, edges: Edges) -> f32 {
        match self {
            Divider::SidePanel => edges.side_right() + edges.side,
            Divider::Inspector => edges.inspector,
        }
    }
}

/// The part of a line drawn lit, from the edge rightwards.
#[derive(Component, Debug)]
struct LitLine;

/// A press on a line, until its release.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Held {
    /// The line pressed.
    line: Divider,
    /// Where the press was.
    start: Vec2,
    /// How far right of the line the press was: the line stays that far
    /// left of the pointer as it moves.
    grab: f32,
    /// Whether the pointer has moved more than [`CLICK_SLOP`] since the
    /// press, which makes it a drag rather than a click.
    dragged: bool,
}

/// What the pointer is doing with the lines: whether it is over one, the
/// press that holds one, and the last click on one, for a double-click.
/// Kept by [`DividerPlugin`] in `PreUpdate`, before the canvas's camera and
/// the panes read where the pointer is, so that while it is over a line or
/// holds one they leave it alone.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct DividerDrag {
    /// Over a line on screen, as Bevy UI's `Interaction` on it says.
    over: bool,
    /// The press that holds a line, until its release.
    held: Option<Held>,
    /// The line last clicked, and when the click ended.
    clicked: Option<(Divider, Duration)>,
}

impl DividerDrag {
    /// Whether the pointer is the lines': over one, or holding one.
    pub(crate) fn takes_pointer(&self) -> bool {
        self.over || self.held.is_some()
    }
}

/// The lines and their drag. Added by
/// [`RenderPlugin`](crate::RenderPlugin).
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct DividerPlugin;

impl Plugin for DividerPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PanelWidths>()
            .init_resource::<DividerDrag>()
            .add_systems(Startup, spawn_dividers)
            // Once Bevy UI has said what the pointer is over, and before the
            // canvas's camera and the panes read where it is and anything is
            // placed from the widths, so that every view follows the line in
            // the frame it moves.
            .add_systems(PreUpdate, drag_dividers.after(UiSystems::Focus))
            .add_systems(
                Update,
                (place_dividers, point_at_dividers).after(MirrorSystems::Refresh),
            );
    }
}

/// Spawns the two lines, not displayed, each with its lit part.
pub(crate) fn spawn_dividers(mut commands: Commands) {
    for (line, name) in [
        (Divider::SidePanel, "petritype side panel line"),
        (Divider::Inspector, "petritype inspector line"),
    ] {
        commands
            .spawn((
                line,
                Node {
                    position_type: PositionType::Absolute,
                    top: Val::Px(BAR_HEIGHT),
                    bottom: Val::Px(0.0),
                    right: Val::Px(0.0),
                    width: Val::Px(GRAB_WIDTH),
                    display: Display::None,
                    ..default()
                },
                // So that the pointer over a line is known to be over UI,
                // and no press on it falls through to the canvas, a pane
                // or a panel.
                Interaction::None,
                FocusPolicy::Block,
                // Above the panels and the canvas's corners, under the
                // history's frame, the speed control, the key sheet and the
                // tooltip.
                GlobalZIndex(8),
                Name::new(name),
            ))
            .with_children(|grab| {
                grab.spawn((
                    LitLine,
                    Node {
                        position_type: PositionType::Absolute,
                        top: Val::Px(0.0),
                        bottom: Val::Px(0.0),
                        left: Val::Px(GRAB_WIDTH / 2.0),
                        width: Val::Px(LINE_WIDTH),
                        ..default()
                    },
                    BackgroundColor(Color::NONE),
                    // The pointer over it is over its line, which takes it.
                    FocusPolicy::Pass,
                    Pickable::IGNORE,
                ));
            });
    }
}

/// Moves the lines with the pointer: a press on a line on screen holds it,
/// and while the left button is down the line follows the pointer by
/// [`PanelWidths::dragged`], keeping the distance the press was from it. A
/// press and release that moved less than [`CLICK_SLOP`] is a click, and a
/// second press on the same line within [`DOUBLE_CLICK`] of it puts the
/// line back ([`PanelWidths::reset`]). A line whose panel closes lets go.
#[allow(clippy::too_many_arguments)]
fn drag_dividers(
    buttons: Res<ButtonInput<MouseButton>>,
    time: Res<Time>,
    inspector: Option<Res<Inspector>>,
    side: Option<Res<SidePanel>>,
    filter_bar: Option<Res<FilterBar>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    lines: Query<(&Divider, &Interaction)>,
    mut widths: ResMut<PanelWidths>,
    mut drag: ResMut<DividerDrag>,
) {
    let Ok(window) = windows.single() else {
        drag.set_if_neq(DividerDrag::default());
        return;
    };
    let width = window.width();
    // As `CanvasEdges` reads them, which cannot be had beside the widths
    // this writes.
    let edges = Edges::new(
        *widths,
        Some(width),
        filter_bar.is_some_and(|bar| bar.open),
        inspector.is_some_and(|inspector| inspector.open),
        side.is_some_and(|side| side.open),
    );
    let over = lines
        .iter()
        .find(|(line, interaction)| line.shown(edges) && **interaction != Interaction::None)
        .map(|(line, _)| *line);
    let mut now = *drag;
    now.over = over.is_some();
    if now.held.is_some_and(|held| !held.line.shown(edges)) {
        now.held = None;
    }
    let cursor = window.cursor_position();
    let at = time.elapsed();
    if buttons.just_pressed(MouseButton::Left)
        && now.held.is_none()
        && let (Some(line), Some(pointer)) = (over, cursor)
    {
        let double = now.clicked.is_some_and(|(before, when)| {
            before == line && at.saturating_sub(when) <= DOUBLE_CLICK
        });
        if double {
            now.clicked = None;
            widths.set_if_neq(widths.reset(line, width, edges));
        } else {
            now.held = Some(Held {
                line,
                start: pointer,
                grab: pointer.x - (width - line.inset(edges)),
                dragged: false,
            });
        }
    }
    if let Some(mut held) = now.held {
        if let Some(pointer) = cursor {
            if pointer.distance(held.start) > CLICK_SLOP {
                held.dragged = true;
            }
            widths.set_if_neq(widths.dragged(held.line, pointer.x - held.grab, width, edges));
        }
        if buttons.pressed(MouseButton::Left) {
            now.held = Some(held);
        } else {
            now.held = None;
            now.clicked = (!held.dragged).then_some((held.line, at));
        }
    }
    drag.set_if_neq(now);
}

/// Keeps each line on its edge, displayed while its panel is open, and lit
/// in the theme's active colour while the pointer is over it or holds it,
/// and no other line is held. A line not displayed is not under the
/// pointer.
fn place_dividers(
    edges: CanvasEdges,
    drag: Res<DividerDrag>,
    theme: Res<Theme>,
    mut lines: Query<(&Divider, &mut Node, &mut Interaction, &Children)>,
    mut lit: Query<&mut BackgroundColor, With<LitLine>>,
) {
    let edges = edges.get();
    let held = drag.held.map(|held| held.line);
    let active = theme.palette().button_active;
    for (line, mut node, mut interaction, children) in &mut lines {
        let shown = line.shown(edges);
        let display = if shown { Display::Flex } else { Display::None };
        if node.display != display {
            node.display = display;
        }
        let right = Val::Px(line.inset(edges) - GRAB_WIDTH / 2.0);
        if node.right != right {
            node.right = right;
        }
        if !shown {
            interaction.set_if_neq(Interaction::None);
        }
        let lit_now = shown
            && match held {
                Some(held) => held == *line,
                None => *interaction != Interaction::None,
            };
        let colour = if lit_now { active } else { Color::NONE };
        for &child in children {
            if let Ok(mut background) = lit.get_mut(child)
                && background.0 != colour
            {
                background.0 = colour;
            }
        }
    }
}

/// Gives the pointer the shape for resizing a column while it is over a
/// line or holds one, and the default shape again once it leaves, if it
/// gave it that shape.
fn point_at_dividers(
    mut commands: Commands,
    drag: Res<DividerDrag>,
    windows: Query<(Entity, Option<&CursorIcon>), With<PrimaryWindow>>,
    mut shaped: Local<bool>,
) {
    let Ok((window, icon)) = windows.single() else {
        return;
    };
    let resize = CursorIcon::from(SystemCursorIcon::ColResize);
    if drag.takes_pointer() {
        if icon != Some(&resize) {
            commands.entity(window).insert(resize);
        }
        *shaped = true;
    } else if std::mem::take(&mut *shaped) {
        commands.entity(window).insert(CursorIcon::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The edges of a window `window` wide, the filter bar closed.
    fn edges(widths: PanelWidths, window: f32, inspector: bool, side: bool) -> Edges {
        Edges::new(widths, Some(window), false, inspector, side)
    }

    #[test]
    fn the_least_widths_are_the_closed_player_with_its_margins_and_room_for_the_panels_contents() {
        assert_eq!(LEAST_CANVAS_WIDTH, 120.0);
        // The inspector's three buttons at 7.2 pixels a character, 8 of
        // padding each and 4 between, and the panel's 12 each side.
        let buttons: f32 = ["Descend", "Window", "Panel"]
            .iter()
            .map(|label| label.len() as f32 * 7.2 + 16.0)
            .sum::<f32>()
            + 2.0 * 4.0;
        assert!(buttons + 24.0 <= LEAST_INSPECTOR_WIDTH, "{buttons}");
        for (least, default) in [
            (LEAST_SIDE_PANEL_WIDTH, SIDE_PANEL_WIDTH),
            (LEAST_INSPECTOR_WIDTH, INSPECTOR_WIDTH),
        ] {
            assert!(least < default);
        }
    }

    #[test]
    fn the_panels_keep_their_widths_where_the_window_has_room_and_the_side_panel_gives_way_first() {
        let set = PanelWidths::default();
        let drawn = |room: f32| set.fitted(room, true, true);
        // Room for both and the canvas's least: as set.
        assert_eq!(drawn(1280.0), set);
        assert_eq!(drawn(840.0), set, "exactly room for both and 120");
        assert_eq!(drawn(f32::INFINITY), set, "no window");
        // Less: the side panel first, down to its least, then the inspector.
        assert_eq!(
            drawn(800.0),
            PanelWidths {
                side: 380.0,
                inspector: 300.0
            }
        );
        assert_eq!(
            drawn(620.0),
            PanelWidths {
                side: 200.0,
                inspector: 300.0
            }
        );
        assert_eq!(
            drawn(560.0),
            PanelWidths {
                side: 200.0,
                inspector: 240.0
            }
        );
        // Too little for every least width: the panels keep theirs and the
        // canvas has what is left.
        assert_eq!(
            drawn(500.0),
            PanelWidths {
                side: LEAST_SIDE_PANEL_WIDTH,
                inspector: LEAST_INSPECTOR_WIDTH
            }
        );
        // A closed panel takes no room from the other, and is as wide as it
        // would open.
        assert_eq!(set.fitted(600.0, true, false).inspector, 300.0);
        assert_eq!(set.fitted(600.0, true, false).side, 200.0);
        assert_eq!(set.fitted(600.0, false, true).side, 420.0);
        assert_eq!(set.fitted(600.0, false, true).inspector, 220.0);
        // Set below a least width, drawn at it.
        let thin = PanelWidths {
            side: 10.0,
            inspector: 10.0,
        };
        assert_eq!(
            thin.fitted(1280.0, true, true),
            PanelWidths {
                side: LEAST_SIDE_PANEL_WIDTH,
                inspector: LEAST_INSPECTOR_WIDTH
            }
        );
    }

    #[test]
    fn a_line_moves_to_the_pointer_the_view_beside_it_taking_up_the_difference_and_stops_at_the_least_widths()
     {
        let set = PanelWidths::default();
        let window = 1280.0;
        let both = edges(set, window, true, true);
        // The side panel's line, at 560: the side panel's right edge stays
        // by the inspector.
        let moved = set.dragged(Divider::SidePanel, 460.0, window, both);
        assert_eq!(
            moved,
            PanelWidths {
                side: 520.0,
                inspector: 300.0
            }
        );
        assert_eq!(
            set.dragged(Divider::SidePanel, 0.0, window, both).side,
            window - 300.0 - LEAST_CANVAS_WIDTH,
            "the canvas keeps its least width"
        );
        assert_eq!(
            set.dragged(Divider::SidePanel, window, window, both).side,
            LEAST_SIDE_PANEL_WIDTH
        );
        // The inspector's line, at 980, beside the side panel: the side
        // panel's left edge stays, at 560.
        assert_eq!(
            set.dragged(Divider::Inspector, 1030.0, window, both),
            PanelWidths {
                side: 470.0,
                inspector: 250.0
            }
        );
        assert_eq!(
            set.dragged(Divider::Inspector, window, window, both),
            PanelWidths {
                side: 720.0 - LEAST_INSPECTOR_WIDTH,
                inspector: LEAST_INSPECTOR_WIDTH
            }
        );
        assert_eq!(
            set.dragged(Divider::Inspector, 0.0, window, both),
            PanelWidths {
                side: LEAST_SIDE_PANEL_WIDTH,
                inspector: 720.0 - LEAST_SIDE_PANEL_WIDTH
            }
        );
        // Beside the canvas, with the side panel folded: the canvas takes
        // up the difference, and keeps its least width.
        let alone = edges(set, window, true, false);
        assert_eq!(
            set.dragged(Divider::Inspector, 880.0, window, alone),
            PanelWidths {
                side: 420.0,
                inspector: 400.0
            }
        );
        assert_eq!(
            set.dragged(Divider::Inspector, 0.0, window, alone)
                .inspector,
            window - LEAST_CANVAS_WIDTH
        );
        // Right of the open filter bar, the canvas starts past it.
        let barred = Edges::new(set, Some(window), true, true, false);
        assert_eq!(
            set.dragged(Divider::Inspector, 0.0, window, barred)
                .inspector,
            window - crate::FILTER_BAR_WIDTH - LEAST_CANVAS_WIDTH
        );
    }

    #[test]
    fn a_line_held_still_leaves_a_width_the_window_squeezed_as_it_is_set() {
        // 800 wide: the side panel is drawn at 380 of its 420.
        let set = PanelWidths::default();
        let squeezed = edges(set, 800.0, true, true);
        assert_eq!(squeezed.side, 380.0);
        let side_line = 800.0 - Divider::SidePanel.inset(squeezed);
        assert_eq!(side_line, 120.0);
        assert_eq!(
            set.dragged(Divider::SidePanel, side_line, 800.0, squeezed),
            set
        );
        let inspector_line = 800.0 - Divider::Inspector.inset(squeezed);
        assert_eq!(
            set.dragged(Divider::Inspector, inspector_line, 800.0, squeezed),
            set
        );
        // Moved, it takes the width it is drawn at, less the move.
        assert_eq!(
            set.dragged(Divider::SidePanel, side_line + 10.0, 800.0, squeezed)
                .side,
            370.0
        );
    }

    #[test]
    fn a_double_click_puts_a_line_back_where_it_stands_by_default() {
        let window = 1280.0;
        let dragged = PanelWidths {
            side: 570.0,
            inspector: 250.0,
        };
        let both = edges(dragged, window, true, true);
        // The side panel's line: the side panel's width again, the canvas
        // taking up the difference.
        assert_eq!(
            dragged.reset(Divider::SidePanel, window, both),
            PanelWidths {
                side: SIDE_PANEL_WIDTH,
                inspector: 250.0
            }
        );
        // The inspector's line, beside the side panel: at 300 from the
        // right again, the side panel's left edge where it was.
        assert_eq!(
            dragged.reset(Divider::Inspector, window, both),
            PanelWidths {
                side: 520.0,
                inspector: INSPECTOR_WIDTH
            }
        );
        // Beside the canvas: the inspector's width again.
        let alone = edges(dragged, window, true, false);
        assert_eq!(
            dragged.reset(Divider::Inspector, window, alone),
            PanelWidths {
                side: 570.0,
                inspector: INSPECTOR_WIDTH
            }
        );
        // On a narrow window the width set back is drawn narrower, and comes
        // back whole with the room.
        let narrow = edges(dragged, 700.0, true, true);
        let reset = dragged.reset(Divider::SidePanel, 700.0, narrow);
        assert_eq!(reset.side, SIDE_PANEL_WIDTH);
        assert_eq!(reset.fitted(700.0, true, true).side, 700.0 - 120.0 - 250.0);
        assert_eq!(reset.fitted(1600.0, true, true).side, SIDE_PANEL_WIDTH);
    }

    mod prop_tests {
        use proptest::prelude::*;

        use super::*;

        #[derive(Debug, Clone, Copy)]
        enum Op {
            Resize(f32),
            ToggleFilter,
            ToggleInspector,
            ToggleSide,
            Drag(Divider, f32),
            Reset(Divider),
        }

        fn divider_strategy() -> impl Strategy<Value = Divider> {
            prop_oneof![Just(Divider::SidePanel), Just(Divider::Inspector)]
        }

        fn op_strategy() -> impl Strategy<Value = Op> {
            prop_oneof![
                (0.0f32..=3000.0).prop_map(Op::Resize),
                Just(Op::ToggleFilter),
                Just(Op::ToggleInspector),
                Just(Op::ToggleSide),
                (divider_strategy(), -200.0f32..=3200.0).prop_map(|(d, x)| Op::Drag(d, x)),
                divider_strategy().prop_map(Op::Reset),
            ]
        }

        proptest! {
            #![proptest_config(crate::prop::config(256))]

            #[test]
            fn fitted_is_monotone_idempotent_and_squeezes_side_panel_first(
                side in 0.0f32..=2000.0,
                inspector in 0.0f32..=2000.0,
                room_a in -100.0f32..=3000.0,
                delta in 0.0f32..=2000.0,
                inspector_open in any::<bool>(),
                side_open in any::<bool>(),
            ) {
                let widths = PanelWidths { side, inspector };
                let room_b = room_a + delta;
                let fa = widths.fitted(room_a, inspector_open, side_open);
                let fb = widths.fitted(room_b, inspector_open, side_open);

                // Minimum widths always hold.
                prop_assert!(fa.side >= LEAST_SIDE_PANEL_WIDTH);
                prop_assert!(fa.inspector >= LEAST_INSPECTOR_WIDTH);
                prop_assert!(fb.side >= LEAST_SIDE_PANEL_WIDTH);
                prop_assert!(fb.inspector >= LEAST_INSPECTOR_WIDTH);

                // Monotonicity in available room.
                prop_assert!(fa.side <= fb.side + 1e-3);
                prop_assert!(fa.inspector <= fb.inspector + 1e-3);

                // Idempotence.
                let fa_again = fa.fitted(room_a, inspector_open, side_open);
                prop_assert!((fa_again.side - fa.side).abs() <= 1e-3);
                prop_assert!((fa_again.inspector - fa.inspector).abs() <= 1e-3);

                // Canvas keeps its least width whenever room is sufficient.
                let min_needed = LEAST_CANVAS_WIDTH
                    + if inspector_open { LEAST_INSPECTOR_WIDTH } else { 0.0 }
                    + if side_open { LEAST_SIDE_PANEL_WIDTH } else { 0.0 };
                let used = if inspector_open { fa.inspector } else { 0.0 }
                    + if side_open { fa.side } else { 0.0 };
                if room_a >= min_needed {
                    prop_assert!(room_a - used >= LEAST_CANVAS_WIDTH - 1e-3);
                }

                // Squeeze priority: when both are open, inspector is never
                // squeezed until the side panel hits its least width.
                if inspector_open && side_open {
                    let wanted_inspector = inspector.max(LEAST_INSPECTOR_WIDTH);
                    if fa.inspector + 1e-3 < wanted_inspector {
                        prop_assert!((fa.side - LEAST_SIDE_PANEL_WIDTH).abs() <= 1e-3);
                    }
                    if fa.side > LEAST_SIDE_PANEL_WIDTH + 1e-3 {
                        prop_assert!((fa.inspector - wanted_inspector).abs() <= 1e-3);
                    }
                }
            }

            #[test]
            fn panel_widths_stateful_sequences_preserve_layout_invariants(
                start_window in 200.0f32..=2500.0,
                start_filter in any::<bool>(),
                start_inspector in any::<bool>(),
                start_side in any::<bool>(),
                ops in prop::collection::vec(op_strategy(), 1..=50),
            ) {
                let mut widths = PanelWidths::default();
                let mut window = start_window;
                let mut filter_open = start_filter;
                let mut inspector_open = start_inspector;
                let mut side_open = start_side;

                for op in ops {
                    let before = Edges::new(
                        widths,
                        Some(window),
                        filter_open,
                        inspector_open,
                        side_open,
                    );
                    match op {
                        Op::Resize(next) => window = next,
                        Op::ToggleFilter => filter_open = !filter_open,
                        Op::ToggleInspector => inspector_open = !inspector_open,
                        Op::ToggleSide => side_open = !side_open,
                        Op::Drag(line, x) => {
                            let prev_widths = widths;
                            widths = widths.dragged(line, x, window, before);
                            let after = Edges::new(
                                widths,
                                Some(window),
                                filter_open,
                                inspector_open,
                                side_open,
                            );
                            match line {
                                Divider::SidePanel => {
                                    prop_assert_eq!(
                                        widths.inspector.to_bits(),
                                        prev_widths.inspector.to_bits()
                                    );
                                }
                                Divider::Inspector => {
                                    if side_open && inspector_open {
                                        let before_sum = before.side + before.inspector;
                                        let after_sum = after.side + after.inspector;
                                        prop_assert!(
                                            (after_sum - before_sum).abs() <= 1e-2,
                                            "inspector drag changed total width: {before_sum} -> {after_sum}"
                                        );
                                    } else if !side_open {
                                        prop_assert_eq!(
                                            widths.side.to_bits(),
                                            prev_widths.side.to_bits()
                                        );
                                    }
                                }
                            }
                        }
                        Op::Reset(line) => {
                            widths = widths.reset(line, window, before);
                        }
                    }

                    let edges = Edges::new(
                        widths,
                        Some(window),
                        filter_open,
                        inspector_open,
                        side_open,
                    );
                    prop_assert!(edges.side.is_finite() && edges.inspector.is_finite());
                    prop_assert!(edges.side >= LEAST_SIDE_PANEL_WIDTH);
                    prop_assert!(edges.inspector >= LEAST_INSPECTOR_WIDTH);

                    let room = window - edges.left;
                    let min_needed = LEAST_CANVAS_WIDTH
                        + if inspector_open { LEAST_INSPECTOR_WIDTH } else { 0.0 }
                        + if side_open { LEAST_SIDE_PANEL_WIDTH } else { 0.0 };
                    if room >= min_needed {
                        let canvas = window - edges.left - edges.right();
                        prop_assert!(
                            canvas >= LEAST_CANVAS_WIDTH - 1e-3,
                            "canvas {canvas} < least at window {window}"
                        );
                    }

                    // Dividers never cross and panels never overlap.
                    if inspector_open && side_open {
                        let side_x = window - Divider::SidePanel.inset(edges);
                        let inspector_x = window - Divider::Inspector.inset(edges);
                        prop_assert!(side_x < inspector_x);
                        prop_assert!((inspector_x - side_x - edges.side).abs() <= 1e-3);
                        prop_assert!((window - inspector_x - edges.inspector).abs() <= 1e-3);
                        if room >= min_needed {
                            prop_assert!(edges.left + LEAST_CANVAS_WIDTH <= side_x + 1e-3);
                        }
                    } else if inspector_open {
                        let inspector_x = window - Divider::Inspector.inset(edges);
                        prop_assert!(inspector_x < window);
                        if room >= min_needed {
                            prop_assert!(edges.left + LEAST_CANVAS_WIDTH <= inspector_x + 1e-3);
                        }
                    } else if side_open {
                        let side_x = window - Divider::SidePanel.inset(edges);
                        prop_assert!(side_x < window);
                        if room >= min_needed {
                            prop_assert!(edges.left + LEAST_CANVAS_WIDTH <= side_x + 1e-3);
                        }
                    }

                    // Squeeze priority holds throughout.
                    if inspector_open && side_open {
                        let wanted_inspector = widths.inspector.max(LEAST_INSPECTOR_WIDTH);
                        if edges.inspector + 1e-3 < wanted_inspector {
                            prop_assert!((edges.side - LEAST_SIDE_PANEL_WIDTH).abs() <= 1e-3);
                        }
                    }
                }
            }
        }
    }
}
