//! The thumbnail panel: the canvas's activity thumbnail at the canvas's
//! bottom-right corner, its controls above it, and the activity settings
//! window above those.
//!
//! Bevy UI, so this needs `DefaultPlugins`; it is added with the control
//! bar by [`RenderPlugin`](crate::RenderPlugin), and draws what
//! [`ThumbnailPlugin`](crate::ThumbnailPlugin) keeps. The panel and the
//! window sit in one column at the corner of the canvas: left of the
//! inspector and of the side panel while they are open, the settings window
//! on top. The panel is the thumbnail and its padding: the texture of the
//! net the canvas shows, outer or inner, each cell a square of a whole
//! number of pixels, scaled by whole pixels and sampled nearest so that the
//! cells stay crisp. The panel's [`fit`](ThumbnailPanel::fit) gives the cell
//! size: by default the largest that fits the grid into a box of 160 by 100
//! pixels, up to 16 ([`CellSize`]), so a small net is drawn large and a
//! large one small. A net too large for the box at a pixel a cell is drawn
//! whole at a pixel a cell, and the panel grows past the box. The panel is
//! at least [`MIN_WIDTH`] by [`MIN_HEIGHT`], a floor to point at, the
//! thumbnail centred in it when that is more. `M` hides and shows the panel;
//! it is shown at first. While the [`History`] is on, the panel carries a
//! 1 pixel outline in the theme's active colour, drawn outside it, which
//! moves nothing.
//!
//! Everything that acts on the thumbnail is in one control panel, which
//! appears above the panel while the pointer is over the panel, the
//! thumbnail or the controls, as Bevy UI's `Interaction` on each says, and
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
//! A click on a cell pans the canvas's camera to its node, which the
//! drawing shows at the centre of the canvas, and stops the camera framing
//! the net by itself, as a pan with the mouse does. A node the drawing
//! does not show, under a [`ViewFilter`](crate::ViewFilter), is not
//! panned to.

use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::ui::{FocusPolicy, RelativeCursorPosition};
use bevy::window::PrimaryWindow;

use crate::activity_window::{self, ActivityWindowRoot};
use crate::camera::{FitMargin, INSPECTOR_WIDTH, ViewCamera, canvas_margin, fit_room};
use crate::controls::{BAR_HEIGHT, ControlButton};
use crate::convert::ToBevy;
use crate::filter::FilterBar;
use crate::inner_views::SidePanel;
use crate::mirror::LayoutRes;
use crate::pane_render::SIDE_PANEL_WIDTH;
use crate::render::ViewCameraFilter;
use crate::selection::Inspector;
use crate::theme::{Paint, Theme};
use crate::thumbnail::{
    Activities, History, HistoryMode, RecordSettings, ThumbnailImage, ThumbnailSystems,
};

/// How far the panel stands off the canvas's edges, in logical pixels, and
/// the settings window off the bar and the controls.
const MARGIN: f32 = 8.0;
/// How far the panel's edges stand off the thumbnail, and the controls'
/// box's edges off its rows.
pub(crate) const PADDING: f32 = 6.0;
/// The panel's least width, padding included: room to point at, so that
/// the controls appear. A thumbnail narrower than the room left is centred.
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
/// How high the line under the buttons is: its text at [`LINE_FONT_SIZE`]
/// is a line of 10.8.
pub(crate) const LINE_HEIGHT: f32 = 11.0;
/// The size of the line's text.
const LINE_FONT_SIZE: f32 = 9.0;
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

/// Whether the thumbnail panel is shown, and how big a cell is drawn.
/// Shown at first; `M` hides and shows it.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThumbnailPanel {
    /// Whether the panel is shown.
    pub open: bool,
    /// How many logical pixels a cell is each way: fitted to a box of 160
    /// by 100 by default ([`CellSize::default`]), or fixed.
    pub fit: CellSize,
}

impl Default for ThumbnailPanel {
    fn default() -> Self {
        Self {
            open: true,
            fit: CellSize::default(),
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

/// The thumbnail itself: the texture, in a node a whole number of pixels
/// per cell.
#[derive(Component, Debug)]
pub(crate) struct ThumbnailPicture;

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
                (place_stack, show_picture, click_thumbnail, show_controls).after(ThumbnailSystems),
                drag_history.before(ThumbnailSystems),
                show_controls_root,
                paint_glyphs.run_if(resource_changed::<Theme>),
            ),
        );
    activity_window::build(app);
}

/// Spawns the stack at the canvas's bottom-right corner: the settings
/// window, hidden, then the panel, its controls hidden. The glyphs'
/// textures are made here when the app has an `Assets<Image>`; without one
/// the glyphs' nodes stay empty.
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
            activity_window::spawn_window(stack, &palette, &settings, &record);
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
                    panel.spawn((
                        ThumbnailPicture,
                        ImageNode::default(),
                        Node {
                            width: Val::Px(0.0),
                            height: Val::Px(0.0),
                            ..default()
                        },
                        Interaction::None,
                        RelativeCursorPosition::default(),
                        FocusPolicy::Block,
                        Name::new("petritype thumbnail"),
                    ));
                    spawn_controls(panel, &palette, glyphs.as_ref());
                });
        });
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
/// panel's outline while it is on, the slider's thumb at the position (at
/// the newest while it is off), the line's text, play's glyph and the
/// mode's, and the rail and the thumb in the theme's colours.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn show_controls(
    mut commands: Commands,
    history: Option<Res<History>>,
    theme: Res<Theme>,
    mut panels: Query<(Entity, Option<&mut Outline>), With<ThumbnailPanelRoot>>,
    mut thumbs: Query<(&mut Node, &mut BackgroundColor), With<HistoryThumb>>,
    mut rails: Query<&mut BackgroundColor, (With<HistoryRail>, Without<HistoryThumb>)>,
    mut lines: Query<&mut Text, With<HistoryTime>>,
    glyphs: Option<Res<Glyphs>>,
    mut images: Query<(&ControlGlyph, &mut ImageNode)>,
) {
    let history = history.as_deref();
    let on = history.is_some_and(History::is_on);
    let palette = theme.palette();
    for (panel, outline) in &mut panels {
        match (on, outline) {
            (true, Some(mut outline)) => {
                if outline.color != palette.button_active {
                    outline.color = palette.button_active;
                }
            }
            (true, None) => {
                commands.entity(panel).insert(Outline::new(
                    Val::Px(1.0),
                    Val::ZERO,
                    palette.button_active,
                ));
            }
            (false, Some(_)) => {
                commands.entity(panel).remove::<Outline>();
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

/// The thumbnail's size on screen, in logical pixels: the canvas's grid at
/// the whole number of pixels a cell `fit` gives it.
fn picture_size(fit: CellSize, activities: Option<&Activities>) -> Vec2 {
    let (columns, rows) = activities
        .and_then(Activities::canvas)
        .map_or((0, 0), |shown| {
            (shown.grid().columns(), shown.grid().rows())
        });
    let cell = fit.cell_px(columns, rows) as f32;
    Vec2::new(columns as f32 * cell, rows as f32 * cell)
}

/// The panel's size round a thumbnail of `picture`: the thumbnail and its
/// padding, at least [`MIN_WIDTH`] by [`MIN_HEIGHT`].
fn panel_size(picture: Vec2) -> Vec2 {
    Vec2::new(
        MIN_WIDTH.max(picture.x + 2.0 * PADDING),
        MIN_HEIGHT.max(picture.y + 2.0 * PADDING),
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
/// it is open and there is a net to show; the controls' box on the canvas;
/// and the settings window's height capped to the room the primary window
/// leaves it.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn place_stack(
    panel: Res<ThumbnailPanel>,
    inspector: Res<Inspector>,
    side: Res<SidePanel>,
    activities: Option<Res<Activities>>,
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
    let right = Val::Px(
        MARGIN
            + if inspector.open { INSPECTOR_WIDTH } else { 0.0 }
            + if side.open { SIDE_PANEL_WIDTH } else { 0.0 },
    );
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
    let size = panel_size(picture_size(panel.fit, activities));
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

/// Sizes the thumbnail to its grid, a whole number of pixels a cell by the
/// panel's [`fit`](ThumbnailPanel::fit), and points it at the texture.
fn show_picture(
    panel: Res<ThumbnailPanel>,
    activities: Option<Res<Activities>>,
    image: Option<Res<ThumbnailImage>>,
    mut pictures: Query<(&mut Node, &mut ImageNode), With<ThumbnailPicture>>,
) {
    let size = picture_size(panel.fit, activities.as_deref());
    let (width, height) = (Val::Px(size.x), Val::Px(size.y));
    let handle = image.as_deref().and_then(ThumbnailImage::handle);
    for (mut node, mut picture) in &mut pictures {
        if node.width != width {
            node.width = width;
        }
        if node.height != height {
            node.height = height;
        }
        if let Some(handle) = handle
            && picture.image != *handle
        {
            picture.image = handle.clone();
        }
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

/// A press on a cell pans the canvas's camera to its node: the node at the
/// centre of the room the drawing has, and the camera no longer framing the
/// net by itself.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn click_thumbnail(
    pictures: Query<
        (&Interaction, &RelativeCursorPosition),
        (Changed<Interaction>, With<ThumbnailPicture>),
    >,
    activities: Option<Res<Activities>>,
    layout: Res<LayoutRes>,
    (inspector, side, filter_bar, margin): (
        Res<Inspector>,
        Res<SidePanel>,
        Option<Res<FilterBar>>,
        Option<Res<FitMargin>>,
    ),
    windows: Query<&Window, With<PrimaryWindow>>,
    mut view: ResMut<ViewCamera>,
    mut cameras: Query<(&mut Transform, &Projection), ViewCameraFilter>,
) {
    let Some(shown) = activities.as_deref().and_then(Activities::canvas) else {
        return;
    };
    for (interaction, cursor) in &pictures {
        if *interaction != Interaction::Pressed {
            continue;
        }
        let grid = shown.grid();
        let Some(cell) = cursor
            .normalized
            .and_then(|at| cell_at(at, grid.columns(), grid.rows()))
            .and_then(|(column, row)| grid.at(column, row))
        else {
            continue;
        };
        let Some(target) = layout.position_of(cell.node).map(ToBevy::to_bevy) else {
            continue;
        };
        view.auto_fit = false;
        for (mut transform, projection) in &mut cameras {
            let Projection::Orthographic(ortho) = projection else {
                continue;
            };
            // The camera's position is the world point at the window's
            // centre: put the node at the centre of the drawing's room.
            let offset = windows.single().map_or(Vec2::ZERO, |window| {
                let size = Vec2::new(window.width(), window.height());
                let margin = canvas_margin(
                    margin.as_deref().copied().unwrap_or_default(),
                    filter_bar.as_deref().is_some_and(|bar| bar.open),
                    side.open,
                );
                let room = margin.shrink(fit_room(size, inspector.open));
                Vec2::new(
                    room.center().x - size.x / 2.0,
                    size.y / 2.0 - room.center().y,
                )
            });
            let at = target - offset * ortho.scale;
            transform.translation.x = at.x;
            transform.translation.y = at.y;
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
