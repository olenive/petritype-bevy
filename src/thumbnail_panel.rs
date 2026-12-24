//! The thumbnail panel: a row of activity thumbnails at the canvas's
//! bottom-right corner, the canvas's first and one for each pane beside it,
//! and the activity settings window above it. What moves the history is in
//! the history player at the bottom-left corner (`player.rs`).
//!
//! Bevy UI, so this needs `DefaultPlugins`; it is added with the control
//! bar by [`RenderPlugin`](crate::RenderPlugin), and draws what
//! [`ThumbnailPlugin`](crate::ThumbnailPlugin) keeps. The panel and the
//! window sit in one column at the corner of the canvas: left of the
//! inspector and of the side panel while they are open, the settings window
//! on top. The panel is a row of pictures and its padding, left to right:
//! the net the canvas shows, outer or inner, then the net of each pane, the
//! side panel and each inner window, in the order their views were opened
//! ([`Activities::views`]). Each picture is a texture a pixel per cell,
//! scaled by whole pixels and sampled nearest so that the cells stay crisp,
//! and every picture has the same cell size, so a small net is a small
//! picture and a large net a large one. The panel's
//! [`fit`](ThumbnailPanel::fit) gives that size: by default the largest
//! that fits every picture's grid into a box of 160 by 100 pixels, up to 16
//! ([`CellSize`]). A net too large for the box at a pixel a cell is drawn
//! whole at a pixel a cell, and the panel grows past the box. The pictures
//! align at the top, [`THUMBNAIL_GAP`] apart, and under each a label in the
//! bar's text at 9 pixels gives its net's name, cut as a tooltip is,
//! centred under the picture on one line; a label wider than its picture
//! widens its column, the picture centred over it. Hovering a picture
//! shows its net's name in the tooltip, and for a pane's picture `pane 1`,
//! `pane 2` by its place in the row, or `pane 1, side panel and window`
//! for the picture the side panel and an inner window share; nothing else
//! comes with the pointer over the panel. The panel is at least
//! [`MIN_WIDTH`] by [`MIN_HEIGHT`], a floor to point at, the row centred in
//! it when that is more. With
//! [`ThumbnailPanel::thumbnails_for_panes`] off the panel shows the
//! canvas's picture alone, with no label and no tooltip. `M` hides and
//! shows the panel; it is shown at first. While the [`History`] is on, the
//! canvas's picture carries a 1 pixel outline in the theme's active colour,
//! drawn outside it, which moves nothing; each pane's picture shows its
//! net at the same moment while the drawing follows the history, from that
//! net's fold (DESIGN §3.14).
//!
//! The row is kept equal to [`Activities`] every frame: a picture spawned
//! for a pane's view newly there, despawned for one gone, and every picture
//! sized and painted again, a pane's from its live model and grid by the
//! painter that paints the canvas's texture.
//!
//! The settings window, which the cog in the history player and `G` show
//! and hide, stands [`STACK_GAP`] above the panel, or at the corner while
//! the panel is hidden. Its height is capped to the room between the
//! control bar and the panel, less a margin each side, and its rows scroll
//! under the wheel when they do not fit.
//!
//! Every picture is a map of its net, and a click on a cell of it pans the
//! view the picture stands for to the cell's node and stops that view
//! framing its net by itself until its next Fit, as a pan with the mouse
//! does. A click on the canvas's picture pans the canvas's camera, the node
//! at the centre of the canvas; a node the drawing does not show, under a
//! [`ViewFilter`](crate::ViewFilter), is not panned to, and one hidden in a
//! closed group's box pans to the box (DESIGN §3.13). A click on a pane's
//! picture pans that pane's own camera, the side panel's or the inner
//! window's, the node at the centre of the room the pane's fit frames its
//! drawing in; panes have no view filter. The side panel and an inner
//! window showing the same inner net share its view and so its picture,
//! and a click on it pans both. A click on an empty cell does nothing. One
//! function, `centre_in_room`, puts the node at the centre of the room for
//! the canvas and the panes alike.

use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::ui::{FocusPolicy, RelativeCursorPosition};
use bevy::window::PrimaryWindow;

use crate::activity_window::{self, ActivityWindowRoot};
use crate::camera::{CanvasEdges, FitMargin, ViewCamera, canvas_room, centre_in_room};
use crate::controls::{BAR_HEIGHT, TOOLTIP_CHARS, truncate};
use crate::convert::ToBevy;
use crate::groups::drawn_at;
use crate::inner_nets::{InnerNets, Inners};
use crate::inner_views::{InnerWindows, SidePanel};
use crate::mirror::LayoutRes;
use crate::pane::Pane;
use crate::pane_render::{PaneCamera, PaneView, pane_room, pane_window};
use crate::remote::{InnerViewId, RemoteNet};
use crate::render::ViewCameraFilter;
use crate::theme::{Paint, Theme};
use crate::thumbnail::{
    Activities, History, NetActivity, RecordSettings, ThumbnailImage, ThumbnailSystems,
    blank_picture, paint_picture,
};
use crate::viewer_log::LogSettings;

/// How far the panel stands off the canvas's edges, in logical pixels, the
/// settings window off the bar and the panel, and the history player off
/// the canvas's other bottom corner.
pub(crate) const MARGIN: f32 = 8.0;
/// How far the panel's edges stand off the row of pictures, and the history
/// player's box's edges off its rows.
pub(crate) const PADDING: f32 = 6.0;
/// The gap between two pictures of the row, or between their columns when
/// a label is wider than its picture.
pub(crate) const THUMBNAIL_GAP: f32 = 6.0;
/// The gap between a picture and its label.
pub(crate) const LABEL_GAP: f32 = 2.0;
/// The panel's least width, padding included: room to point at and click,
/// however small the net. A row narrower than the room left is centred.
pub(crate) const MIN_WIDTH: f32 = 40.0;
/// The panel's least height, padding included, as [`MIN_WIDTH`].
pub(crate) const MIN_HEIGHT: f32 = 40.0;
/// How high a picture's label is, and the line under the history player's
/// buttons: their text at [`LINE_FONT_SIZE`] is a line of 10.8.
pub(crate) const LINE_HEIGHT: f32 = 11.0;
/// The size of the labels' text and of the player's line.
pub(crate) const LINE_FONT_SIZE: f32 = 9.0;
/// How wide a character of a label is: the bundled font is monospace, each
/// character three fifths of the font's size across. A label is as wide as
/// its characters at this width, rounded up to a whole pixel, so that the
/// row's size is known before the layout measures the text.
const LABEL_CHAR_WIDTH: f32 = 0.6 * LINE_FONT_SIZE;
/// The name a picture's label gives a net that has none of its own: a net
/// in process, or a token that is itself a net, as a saved record names it.
const UNNAMED: &str = "net";
/// How far the settings window stands off the panel: the margin.
pub(crate) const STACK_GAP: f32 = MARGIN;

/// Whether the thumbnail panel is shown, how big a cell is drawn, and
/// whether the panes have pictures beside the canvas's. Shown at first;
/// `M` hides and shows it.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThumbnailPanel {
    /// Whether the panel is shown.
    pub open: bool,
    /// How many logical pixels a cell is each way, the same for every
    /// picture of the row: fitted so that every picture's grid fits a box
    /// of 160 by 100 by default ([`CellSize::default`]), or fixed.
    pub fit: CellSize,
    /// Whether the panel shows a picture for each pane, the side panel and
    /// each inner window, beside the canvas's, each picture labelled with
    /// its net's name: on by default, the settings window's *Thumbnails
    /// for panes*. Off, the panel shows the canvas's picture alone.
    pub thumbnails_for_panes: bool,
}

impl Default for ThumbnailPanel {
    fn default() -> Self {
        Self {
            open: true,
            fit: CellSize::default(),
            thumbnails_for_panes: true,
        }
    }
}

/// How many logical pixels each way the thumbnail panel draws a cell: a
/// whole number, so that every cell is drawn the same size, and at least 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CellSize {
    /// The largest whole number of pixels at which the grid fits a box of
    /// `width` by `height`, no larger than `max_px` and no smaller than 1.
    /// A grid too large for the box at a pixel a cell is drawn whole at a
    /// pixel a cell, and the panel grows past the box.
    Fit {
        /// The box's width, in logical pixels.
        width: u32,
        /// The box's height, in logical pixels.
        height: u32,
        /// The largest cell, in logical pixels.
        max_px: u32,
    },
    /// The same size whatever the grid, at least 1.
    Fixed(u32),
}

impl Default for CellSize {
    /// A box of 160 by 100 pixels, with cells no larger than 16.
    fn default() -> Self {
        CellSize::Fit {
            width: 160,
            height: 100,
            max_px: 16,
        }
    }
}

impl CellSize {
    /// The size of a cell, in logical pixels each way, for a grid of
    /// `columns` by `rows`.
    pub fn cell_px(self, columns: usize, rows: usize) -> u32 {
        match self {
            CellSize::Fixed(px) => px.max(1),
            CellSize::Fit {
                width,
                height,
                max_px,
            } => {
                // An empty axis sets no bound.
                let per = |room: u32, cells: usize| {
                    (room as usize).checked_div(cells).unwrap_or(usize::MAX)
                };
                let fits = per(width, columns).min(per(height, rows));
                u32::try_from(fits).unwrap_or(u32::MAX).min(max_px).max(1)
            }
        }
    }
}

/// The column at the canvas's bottom-right corner that holds the settings
/// window and the panel.
#[derive(Component, Debug)]
pub(crate) struct ThumbnailStack;

/// The panel's root, the stack's last child.
#[derive(Component, Debug)]
pub(crate) struct ThumbnailPanelRoot;

/// The row of pictures in the panel, the canvas's first.
#[derive(Component, Debug)]
pub(crate) struct ThumbnailRow;

/// Which net a picture of the row shows: the canvas's, or a pane's by the
/// inner view it draws, as [`Activities::views`] keys it. Ordered as the
/// row is: the canvas first, then the panes by their views.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum PictureOf {
    /// The net the canvas shows, outer or inner.
    Canvas,
    /// The net of an inner view in a pane, the side panel or a window.
    Pane(InnerViewId),
}

/// A column of the row: a picture, and its label under it.
#[derive(Component, Debug, Clone, Copy)]
pub(crate) struct PictureSlot(pub(crate) PictureOf);

/// A picture of the row: its net's texture, in a node a whole number of
/// pixels per cell.
#[derive(Component, Debug)]
pub(crate) struct ThumbnailPicture {
    /// The net it shows.
    pub(crate) of: PictureOf,
    /// What the tooltip says over it, while the panes have pictures: its
    /// net's name, and for a pane's, which pane, followed by
    /// `, side panel and window` when the side panel and an inner window
    /// share it.
    pub(crate) tip: Option<String>,
}

/// The label under a picture: its net's name.
#[derive(Component, Debug)]
pub(crate) struct PictureLabel;

/// The panel's resource and systems, and the settings window's.
pub(crate) fn build(app: &mut App) {
    app.init_resource::<ThumbnailPanel>()
        .init_resource::<History>()
        .add_systems(Startup, spawn_stack)
        .add_systems(
            Update,
            (place_stack, show_row, click_thumbnail, outline_history).after(ThumbnailSystems),
        );
    activity_window::build(app);
}

/// Spawns the stack at the canvas's bottom-right corner: the settings
/// window, hidden, then the panel, with its row holding the canvas's
/// picture.
fn spawn_stack(
    mut commands: Commands,
    theme: Res<Theme>,
    panel: Res<ThumbnailPanel>,
    activities: Option<Res<Activities>>,
    record: Option<Res<RecordSettings>>,
    log: Res<LogSettings>,
) {
    let palette = theme.palette();
    let settings = activities
        .map(|activities| activities.settings().clone())
        .unwrap_or_default();
    let record = record.map(|record| record.clone()).unwrap_or_default();
    commands
        .spawn((
            ThumbnailStack,
            Node {
                position_type: PositionType::Absolute,
                right: Val::Px(MARGIN),
                bottom: Val::Px(MARGIN),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::FlexEnd,
                row_gap: Val::Px(STACK_GAP),
                ..default()
            },
            Name::new("petritype thumbnail stack"),
        ))
        .with_children(|stack| {
            activity_window::spawn_window(stack, &palette, &settings, &record, &panel, &log);
            stack
                .spawn((
                    ThumbnailPanelRoot,
                    Node {
                        display: if panel.open {
                            Display::Flex
                        } else {
                            Display::None
                        },
                        flex_direction: FlexDirection::Column,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::Center,
                        padding: UiRect::all(Val::Px(PADDING)),
                        min_width: Val::Px(MIN_WIDTH),
                        min_height: Val::Px(MIN_HEIGHT),
                        ..default()
                    },
                    BackgroundColor(palette.bar),
                    Paint::Bar,
                    // So that the pointer over the panel is known to be over
                    // UI, and no click falls through it to the canvas.
                    Interaction::None,
                    FocusPolicy::Block,
                    Name::new("petritype thumbnail panel"),
                ))
                .with_children(|panel| {
                    panel.spawn(row_bundle()).with_children(|row| {
                        row.spawn(slot_bundle(PictureOf::Canvas))
                            .with_children(|slot| {
                                slot.spawn(picture_bundle(
                                    PictureOf::Canvas,
                                    ImageNode::default(),
                                    Vec2::ZERO,
                                    None,
                                ));
                                slot.spawn(label_bundle(&palette, None));
                            });
                    });
                });
        });
}

/// The row's node: the pictures side by side, aligned at the top,
/// [`THUMBNAIL_GAP`] apart.
fn row_bundle() -> impl Bundle {
    (
        ThumbnailRow,
        Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::FlexStart,
            column_gap: Val::Px(THUMBNAIL_GAP),
            flex_shrink: 0.0,
            ..default()
        },
        Name::new("petritype thumbnail row"),
    )
}

/// A column of the row, for the picture of `of` and its label: as wide as
/// the wider of the two, each centred in it.
fn slot_bundle(of: PictureOf) -> impl Bundle {
    (
        PictureSlot(of),
        Node {
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Center,
            row_gap: Val::Px(LABEL_GAP),
            flex_shrink: 0.0,
            ..default()
        },
        Name::new("petritype thumbnail slot"),
    )
}

/// The picture of `of`, showing `image`, `size` on screen, with the
/// tooltip `tip`. The canvas's is `petritype thumbnail`, a pane's
/// `petritype pane thumbnail`.
fn picture_bundle(of: PictureOf, image: ImageNode, size: Vec2, tip: Option<String>) -> impl Bundle {
    let name = match of {
        PictureOf::Canvas => "petritype thumbnail",
        PictureOf::Pane(_) => "petritype pane thumbnail",
    };
    (
        ThumbnailPicture { of, tip },
        image,
        Node {
            width: Val::Px(size.x),
            height: Val::Px(size.y),
            flex_shrink: 0.0,
            ..default()
        },
        Interaction::None,
        RelativeCursorPosition::default(),
        FocusPolicy::Block,
        Name::new(name),
    )
}

/// A picture's label saying `label`, or not displayed without one: one
/// line at [`LINE_FONT_SIZE`] in the bar's text colour, centred, as wide
/// as [`label_width`] gives.
fn label_bundle(palette: &crate::theme::Palette, label: Option<&str>) -> impl Bundle {
    let (display, width) = match label {
        Some(label) => (Display::Flex, Val::Px(label_width(label))),
        None => (Display::None, Val::Auto),
    };
    (
        PictureLabel,
        Text::new(label.unwrap_or_default()),
        TextFont::from_font_size(LINE_FONT_SIZE),
        TextLayout::new(Justify::Center, LineBreak::NoWrap),
        TextColor(palette.text),
        Paint::Text,
        Node {
            display,
            width,
            height: Val::Px(LINE_HEIGHT),
            flex_shrink: 0.0,
            ..default()
        },
        Name::new("petritype thumbnail label"),
    )
}

/// Outlines the canvas's picture while the history is on, and no other, in
/// the theme's active colour: the history is the canvas's.
fn outline_history(
    mut commands: Commands,
    history: Option<Res<History>>,
    theme: Res<Theme>,
    mut pictures: Query<(Entity, &ThumbnailPicture, Option<&mut Outline>)>,
) {
    let on = history.as_deref().is_some_and(History::is_on);
    let palette = theme.palette();
    for (picture, shown, outline) in &mut pictures {
        let outlined = on && shown.of == PictureOf::Canvas;
        match (outlined, outline) {
            (true, Some(mut outline)) => {
                if outline.color != palette.button_active {
                    outline.color = palette.button_active;
                }
            }
            (true, None) => {
                commands.entity(picture).insert(Outline::new(
                    Val::Px(1.0),
                    Val::ZERO,
                    palette.button_active,
                ));
            }
            (false, Some(_)) => {
                commands.entity(picture).remove::<Outline>();
            }
            (false, None) => {}
        }
    }
}

/// One picture of the row as the frame draws it.
#[derive(Debug)]
struct Planned<'a> {
    /// The net it shows.
    of: PictureOf,
    /// That net's activity, the live model and its grid.
    net: &'a NetActivity,
    /// Its size on screen, in logical pixels: the grid at the row's cell
    /// size.
    size: Vec2,
    /// The label under it, while the panes have pictures: the net's name,
    /// cut as a tooltip is.
    label: Option<String>,
    /// The tooltip over it, while the panes have pictures: the label, and
    /// for a pane's picture `pane 1`, `pane 2` by its place on a line of its
    /// own, followed by `, side panel and window` when the side panel and an
    /// inner window share it.
    tip: Option<String>,
}

/// The row the frame draws, left to right: the canvas's picture, then,
/// while [`ThumbnailPanel::thumbnails_for_panes`] is on, each pane's in
/// the order [`Activities::views`] gives, every one at one cell size, the
/// largest the panel's [`fit`](ThumbnailPanel::fit) gives every grid, and
/// named by `name`; a pane's tooltip names both panes when `shared` says
/// the side panel and an inner window show its view. Empty while the
/// canvas has no activity yet.
fn plan_row<'a>(
    panel: &ThumbnailPanel,
    activities: Option<&'a Activities>,
    name: impl Fn(PictureOf) -> String,
    shared: impl Fn(InnerViewId) -> bool,
    hidden: impl Fn(InnerViewId) -> bool,
) -> Vec<Planned<'a>> {
    let Some(activities) = activities else {
        return Vec::new();
    };
    let Some(canvas) = activities.canvas() else {
        return Vec::new();
    };
    // A level the side panel went down from has no picture of its own: the
    // panel's is the net it shows (DESIGN §3.5).
    let panes = activities
        .views()
        .filter(|_| panel.thumbnails_for_panes)
        .filter(|(id, _)| !hidden(*id))
        .map(|(id, shown)| (PictureOf::Pane(id), shown));
    let nets: Vec<(PictureOf, &NetActivity)> = std::iter::once((PictureOf::Canvas, canvas))
        .chain(panes)
        .collect();
    let cell = nets
        .iter()
        .map(|(_, shown)| {
            panel
                .fit
                .cell_px(shown.grid().columns(), shown.grid().rows())
        })
        .min()
        .unwrap_or(1) as f32;
    nets.into_iter()
        .enumerate()
        .map(|(k, (of, net))| {
            let size = Vec2::new(
                net.grid().columns() as f32 * cell,
                net.grid().rows() as f32 * cell,
            );
            let label = panel
                .thumbnails_for_panes
                .then(|| truncate(&name(of), TOOLTIP_CHARS));
            let tip = label.as_ref().map(|label| match of {
                PictureOf::Canvas => label.clone(),
                PictureOf::Pane(id) if shared(id) => {
                    format!("{label}\npane {k}, side panel and window")
                }
                PictureOf::Pane(_) => format!("{label}\npane {k}"),
            });
            Planned {
                of,
                net,
                size,
                label,
                tip,
            }
        })
        .collect()
}

/// How wide a label is: its characters at [`LABEL_CHAR_WIDTH`], rounded
/// up to a whole pixel.
fn label_width(label: &str) -> f32 {
    (label.chars().count() as f32 * LABEL_CHAR_WIDTH).ceil()
}

/// A column's size: as wide as its picture or its label, whichever is
/// wider, and as high as the picture, the gap and the label.
fn slot_size(picture: Vec2, label: Option<&str>) -> Vec2 {
    match label {
        Some(label) => Vec2::new(
            picture.x.max(label_width(label)),
            picture.y + LABEL_GAP + LINE_HEIGHT,
        ),
        None => picture,
    }
}

/// The row's size: its columns side by side, [`THUMBNAIL_GAP`] apart, as
/// high as the highest.
fn row_size(row: &[Planned]) -> Vec2 {
    let gaps = row.len().saturating_sub(1) as f32 * THUMBNAIL_GAP;
    row.iter()
        .map(|planned| slot_size(planned.size, planned.label.as_deref()))
        .fold(Vec2::new(gaps, 0.0), |size, slot| {
            Vec2::new(size.x + slot.x, size.y.max(slot.y))
        })
}

/// Whether the side panel and an inner window both show `view`, and so
/// share its picture, as the side panel and the window registry say.
fn in_panel_and_window(side: &SidePanel, windows: &InnerWindows, view: InnerViewId) -> bool {
    side.view() == Some(view) && windows.of_view(view).is_some()
}

/// What a picture's label names its net by: the canvas's net's name, the
/// inner net's within its token while the canvas shows one, or a pane's
/// inner net's within its token, as `inner` says; [`UNNAMED`] for a net
/// with no name of its own.
fn name_of(inner: Option<Inners>, of: PictureOf) -> String {
    let name = match (of, inner) {
        (_, None) => None,
        (PictureOf::Pane(id), Some(inner)) => inner.name(id),
        (PictureOf::Canvas, Some(inner)) => match inner.canvas_view() {
            Some(id) => inner.name(id),
            None => inner.remote().and_then(RemoteNet::outer_net_name),
        },
    };
    name.filter(|name| !name.is_empty())
        .unwrap_or(UNNAMED)
        .to_string()
}

/// The panel's size round a row of `row`: the row and its padding, at
/// least [`MIN_WIDTH`] by [`MIN_HEIGHT`].
fn panel_size(row: Vec2) -> Vec2 {
    Vec2::new(
        MIN_WIDTH.max(row.x + 2.0 * PADDING),
        MIN_HEIGHT.max(row.y + 2.0 * PADDING),
    )
}

/// The settings window's greatest height in a window `window_height`
/// high: the room between the control bar's bottom and the top of a panel
/// `panel_height` high, less [`MARGIN`] under the bar and [`STACK_GAP`]
/// over the panel, or with the panel hidden, `None`, the room down to the
/// stack's bottom less the margin under the bar.
pub(crate) fn settings_cap(window_height: f32, panel_height: Option<f32>) -> f32 {
    let bottom = window_height - MARGIN;
    let room = match panel_height {
        Some(panel) => bottom - panel - STACK_GAP - BAR_HEIGHT - MARGIN,
        None => bottom - BAR_HEIGHT - MARGIN,
    };
    room.max(0.0)
}

/// Keeps the stack at the canvas's bottom-right corner, left of the
/// inspector and the side panel while they are open, at the widths they
/// are drawn at; the panel shown while it is open and there is a net to
/// show; and the settings window's height capped to the room the primary
/// window leaves it over the panel round the row [`plan_row`] gives.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn place_stack(
    panel: Res<ThumbnailPanel>,
    edges: CanvasEdges,
    side: Res<SidePanel>,
    inner_windows: Res<InnerWindows>,
    activities: Option<Res<Activities>>,
    inner: InnerNets,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut stacks: Query<&mut Node, With<ThumbnailStack>>,
    mut roots: Query<&mut Node, (With<ThumbnailPanelRoot>, Without<ThumbnailStack>)>,
    mut settings: Query<
        &mut Node,
        (
            With<ActivityWindowRoot>,
            Without<ThumbnailStack>,
            Without<ThumbnailPanelRoot>,
        ),
    >,
) {
    let right = Val::Px(MARGIN + edges.get().right());
    for mut node in &mut stacks {
        if node.right != right {
            node.right = right;
        }
    }
    let activities = activities.as_deref();
    let shown = panel.open && activities.is_some_and(|a| a.canvas().is_some());
    let display = if shown { Display::Flex } else { Display::None };
    for mut node in &mut roots {
        if node.display != display {
            node.display = display;
        }
    }
    let row = plan_row(
        &panel,
        activities,
        |of| name_of(inner.get(), of),
        |view| in_panel_and_window(&side, &inner_windows, view),
        |view| side.hides(view),
    );
    let size = panel_size(row_size(&row));
    let cap = windows.single().map_or(Val::Auto, |window| {
        Val::Px(settings_cap(window.height(), shown.then_some(size.y)))
    });
    for mut node in &mut settings {
        if node.max_height != cap {
            node.max_height = cap;
        }
    }
}

/// Keeps the row equal to [`Activities`], by [`plan_row`]: a column
/// spawned for a pane's net newly there, its picture painted at once,
/// despawned for one gone, and the columns in the row's order; every
/// picture sized to its grid at the row's cell size, the canvas's showing
/// the texture [`ThumbnailPlugin`](crate::ThumbnailPlugin) paints and a
/// pane's painted again from its live model by [`paint_picture`]; every
/// label and tooltip naming its net while the panes have pictures, and the
/// labels hidden while they have none. The canvas's column is never
/// despawned. Without an `Assets<Image>` a pane's picture has no texture.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn show_row(
    mut commands: Commands,
    panel: Res<ThumbnailPanel>,
    activities: Option<Res<Activities>>,
    canvas_image: Option<Res<ThumbnailImage>>,
    inner: InnerNets,
    (side, inner_windows): (Res<SidePanel>, Res<InnerWindows>),
    (theme, folds): (Res<Theme>, Option<Res<crate::pane_history::PaneFolds>>),
    mut images: Option<ResMut<Assets<Image>>>,
    rows: Query<(Entity, Option<&Children>), With<ThumbnailRow>>,
    slots: Query<(&PictureSlot, &Children)>,
    mut pictures: Query<(&mut ThumbnailPicture, &mut Node, &mut ImageNode)>,
    mut labels: Query<(&mut Node, &mut Text), (With<PictureLabel>, Without<ThumbnailPicture>)>,
) {
    let Ok((row, children)) = rows.single() else {
        return;
    };
    let plan = plan_row(
        &panel,
        activities.as_deref(),
        |of| name_of(inner.get(), of),
        |view| in_panel_and_window(&side, &inner_windows, view),
        |view| side.hides(view),
    );
    let theme = *theme;
    let palette = theme.palette();
    let folds = folds.as_deref();
    // The columns there are, in the row's order.
    let there: Vec<(Entity, PictureOf)> = children
        .into_iter()
        .flatten()
        .filter_map(|&child| slots.get(child).ok().map(|(slot, _)| (child, slot.0)))
        .collect();
    let mut kept = Vec::new();
    let mut changed = false;
    for &(slot, of) in &there {
        let planned = plan.iter().any(|planned| planned.of == of);
        if planned || of == PictureOf::Canvas {
            kept.push(slot);
        } else {
            commands.entity(slot).despawn();
            changed = true;
        }
    }
    let mut order = Vec::new();
    if !plan.iter().any(|planned| planned.of == PictureOf::Canvas)
        && let Some(&(slot, _)) = there.iter().find(|(_, of)| *of == PictureOf::Canvas)
    {
        order.push(slot);
    }
    for planned in &plan {
        if let Some(&(slot, _)) = there.iter().find(|(_, of)| *of == planned.of) {
            order.push(slot);
            continue;
        }
        // A pane's net newly there: its column, its picture painted now.
        let image = images
            .as_deref_mut()
            .map_or_else(ImageNode::default, |images| {
                let mut fresh = blank_picture(theme);
                paint_picture(
                    painted(folds, planned.of, planned.net),
                    planned.net.grid(),
                    theme,
                    &mut fresh,
                );
                ImageNode::new(images.add(fresh))
            });
        let slot = commands
            .spawn((slot_bundle(planned.of), ChildOf(row)))
            .with_children(|slot| {
                slot.spawn(picture_bundle(
                    planned.of,
                    image,
                    planned.size,
                    planned.tip.clone(),
                ));
                slot.spawn(label_bundle(&palette, planned.label.as_deref()));
            })
            .id();
        order.push(slot);
        changed = true;
    }
    if changed || kept != order {
        commands.entity(row).replace_children(&order);
    }
    let canvas = canvas_image.as_deref().and_then(ThumbnailImage::handle);
    for planned in &plan {
        let Some((_, column)) = there
            .iter()
            .find(|(_, of)| *of == planned.of)
            .and_then(|&(slot, _)| slots.get(slot).ok())
        else {
            continue;
        };
        for &child in column {
            if let Ok((mut picture, mut node, mut image)) = pictures.get_mut(child) {
                if picture.tip != planned.tip {
                    picture.tip.clone_from(&planned.tip);
                }
                size_node(&mut node, planned.size);
                match planned.of {
                    PictureOf::Canvas => {
                        if let Some(handle) = canvas
                            && image.image != *handle
                        {
                            image.image = handle.clone();
                        }
                    }
                    PictureOf::Pane(_) => {
                        if let Some(images) = images.as_deref_mut() {
                            let activity = painted(folds, planned.of, planned.net);
                            paint_pane(activity, planned.net, theme, &mut image, images);
                        }
                    }
                }
            } else if let Ok((mut node, mut text)) = labels.get_mut(child) {
                show_label(planned.label.as_deref(), &mut node, &mut text);
            }
        }
    }
}

/// Sizes a picture's node to `size`, touching it only when that changes.
fn size_node(node: &mut Node, size: Vec2) {
    let (width, height) = (Val::Px(size.x), Val::Px(size.y));
    if node.width != width {
        node.width = width;
    }
    if node.height != height {
        node.height = height;
    }
}

/// What a picture of `net` paints: for a pane, its net's fold at the
/// history's moment while it has one (DESIGN §3.14), and otherwise its
/// live model.
fn painted<'a>(
    folds: Option<&'a crate::pane_history::PaneFolds>,
    of: PictureOf,
    net: &'a NetActivity,
) -> &'a petritype_activity::Activity {
    match of {
        PictureOf::Pane(id) => folds
            .and_then(|folds| folds.of_view(id))
            .map_or_else(|| net.activity(), |fold| &fold.activity),
        PictureOf::Canvas => net.activity(),
    }
}

/// Paints a pane's picture again from `activity`, its live model or its
/// fold at the history's moment, on `net`'s grid, giving it a texture first
/// if it has none of its own: a picture spawned before the app had images
/// has the default handle.
fn paint_pane(
    activity: &petritype_activity::Activity,
    net: &NetActivity,
    theme: Theme,
    image: &mut ImageNode,
    images: &mut Assets<Image>,
) {
    if image.image == Handle::default() || !images.contains(&image.image) {
        image.image = images.add(blank_picture(theme));
    }
    if let Some(mut texture) = images.get_mut(&image.image) {
        paint_picture(activity, net.grid(), theme, &mut texture);
    }
}

/// Shows `label` under its picture, as wide as [`label_width`] gives, or
/// hides it without one.
fn show_label(label: Option<&str>, node: &mut Node, text: &mut Text) {
    let (display, width) = match label {
        Some(label) => (Display::Flex, Val::Px(label_width(label))),
        None => (Display::None, Val::Auto),
    };
    if node.display != display {
        node.display = display;
    }
    if node.width != width {
        node.width = width;
    }
    let wanted = label.unwrap_or_default();
    if text.0 != wanted {
        text.0 = wanted.to_string();
    }
}

/// The cell a press `at` lands on, measured from the thumbnail's centre in
/// fractions of its size, as Bevy measures it, on a grid of `columns` by
/// `rows`; `None` off the thumbnail.
pub(crate) fn cell_at(at: Vec2, columns: usize, rows: usize) -> Option<(usize, usize)> {
    let (x, y) = (at.x + 0.5, at.y + 0.5);
    if !(0.0..1.0).contains(&x) || !(0.0..1.0).contains(&y) {
        return None;
    }
    let column = (x * columns as f32).floor() as usize;
    let row = (y * rows as f32).floor() as usize;
    (column < columns && row < rows).then_some((column, row))
}

/// A press on a cell of a picture pans the view the picture stands for to
/// the cell's node, by [`centre_in_room`], and stops that view framing its
/// net by itself until its next Fit, as a pan with the mouse does. For the
/// canvas's picture, the canvas's camera, the node at the centre of the
/// room the drawing has; a node the drawing does not show is not panned
/// to, and one hidden in a closed group's box pans to the box, in a pane as
/// on the canvas. For a pane's picture, the pane's own camera, the side panel's or an
/// inner window's, the node at the centre of the room its fit frames the
/// drawing in ([`pane_room`]); when the side panel and an inner window show
/// the same inner net they share its view and its picture, and both pan. A
/// press on an empty cell does nothing.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn click_thumbnail(
    pictures: Query<
        (&Interaction, &RelativeCursorPosition, &ThumbnailPicture),
        Changed<Interaction>,
    >,
    activities: Option<Res<Activities>>,
    layout: Res<LayoutRes>,
    (edges, margin): (CanvasEdges, Option<Res<FitMargin>>),
    primary: Query<(Entity, &Window), With<PrimaryWindow>>,
    windows: Query<&Window>,
    mut view: ResMut<ViewCamera>,
    mut cameras: Query<(&mut Transform, &Projection), ViewCameraFilter>,
    panes: Query<(Entity, &Pane)>,
    mut pane_cameras: Query<(
        &PaneCamera,
        &Camera,
        Option<&RenderTarget>,
        &mut Transform,
        &Projection,
        &mut PaneView,
    )>,
) {
    let Some(activities) = activities.as_deref() else {
        return;
    };
    for (interaction, cursor, picture) in &pictures {
        if *interaction != Interaction::Pressed {
            continue;
        }
        let shown = match picture.of {
            PictureOf::Canvas => activities.canvas(),
            PictureOf::Pane(id) => activities.view(id),
        };
        let Some(node) = shown.and_then(|shown| {
            let grid = shown.grid();
            cursor
                .normalized
                .and_then(|at| cell_at(at, grid.columns(), grid.rows()))
                .and_then(|(column, row)| grid.at(column, row))
                .map(|cell| cell.node)
        }) else {
            continue;
        };
        match picture.of {
            PictureOf::Canvas => {
                // A node hidden in a closed group's box: the box.
                let Some(target) = drawn_at(&layout, node).map(ToBevy::to_bevy) else {
                    continue;
                };
                view.auto_fit = false;
                for (mut transform, projection) in &mut cameras {
                    let Projection::Orthographic(ortho) = projection else {
                        continue;
                    };
                    let at = primary.single().map_or(target, |(_, window)| {
                        let size = window.size();
                        let margin = margin.as_deref().copied().unwrap_or_default();
                        let room = margin.shrink(canvas_room(size, edges.get()));
                        centre_in_room(target, room, size, ortho.scale)
                    });
                    transform.translation.x = at.x;
                    transform.translation.y = at.y;
                }
            }
            PictureOf::Pane(id) => {
                let main = primary.single().ok().map(|(entity, _)| entity);
                // Every pane drawing the view: the side panel and an inner
                // window on the same inner net share it, and its picture.
                for (root, pane) in &panes {
                    if pane.view() != Some(id) {
                        continue;
                    }
                    let Some(position) = drawn_at(pane.layout(), node) else {
                        continue;
                    };
                    let target = pane.origin() + position.to_bevy();
                    for (of, camera, render_target, mut transform, projection, mut pane_view) in
                        &mut pane_cameras
                    {
                        if of.0 != root {
                            continue;
                        }
                        let Projection::Orthographic(ortho) = projection else {
                            continue;
                        };
                        let Some(window) = pane_window(render_target, main)
                            .and_then(|window| windows.get(window).ok())
                        else {
                            continue;
                        };
                        let (size, room) = pane_room(camera, window);
                        let at = centre_in_room(target, room, size, ortho.scale);
                        transform.translation.x = at.x;
                        transform.translation.y = at.y;
                        pane_view.0.auto_fit = false;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cell_is_the_largest_whole_size_that_fits_the_grid_in_the_box() {
        let fit = CellSize::default();
        assert_eq!(
            fit,
            CellSize::Fit {
                width: 160,
                height: 100,
                max_px: 16
            }
        );
        assert_eq!(ThumbnailPanel::default().fit, fit);
        assert_eq!(fit.cell_px(2, 6), 16, "a small net, at the cap");
        assert_eq!(fit.cell_px(40, 30), 3, "the rows bound it");
        assert_eq!(fit.cell_px(400, 10), 1, "too wide: a pixel a cell");
        assert!(400 * fit.cell_px(400, 10) > 160, "wider than the box");
        assert_eq!(fit.cell_px(0, 0), 16, "an empty grid");
        // The floor holds whatever the cap.
        let tiny = CellSize::Fit {
            width: 160,
            height: 100,
            max_px: 0,
        };
        assert_eq!(tiny.cell_px(2, 6), 1);
        // A fixed size is the same for every grid, and at least 1.
        assert_eq!(CellSize::Fixed(4).cell_px(2, 6), 4);
        assert_eq!(CellSize::Fixed(4).cell_px(400, 10), 4);
        assert_eq!(CellSize::Fixed(0).cell_px(2, 6), 1);
    }

    #[test]
    fn a_press_lands_on_the_cell_under_it() {
        // A grid of 3 by 2, measured from the centre.
        assert_eq!(cell_at(Vec2::new(-0.5, -0.5), 3, 2), Some((0, 0)));
        assert_eq!(cell_at(Vec2::new(0.0, 0.0), 3, 2), Some((1, 1)));
        assert_eq!(cell_at(Vec2::new(0.49, 0.49), 3, 2), Some((2, 1)));
        assert_eq!(cell_at(Vec2::new(-0.2, -0.1), 3, 2), Some((0, 0)));
        assert_eq!(cell_at(Vec2::new(0.5, 0.0), 3, 2), None, "off the right");
        assert_eq!(cell_at(Vec2::new(0.0, -0.6), 3, 2), None, "off the top");
        assert_eq!(cell_at(Vec2::ZERO, 0, 0), None, "an empty grid");
    }

    #[test]
    fn the_settings_window_stands_a_margin_over_the_panel_capped_clear_of_the_bar() {
        assert_eq!(STACK_GAP, 8.0, "the margin");
        // The window's cap: the room between the bar and the panel, less
        // the margin under the bar and the gap over the panel.
        assert_eq!(settings_cap(720.0, Some(112.0)), 544.0);
        assert_eq!(settings_cap(720.0, None), 664.0);
        assert_eq!(settings_cap(100.0, Some(112.0)), 0.0);
    }
}
