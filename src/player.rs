//! The history player: everything that moves the thumbnail's [`History`],
//! in one box at the canvas's bottom-left corner, shown without any
//! hovering.
//!
//! Bevy UI, so this needs `DefaultPlugins`; it is added with the control
//! bar by [`RenderPlugin`](crate::RenderPlugin). The box is in the bar's
//! colour, [`MARGIN`] in from the canvas's left and bottom edges, as the
//! thumbnail stack stands in from the right and bottom ones: right of the
//! filter bar while that is open, and [`MARGIN`] right of the legend when
//! the legend reaches down to the box's top. It is at most as wide as the
//! canvas less a margin each side, and cut at that width, so that on a
//! canvas too narrow for it it stays on the canvas, clear of the inspector
//! and of the side panel, whose drawing is rendered over the UI.
//!
//! While the history is on, the box is open, [`PLAYER_WIDTH`] by
//! [`PLAYER_HEIGHT`], in three rows: the history's slider, which a press or
//! a drag moves the position along, as the settings window's sliders; seven
//! buttons ([`BUTTONS`]), jump to the oldest kept, a step back, play or
//! pause, a step forward, jump to the newest, the mode, by time or by
//! event, and the cog, which shows and hides the activity settings window;
//! and a line saying what is shown: `bin 1234, 0:12.3`, the bin and the
//! moment it ends from the start of the recording, or `net event 5678, 0:12.3`,
//! the entry and when it came from the start of the log. While nothing is
//! recorded yet in the mode shown, no bin closed or no entry logged, the
//! line says so, `no bin recorded yet` or `no event recorded yet`, the
//! slider has no thumb, and the jump to the oldest, the steps and play are
//! dim and do nothing, their tooltips saying why on a second line, until the
//! first bin or entry puts the history at the newest. While it is off, the
//! box is closed, [`CLOSED_WIDTH`] by [`CLOSED_HEIGHT`]: a `History`
//! button, which does what `H` does, the history on at the newest, and the
//! cog.
//!
//! A press on the slider, play, a step or the jump to the oldest turns the
//! history on at the newest first if it is off, and the jump to the newest
//! turns it off, back to the live thumbnail and the closed box, so the way
//! out is on screen. `H` is the `History` button's key, `,` and `.` the
//! steps', `E` the mode's and `G` the cog's. Every button is a bar button:
//! its press and its key go through the bar's actions, and its tooltip says
//! what it does with the key in brackets, `back one (,)`, or names the key
//! alone on a button with words, `H`. Each glyph is a small texture drawn
//! at startup, since the bundled font covers printable ASCII alone, in the
//! theme's button text colour, and painted again when the theme changes.
//!
//! The box takes the pointer everywhere on it, as Bevy UI's `Interaction`
//! on it says, so that no click falls through it to the canvas.

use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::ui::{ComputedNode, FocusPolicy, RelativeCursorPosition, UiGlobalTransform};
use bevy::window::PrimaryWindow;

use crate::camera::CanvasEdges;
use crate::controls::{ControlButton, label_bundle};
use crate::histories::Histories;
use crate::legend::LegendRoot;
use crate::theme::{Paint, Palette, Theme};
use crate::thumbnail::{Activities, History, HistoryMode, RecordSettings, ThumbnailSystems};
use crate::thumbnail_panel::{LINE_FONT_SIZE, LINE_HEIGHT, MARGIN, PADDING};

/// The gap between the player's rows.
pub(crate) const ROW_GAP: f32 = 4.0;
/// How high the history's slider is, its track and its thumb.
pub(crate) const SLIDER_HEIGHT: f32 = 14.0;
/// How wide a glyph button of the player is.
pub(crate) const BUTTON_WIDTH: f32 = 20.0;
/// How high a button of the player is, the `History` button too.
pub(crate) const BUTTON_HEIGHT: f32 = 18.0;
/// The gap between the player's buttons.
pub(crate) const BUTTON_GAP: f32 = 4.0;
/// How wide the `History` button is: its word in the bar's text at 13
/// pixels, 54.6 pixels, and a little room each side.
pub(crate) const HISTORY_WIDTH: f32 = 68.0;
/// How many pixels each glyph is each way, in its texture and on screen.
const GLYPH_PX: u32 = 14;
/// The open player's buttons, left to right, and the name of each.
pub(crate) const BUTTONS: [(ControlButton, &str); 7] = [
    (ControlButton::HistoryOldest, "oldest"),
    (ControlButton::HistoryBack, "back"),
    (ControlButton::Play, "play"),
    (ControlButton::HistoryForward, "forward"),
    (ControlButton::HistoryNewest, "newest"),
    (ControlButton::HistoryMode, "mode"),
    (ControlButton::ActivityWindow, "settings"),
];
/// How wide the open player is: its buttons in a row and the padding round
/// them, 176 pixels.
pub(crate) const PLAYER_WIDTH: f32 =
    BUTTONS.len() as f32 * BUTTON_WIDTH + (BUTTONS.len() - 1) as f32 * BUTTON_GAP + 2.0 * PADDING;
/// How high the open player is: the slider, the buttons and the line, the
/// gaps between them and the padding round them, 63 pixels.
pub(crate) const PLAYER_HEIGHT: f32 =
    SLIDER_HEIGHT + BUTTON_HEIGHT + LINE_HEIGHT + 2.0 * ROW_GAP + 2.0 * PADDING;
/// How wide the closed player is: the `History` button, the cog, the gap
/// between them and the padding round them, 104 pixels.
pub(crate) const CLOSED_WIDTH: f32 = HISTORY_WIDTH + BUTTON_GAP + BUTTON_WIDTH + 2.0 * PADDING;
/// How high the closed player is: a button and the padding round it, 30
/// pixels.
pub(crate) const CLOSED_HEIGHT: f32 = BUTTON_HEIGHT + 2.0 * PADDING;

/// The player's box, in the bar's colour: the slider, the buttons and the
/// line while the history is on, the `History` button and the cog while it
/// is off.
#[derive(Component, Debug)]
pub(crate) struct PlayerBox;

/// Which form of the player a part of it is shown in: the open one, while
/// the history is on, the closed one, while it is off, or both.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShownIn {
    /// The slider, the line and every button but the cog.
    Open,
    /// The `History` button.
    Closed,
    /// The cog.
    Both,
}

impl ShownIn {
    /// Whether the part is shown with the player `open` or closed.
    fn shown(self, open: bool) -> bool {
        match self {
            ShownIn::Open => open,
            ShownIn::Closed => !open,
            ShownIn::Both => true,
        }
    }
}

/// The history's slider, which a press or a drag moves the position along.
#[derive(Component, Debug)]
pub(crate) struct HistoryTrack;

/// The thumb on the history's slider, at the position shown, and not
/// displayed while the history has nothing to show.
#[derive(Component, Debug)]
pub(crate) struct HistoryThumb;

/// The line along the history's slider.
#[derive(Component, Debug)]
pub(crate) struct HistoryRail;

/// The glyph on a button of the player, by its button: a texture of
/// [`Glyphs`].
#[derive(Component, Debug, Clone, Copy)]
pub(crate) struct ControlGlyph(pub(crate) ControlButton);

/// The line under the player's buttons: the mode, the bin or entry and the
/// moment shown.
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

/// The player's systems: the slider before the history moves, the box
/// placed and shown after it, and the glyphs painted again when the theme
/// changes.
pub(crate) fn build(app: &mut App) {
    app.init_resource::<History>()
        .add_systems(Startup, spawn_player)
        .add_systems(
            Update,
            (
                drag_history.before(ThumbnailSystems),
                (place_player, show_player).after(ThumbnailSystems),
                paint_glyphs.run_if(resource_changed::<Theme>),
            ),
        );
}

/// Spawns the player at the canvas's bottom-left corner, closed: the
/// slider and the line not displayed, and the buttons in a row, the
/// `History` button and the cog displayed. The glyphs' textures are made
/// here when the app has an `Assets<Image>`; without one the glyphs' nodes
/// stay empty.
fn spawn_player(mut commands: Commands, theme: Res<Theme>, images: Option<ResMut<Assets<Image>>>) {
    let palette = theme.palette();
    let glyphs = images.map(|mut images| Glyphs::new(&mut images, *theme));
    if let Some(glyphs) = &glyphs {
        commands.insert_resource(glyphs.clone());
    }
    commands
        .spawn((
            PlayerBox,
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(MARGIN),
                bottom: Val::Px(MARGIN),
                width: Val::Px(CLOSED_WIDTH),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(ROW_GAP),
                padding: UiRect::all(Val::Px(PADDING)),
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(palette.bar),
            Paint::Bar,
            // So that the pointer over the player is known to be over UI,
            // and no click falls through it to the canvas.
            Interaction::None,
            FocusPolicy::Block,
            Name::new("petritype history player"),
        ))
        .with_children(|player| {
            spawn_slider(player, &palette);
            player
                .spawn((
                    Node {
                        flex_direction: FlexDirection::Row,
                        column_gap: Val::Px(BUTTON_GAP),
                        height: Val::Px(BUTTON_HEIGHT),
                        flex_shrink: 0.0,
                        ..default()
                    },
                    Name::new("petritype history player buttons"),
                ))
                .with_children(|row| {
                    row.spawn((
                        Button,
                        ControlButton::History,
                        ShownIn::Closed,
                        Node {
                            width: Val::Px(HISTORY_WIDTH),
                            height: Val::Px(BUTTON_HEIGHT),
                            flex_shrink: 0.0,
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            ..default()
                        },
                        BackgroundColor(palette.button_idle),
                        Name::new("petritype player history"),
                    ))
                    .with_children(|b| {
                        b.spawn(label_bundle("History", &palette));
                    });
                    for (button, name) in BUTTONS {
                        let shown = if button == ControlButton::ActivityWindow {
                            ShownIn::Both
                        } else {
                            ShownIn::Open
                        };
                        let glyph = glyphs
                            .as_ref()
                            .and_then(|glyphs| glyphs.of(button, false, HistoryMode::Bins))
                            .map_or_else(ImageNode::default, |handle| {
                                ImageNode::new(handle.clone())
                            });
                        row.spawn((
                            Button,
                            button,
                            shown,
                            Node {
                                display: display(shown.shown(false)),
                                width: Val::Px(BUTTON_WIDTH),
                                height: Val::Px(BUTTON_HEIGHT),
                                flex_shrink: 0.0,
                                justify_content: JustifyContent::Center,
                                align_items: AlignItems::Center,
                                ..default()
                            },
                            BackgroundColor(palette.button_idle),
                            Name::new(format!("petritype player {name}")),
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
            player.spawn((
                HistoryTime,
                // Its tooltip says what a step moves through.
                ControlButton::HistoryLine,
                Interaction::default(),
                // A press on it stops here, as on every part of the player.
                FocusPolicy::Block,
                ShownIn::Open,
                Text::new("live"),
                TextFont::from_font_size(LINE_FONT_SIZE),
                TextLayout {
                    linebreak: LineBreak::NoWrap,
                    ..default()
                },
                TextColor(palette.text),
                Paint::Text,
                Node {
                    display: Display::None,
                    height: Val::Px(LINE_HEIGHT),
                    overflow: Overflow::clip(),
                    ..default()
                },
                Name::new("petritype history time"),
            ));
        });
}

/// `Display::Flex` for a part shown, `Display::None` otherwise.
fn display(shown: bool) -> Display {
    if shown { Display::Flex } else { Display::None }
}

/// Spawns the history's slider, not displayed, the box's width: the
/// track, with its rail and thumb.
fn spawn_slider(player: &mut ChildSpawnerCommands, palette: &Palette) {
    player
        .spawn((
            HistoryTrack,
            ShownIn::Open,
            Node {
                display: Display::None,
                height: Val::Px(SLIDER_HEIGHT),
                align_items: AlignItems::Center,
                flex_shrink: 0.0,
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
    if last <= first {
        return first;
    }
    let share = if share.is_finite() {
        share.clamp(0.0, 1.0)
    } else {
        1.0
    };
    if share <= 0.0 {
        return first;
    }
    if share >= 1.0 {
        return last;
    }
    let span = last - first;
    let offset = (span as f64 * f64::from(share)).round() as u64;
    first + offset.min(span)
}

/// While the history's slider is pressed, its position follows the pointer
/// along it: a click sets it, and a drag moves it. A press with the history
/// off turns it on at the newest first.
fn drag_history(
    tracks: Query<(&Interaction, &RelativeCursorPosition), With<HistoryTrack>>,
    activities: Option<Res<Activities>>,
    histories: Option<Res<Histories>>,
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
            && let (Some(activities), Some(histories), Some(record)) = (
                activities.as_deref(),
                histories.as_deref(),
                record.as_deref(),
            )
        {
            history.turn_on_at_newest(activities, histories, record);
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
        if history.position() != Some(wanted) {
            history.seek(wanted);
        }
    }
}

/// How big the player is, open or closed.
pub(crate) fn player_size(open: bool) -> Vec2 {
    if open {
        Vec2::new(PLAYER_WIDTH, PLAYER_HEIGHT)
    } else {
        Vec2::new(CLOSED_WIDTH, CLOSED_HEIGHT)
    }
}

/// Where the player's left edge stands, from the window's, and how wide
/// it may be, for a player `size` big at the bottom of a window
/// `window_height` high whose canvas runs from `canvas_left` to
/// `canvas_right`: [`MARGIN`] in from the canvas's left edge, or
/// [`MARGIN`] right of `legend`, where the legend is laid out, when it
/// reaches down past [`MARGIN`] above the player's top; and as wide as the
/// room from there to [`MARGIN`] inside the canvas's right edge, which is
/// no room at all on a canvas too narrow for it.
pub(crate) fn player_place(
    canvas_left: f32,
    canvas_right: f32,
    window_height: f32,
    size: Vec2,
    legend: Option<Rect>,
) -> (f32, f32) {
    let mut left = canvas_left + MARGIN;
    let top = window_height - MARGIN - size.y;
    if let Some(legend) = legend
        && legend.max.y + MARGIN > top
        && legend.min.x < left + size.x
        && legend.max.x > left - MARGIN
    {
        left = left.max(legend.max.x + MARGIN);
    }
    (left, (canvas_right - MARGIN - left).max(0.0))
}

/// Keeps the player at the canvas's bottom-left corner, by
/// [`player_place`]: right of the filter bar while it is open and of the
/// legend where the legend comes down to it, as wide as the canvas leaves
/// room for left of the inspector and the side panel while they are open,
/// at the widths they are drawn at, as the primary window is now. Without
/// a window it stands at the margin, as wide as it is.
#[allow(clippy::type_complexity)]
fn place_player(
    edges: CanvasEdges,
    history: Option<Res<History>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    legends: Query<(&Node, &ComputedNode, &UiGlobalTransform), With<LegendRoot>>,
    mut players: Query<&mut Node, (With<PlayerBox>, Without<LegendRoot>)>,
) {
    let open = history.as_deref().is_some_and(History::is_on);
    let edges = edges.get();
    let canvas_left = edges.left;
    let (left, max_width) = match windows.single() {
        Ok(window) => {
            let legend = legends
                .iter()
                .filter(|(node, _, _)| node.display != Display::None)
                .map(|(_, computed, at)| {
                    let scale = computed.inverse_scale_factor();
                    Rect::from_center_size(at.translation * scale, computed.size() * scale)
                })
                .find(|rect| rect.width() > 0.0 && rect.height() > 0.0);
            let canvas_right = window.width() - edges.right();
            let (left, room) = player_place(
                canvas_left,
                canvas_right,
                window.height(),
                player_size(open),
                legend,
            );
            (left, Val::Px(room))
        }
        Err(_) => (canvas_left + MARGIN, Val::Auto),
    };
    let left = Val::Px(left);
    for mut node in &mut players {
        if node.left != left {
            node.left = left;
        }
        if node.max_width != max_width {
            node.max_width = max_width;
        }
    }
}

/// Shows the player open while the history is on and closed while it is
/// off, each part of it in the forms it is shown in, the box as wide as
/// the form; and what the history is at: the slider's thumb at the
/// position, or none while there is no position, the line's text, play's
/// glyph and the mode's, and the rail and the thumb in the theme's colours.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn show_player(
    history: Option<Res<History>>,
    theme: Res<Theme>,
    mut boxes: Query<&mut Node, With<PlayerBox>>,
    mut parts: Query<(&ShownIn, &mut Node), Without<PlayerBox>>,
    mut thumbs: Query<
        (&mut Node, &mut BackgroundColor),
        (With<HistoryThumb>, Without<PlayerBox>, Without<ShownIn>),
    >,
    mut rails: Query<&mut BackgroundColor, (With<HistoryRail>, Without<HistoryThumb>)>,
    mut lines: Query<&mut Text, With<HistoryTime>>,
    glyphs: Option<Res<Glyphs>>,
    mut images: Query<(&ControlGlyph, &mut ImageNode)>,
) {
    let history = history.as_deref();
    let on = history.is_some_and(History::is_on);
    let palette = theme.palette();
    let width = Val::Px(player_size(on).x);
    for mut node in &mut boxes {
        if node.width != width {
            node.width = width;
        }
    }
    for (shown, mut node) in &mut parts {
        let wanted = display(shown.shown(on));
        if node.display != wanted {
            node.display = wanted;
        }
    }
    // With nothing to show the slider has no thumb: there is no position.
    let share = match history.filter(|_| on) {
        Some(history) => history
            .range()
            .zip(history.position())
            .map(|(range, position)| history_share(position, range)),
        None => Some(1.0),
    };
    let left = Val::Percent(100.0 * share.unwrap_or(1.0));
    let thumb_display = display(share.is_some());
    for (mut node, mut colour) in &mut thumbs {
        if node.left != left {
            node.left = left;
        }
        if node.display != thumb_display {
            node.display = thumb_display;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_player_is_its_buttons_and_rows_open_and_its_two_buttons_closed() {
        assert_eq!(PLAYER_WIDTH, 176.0, "seven buttons, six gaps, the padding");
        assert_eq!(PLAYER_HEIGHT, 63.0, "three rows, two gaps, the padding");
        assert_eq!(CLOSED_WIDTH, 104.0, "History, the cog, a gap, the padding");
        assert_eq!(CLOSED_HEIGHT, 30.0, "a row of buttons and the padding");
        assert_eq!(player_size(true), Vec2::new(176.0, 63.0));
        assert_eq!(player_size(false), Vec2::new(104.0, 30.0));
        // The word fits its button, at the bar's 13 pixels, three fifths of
        // that a character.
        assert!("History".len() as f32 * 0.6 * crate::controls::BAR_FONT_SIZE < HISTORY_WIDTH);
        for shown in [ShownIn::Open, ShownIn::Closed, ShownIn::Both] {
            assert_eq!(
                (shown.shown(true), shown.shown(false)),
                match shown {
                    ShownIn::Open => (true, false),
                    ShownIn::Closed => (false, true),
                    ShownIn::Both => (true, true),
                }
            );
        }
    }

    #[test]
    fn the_player_stands_a_margin_in_from_the_canvas_and_right_of_a_legend_that_comes_down_to_it() {
        let open = player_size(true);
        // A canvas from 0 to 1280 in a window 720 high: at the margin, as
        // wide as the canvas less the margins.
        assert_eq!(player_place(0.0, 1280.0, 720.0, open, None), (8.0, 1264.0));
        // Beside the filter bar, and left of the inspector and side panel.
        assert_eq!(
            player_place(240.0, 1280.0 - 720.0, 720.0, open, None),
            (248.0, 304.0)
        );
        // A canvas too narrow: no room, and the box is cut.
        assert_eq!(player_place(0.0, 10.0, 720.0, open, None), (8.0, 0.0));
        // A legend under the bar, its bottom well above the player's top
        // (720 - 8 - 63 = 649): the player keeps its place.
        let legend = Rect::new(0.0, 40.0, 200.0, 400.0);
        assert_eq!(
            player_place(0.0, 1280.0, 720.0, open, Some(legend)),
            (8.0, 1264.0)
        );
        // Down to within the margin of its top, or past it: the player
        // stands the margin right of the legend.
        for bottom in [642.0, 700.0, 720.0] {
            let legend = Rect::new(0.0, 40.0, 200.0, bottom);
            assert_eq!(
                player_place(0.0, 1280.0, 720.0, open, Some(legend)),
                (208.0, 1064.0),
                "a legend down to {bottom}"
            );
        }
        // Closed, the player is lower, so a legend down to 642 is clear of
        // it (720 - 8 - 30 = 682).
        let legend = Rect::new(0.0, 40.0, 200.0, 642.0);
        assert_eq!(
            player_place(0.0, 1280.0, 720.0, player_size(false), Some(legend)),
            (8.0, 1264.0)
        );
        // A legend right of the filter bar, as it stands while that is open.
        let legend = Rect::new(240.0, 40.0, 440.0, 700.0);
        assert_eq!(
            player_place(240.0, 1280.0, 720.0, open, Some(legend)),
            (448.0, 824.0)
        );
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
        // The History button has words, not a glyph.
        assert_eq!(
            glyphs.of(ControlButton::History, false, HistoryMode::Bins),
            None
        );
    }

    mod prop_tests {
        use proptest::prelude::*;

        use super::*;

        fn share_strategy() -> impl Strategy<Value = f32> {
            prop_oneof![
                3 => 0.0f32..=1.0f32,
                2 => any::<f32>(),
                1 => prop::sample::select(vec![
                    f32::NAN,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    -0.0,
                    0.0,
                    1.0,
                    -1.0,
                    2.0,
                ]),
            ]
        }

        fn legend_strategy() -> impl Strategy<Value = Option<Rect>> {
            prop::option::of(
                (
                    0.0f32..=2_000.0,
                    0.0f32..=3_000.0,
                    0.0f32..=600.0,
                    0.0f32..=1_500.0,
                )
                    .prop_map(|(x, y, w, h)| Rect::new(x, y, x + w, y + h)),
            )
        }

        proptest! {
            #![proptest_config(crate::prop::config(128))]

            #[test]
            fn history_share_is_bounded_and_monotone(
                p1 in any::<u64>(),
                p2 in any::<u64>(),
                first in any::<u64>(),
                last in any::<u64>(),
            ) {
                let (lo, hi) = (p1.min(p2), p1.max(p2));
                let s_lo = history_share(lo, (first, last));
                let s_hi = history_share(hi, (first, last));
                prop_assert!(s_lo.is_finite());
                prop_assert!(s_hi.is_finite());
                prop_assert!((0.0..=1.0).contains(&s_lo));
                prop_assert!((0.0..=1.0).contains(&s_hi));
                prop_assert!(s_lo <= s_hi);
                if first < last {
                    prop_assert_eq!(history_share(first, (first, last)), 0.0);
                    prop_assert_eq!(history_share(last, (first, last)), 1.0);
                } else {
                    prop_assert_eq!(s_lo, 1.0);
                }
            }

            #[test]
            fn history_at_stays_in_range_for_all_shares_and_spans(
                share in share_strategy(),
                first in any::<u64>(),
                last in any::<u64>(),
            ) {
                let at = history_at(share, (first, last));
                if last <= first {
                    prop_assert_eq!(at, first);
                } else {
                    prop_assert!(first <= at && at <= last);
                }
            }

            #[test]
            fn history_at_handles_large_spans_and_is_monotone(
                first in any::<u64>(),
                span in (1u64 << 24)..=u64::MAX,
                s1 in 0.0f32..=1.0f32,
                s2 in 0.0f32..=1.0f32,
                wild in share_strategy(),
            ) {
                let last = first.saturating_add(span);
                let (lo, hi) = (s1.min(s2), s1.max(s2));
                let at_lo = history_at(lo, (first, last));
                let at_hi = history_at(hi, (first, last));
                let at_wild = history_at(wild, (first, last));
                if last <= first {
                    prop_assert_eq!(at_lo, first);
                    prop_assert_eq!(at_hi, first);
                    prop_assert_eq!(at_wild, first);
                } else {
                    prop_assert!(first <= at_lo && at_lo <= at_hi && at_hi <= last);
                    prop_assert!(first <= at_wild && at_wild <= last);
                    prop_assert_eq!(history_at(0.0, (first, last)), first);
                    prop_assert_eq!(history_at(1.0, (first, last)), last);
                }
            }

            #[test]
            fn history_share_and_at_round_trip(
                first in 0u64..=(u64::MAX - 1_000_000),
                span in 0u64..=1_000_000,
                offset in 0u64..=1_000_000,
            ) {
                let last = first + span;
                let pos = first + offset.min(span);
                let round_tripped = history_at(history_share(pos, (first, last)), (first, last));
                prop_assert_eq!(round_tripped, pos);
            }

            #[test]
            fn player_place_is_non_negative_and_does_not_overlap_legend(
                canvas_left in 0.0f32..=2_000.0,
                canvas_right in 0.0f32..=4_000.0,
                window_height in 0.0f32..=3_000.0,
                open in any::<bool>(),
                legend in legend_strategy(),
            ) {
                let size = player_size(open);
                let (left, room) =
                    player_place(canvas_left, canvas_right, window_height, size, legend);
                prop_assert!(left.is_finite());
                prop_assert!(room.is_finite());
                prop_assert!(left >= 0.0);
                prop_assert!(left >= canvas_left + MARGIN);
                prop_assert!(room >= 0.0);
                if room > 0.0 {
                    prop_assert!(left + room <= canvas_right - MARGIN + 1e-2);
                }
                if let Some(leg) = legend {
                    let top = window_height - MARGIN - size.y;
                    let disjoint = left >= leg.max.x
                        || left + size.x <= leg.min.x
                        || top >= leg.max.y
                        || top + size.y <= leg.min.y;
                    prop_assert!(disjoint);
                }
            }
        }
    }
}
