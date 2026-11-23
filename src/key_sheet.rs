//! The key sheet: every keyboard shortcut and what the pointer does, in a
//! panel the `?` button at the right end of the control bar opens.
//!
//! Bevy UI, so this needs `DefaultPlugins`; it is added with the control
//! bar by [`RenderPlugin`](crate::RenderPlugin). A press of the `?` button,
//! or `?` typed, opens the sheet ([`KeySheet::open`]), and a second press,
//! `?` again or `Escape` closes it; the button is lit while it is open. `?`
//! is read as the character typed, whatever key gives it on the keyboard's
//! layout, and like every key of the bar it does nothing while a text box
//! has the keyboard (the speed control's, a legend row's) or an inner
//! window has the focus.
//!
//! The sheet hangs under the bar at the window's right edge, or left of
//! the side panel while that is unfolded, since the side panel's drawing is
//! rendered by a camera of its own over the UI; over the inspector, which
//! is UI, it is drawn above. It is above every other panel, under the
//! tooltip alone (`GlobalZIndex` 10, the tooltip's 11). It takes the
//! pointer everywhere on it, so that no click falls through, and the wheel
//! over it scrolls its rows.
//!
//! Its rows are grouped under headings ([`SheetHeading`]) in two columns,
//! each row a key and a few plain words. The words for a key bound to a
//! button of the bar are in [`KEYS`], beside the binding, so the sheet
//! lists every key bound there; what the table does not hold has its row
//! beside its own reader: `Escape` beside the bar's keyboard, the legend's
//! digits beside the legend's, `?` and the pointer's rows here. Every line
//! is as wide as its characters at the bundled monospace font's advance,
//! so that the sheet's size is known before the text is measured: two
//! columns of
//! [`COLUMN_WIDTH`], side by side where the window has room and one under
//! the other where it has not, at most as high as the room under the bar
//! and scrolled by the wheel past that.

use bevy::input::mouse::MouseWheel;
use bevy::prelude::*;
use bevy::ui::FocusPolicy;
use bevy::window::PrimaryWindow;

use crate::camera::{CanvasEdges, Edges};
use crate::controls::{BAR_HEIGHT, ESCAPE_ROW, KEYS};
use crate::inspector::scroll_with_wheel;
use crate::legend::DIGITS_ROW;
use crate::theme::{Paint, Palette, Theme};

/// The character that opens and closes the sheet, as typed.
pub(crate) const SHEET_KEY: &str = "?";

/// The sheet's own row: `?`, read by the bar's keyboard as the character
/// typed, and its `?` button.
pub(crate) const SHEET_ROW: SheetRow = SheetRow {
    keys: SHEET_KEY,
    words: "show or hide this sheet",
    heading: SheetHeading::View,
};

/// What the pointer does, as the camera, the selection, the panes, the
/// lines beside the panels, the thumbnail and the tooltips read it.
pub(crate) const POINTER: [SheetRow; 9] = [
    pointer("Click", "select; on empty canvas, clear"),
    pointer("Double-click", "descend, or open or close a group"),
    pointer("Drag", "pan, with the left or middle button"),
    pointer("Wheel, pinch", "zoom about the pointer"),
    pointer("Wheel", "over a panel or a list, scroll it"),
    pointer("Over a pane", "wheel, drag and F work on it alone"),
    pointer("Panel's edge", "drag to resize; double-click resets"),
    pointer("Thumbnail", "a click pans to that cell's node"),
    pointer("Hover", "a tooltip; on a button, its key"),
];

/// A row of [`POINTER`].
const fn pointer(keys: &'static str, words: &'static str) -> SheetRow {
    SheetRow {
        keys,
        words,
        heading: SheetHeading::Pointer,
    }
}

/// The size of the sheet's text.
const FONT_SIZE: f32 = 12.0;
/// How wide `chars` characters of the sheet are, to a whole pixel: the
/// bundled font is monospace, each character three fifths of the font's
/// size across, 7.2 pixels at 12.
const fn width_of(chars: usize) -> f32 {
    (chars * 72).div_ceil(10) as f32
}
/// How high a line of the sheet is: its text at [`FONT_SIZE`] is a line
/// of 14.4.
pub(crate) const LINE_HEIGHT: f32 = 15.0;
/// The most characters a row's key takes.
pub(crate) const KEY_CHARS: usize = 12;
/// The most characters a row's words take.
pub(crate) const WORDS_CHARS: usize = 36;
/// How wide a row's key is: [`KEY_CHARS`] characters, 87 pixels.
pub(crate) const KEY_WIDTH: f32 = width_of(KEY_CHARS);
/// How wide a row's words are: [`WORDS_CHARS`] characters, 260 pixels.
pub(crate) const WORDS_WIDTH: f32 = width_of(WORDS_CHARS);
/// The gap between a row's key and its words.
pub(crate) const KEY_GAP: f32 = 8.0;
/// How wide a column of the sheet is: a key, the gap and the words.
pub(crate) const COLUMN_WIDTH: f32 = KEY_WIDTH + KEY_GAP + WORDS_WIDTH;
/// The gap between the sheet's two columns.
pub(crate) const COLUMN_GAP: f32 = 16.0;
/// The gap between two headings' groups of rows, and under the title.
pub(crate) const SECTION_GAP: f32 = 8.0;
/// How far the sheet's edges stand off its rows.
pub(crate) const PADDING: f32 = 10.0;
/// How far the sheet stands off the window's bottom edge, at most.
const MARGIN: f32 = 8.0;
/// The sheet's title.
pub(crate) const TITLE: &str = "Keys and the pointer: ? or Escape closes this";

/// The headings the sheet groups its rows under, in the order it lists
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum SheetHeading {
    /// Stepping, running and resetting the net, and its pace.
    Run,
    /// What the window shows: the theme, the fit, the panels.
    View,
    /// Going into the nets a token or a subnet place holds.
    InnerNets,
    /// The thumbnail's history and its player.
    History,
    /// Opening and closing groups.
    Groups,
    /// The legend of a net's own controls.
    NetControls,
    /// What the pointer does.
    Pointer,
}

impl SheetHeading {
    /// Every heading, in the sheet's order.
    pub(crate) const ALL: [SheetHeading; 7] = [
        SheetHeading::Run,
        SheetHeading::View,
        SheetHeading::InnerNets,
        SheetHeading::History,
        SheetHeading::Groups,
        SheetHeading::NetControls,
        SheetHeading::Pointer,
    ];

    /// The heading as the sheet shows it.
    pub(crate) fn title(self) -> &'static str {
        match self {
            SheetHeading::Run => "Running the net",
            SheetHeading::View => "The view",
            SheetHeading::InnerNets => "Inner nets",
            SheetHeading::History => "History",
            SheetHeading::Groups => "Groups",
            SheetHeading::NetControls => "A net's own controls",
            SheetHeading::Pointer => "The pointer",
        }
    }

    /// The column it is listed in, the first or the second.
    pub(crate) fn column(self) -> usize {
        match self {
            SheetHeading::Run | SheetHeading::View | SheetHeading::InnerNets => 0,
            _ => 1,
        }
    }
}

/// One row of the sheet: a key, or keys, or what the pointer does, and a
/// few plain words saying what it does, under its heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SheetRow {
    /// The key as the sheet names it, `Space`, `1 to 9`, or the pointer's
    /// action, `Click`.
    pub(crate) keys: &'static str,
    /// What it does.
    pub(crate) words: &'static str,
    /// The heading it is listed under.
    pub(crate) heading: SheetHeading,
}

/// Every row of the sheet, by heading in [`SheetHeading::ALL`]'s order:
/// under each, the keys of [`KEYS`] in the table's order, then `Escape`,
/// `?` and the legend's digits, then the pointer's rows.
pub(crate) fn sheet_rows() -> Vec<SheetRow> {
    let rows: Vec<SheetRow> = KEYS
        .iter()
        .map(|binding| binding.row())
        .chain([ESCAPE_ROW, SHEET_ROW, DIGITS_ROW])
        .chain(POINTER)
        .collect();
    SheetHeading::ALL
        .iter()
        .flat_map(|&heading| {
            rows.iter()
                .copied()
                .filter(move |row| row.heading == heading)
        })
        .collect()
}

/// Whether the sheet is open. Closed at first; the `?` button, `?` typed
/// and `Escape` close it, and the button and `?` open it.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeySheet {
    /// Whether the sheet is shown.
    pub open: bool,
}

/// The sheet's root, under the bar at the right.
#[derive(Component, Debug)]
pub(crate) struct SheetRoot;

/// The node that holds the sheet's columns and scrolls them.
#[derive(Component, Debug)]
pub(crate) struct SheetBody;

/// A heading's group of rows: the heading's text, then a row per key.
#[derive(Component, Debug)]
pub(crate) struct SheetSection;

/// A row of the sheet: its key's text, then its words'.
#[derive(Component, Debug)]
pub(crate) struct SheetLine;

/// The sheet's resource and systems.
pub(crate) fn build(app: &mut App) {
    app.init_resource::<KeySheet>()
        .add_message::<MouseWheel>()
        .add_systems(Startup, spawn_sheet)
        .add_systems(Update, (show_sheet, scroll_sheet));
}

/// A line of the sheet's text, `width` wide, in `paint`'s colour.
fn line(text: &str, width: f32, paint: Paint, palette: &Palette) -> impl Bundle + use<> {
    (
        Text::new(text),
        TextFont::from_font_size(FONT_SIZE),
        TextLayout {
            linebreak: LineBreak::NoWrap,
            ..default()
        },
        TextColor(palette.of(paint)),
        paint,
        Node {
            width: Val::Px(width),
            height: Val::Px(LINE_HEIGHT),
            flex_shrink: 0.0,
            ..default()
        },
    )
}

/// Spawns the sheet, not displayed: its title, and under it the rows of
/// [`sheet_rows`] in two columns, each heading's rows together under it.
fn spawn_sheet(mut commands: Commands, theme: Res<Theme>) {
    let palette = theme.palette();
    let rows = sheet_rows();
    commands
        .spawn((
            SheetRoot,
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(BAR_HEIGHT),
                right: Val::Px(0.0),
                display: Display::None,
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(SECTION_GAP),
                padding: UiRect::all(Val::Px(PADDING)),
                ..default()
            },
            BackgroundColor(palette.bar),
            Paint::Bar,
            // Above every panel, under the tooltip.
            GlobalZIndex(10),
            // So that the pointer over the sheet is known to be over UI, and
            // no click falls through it.
            Interaction::None,
            FocusPolicy::Block,
            Name::new("petritype key sheet"),
        ))
        .with_children(|sheet| {
            sheet.spawn((
                line(TITLE, COLUMN_WIDTH, Paint::Text, &palette),
                Name::new("petritype key sheet title"),
            ));
            sheet
                .spawn((
                    SheetBody,
                    Node {
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        align_items: AlignItems::FlexStart,
                        column_gap: Val::Px(COLUMN_GAP),
                        row_gap: Val::Px(SECTION_GAP),
                        min_height: Val::Px(0.0),
                        overflow: Overflow::scroll_y(),
                        ..default()
                    },
                    ScrollPosition::default(),
                    Name::new("petritype key sheet rows"),
                ))
                .with_children(|body| {
                    for column in 0..2 {
                        body.spawn((
                            Node {
                                width: Val::Px(COLUMN_WIDTH),
                                flex_shrink: 0.0,
                                flex_direction: FlexDirection::Column,
                                row_gap: Val::Px(SECTION_GAP),
                                ..default()
                            },
                            Name::new("petritype key sheet column"),
                        ))
                        .with_children(|column_node| {
                            for heading in SheetHeading::ALL
                                .into_iter()
                                .filter(|heading| heading.column() == column)
                            {
                                spawn_section(column_node, heading, &rows, &palette);
                            }
                        });
                    }
                });
        });
}

/// Spawns `heading`'s group: its title, then its rows of `rows`.
fn spawn_section(
    column: &mut ChildSpawnerCommands,
    heading: SheetHeading,
    rows: &[SheetRow],
    palette: &Palette,
) {
    column
        .spawn((
            SheetSection,
            Node {
                flex_direction: FlexDirection::Column,
                flex_shrink: 0.0,
                ..default()
            },
            Name::new("petritype key sheet section"),
        ))
        .with_children(|section| {
            section.spawn(line(heading.title(), COLUMN_WIDTH, Paint::Text, palette));
            for row in rows.iter().filter(|row| row.heading == heading) {
                section
                    .spawn((
                        SheetLine,
                        Node {
                            flex_direction: FlexDirection::Row,
                            column_gap: Val::Px(KEY_GAP),
                            flex_shrink: 0.0,
                            ..default()
                        },
                    ))
                    .with_children(|line_node| {
                        line_node.spawn(line(row.keys, KEY_WIDTH, Paint::Text, palette));
                        line_node.spawn(line(row.words, WORDS_WIDTH, Paint::Label, palette));
                    });
            }
        });
}

/// How far the sheet's right edge stands in from the window's, with the
/// canvas's edges where `edges` puts them: none, over the inspector, or
/// left of the side panel while that is unfolded, whose drawing a camera
/// of its own renders over the UI.
pub(crate) fn sheet_right(edges: Edges) -> f32 {
    if edges.side_open { edges.right() } else { 0.0 }
}

/// Shows the sheet while it is open, under the bar at the right by
/// [`sheet_right`], at most as wide as the window leaves it and as high as
/// the room under the bar less a margin, as the primary window is now.
fn show_sheet(
    sheet: Res<KeySheet>,
    edges: CanvasEdges,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut roots: Query<&mut Node, With<SheetRoot>>,
) {
    let display = if sheet.open {
        Display::Flex
    } else {
        Display::None
    };
    let right = sheet_right(edges.get());
    let (max_width, max_height) = windows.single().map_or((Val::Auto, Val::Auto), |window| {
        (
            Val::Px((window.width() - right).max(0.0)),
            Val::Px((window.height() - BAR_HEIGHT - MARGIN).max(0.0)),
        )
    });
    let right = Val::Px(right);
    for mut node in &mut roots {
        if node.display != display {
            node.display = display;
        }
        if node.right != right {
            node.right = right;
        }
        if node.max_width != max_width {
            node.max_width = max_width;
        }
        if node.max_height != max_height {
            node.max_height = max_height;
        }
    }
}

/// The wheel scrolls the sheet's rows while the pointer is over the sheet,
/// as Bevy UI's `Interaction` on it says. The wheel's messages are read
/// every frame, as the inspector reads them.
fn scroll_sheet(
    mut wheel: MessageReader<MouseWheel>,
    roots: Query<&Interaction, With<SheetRoot>>,
    mut bodies: Query<(&mut ScrollPosition, &ComputedNode), With<SheetBody>>,
) {
    let over = roots
        .iter()
        .any(|interaction| *interaction != Interaction::None);
    scroll_with_wheel(&mut wheel, bodies.iter_mut().filter(|_| over));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_of_the_sheet_fits_its_width_and_the_two_columns_fit_800_pixels() {
        // Three fifths of the font's size a character.
        let char_width = 0.6 * FONT_SIZE;
        assert_eq!(KEY_WIDTH, (KEY_CHARS as f32 * char_width).ceil());
        assert_eq!(WORDS_WIDTH, (WORDS_CHARS as f32 * char_width).ceil());
        assert_eq!((KEY_WIDTH, WORDS_WIDTH, COLUMN_WIDTH), (87.0, 260.0, 355.0));
        let fits = |text: &str, width: f32| text.chars().count() as f32 * char_width <= width;
        assert!(fits(TITLE, COLUMN_WIDTH), "{TITLE}");
        for heading in SheetHeading::ALL {
            assert!(fits(heading.title(), COLUMN_WIDTH), "{heading:?}");
        }
        let rows = sheet_rows();
        for row in &rows {
            assert!(
                row.keys.is_ascii() && row.words.is_ascii(),
                "{row:?}: the font is ASCII"
            );
            assert!(
                row.keys.chars().count() <= KEY_CHARS && fits(row.keys, KEY_WIDTH),
                "{row:?}: the key fits"
            );
            assert!(
                row.words.chars().count() <= WORDS_CHARS && fits(row.words, WORDS_WIDTH),
                "{row:?}: the words fit"
            );
            assert!(!row.keys.is_empty() && !row.words.is_empty(), "{row:?}");
        }
        // Two columns side by side, and the padding, at 800 pixels wide.
        let width = 2.0 * COLUMN_WIDTH + COLUMN_GAP + 2.0 * PADDING;
        assert!(width <= 800.0, "{width}");
        // And as high as the taller column, under the title, at 600 high.
        let height = |column: usize| {
            let headings: Vec<SheetHeading> = SheetHeading::ALL
                .into_iter()
                .filter(|heading| heading.column() == column)
                .collect();
            let lines = headings.len()
                + rows
                    .iter()
                    .filter(|row| headings.contains(&row.heading))
                    .count();
            lines as f32 * LINE_HEIGHT + (headings.len() - 1) as f32 * SECTION_GAP
        };
        let tall = height(0).max(height(1)) + LINE_HEIGHT + SECTION_GAP + 2.0 * PADDING;
        assert!(tall <= 600.0 - BAR_HEIGHT - MARGIN, "{tall}");
    }

    #[test]
    fn the_sheet_lists_each_heading_in_order_every_bound_key_once_with_its_words() {
        let rows = sheet_rows();
        // In the headings' order, each heading's rows together.
        let order: Vec<SheetHeading> = rows.iter().map(|row| row.heading).collect();
        let mut seen = Vec::new();
        for heading in order {
            if seen.last() != Some(&heading) {
                assert!(!seen.contains(&heading), "{heading:?} in one place");
                seen.push(heading);
            }
        }
        assert_eq!(seen, SheetHeading::ALL, "every heading has rows");
        // Every key the bar binds, by its tooltip's name and with its words.
        for binding in KEYS {
            assert!(
                rows.contains(&binding.row()),
                "{:?}: {} on the sheet",
                binding.button,
                binding.name
            );
        }
        // And what the table does not hold.
        for keys in ["Escape", "?", "1 to 9"] {
            assert!(rows.iter().any(|row| row.keys == keys), "{keys}");
        }
        // No key named twice.
        let mut names: Vec<&str> = rows.iter().map(|row| row.keys).collect();
        let all = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), all, "each key once");
        // The sheet's own key, as typed.
        assert_eq!(SHEET_ROW.keys, "?");
    }

    #[test]
    fn the_sheet_hangs_at_the_right_edge_or_left_of_the_side_panel() {
        use crate::PanelWidths;
        use crate::camera::INSPECTOR_WIDTH;
        use crate::pane_render::SIDE_PANEL_WIDTH;
        let right = |widths: PanelWidths, inspector: bool, side: bool| {
            sheet_right(Edges::new(widths, Some(1280.0), false, inspector, side))
        };
        let widths = PanelWidths::default();
        assert_eq!(right(widths, false, false), 0.0);
        assert_eq!(right(widths, true, false), 0.0, "over the inspector");
        assert_eq!(right(widths, false, true), SIDE_PANEL_WIDTH);
        assert_eq!(
            right(widths, true, true),
            SIDE_PANEL_WIDTH + INSPECTOR_WIDTH,
            "left of the side panel, which is left of the inspector"
        );
        // At the widths the lines are dragged to.
        let dragged = PanelWidths {
            side: 300.0,
            inspector: 360.0,
        };
        assert_eq!(right(dragged, true, false), 0.0, "over the inspector");
        assert_eq!(right(dragged, false, true), 300.0);
        assert_eq!(right(dragged, true, true), 660.0);
    }
}
