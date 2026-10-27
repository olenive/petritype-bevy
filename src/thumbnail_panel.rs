//! The thumbnail panel: a row of activity thumbnails at the canvas's
//! bottom-right corner, the canvas's first and one for each pane beside it,
//! its controls above it, and the activity settings window above those.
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
//! `pane 2` by its place in the row. The panel is at least [`MIN_WIDTH`] by
//! [`MIN_HEIGHT`], a floor to point at, the row centred in it when that is
//! more. With [`ThumbnailPanel::thumbnails_for_panes`] off the panel shows
//! the canvas's picture alone, with no label and no tooltip. `M` hides and
//! shows the panel; it is shown at first. While the [`History`] is on, the
//! canvas's picture carries a 1 pixel outline in the theme's active colour,
//! drawn outside it, which moves nothing: the history is the canvas's, and
//! the panes' pictures stay live.
//!
//! The row is kept equal to [`Activities`] every frame: a picture spawned
//! for a pane's view newly there, despawned for one gone, and every picture
//! sized and painted again, a pane's from its live model and grid by the
//! painter that paints the canvas's texture.
//!
//! Everything that acts on the thumbnail is in one control panel, which
//! appears above the panel while the pointer is over the panel, any of its
//! pictures or the controls, as Bevy UI's `Interaction` on each says, and
//! while the slider is dragged with the pointer anywhere. Positioned on its
//! own, out of the layout, it takes no room, shown or hidden, and covers no
//! cell. Its root spans the panel's width with its bottom on the panel's top
//! edge and a gap of [`CONTROLS_GAP`] under the box, so that the pointer
//! crossing the gap stays over it; the box, [`CONTROLS_WIDTH`] by
//! [`CONTROLS_HEIGHT`], is centred on the panel and overhangs both sides
//! equally when it is wider, unless that would take it past the canvas's
//! right edge, where it moves left until it stands [`CONTROLS_GAP`] inside
//! it. Three rows: the history's slider, which a press or a drag moves
//! along, as the settings window's sliders; seven buttons, jump to the
//! oldest kept, a step back, play or pause, a step forward, jump to the
//! newest, the mode, by time or by event, and the cog, which shows and hides
//! the settings window; and a line saying what is shown: `bin 1234, 0:12.3`,
//! the bin and the moment it ends from the start of the recording, or
//! `event 5678, 0:12.3`, the entry and when it came from the start of the
//! log, and `live` while the history is off.
//!
//! A press on the slider, play, a step or the jump to the oldest turns the
//! history on at the newest first if it is off, and the jump to the newest
//! turns it off, back to the live thumbnail, so `H` is a shortcut and the
//! way out is on screen. `,` and `.` are the steps' keys, `E` the mode's and
//! `G` the cog's, which works whether the controls show or not. Each glyph
//! is a small texture drawn at startup, since the bundled font covers
//! printable ASCII alone, in the theme's button text colour, and painted
//! again when the theme changes.
//!
//! The window stands off the panel by [`STACK_GAP`], clear of the controls.
//! Its height is capped to the room between the control bar and the
//! controls, less a margin each side, and its rows scroll under the wheel
//! when they do not fit.
//!
//! Every picture is a map of its net, and a click on a cell of it pans the
//! view the picture stands for to the cell's node and stops that view
//! framing its net by itself until its next Fit, as a pan with the mouse
//! does. A click on the canvas's picture pans the canvas's camera, the node
//! at the centre of the canvas; a node the drawing does not show, under a
//! [`ViewFilter`](crate::ViewFilter), is not panned to. A click on a pane's
//! picture pans that pane's own camera, the side panel's or the inner
//! window's, the node at the centre of the room the pane's fit frames its
//! drawing in; panes have no view filter. The side panel and an inner
//! window showing the same inner net share its view and so its picture,
//! and a click on it pans both. A click on an empty cell does nothing. One
//! function, `centre_in_room`, puts the node at the centre of the room for
//! the canvas and the panes alike.

use bevy::asset::RenderAssetUsages;
use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::ui::{FocusPolicy, RelativeCursorPosition};
use bevy::window::PrimaryWindow;

use crate::activity_window::{self, ActivityWindowRoot};
use crate::camera::{FitMargin, ViewCamera, canvas_right_inset, canvas_room};
use crate::controls::{BAR_HEIGHT, ControlButton, TOOLTIP_CHARS, truncate};
use crate::convert::ToBevy;
use crate::filter::FilterBar;
use crate::inner_nets::{InnerNets, Inners};
use crate::inner_views::SidePanel;
use crate::mirror::LayoutRes;
use crate::pane::Pane;
use crate::pane_render::{PaneCamera, PaneView, pane_room, pane_window};
use crate::remote::{InnerViewId, RemoteNet};
use crate::render::ViewCameraFilter;
use crate::selection::Inspector;
use crate::theme::{Paint, Theme};
use crate::thumbnail::{
    Activities, History, HistoryMode, NetActivity, RecordSettings, ThumbnailImage,
    ThumbnailSystems, blank_picture, paint_picture,
};

/// How far the panel stands off the canvas's edges, in logical pixels, and
/// the settings window off the bar and the controls.
const MARGIN: f32 = 8.0;
/// How far the panel's edges stand off the row of pictures, and the
/// controls' box's edges off its rows.
pub(crate) const PADDING: f32 = 6.0;
/// The gap between two pictures of the row, or between their columns when
/// a label is wider than its picture.
pub(crate) const THUMBNAIL_GAP: f32 = 6.0;
/// The gap between a picture and its label.
pub(crate) const LABEL_GAP: f32 = 2.0;
/// The panel's least width, padding included: room to point at, so that
/// the controls appear. A row narrower than the room left is centred.
pub(crate) const MIN_WIDTH: f32 = 40.0;
/// The panel's least height, padding included, as [`MIN_WIDTH`].
pub(crate) const MIN_HEIGHT: f32 = 40.0;
/// The gap between the panel's top edge and the controls' box, which the
/// controls' root covers, so that the pointer crossing it stays over them.
pub(crate) const CONTROLS_GAP: f32 = 2.0;
/// The gap between the controls' rows.
pub(crate) const CONTROLS_ROW_GAP: f32 = 4.0;
/// How high the history's slider is, its track and its thumb.
pub(crate) const SLIDER_HEIGHT: f32 = 14.0;
/// How wide a button of the controls is.
pub(crate) const BUTTON_WIDTH: f32 = 20.0;
/// How high a button of the controls is.
pub(crate) const BUTTON_HEIGHT: f32 = 18.0;
/// The gap between the controls' buttons.
pub(crate) const BUTTON_GAP: f32 = 4.0;
/// How high the line under the buttons is, and a picture's label: their
/// text at [`LINE_FONT_SIZE`] is a line of 10.8.
pub(crate) const LINE_HEIGHT: f32 = 11.0;
/// The size of the line's text and of the labels'.
const LINE_FONT_SIZE: f32 = 9.0;
/// How wide a character of a label is: the bundled font is monospace, each
/// character three fifths of the font's size across. A label is as wide as
/// its characters at this width, rounded up to a whole pixel, so that the
/// row's size is known before the layout measures the text.
const LABEL_CHAR_WIDTH: f32 = 0.6 * LINE_FONT_SIZE;
/// The name a picture's label gives a net that has none of its own: a net
/// in process, or a token that is itself a net, as a saved record names it.
const UNNAMED: &str = "net";
/// How many pixels each glyph is each way, in its texture and on screen.
const GLYPH_PX: u32 = 14;
/// The controls' buttons, left to right, and the name of each.
pub(crate) const BUTTONS: [(ControlButton, &str); 7] = [
    (ControlButton::HistoryOldest, "oldest"),
    (ControlButton::HistoryBack, "back"),
    (ControlButton::Play, "play"),
    (ControlButton::HistoryForward, "forward"),
    (ControlButton::HistoryNewest, "newest"),
    (ControlButton::HistoryMode, "mode"),
    (ControlButton::ActivityWindow, "settings"),
];
/// How wide the controls' box is: the buttons in a row and the padding
/// round them, 176 pixels.
pub(crate) const CONTROLS_WIDTH: f32 =
    BUTTONS.len() as f32 * BUTTON_WIDTH + (BUTTONS.len() - 1) as f32 * BUTTON_GAP + 2.0 * PADDING;
/// How high the controls' box is: the slider, the buttons and the line, the
/// gaps between them and the padding round them, 63 pixels.
pub(crate) const CONTROLS_HEIGHT: f32 =
    SLIDER_HEIGHT + BUTTON_HEIGHT + LINE_HEIGHT + 2.0 * CONTROLS_ROW_GAP + 2.0 * PADDING;
/// How far the settings window stands off the panel: the controls' height,
/// the gap under them and a little air, so that the window stands above
/// the controls.
pub(crate) const STACK_GAP: f32 = CONTROLS_HEIGHT + CONTROLS_GAP + 5.0;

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
    /// net's name, and for a pane's, which pane.
    pub(crate) tip: Option<String>,
}

/// The label under a picture: its net's name.
#[derive(Component, Debug)]
pub(crate) struct PictureLabel;

/// The controls' root, out of the layout: as wide as the panel, its bottom
/// on the panel's top edge, transparent, with the box centred in it.
/// Displayed while the pointer is over the panel or the controls.
#[derive(Component, Debug)]
pub(crate) struct ControlsRoot;

/// The controls' box, in the bar's colour: the slider, the buttons and the
/// line.
#[derive(Component, Debug)]
pub(crate) struct ControlsBox;

/// A node of the controls that the pointer over keeps them shown: the root,
/// the box, the slider and each button.
#[derive(Component, Debug)]
pub(crate) struct InControls;

/// The history's slider, which a press or a drag moves the position along.
#[derive(Component, Debug)]
pub(crate) struct HistoryTrack;

/// The thumb on the history's slider, at the position shown.
#[derive(Component, Debug)]
pub(crate) struct HistoryThumb;

/// The line along the history's slider.
#[derive(Component, Debug)]
pub(crate) struct HistoryRail;

/// The glyph on a button of the controls, by its button: a texture of
/// [`Glyphs`].
#[derive(Component, Debug, Clone, Copy)]
pub(crate) struct ControlGlyph(pub(crate) ControlButton);

/// The line under the controls' buttons: the mode, the bin or entry and
/// the moment shown, or `live`.
#[derive(Component, Debug)]
pub(crate) struct HistoryTime;

/// Whether a point, from the glyph's centre, is inside a shape, given half
/// the glyph's size.
type Shape = fn(Vec2, f32) -> bool;

/// Every glyph's texture, when the app has an `Assets<Image>`: one handle
/// per shape, each [`GLYPH_PX`] square.
#[derive(Resource, Debug, Clone)]
pub(crate) struct Glyphs {
    cog: Handle<Image>,
    play: Handle<Image>,
    pause: Handle<Image>,
    oldest: Handle<Image>,
    back: Handle<Image>,
    forward: Handle<Image>,
    newest: Handle<Image>,
    by_time: Handle<Image>,
    by_event: Handle<Image>,
}

impl Glyphs {
    /// Draws every glyph under `theme` into `images`.
    fn new(images: &mut Assets<Image>, theme: Theme) -> Self {
        let mut add = |inside: Shape| images.add(glyph_image(GLYPH_PX, theme, inside));
        Self {
            cog: add(cog_inside),
            play: add(play_inside),
            pause: add(pause_inside),
            oldest: add(oldest_inside),
            back: add(back_inside),
            forward: add(forward_inside),
            newest: add(newest_inside),
            by_time: add(hourglass_inside),
            by_event: add(ladder_inside),
        }
    }

    /// Every handle with the shape drawn into it.
    fn shapes(&self) -> [(&Handle<Image>, Shape); 9] {
        [
            (&self.cog, cog_inside),
            (&self.play, play_inside),
            (&self.pause, pause_inside),
            (&self.oldest, oldest_inside),
            (&self.back, back_inside),
            (&self.forward, forward_inside),
            (&self.newest, newest_inside),
            (&self.by_time, hourglass_inside),
            (&self.by_event, ladder_inside),
        ]
    }

    /// The glyph `button` shows: play's two bars while playing, the mode's
    /// hourglass by time and ladder by event.
    fn of(
        &self,
        button: ControlButton,
        playing: bool,
        mode: HistoryMode,
    ) -> Option<&Handle<Image>> {
        Some(match button {
            ControlButton::HistoryOldest => &self.oldest,
            ControlButton::HistoryBack => &self.back,
            ControlButton::Play if playing => &self.pause,
            ControlButton::Play => &self.play,
            ControlButton::HistoryForward => &self.forward,
            ControlButton::HistoryNewest => &self.newest,
            ControlButton::HistoryMode => match mode {
                HistoryMode::Bins => &self.by_time,
                HistoryMode::Events => &self.by_event,
            },
            ControlButton::ActivityWindow => &self.cog,
            _ => return None,
        })
    }
}

/// The panel's resource and systems, and the settings window's.
pub(crate) fn build(app: &mut App) {
    app.init_resource::<ThumbnailPanel>()
        .init_resource::<History>()
        .add_systems(Startup, spawn_stack)
        .add_systems(
            Update,
            (
                (place_stack, show_row, click_thumbnail, show_controls).after(ThumbnailSystems),
                drag_history.before(ThumbnailSystems),
                show_controls_root,
                paint_glyphs.run_if(resource_changed::<Theme>),
            ),
        );
    activity_window::build(app);
}

/// Spawns the stack at the canvas's bottom-right corner: the settings
/// window, hidden, then the panel, with its row holding the canvas's
/// picture and its controls hidden. The glyphs' textures are made here
/// when the app has an `Assets<Image>`; without one the glyphs' nodes stay
/// empty.
fn spawn_stack(
    mut commands: Commands,
    theme: Res<Theme>,
    panel: Res<ThumbnailPanel>,
    activities: Option<Res<Activities>>,
    record: Option<Res<RecordSettings>>,
    images: Option<ResMut<Assets<Image>>>,
) {
    let palette = theme.palette();
    let settings = activities
        .map(|activities| activities.settings().clone())
        .unwrap_or_default();
    let record = record.map(|record| record.clone()).unwrap_or_default();
    let glyphs = images.map(|mut images| Glyphs::new(&mut images, *theme));
    if let Some(glyphs) = &glyphs {
        commands.insert_resource(glyphs.clone());
    }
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
            activity_window::spawn_window(stack, &palette, &settings, &record, &panel);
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
                    spawn_controls(panel, &palette, glyphs.as_ref());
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

/// Spawns the controls, not displayed, above the panel being built: the
/// root out of the layout, and in it the box with the slider, the buttons
/// and the line.
fn spawn_controls(
    panel: &mut ChildSpawnerCommands,
    palette: &crate::theme::Palette,
    glyphs: Option<&Glyphs>,
) {
    panel
        .spawn((
            ControlsRoot,
            InControls,
            Node {
                display: Display::None,
                position_type: PositionType::Absolute,
                left: Val::Px(0.0),
                right: Val::Px(0.0),
                bottom: Val::Percent(100.0),
                padding: UiRect::bottom(Val::Px(CONTROLS_GAP)),
                justify_content: JustifyContent::Center,
                ..default()
            },
            // So that the pointer in the gap is over the controls, and no
            // click falls through it to the canvas.
            Interaction::None,
            FocusPolicy::Block,
            Name::new("petritype thumbnail controls"),
        ))
        .with_children(|root| {
            root.spawn((
                ControlsBox,
                InControls,
                Node {
                    width: Val::Px(CONTROLS_WIDTH),
                    flex_shrink: 0.0,
                    flex_direction: FlexDirection::Column,
                    row_gap: Val::Px(CONTROLS_ROW_GAP),
                    padding: UiRect::all(Val::Px(PADDING)),
                    ..default()
                },
                BackgroundColor(palette.bar),
                Paint::Bar,
                Interaction::None,
                FocusPolicy::Block,
                Name::new("petritype thumbnail controls box"),
            ))
            .with_children(|controls| {
                spawn_slider(controls, palette);
                controls
                    .spawn((
                        Node {
                            flex_direction: FlexDirection::Row,
                            column_gap: Val::Px(BUTTON_GAP),
                            height: Val::Px(BUTTON_HEIGHT),
                            ..default()
                        },
                        Name::new("petritype thumbnail controls buttons"),
                    ))
                    .with_children(|row| {
                        for (button, name) in BUTTONS {
                            let glyph = glyphs
                                .and_then(|glyphs| glyphs.of(button, false, HistoryMode::Bins))
                                .map_or_else(ImageNode::default, |handle| {
                                    ImageNode::new(handle.clone())
                                });
                            row.spawn((
                                Button,
                                button,
                                InControls,
                                Node {
                                    width: Val::Px(BUTTON_WIDTH),
                                    height: Val::Px(BUTTON_HEIGHT),
                                    flex_shrink: 0.0,
                                    justify_content: JustifyContent::Center,
                                    align_items: AlignItems::Center,
                                    ..default()
                                },
                                BackgroundColor(palette.button_idle),
                                Name::new(format!("petritype thumbnail {name}")),
                            ))
                            .with_children(|b| {
                                b.spawn((
                                    ControlGlyph(button),
                                    glyph,
                                    Node {
                                        width: Val::Px(GLYPH_PX as f32),
                                        height: Val::Px(GLYPH_PX as f32),
                                        ..default()
                                    },
                                ));
                            });
                        }
                    });
                controls.spawn((
                    HistoryTime,
                    Text::new("live"),
                    TextFont::from_font_size(LINE_FONT_SIZE),
                    TextLayout {
                        linebreak: LineBreak::NoWrap,
                        ..default()
                    },
                    TextColor(palette.text),
                    Paint::Text,
                    Node {
                        height: Val::Px(LINE_HEIGHT),
                        overflow: Overflow::clip(),
                        ..default()
                    },
                    Name::new("petritype history time"),
                ));
            });
        });
}

/// Spawns the history's slider, the box's width: the track, with its rail
/// and thumb.
fn spawn_slider(controls: &mut ChildSpawnerCommands, palette: &crate::theme::Palette) {
    controls
        .spawn((
            HistoryTrack,
            InControls,
            Node {
                height: Val::Px(SLIDER_HEIGHT),
                align_items: AlignItems::Center,
                ..default()
            },
            Interaction::None,
            RelativeCursorPosition::default(),
            FocusPolicy::Block,
            Name::new("petritype history track"),
        ))
        .with_children(|track| {
            track.spawn((
                HistoryRail,
                Node {
                    width: Val::Percent(100.0),
                    height: Val::Px(4.0),
                    ..default()
                },
                BackgroundColor(palette.button_idle),
            ));
            track.spawn((
                HistoryThumb,
                Node {
                    position_type: PositionType::Absolute,
                    top: Val::Px(1.0),
                    left: Val::Percent(100.0),
                    margin: UiRect::left(Val::Px(-5.0)),
                    width: Val::Px(10.0),
                    height: Val::Px(SLIDER_HEIGHT - 2.0),
                    border_radius: BorderRadius::MAX,
                    ..default()
                },
                BackgroundColor(palette.button_active),
            ));
        });
}

/// Where along the history's track, 0 to 1, the bin at `position` sits in
/// the range `first` to `last`.
pub(crate) fn history_share(position: u64, (first, last): (u64, u64)) -> f32 {
    if last <= first {
        return 1.0;
    }
    (position.clamp(first, last) - first) as f32 / (last - first) as f32
}

/// The bin a point `share` of the way along the history's track stands
/// for, in the range `first` to `last`: the nearest.
pub(crate) fn history_at(share: f32, (first, last): (u64, u64)) -> u64 {
    let share = if share.is_finite() {
        share.clamp(0.0, 1.0)
    } else {
        1.0
    };
    first + ((last - first) as f32 * share).round() as u64
}

/// While the history's slider is pressed, its position follows the pointer
/// along it: a click sets it, and a drag moves it. A press with the history
/// off turns it on at the newest first.
fn drag_history(
    tracks: Query<(&Interaction, &RelativeCursorPosition), With<HistoryTrack>>,
    activities: Option<Res<Activities>>,
    record: Option<Res<RecordSettings>>,
    history: Option<ResMut<History>>,
) {
    let Some(mut history) = history else {
        return;
    };
    for (interaction, cursor) in &tracks {
        if *interaction != Interaction::Pressed {
            continue;
        }
        if !history.is_on()
            && let (Some(activities), Some(record)) = (activities.as_deref(), record.as_deref())
        {
            history.turn_on_at_newest(activities, record);
        }
        if !history.is_on() {
            continue;
        }
        let (Some(at), Some(range)) = (cursor.normalized, history.range()) else {
            continue;
        };
        // From the left end, 0, to the right, 1: Bevy measures it from the
        // node's centre.
        let wanted = history_at(at.x + 0.5, range);
        if history.position() != wanted {
            history.seek(wanted);
        }
    }
}

/// Shows what the history is at on the panel and in its controls: the
/// canvas's picture outlined while it is on, and no other, the slider's
/// thumb at the position (at the newest while it is off), the line's text,
/// play's glyph and the mode's, and the rail and the thumb in the theme's
/// colours.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn show_controls(
    mut commands: Commands,
    history: Option<Res<History>>,
    theme: Res<Theme>,
    mut pictures: Query<(Entity, &ThumbnailPicture, Option<&mut Outline>)>,
    mut thumbs: Query<(&mut Node, &mut BackgroundColor), With<HistoryThumb>>,
    mut rails: Query<&mut BackgroundColor, (With<HistoryRail>, Without<HistoryThumb>)>,
    mut lines: Query<&mut Text, With<HistoryTime>>,
    glyphs: Option<Res<Glyphs>>,
    mut images: Query<(&ControlGlyph, &mut ImageNode)>,
) {
    let history = history.as_deref();
    let on = history.is_some_and(History::is_on);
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
    let share = history.filter(|_| on).map_or(1.0, |history| {
        history
            .range()
            .map_or(1.0, |range| history_share(history.position(), range))
    });
    let left = Val::Percent(100.0 * share);
    for (mut node, mut colour) in &mut thumbs {
        if node.left != left {
            node.left = left;
        }
        if colour.0 != palette.button_active {
            colour.0 = palette.button_active;
        }
    }
    for mut colour in &mut rails {
        if colour.0 != palette.button_idle {
            colour.0 = palette.button_idle;
        }
    }
    let line = match history.filter(|_| on) {
        Some(history) => history.time_text(),
        None => "live".to_string(),
    };
    for mut text in &mut lines {
        if text.0 != line {
            text.0.clone_from(&line);
        }
    }
    let Some(glyphs) = glyphs else {
        return;
    };
    let playing = history.is_some_and(History::is_playing);
    let mode = history.map_or(HistoryMode::default(), History::mode);
    for (&ControlGlyph(button), mut node) in &mut images {
        if let Some(glyph) = glyphs.of(button, playing, mode)
            && node.image != *glyph
        {
            node.image = glyph.clone();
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
    /// own.
    tip: Option<String>,
}

/// The row the frame draws, left to right: the canvas's picture, then,
/// while [`ThumbnailPanel::thumbnails_for_panes`] is on, each pane's in
/// the order [`Activities::views`] gives, every one at one cell size, the
/// largest the panel's [`fit`](ThumbnailPanel::fit) gives every grid, and
/// named by `name`. Empty while the canvas has no activity yet.
fn plan_row<'a>(
    panel: &ThumbnailPanel,
    activities: Option<&'a Activities>,
    name: impl Fn(PictureOf) -> String,
) -> Vec<Planned<'a>> {
    let Some(activities) = activities else {
        return Vec::new();
    };
    let Some(canvas) = activities.canvas() else {
        return Vec::new();
    };
    let panes = activities
        .views()
        .filter(|_| panel.thumbnails_for_panes)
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

/// How far left of centred the controls' box stands over a panel
/// `panel_width` wide: none while it overhangs the panel's right edge by no
/// more than the margin less [`CONTROLS_GAP`], and the rest otherwise, so
/// that it stays [`CONTROLS_GAP`] inside the canvas's right edge.
fn controls_shift(panel_width: f32) -> f32 {
    let overhang = ((CONTROLS_WIDTH - panel_width) / 2.0).max(0.0);
    (overhang - (MARGIN - CONTROLS_GAP)).max(0.0)
}

/// The settings window's greatest height in a window `window_height`
/// high: the room between the control bar's bottom and the controls' top
/// over a panel `panel_height` high, less [`MARGIN`] each side, or with the
/// panel hidden, `None`, the room down to the stack's bottom less the
/// margin under the bar.
pub(crate) fn settings_cap(window_height: f32, panel_height: Option<f32>) -> f32 {
    let bottom = window_height - MARGIN;
    let room = match panel_height {
        Some(panel) => bottom - panel - CONTROLS_GAP - CONTROLS_HEIGHT - BAR_HEIGHT - 2.0 * MARGIN,
        None => bottom - BAR_HEIGHT - MARGIN,
    };
    room.max(0.0)
}

/// Keeps the stack at the canvas's bottom-right corner, left of the
/// inspector and the side panel while they are open; the panel shown while
/// it is open and there is a net to show; the controls' box on the canvas,
/// over the panel round the row [`plan_row`] gives; and the settings
/// window's height capped to the room the primary window leaves it.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn place_stack(
    panel: Res<ThumbnailPanel>,
    inspector: Res<Inspector>,
    side: Res<SidePanel>,
    activities: Option<Res<Activities>>,
    inner: InnerNets,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut stacks: Query<&mut Node, With<ThumbnailStack>>,
    mut roots: Query<&mut Node, (With<ThumbnailPanelRoot>, Without<ThumbnailStack>)>,
    mut boxes: Query<
        &mut Node,
        (
            With<ControlsBox>,
            Without<ThumbnailStack>,
            Without<ThumbnailPanelRoot>,
        ),
    >,
    mut settings: Query<
        &mut Node,
        (
            With<ActivityWindowRoot>,
            Without<ThumbnailStack>,
            Without<ThumbnailPanelRoot>,
            Without<ControlsBox>,
        ),
    >,
) {
    let right = Val::Px(MARGIN + canvas_right_inset(inspector.open, side.open));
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
    let row = plan_row(&panel, activities, |of| name_of(inner.get(), of));
    let size = panel_size(row_size(&row));
    let left = Val::Px(-controls_shift(size.x));
    for mut node in &mut boxes {
        if node.left != left {
            node.left = left;
        }
    }
    let cap = windows.single().map_or(Val::Auto, |window| {
        Val::Px(settings_cap(window.height(), shown.then_some(size.y)))
    });
    for mut node in &mut settings {
        if node.max_height != cap {
            node.max_height = cap;
        }
    }
}

/// Shows the controls while the pointer is over the panel: its padding, the
/// thumbnail, or the controls' root (the gap under the box included), the
/// box, the slider or a button; and while the slider is pressed, wherever
/// the pointer has gone since. Bevy UI hovers the topmost of these alone,
/// and a node not displayed is under no pointer, so the pointer on the
/// hidden controls' spot hovers nothing of these, and the pointer coming
/// up from the panel finds them shown.
#[allow(clippy::type_complexity)]
fn show_controls_root(
    over: Query<
        &Interaction,
        Or<(
            With<ThumbnailPanelRoot>,
            With<ThumbnailPicture>,
            With<InControls>,
        )>,
    >,
    mut roots: Query<&mut Node, With<ControlsRoot>>,
) {
    let wanted = if over.iter().any(|i| *i != Interaction::None) {
        Display::Flex
    } else {
        Display::None
    };
    for mut node in &mut roots {
        if node.display != wanted {
            node.display = wanted;
        }
    }
}

/// The colour the glyphs are drawn in under `theme`: its button text
/// colour, as sRGB bytes.
fn glyph_colour(theme: Theme) -> [u8; 3] {
    let [red, green, blue, _] = theme.palette().button_text.to_srgba().to_u8_array();
    [red, green, blue]
}

/// A glyph's texture under `theme`, `size` pixels square, of the shape
/// `inside` describes.
fn glyph_image(size: u32, theme: Theme, inside: impl Fn(Vec2, f32) -> bool) -> Image {
    Image::new(
        Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        glyph_pixels(size, glyph_colour(theme), inside),
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    )
}

/// A glyph `size` pixels square in `colour`, as RGBA bytes row by row.
/// `inside` says whether a point is in the shape, given the point from the
/// centre, `y` down, and half the size. Each pixel's alpha is the share of
/// it the shape covers, from four samples each way, so that the edges are
/// smooth; its colour is `colour` throughout.
fn glyph_pixels(
    size: u32,
    [red, green, blue]: [u8; 3],
    inside: impl Fn(Vec2, f32) -> bool,
) -> Vec<u8> {
    const SAMPLES: u32 = 4;
    let half = size as f32 / 2.0;
    let mut bytes = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let mut covered = 0;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let at = Vec2::new(
                        x as f32 + (sx as f32 + 0.5) / SAMPLES as f32 - half,
                        y as f32 + (sy as f32 + 0.5) / SAMPLES as f32 - half,
                    );
                    covered += u32::from(inside(at, half));
                }
            }
            let alpha = (covered * 255 + SAMPLES * SAMPLES / 2) / (SAMPLES * SAMPLES);
            bytes.extend_from_slice(&[red, green, blue, alpha as u8]);
        }
    }
    bytes
}

/// How thick the strokes of the chevrons, the hourglass's bars and the
/// ladder are, in pixels.
const STROKE: f32 = 2.0;

/// How far `at` is from the segment `a` to `b`.
fn segment_distance(at: Vec2, a: Vec2, b: Vec2) -> f32 {
    let along = b - a;
    let t = (at - a).dot(along) / along.length_squared().max(f32::EPSILON);
    at.distance(a + along * t.clamp(0.0, 1.0))
}

/// The cog: a ring round a hole, with eight teeth out to the edge along the
/// axes and the diagonals.
fn cog_inside(at: Vec2, half: f32) -> bool {
    // As shares of half the size: the hole's radius, the ring's, how far
    // the teeth reach, and half a tooth's width.
    let (hole, ring, reach, tooth) = (0.34 * half, 0.66 * half, half, 0.2 * half);
    let r = at.length();
    if r < hole || r > reach {
        return false;
    }
    r <= ring
        || (0..8).any(|k| {
            let axis = Vec2::from_angle(k as f32 * std::f32::consts::FRAC_PI_4);
            at.dot(axis) > 0.0 && at.perp_dot(axis).abs() <= tooth
        })
}

/// The play glyph: a solid triangle pointing right, its base at the left.
fn play_inside(at: Vec2, half: f32) -> bool {
    let (base, tip, height) = (-0.7 * half, 0.8 * half, 0.8 * half);
    at.x >= base && at.y.abs() <= height * (tip - at.x) / (tip - base)
}

/// The pause glyph: two upright bars, a gap between them a fifth of the
/// width.
fn pause_inside(at: Vec2, half: f32) -> bool {
    (0.2 * half..=0.8 * half).contains(&at.x.abs()) && at.y.abs() <= 0.8 * half
}

/// A step forward, `›`: two strokes from the top left to the middle right
/// and on to the bottom left.
fn forward_inside(at: Vec2, half: f32) -> bool {
    let (top, tip, bottom) = (
        Vec2::new(-0.3 * half, -0.7 * half),
        Vec2::new(0.3 * half, 0.0),
        Vec2::new(-0.3 * half, 0.7 * half),
    );
    segment_distance(at, top, tip).min(segment_distance(at, tip, bottom)) <= STROKE / 2.0
}

/// A step back, `‹`: the step forward mirrored.
fn back_inside(at: Vec2, half: f32) -> bool {
    forward_inside(Vec2::new(-at.x, at.y), half)
}

/// The jump to the newest, `»`: two steps forward side by side.
fn newest_inside(at: Vec2, half: f32) -> bool {
    [-0.4, 0.4]
        .iter()
        .any(|&dx| forward_inside(at - Vec2::new(dx * half, 0.0), half))
}

/// The jump to the oldest, `«`: the jump to the newest mirrored.
fn oldest_inside(at: Vec2, half: f32) -> bool {
    newest_inside(Vec2::new(-at.x, at.y), half)
}

/// By time: an hourglass, two solid triangles tip to tip at the centre,
/// with a bar along each base.
fn hourglass_inside(at: Vec2, half: f32) -> bool {
    let (base, span) = (0.8 * half, 0.6 * half);
    let (x, y) = (at.x.abs(), at.y.abs());
    let glass = y <= base && x <= span * y / base;
    let bar = (y - base).abs() <= STROKE / 2.0 && x <= span;
    glass || bar
}

/// By event: a ladder, two uprights and three rungs between them.
fn ladder_inside(at: Vec2, half: f32) -> bool {
    let (rail, reach) = (0.45 * half, 0.85 * half);
    let upright = (at.x.abs() - rail).abs() <= STROKE / 2.0 && at.y.abs() <= reach;
    let rung = at.x.abs() <= rail
        && [-0.5, 0.0, 0.5]
            .iter()
            .any(|&y| (at.y - y * half).abs() <= STROKE / 2.0);
    upright || rung
}

/// Paints every glyph again in the theme's button text colour, when the
/// theme changes. Each texture keeps its handle; without an
/// `Assets<Image>` there is no texture to paint.
fn paint_glyphs(
    theme: Res<Theme>,
    glyphs: Option<Res<Glyphs>>,
    images: Option<ResMut<Assets<Image>>>,
) {
    let (Some(glyphs), Some(mut images)) = (glyphs, images) else {
        return;
    };
    let colour = glyph_colour(*theme);
    for (handle, inside) in glyphs.shapes() {
        if let Some(mut image) = images.get_mut(handle) {
            image.data = Some(glyph_pixels(GLYPH_PX, colour, inside));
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
    theme: Res<Theme>,
    mut images: Option<ResMut<Assets<Image>>>,
    rows: Query<(Entity, Option<&Children>), With<ThumbnailRow>>,
    slots: Query<(&PictureSlot, &Children)>,
    mut pictures: Query<(&mut ThumbnailPicture, &mut Node, &mut ImageNode)>,
    mut labels: Query<(&mut Node, &mut Text), (With<PictureLabel>, Without<ThumbnailPicture>)>,
) {
    let Ok((row, children)) = rows.single() else {
        return;
    };
    let plan = plan_row(&panel, activities.as_deref(), |of| name_of(inner.get(), of));
    let theme = *theme;
    let palette = theme.palette();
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
                    planned.net.activity(),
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
                            paint_pane(planned.net, theme, &mut image, images);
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

/// Paints a pane's picture again from `net`'s live model and grid, giving
/// it a texture first if it has none of its own: a picture spawned before
/// the app had images has the default handle.
fn paint_pane(net: &NetActivity, theme: Theme, image: &mut ImageNode, images: &mut Assets<Image>) {
    if image.image == Handle::default() || !images.contains(&image.image) {
        image.image = images.add(blank_picture(theme));
    }
    if let Some(mut texture) = images.get_mut(&image.image) {
        paint_picture(net.activity(), net.grid(), theme, &mut texture);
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

/// Where a camera stands for `target`, a point in the world, to be drawn at
/// the centre of `room`, a part of a view `size` big, both in logical
/// pixels with the origin top left, at `scale` world units a pixel. The
/// camera's position is the world point at the view's centre, so it stands
/// off `target` by the room's centre's offset from the view's, scaled, with
/// the screen's y down and the world's up.
pub(crate) fn centre_in_room(target: Vec2, room: Rect, size: Vec2, scale: f32) -> Vec2 {
    let offset = Vec2::new(
        room.center().x - size.x / 2.0,
        size.y / 2.0 - room.center().y,
    );
    target - offset * scale
}

/// A press on a cell of a picture pans the view the picture stands for to
/// the cell's node, by [`centre_in_room`], and stops that view framing its
/// net by itself until its next Fit, as a pan with the mouse does. For the
/// canvas's picture, the canvas's camera, the node at the centre of the
/// room the drawing has; a node the drawing does not show is not panned
/// to. For a pane's picture, the pane's own camera, the side panel's or an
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
    (inspector, side, filter_bar, margin): (
        Res<Inspector>,
        Res<SidePanel>,
        Option<Res<FilterBar>>,
        Option<Res<FitMargin>>,
    ),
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
                let Some(target) = layout.position_of(node).map(ToBevy::to_bevy) else {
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
                        let room = margin.shrink(canvas_room(
                            size,
                            inspector.open,
                            side.open,
                            filter_bar.as_deref().is_some_and(|bar| bar.open),
                        ));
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
                    let Some(position) = pane.layout().position_of(node) else {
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
    fn the_history_track_maps_its_ends_to_the_oldest_and_newest_bins() {
        assert_eq!(history_share(10, (10, 20)), 0.0);
        assert_eq!(history_share(20, (10, 20)), 1.0);
        assert_eq!(history_share(15, (10, 20)), 0.5);
        assert_eq!(history_share(3, (10, 20)), 0.0, "clamped to the oldest");
        assert_eq!(history_share(7, (7, 7)), 1.0, "one bin: at the end");
        assert_eq!(history_at(0.0, (10, 20)), 10);
        assert_eq!(history_at(1.0, (10, 20)), 20);
        assert_eq!(history_at(0.46, (10, 20)), 15, "the nearest");
        assert_eq!(history_at(-1.0, (10, 20)), 10);
        assert_eq!(history_at(f32::NAN, (10, 20)), 20);
        for position in 10..=20 {
            assert_eq!(
                history_at(history_share(position, (10, 20)), (10, 20)),
                position
            );
        }
    }

    #[test]
    fn the_history_time_is_minutes_seconds_and_tenths() {
        use std::time::Duration;

        use crate::thumbnail::clock_text;
        assert_eq!(clock_text(Duration::ZERO), "0:00.0");
        assert_eq!(clock_text(Duration::from_millis(5_370)), "0:05.3");
        assert_eq!(clock_text(Duration::from_secs(600)), "10:00.0");
        assert_eq!(clock_text(Duration::from_millis(3_661_900)), "61:01.9");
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
    fn the_camera_centring_a_node_in_a_room_draws_it_at_the_rooms_centre() {
        use crate::camera::screen_to_world;
        let target = Vec2::new(100_120.0, -99_940.0);
        let size = Vec2::new(1280.0, 720.0);
        for (room, scale) in [
            (Rect::from_corners(Vec2::ZERO, size), 1.0),
            (Rect::new(300.0, 52.0, 860.0, 720.0), 0.5),
            (Rect::new(12.0, 44.0, 708.0, 528.0), 3.0),
        ] {
            let camera = centre_in_room(target, room, size, scale);
            let drawn = screen_to_world(room.center(), size, camera, scale);
            assert!(
                drawn.distance(target) < 1e-2,
                "{room:?} at {scale}: the room's centre shows {drawn}"
            );
        }
        assert_eq!(
            centre_in_room(target, Rect::from_corners(Vec2::ZERO, size), size, 2.0),
            target,
            "a room the whole view: the camera on the node"
        );
    }

    /// The alpha of the pixel under `at`, measured from the glyph's centre.
    fn alpha(pixels: &[u8], size: u32, at: Vec2) -> u8 {
        let half = size as f32 / 2.0;
        let (x, y) = ((at.x + half).floor() as u32, (at.y + half).floor() as u32);
        pixels[((y * size + x) * 4 + 3) as usize]
    }

    #[test]
    fn the_cog_is_a_ring_with_eight_teeth_round_a_hole() {
        const COG_PX: u32 = GLYPH_PX;
        let pixels = glyph_pixels(COG_PX, [10, 20, 30], cog_inside);
        assert_eq!(pixels.len(), (COG_PX * COG_PX * 4) as usize);
        for pixel in pixels.chunks(4) {
            assert_eq!(&pixel[..3], &[10, 20, 30], "one colour throughout");
        }
        let half = COG_PX as f32 / 2.0;
        assert_eq!(alpha(&pixels, COG_PX, Vec2::ZERO), 0, "the hole");
        assert_eq!(
            alpha(&pixels, COG_PX, Vec2::new(-half, -half)),
            0,
            "a corner"
        );
        // The ring, between two teeth.
        let between = Vec2::from_angle(std::f32::consts::PI / 8.0);
        assert_eq!(alpha(&pixels, COG_PX, between * 0.5 * half), 255);
        // Round a circle through the teeth, outside the ring: eight runs lit.
        let mut runs = 0;
        let mut was = false;
        for step in 0..360 {
            let angle = (step as f32).to_radians();
            let lit = alpha(&pixels, COG_PX, Vec2::from_angle(angle) * 0.85 * half) > 127;
            if lit && !was {
                runs += 1;
            }
            was = lit;
        }
        // A tooth at the start of the circle is counted where it ends.
        let first = alpha(&pixels, COG_PX, Vec2::new(0.85 * half, 0.0)) > 127;
        if first && was {
            runs -= 1;
        }
        assert_eq!(runs, 8, "eight teeth");
    }

    #[test]
    fn the_play_glyph_is_a_solid_triangle_and_the_pause_glyph_two_bars() {
        let size = GLYPH_PX;
        let half = size as f32 / 2.0;
        let play = glyph_pixels(size, [1, 2, 3], play_inside);
        assert_eq!(play.len(), (size * size * 4) as usize);
        assert_eq!(alpha(&play, size, Vec2::ZERO), 255, "the middle is solid");
        assert_eq!(
            alpha(&play, size, Vec2::new(-0.5 * half, -0.55 * half)),
            255,
            "the base is tall"
        );
        assert_eq!(
            alpha(&play, size, Vec2::new(0.9 * half, -0.9 * half)),
            0,
            "the top-right corner is outside the triangle"
        );
        assert_eq!(
            alpha(&play, size, Vec2::new(0.9 * half, 0.9 * half)),
            0,
            "the bottom-right corner is outside the triangle"
        );
        assert_eq!(
            alpha(&play, size, Vec2::new(-0.9 * half, 0.0)),
            0,
            "left of the base"
        );
        let pause = glyph_pixels(size, [1, 2, 3], pause_inside);
        assert_eq!(
            alpha(&pause, size, Vec2::ZERO),
            0,
            "the gap between the bars"
        );
        for x in [-0.4 * half, 0.4 * half] {
            assert_eq!(alpha(&pause, size, Vec2::new(x, 0.0)), 255, "a bar");
            assert_eq!(
                alpha(&pause, size, Vec2::new(x, -0.95 * half)),
                0,
                "above a bar"
            );
        }
        assert_eq!(
            alpha(&pause, size, Vec2::new(-0.9 * half, 0.0)),
            0,
            "left of the bars"
        );
    }

    /// Whether the pixel under each point is lit (`true`, at least three
    /// quarters covered) or dark (`false`, at most a quarter), in a glyph of
    /// `inside` at [`GLYPH_PX`], the points as shares of half the size.
    fn assert_shape(what: &str, inside: Shape, points: &[((f32, f32), bool)]) {
        let pixels = glyph_pixels(GLYPH_PX, [1, 2, 3], inside);
        assert_eq!(pixels.len(), (GLYPH_PX * GLYPH_PX * 4) as usize);
        let half = GLYPH_PX as f32 / 2.0;
        for &((x, y), lit) in points {
            let a = alpha(&pixels, GLYPH_PX, Vec2::new(x * half, y * half));
            if lit {
                assert!(a >= 191, "{what}: ({x}, {y}) lit, alpha {a}");
            } else {
                assert!(a <= 64, "{what}: ({x}, {y}) dark, alpha {a}");
            }
        }
    }

    #[test]
    fn the_chevrons_point_the_way_they_step_and_the_jumps_are_two_of_them() {
        // `›`: the ends at the left, the tip at the right, open between.
        let forward = [
            ((-0.3, -0.7), true),
            ((0.0, -0.35), true),
            ((0.3, 0.0), true),
            ((0.0, 0.35), true),
            ((-0.3, 0.7), true),
            ((-0.3, 0.0), false),
            ((0.7, 0.0), false),
            ((0.3, -0.7), false),
            ((-0.9, -0.9), false),
        ];
        assert_shape("forward", forward_inside, &forward);
        let mirrored: Vec<_> = forward
            .iter()
            .map(|&((x, y), lit)| ((-x, y), lit))
            .collect();
        assert_shape("back", back_inside, &mirrored);
        // `»`: a chevron's tip at each offset, and the gap between their
        // ends and the left one's tip.
        let newest = [
            ((-0.1, 0.0), true),
            ((0.7, 0.0), true),
            ((-0.7, -0.7), true),
            ((0.1, 0.7), true),
            ((-0.7, 0.0), false),
            ((0.3, 0.0), false),
            ((0.9, -0.7), false),
        ];
        assert_shape("newest", newest_inside, &newest);
        let mirrored: Vec<_> = newest.iter().map(|&((x, y), lit)| ((-x, y), lit)).collect();
        assert_shape("oldest", oldest_inside, &mirrored);
    }

    #[test]
    fn the_hourglass_is_two_triangles_tip_to_tip_between_two_bars_and_the_ladder_two_uprights_and_three_rungs()
     {
        let hourglass = [
            ((0.3, 0.0), false),
            ((0.0, -0.5), true),
            ((0.0, 0.5), true),
            ((0.5, -0.8), true),
            ((-0.5, 0.8), true),
            ((0.5, 0.0), false),
            ((-0.5, 0.0), false),
            ((0.9, -0.8), false),
            ((0.8, 0.5), false),
        ];
        assert_shape("hourglass", hourglass_inside, &hourglass);
        let ladder = [
            ((-0.45, 0.25), true),
            ((0.45, -0.75), true),
            ((0.0, -0.5), true),
            ((0.0, 0.0), true),
            ((0.0, 0.5), true),
            ((0.0, 0.25), false),
            ((0.0, -0.25), false),
            ((0.8, 0.0), false),
            ((0.0, 0.85), false),
            ((-0.45, -0.98), false),
        ];
        assert_shape("ladder", ladder_inside, &ladder);
    }

    #[test]
    fn every_glyph_takes_the_themes_button_text_colour_and_again_when_the_theme_toggles() {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .insert_resource(Theme::Dark)
            .add_systems(Update, paint_glyphs.run_if(resource_changed::<Theme>));
        let glyphs = Glyphs::new(
            &mut app.world_mut().resource_mut::<Assets<Image>>(),
            Theme::Dark,
        );
        app.insert_resource(glyphs.clone());
        app.update();
        let colour = |app: &App, handle: &Handle<Image>| {
            let image = app
                .world()
                .resource::<Assets<Image>>()
                .get(handle)
                .expect("the glyph's texture");
            assert_eq!(
                image.texture_descriptor.size.width, GLYPH_PX,
                "every glyph {GLYPH_PX} square"
            );
            let data = image.data.as_ref().expect("pixels");
            [data[0], data[1], data[2]]
        };
        let handles: Vec<Handle<Image>> = glyphs
            .shapes()
            .iter()
            .map(|(handle, _)| (*handle).clone())
            .collect();
        let distinct: std::collections::HashSet<_> = handles.iter().map(Handle::id).collect();
        assert_eq!(distinct.len(), 9, "a texture per shape");
        for handle in &handles {
            assert_eq!(colour(&app, handle), glyph_colour(Theme::Dark));
        }
        *app.world_mut().resource_mut::<Theme>() = Theme::Light;
        app.update();
        for handle in &handles {
            assert_eq!(colour(&app, handle), glyph_colour(Theme::Light));
        }
        assert_ne!(glyph_colour(Theme::Light), glyph_colour(Theme::Dark));
        // Each button shows its glyph, play and the mode by the history.
        for (button, _) in BUTTONS {
            assert!(
                glyphs.of(button, false, HistoryMode::Bins).is_some(),
                "{button:?}"
            );
        }
        assert_eq!(
            glyphs.of(ControlButton::Play, false, HistoryMode::Bins),
            Some(&glyphs.play)
        );
        assert_eq!(
            glyphs.of(ControlButton::Play, true, HistoryMode::Bins),
            Some(&glyphs.pause)
        );
        assert_eq!(
            glyphs.of(ControlButton::HistoryMode, false, HistoryMode::Bins),
            Some(&glyphs.by_time)
        );
        assert_eq!(
            glyphs.of(ControlButton::HistoryMode, false, HistoryMode::Events),
            Some(&glyphs.by_event)
        );
    }

    #[test]
    fn the_controls_box_is_the_buttons_and_the_rows_and_stays_on_the_canvas() {
        assert_eq!(
            CONTROLS_WIDTH, 176.0,
            "seven buttons, six gaps, the padding"
        );
        assert_eq!(CONTROLS_HEIGHT, 63.0, "three rows, two gaps, the padding");
        assert_eq!(STACK_GAP, 70.0);
        // Centred while it overhangs the panel by no more than the margin
        // less the gap, then shifted left by the rest.
        assert_eq!(controls_shift(400.0), 0.0, "narrower than the panel");
        assert_eq!(controls_shift(CONTROLS_WIDTH), 0.0);
        assert_eq!(
            controls_shift(CONTROLS_WIDTH - 12.0),
            0.0,
            "6 over each side"
        );
        assert_eq!(controls_shift(CONTROLS_WIDTH - 20.0), 4.0);
        assert_eq!(
            controls_shift(MIN_WIDTH),
            62.0,
            "68 over each side, 62 back"
        );
        // The window's cap: the room between the bar and the controls, less
        // a margin each side.
        assert_eq!(settings_cap(720.0, Some(112.0)), 479.0);
        assert_eq!(settings_cap(720.0, None), 664.0);
        assert_eq!(settings_cap(100.0, Some(112.0)), 0.0);
    }
}
