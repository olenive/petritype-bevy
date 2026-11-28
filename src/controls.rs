//! The control bar, the keyboard, and the hover tooltip.
//!
//! Bevy UI, so this needs `DefaultPlugins`; it is added by
//! [`RenderPlugin`](crate::RenderPlugin). Everything it does goes through
//! [`RunMode`], [`Stepper::request_step`], [`Theme`], [`ViewCamera`],
//! [`Inspector`] and [`Selection`], which the tests can set directly.
//!
//! Under [`ViewMode::ReadOnly`] the buttons that fire, step, activate or
//! reset the net (Step, Repeat Step, Activate, Reset) are not spawned, and
//! the keys for them (`Space`, `Right`, `R`) do nothing. Theme, Fit, the
//! inspector button and the status line stay. [`sync_firing_controls`]
//! spawns or removes the four buttons when the mode changes at run time.
//!
//! `Enter`, a double-click and the Descend button show the selected token's
//! first inner net on the canvas, one level further down at whatever level
//! it is, and `Backspace` (and an Up button, there only while an inner net
//! is shown) goes one level back up; the Window button opens the selected
//! token's first inner net in a window of its own, and `P` and the Panel
//! button unfold and fold the side panel (DESIGN §3.5). On a selected
//! subnet place each does the same with its subnet (DESIGN §3.12): `Enter`,
//! a double-click on its box and Descend show the subnet on the canvas,
//! Window opens it in a window, and the side panel shows it. They are
//! always there for a remote net, and for a net in process that has a
//! nested place or a subnet place: dim when nothing they could act on is
//! hovered or selected, lit in the theme's active colour when a token that
//! holds nets, or a subnet place, is, so that a user learns the net allows
//! it. None of them drives the net, so they work in a read-only view too.
//! The inspector has the same for each of a token's nets and for a subnet
//! place's subnet.
//!
//! `O` opens or closes the selected group, `[` closes every group and `]`
//! opens every one (DESIGN §3.13), of the view the keys are for: the
//! canvas, the side panel under the pointer, or the inner window that has
//! the focus, as `F` fits it ([`group_keys`]). They have no buttons, and
//! work in a read-only view.
//!
//! `K` and the Filter button show or hide the filter bar. While the
//! [`TokenFilter`] is active, a banner button before the status line says
//! how many tokens it hides, and one click on it clears the filter; the
//! status line says what the filter is, and a place's tooltip how many of
//! its tokens are hidden (DESIGN §3.6). Over the filter bar's Project
//! button, while it is dim, the tooltip says why the projection would do
//! nothing.
//!
//! The Speed button drops down the speed control under it (`speed.rs`):
//! `slower` and `faster` buttons, a logarithmic slider, further right
//! faster, and a box to type the time in, that set how long a token's move
//! takes, which the `-` and `+` keys set too. While the box is typed in,
//! the keys are its own: the bar's are off.
//!
//! `M` hides and shows the thumbnail panel at the canvas's bottom-right
//! corner, and `G` and the cog in the history player, at the canvas's
//! bottom-left corner, the activity settings window above the thumbnail
//! panel (`thumbnail_panel.rs`, `activity_window.rs`). The player's buttons
//! (`player.rs`) are this bar's buttons too: their presses and their keys
//! go through [`BarActions::press`], and their tooltips say what they do
//! with the key in brackets, `back one (,)`, or name the key alone on the
//! `History` button, `H`.
//!
//! A `?` button stands at the bar's right end, after the status line, out
//! of the row of buttons and over whatever runs under it in the bar's
//! colour, so that a bar too narrow for its buttons and status line, which
//! never wrap and are cut at the bar's edge, cannot push it off. It and
//! `?` typed, read as the character, open and close the key sheet
//! (`key_sheet.rs`), every key and what the pointer does, and `Escape`
//! closes the sheet before it clears the selection.
//!
//! A button that answers to a key names
//! it in its tooltip once the pointer has rested on it for
//! [`KEY_TIP_DELAY`], with, for a dim Reset, why it is dim on the lines
//! after; the box says how to type in it, after the same rest. The keys
//! are bound in one table, [`KEYS`], which the keyboard, the tooltips and
//! the key sheet read, each key with the sheet's words for it; a key does
//! whatever its button does, through the same [`BarActions::press`]
//! (DESIGN §3.9).

use std::time::Duration;

use bevy::ecs::system::SystemParam;
use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use petritype::PlaceId;
use petritype_layout::PlaceKind;

use crate::activity_window::ActivityWindow;
use crate::camera::{Aim, PaneAim, UiPointer, ViewCamera};
use crate::filter::{
    FilterBar, HiddenTokens, TokenFilter, banner_text, count_label, count_text, filter_text,
    project_blocker,
};
use crate::filter_bar::FilterButton;
use crate::groups::{ClosedGroups, group_count, history_group_count};
use crate::histories::{Histories, NetHistory, Opening};
use crate::history_view::HiddenForHistory;
use crate::history_view::{HistoryDisc, HistoryToken};
use crate::inner_nets::{Holder, InnerNets, InnerNetsMut, Inners, InnersMut, Peeked};
use crate::inner_views::{Hovered, InnerWindows, SidePanel};
use crate::key_sheet::{self, KeySheet, SHEET_KEY, SheetHeading, SheetRow};
use crate::legend::{Legend, LegendDraft};
use crate::mirror::{LayoutRes, MirrorSystems};
use crate::pane::{OuterNotes, Pane, fired_text};
use crate::pane_render::IsInnerWindow;
use crate::player;
use crate::reader::{InnerNet, NetReader, NetView};
use crate::remote::{Peek, RemoteNet};
use crate::render::ViewCameraFilter;
use crate::reset::{NetFactory, ResetNet, reset_blocker};
use crate::run::{Pace, RunMode, Stepper, ViewMode};
use crate::selection::{Inspector, Selection, pick};
use crate::speed::{self, SpeedDraft, SpeedPanel};
use crate::theme::{Paint, Palette, Theme};
use crate::thumbnail::{
    Activities, DrawingSource, History, HistoryMode, RecordSettings, ThumbnailSystems,
};
use crate::thumbnail_panel::{self, ThumbnailPanel, ThumbnailPicture};
use crate::view::{
    CountShown, FilteredOut, GhostView, InPane, PlaceView, TokenOverflow, TokenView,
    TransitionState, TransitionView, ViewIndex,
};

/// The height of the control bar, in logical pixels.
pub const BAR_HEIGHT: f32 = 40.0;
/// The longest token label the tooltip shows before it is cut, and the
/// longest line the history frame's caption shows.
pub(crate) const TOOLTIP_CHARS: usize = 120;
/// How much of a button's colour a button that would do nothing keeps.
pub(crate) const DIM: f32 = 0.35;
/// How long the pointer rests on a button before its tooltip names the key
/// it answers to. A node's tooltip on the canvas comes at once.
pub(crate) const KEY_TIP_DELAY: Duration = Duration::from_millis(400);

/// What a button in the bar does.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ControlButton {
    /// One animated step, while idle: [`Stepper::request_step`].
    Step,
    /// Toggles [`RunMode::RepeatStep`].
    RepeatStep,
    /// Toggles [`RunMode::Activate`].
    Activate,
    /// Rebuilds the net: [`ResetNet`]. For a net in process, disabled
    /// without a [`NetFactory`] or for a net not declared resettable; for a
    /// remote net, disabled until the connection is live.
    Reset,
    /// Toggles the [`Theme`].
    Theme,
    /// Frames the whole net again: [`ViewCamera::fit`].
    Fit,
    /// Shows or hides the inspector panel.
    Inspector,
    /// Shows the selected token's inner net on the canvas:
    /// [`RemoteNet::descend`], or the selected subnet place's subnet:
    /// [`RemoteNet::descend_subnet`]. Lit while a token or a subnet place it
    /// would descend into is hovered or selected.
    Descend,
    /// Opens the selected token's inner net, or the selected subnet place's
    /// subnet, in a window of its own:
    /// [`OpenInnerWindow`](crate::OpenInnerWindow) and
    /// [`OpenSubnetWindow`](crate::OpenSubnetWindow), for the net the canvas
    /// shows. Lit by the same rule as Descend.
    Window,
    /// Goes back up to the outer net: [`RemoteNet::ascend`].
    Up,
    /// Unfolds or folds the side panel: [`SidePanel::open`].
    Panel,
    /// Shows or hides the filter bar: [`FilterBar::open`].
    Filter,
    /// The banner, there only while the token filter is active: says how
    /// many tokens it hides, and clears it: [`TokenFilter::clear`].
    ClearFilter,
    /// Opens or closes the speed control under it: [`SpeedPanel::open`].
    Speed,
    /// In the speed control, `faster`, or `+`: a move 100 ms shorter
    /// ([`Pace::set_step_tween`]).
    Faster,
    /// In the speed control, `slower`, or `-`: a move 100 ms longer.
    Slower,
    /// In the speed control, the time, in a box to type it in: a press
    /// starts the edit ([`SpeedDraft::begin`]). It has no key, and no
    /// background of its own.
    Millis,
    /// The legend's header, `v Controls (2)`, or `L`: folds and unfolds
    /// the legend ([`Legend::open`]). Not in the bar: at the top of the
    /// legend, which is there only while the net declares a control.
    Legend,
    /// `M`: hides and shows the thumbnail panel ([`ThumbnailPanel::open`]).
    /// A key only, with no button.
    Thumbnail,
    /// The cog in the history player, or `G`: shows and hides the activity
    /// settings window ([`ActivityWindow::open`]). Not in the bar: the last
    /// button of the player at the canvas's bottom-left corner, open or
    /// closed.
    ActivityWindow,
    /// The `History` button of the closed history player, or `H`: turns
    /// the thumbnail's history on, at the newest, and off
    /// ([`History::toggle`]). The button is there while the history is
    /// off; the jump to the newest turns it off from the open player.
    History,
    /// The mode button in the open history player, an hourglass by time and
    /// a ladder by event, or `E`: flips the history between the record's
    /// bins and the event log's entries, on or off
    /// ([`History::toggle_mode`]).
    HistoryMode,
    /// The play button in the open history player: plays and pauses the
    /// history ([`History::toggle_play`]), turning it on at the newest
    /// first if it is off.
    Play,
    /// The step back in the open history player, or `,`: the history one
    /// bin or entry back ([`History::step_back`]), turning it on at the
    /// newest first if it is off.
    HistoryBack,
    /// The step forward in the open history player, or `.`: the history
    /// one bin or entry on ([`History::step_forward`]), turning it on at
    /// the newest first if it is off.
    HistoryForward,
    /// The jump to the oldest in the open history player: the history at
    /// the oldest bin or entry kept ([`History::jump_oldest`]), turning it
    /// on first if it is off. It has no key.
    HistoryOldest,
    /// The jump to the newest in the open history player: the live
    /// thumbnail, the history off and the player closed
    /// ([`History::jump_newest`]). It has no key.
    HistoryNewest,
    /// The Up in the side panel's status line, or `Backspace` with the
    /// pointer over the panel: the panel one level back up toward the net
    /// it was opened on, never above it ([`SidePanel::request_up`]). Dim at
    /// that net, and its tooltip says why.
    PanelUp,
    /// The open history player's line, which says what is shown: no press
    /// does anything, and its tooltip says what a step moves through, the
    /// events of the net on the canvas ([`NET_EVENT_TIP`]).
    HistoryLine,
    /// `O`: opens the selected group if it is closed and closes it if it is
    /// open ([`ClosedGroups::toggle`]), in the view the keys are for (DESIGN
    /// §3.13). A key only, with no button, read by [`group_keys`].
    ToggleGroup,
    /// `[`: closes every group of the view the keys are for
    /// ([`ClosedGroups::close_all`]). A key only, read by [`group_keys`].
    CloseGroups,
    /// `]`: opens every group of the view the keys are for
    /// ([`ClosedGroups::open_all`]). A key only, read by [`group_keys`].
    OpenGroups,
    /// The `?` at the right end of the bar, or `?` typed: opens and closes
    /// the key sheet ([`KeySheet::open`]), every key and what the pointer
    /// does. Lit while it is open.
    KeySheet,
}

/// A key bound to a button of the bar: the button, the key codes that press
/// it, the name its tooltip gives them, and the words the key sheet says
/// for it, under its heading there.
#[derive(Debug, Clone, Copy)]
pub(crate) struct KeyBinding {
    /// The button the key presses.
    pub(crate) button: ControlButton,
    /// The keys, by where they are on the keyboard.
    pub(crate) codes: &'static [KeyCode],
    /// The key as the button's tooltip and the key sheet name it.
    pub(crate) name: &'static str,
    /// What it does, in a few plain words, as the key sheet says it.
    pub(crate) words: &'static str,
    /// The heading the key sheet lists it under.
    pub(crate) heading: SheetHeading,
}

impl KeyBinding {
    /// Its row of the key sheet.
    pub(crate) const fn row(&self) -> SheetRow {
        SheetRow {
            keys: self.name,
            words: self.words,
            heading: self.heading,
        }
    }
}

/// A [`KeyBinding`].
const fn bind(
    button: ControlButton,
    codes: &'static [KeyCode],
    name: &'static str,
    words: &'static str,
    heading: SheetHeading,
) -> KeyBinding {
    KeyBinding {
        button,
        codes,
        name,
        words,
        heading,
    }
}

/// The keys the bar's buttons answer to, by button, with the name each
/// button's tooltip gives them and what the key sheet says of each: the one
/// place a key is bound to a button, in the key sheet's order. [`keyboard`]
/// reads them all but Fit's, which the camera reads (it fits the pane under
/// the pointer with it too), and the groups' three, which [`group_keys`]
/// reads for the view the keys are for, so that a tooltip cannot name a
/// key that does not do what its button does, and the sheet lists every
/// one. `Escape`, which clears the selection or closes the key sheet, and
/// `?`, read as the character typed, have no entry ([`ESCAPE_ROW`],
/// [`SHEET_ROW`](crate::key_sheet::SHEET_ROW)).
pub(crate) const KEYS: [KeyBinding; 22] = [
    bind(
        ControlButton::Step,
        &[KeyCode::ArrowRight],
        "Right",
        "one step, while idle",
        SheetHeading::Run,
    ),
    bind(
        ControlButton::RepeatStep,
        &[KeyCode::Space],
        "Space",
        "Repeat Step on or off",
        SheetHeading::Run,
    ),
    bind(
        ControlButton::Reset,
        &[KeyCode::KeyR],
        "R",
        "reset the net",
        SheetHeading::Run,
    ),
    bind(
        ControlButton::Slower,
        &[KeyCode::Minus, KeyCode::NumpadSubtract],
        "-",
        "slower: 100 ms more per move",
        SheetHeading::Run,
    ),
    bind(
        ControlButton::Faster,
        &[KeyCode::Equal, KeyCode::NumpadAdd],
        "+",
        "faster: 100 ms less per move (or =)",
        SheetHeading::Run,
    ),
    bind(
        ControlButton::Theme,
        &[KeyCode::KeyT],
        "T",
        "light or dark theme",
        SheetHeading::View,
    ),
    bind(
        ControlButton::Fit,
        &[KeyCode::KeyF],
        "F",
        "frame the whole net again",
        SheetHeading::View,
    ),
    bind(
        ControlButton::Inspector,
        &[KeyCode::KeyI],
        "I",
        "show or hide the inspector",
        SheetHeading::View,
    ),
    bind(
        ControlButton::Filter,
        &[KeyCode::KeyK],
        "K",
        "show or hide the filter bar",
        SheetHeading::View,
    ),
    bind(
        ControlButton::Thumbnail,
        &[KeyCode::KeyM],
        "M",
        "show or hide the thumbnail panel",
        SheetHeading::View,
    ),
    bind(
        ControlButton::Descend,
        &[KeyCode::Enter, KeyCode::NumpadEnter],
        "Enter",
        "descend into the selected net",
        SheetHeading::InnerNets,
    ),
    bind(
        ControlButton::Up,
        &[KeyCode::Backspace],
        "Backspace",
        "back up a level",
        SheetHeading::InnerNets,
    ),
    bind(
        ControlButton::Panel,
        &[KeyCode::KeyP],
        "P",
        "fold or unfold the side panel",
        SheetHeading::InnerNets,
    ),
    bind(
        ControlButton::History,
        &[KeyCode::KeyH],
        "H",
        "history on, at the newest, or off",
        SheetHeading::History,
    ),
    bind(
        ControlButton::HistoryMode,
        &[KeyCode::KeyE],
        "E",
        "by event or by time",
        SheetHeading::History,
    ),
    bind(
        ControlButton::HistoryBack,
        &[KeyCode::Comma],
        ",",
        "back one net event, or bin",
        SheetHeading::History,
    ),
    bind(
        ControlButton::HistoryForward,
        &[KeyCode::Period],
        ".",
        "forward one net event, or bin",
        SheetHeading::History,
    ),
    bind(
        ControlButton::ActivityWindow,
        &[KeyCode::KeyG],
        "G",
        "show or hide the activity settings",
        SheetHeading::History,
    ),
    bind(
        ControlButton::ToggleGroup,
        &[KeyCode::KeyO],
        "O",
        "open or close the selected group",
        SheetHeading::Groups,
    ),
    bind(
        ControlButton::CloseGroups,
        &[KeyCode::BracketLeft],
        "[",
        "close every group",
        SheetHeading::Groups,
    ),
    bind(
        ControlButton::OpenGroups,
        &[KeyCode::BracketRight],
        "]",
        "open every group",
        SheetHeading::Groups,
    ),
    bind(
        ControlButton::Legend,
        &[KeyCode::KeyL],
        "L",
        "fold or unfold the legend",
        SheetHeading::NetControls,
    ),
];

/// `Escape`, which [`keyboard`] reads: it closes the key sheet while that
/// is open, and clears the selection otherwise.
pub(crate) const ESCAPE_ROW: SheetRow = SheetRow {
    keys: "Escape",
    words: "close this, or clear the selection",
    heading: SheetHeading::View,
};

/// Whether `button` is one of the groups' keys, which [`group_keys`] reads
/// for the view the keys are for rather than [`keyboard`] for the canvas.
fn is_group_key(button: ControlButton) -> bool {
    matches!(
        button,
        ControlButton::ToggleGroup | ControlButton::CloseGroups | ControlButton::OpenGroups
    )
}

/// The name `button`'s tooltip gives the key it answers to, if it has one.
fn key_name(button: ControlButton) -> Option<&'static str> {
    KEYS.iter()
        .find(|binding| binding.button == button)
        .map(|binding| binding.name)
}

/// Whether a key `button` answers to was pressed this frame.
pub(crate) fn key_pressed(keys: &ButtonInput<KeyCode>, button: ControlButton) -> bool {
    KEYS.iter()
        .filter(|binding| binding.button == button)
        .any(|binding| keys.any_just_pressed(binding.codes.iter().copied()))
}

/// The bar itself.
#[derive(Component, Debug)]
struct ControlBar;

/// A button that fires, steps, activates or resets the net: the ones a
/// read-only view does not have.
#[derive(Component, Debug)]
struct FiringControl;

/// A button about inner nets, there for a remote net only: Panel, Descend
/// and Window always, Up while the canvas shows an inner net.
#[derive(Component, Debug)]
struct NestControl;

/// The banner while the token filter is active.
#[derive(Component, Debug)]
struct FilterBanner;

/// The text on the [`FilterBanner`].
#[derive(Component, Debug)]
struct BannerText;

/// The status line in the bar.
#[derive(Component, Debug)]
pub(crate) struct StatusText;

/// The bar's right end, out of its row, holding the `?` button.
#[derive(Component, Debug)]
pub(crate) struct SheetEnd;

/// The text on the theme button, which names the theme it switches to.
#[derive(Component, Debug)]
struct ThemeButtonLabel;

/// The tooltip box.
#[derive(Component, Debug)]
pub(crate) struct Tooltip;

/// The text in the tooltip box.
#[derive(Component, Debug)]
pub(crate) struct TooltipText;

/// The bar's button the pointer rests on and for how long, as [`key_tip`]
/// counts it: its tip shows after [`KEY_TIP_DELAY`].
#[derive(Resource, Debug, Default)]
pub(crate) struct KeyTipRest(Option<(Entity, Duration)>);

impl KeyTipRest {
    /// Whether the pointer rests on a button whose tip has yet to show.
    pub(crate) fn waiting(&self) -> bool {
        self.0.is_some_and(|(_, rest)| rest < KEY_TIP_DELAY)
    }
}

/// Adds the bar, the keyboard and the tooltip to an app.
pub(crate) fn build(app: &mut App) {
    // The legend's fold is the bar's to press, by its header or `L`.
    app.init_resource::<Legend>().init_resource::<KeyTipRest>();
    app.add_systems(Startup, setup_controls).add_systems(
        Update,
        (
            sync_firing_controls
                .run_if(resource_changed::<ViewMode>)
                .before(press_buttons),
            (sync_nest_controls, sync_filter_banner)
                .chain()
                .after(MirrorSystems::Refresh)
                .before(style_buttons),
            // The keyboard before the speed control's box, so that the
            // Enter or Escape that ends an edit is not the bar's too; the
            // buttons after it, so that a click elsewhere sets what was
            // typed before the click acts.
            (
                keyboard.before(speed::edit_number),
                group_keys.before(speed::edit_number),
                press_buttons.after(speed::edit_number),
            )
                .after(MirrorSystems::Build)
                .before(MirrorSystems::Step),
            (
                style_buttons,
                update_status,
                // After the history moves, so that a place's tooltip reads
                // the frame's fold while the drawing follows it.
                (hover, project_tip, key_tip, picture_tip)
                    .chain()
                    .after(ThumbnailSystems),
            )
                .after(MirrorSystems::Refresh),
        ),
    );
    speed::build(app);
    thumbnail_panel::build(app);
    player::build(app);
    key_sheet::build(app);
}

/// Spawns the bar along the top of the window, and the hidden tooltip.
fn setup_controls(mut commands: Commands, theme: Res<Theme>, mode: Res<ViewMode>, pace: Res<Pace>) {
    let palette = theme.palette();
    let button = |kind: ControlButton| button_bundle(kind, &palette);
    let label = |text: &str| label_bundle(text, &palette);
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(0.0),
                left: Val::Px(0.0),
                width: Val::Percent(100.0),
                height: Val::Px(BAR_HEIGHT),
                overflow: Overflow::clip(),
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(8.0),
                padding: UiRect::horizontal(Val::Px(10.0)),
                ..default()
            },
            BackgroundColor(palette.bar),
            Paint::Bar,
            // Only so that the pointer over the bar is known to be over UI.
            Interaction::None,
            Name::new("petritype control bar"),
            ControlBar,
        ))
        .with_children(|bar| {
            if !mode.is_read_only() {
                spawn_firing_buttons(bar, &palette);
            }
            // Beside the run controls, since it sets their pace; there
            // read-only too, since tokens still travel.
            bar.spawn(button(ControlButton::Speed)).with_children(|b| {
                b.spawn(label("Speed"));
                speed::spawn_panel(b, &palette, &pace);
            });
            bar.spawn(button(ControlButton::Theme)).with_children(|b| {
                b.spawn((label("Light"), ThemeButtonLabel));
            });
            bar.spawn(button(ControlButton::Fit)).with_children(|b| {
                b.spawn(label("Fit"));
            });
            bar.spawn(button(ControlButton::Inspector))
                .with_children(|b| {
                    b.spawn(label("Inspector"));
                });
            bar.spawn(button(ControlButton::Filter)).with_children(|b| {
                b.spawn(label("Filter"));
            });
            bar.spawn((
                StatusText,
                Text::new(String::new()),
                TextFont::from_font_size(BAR_FONT_SIZE),
                TextLayout {
                    linebreak: LineBreak::NoWrap,
                    ..default()
                },
                TextColor(palette.text),
                Paint::Text,
                Node {
                    margin: UiRect::left(Val::Px(12.0)),
                    ..default()
                },
            ));
            // The `?` at the right end, out of the row: the bar's last
            // child, drawn over whatever runs under it in the bar's colour,
            // so that a crowded bar never pushes it off.
            bar.spawn((
                SheetEnd,
                Node {
                    position_type: PositionType::Absolute,
                    top: Val::Px(0.0),
                    bottom: Val::Px(0.0),
                    right: Val::Px(0.0),
                    padding: UiRect::new(Val::Px(8.0), Val::Px(10.0), Val::Px(0.0), Val::Px(0.0)),
                    align_items: AlignItems::Center,
                    ..default()
                },
                BackgroundColor(palette.bar),
                Paint::Bar,
                Name::new("petritype key sheet end"),
            ))
            .with_children(|end| {
                end.spawn((
                    button(ControlButton::KeySheet),
                    Name::new("petritype key sheet button"),
                ))
                .with_children(|b| {
                    b.spawn(label(SHEET_KEY));
                });
            });
        });

    commands
        .spawn((
            Tooltip,
            Node {
                position_type: PositionType::Absolute,
                display: Display::None,
                padding: UiRect::all(Val::Px(6.0)),
                max_width: Val::Px(360.0),
                ..default()
            },
            BackgroundColor(palette.tooltip),
            Paint::Tooltip,
            // Above everything, the key sheet's 10 included.
            GlobalZIndex(11),
            Name::new("petritype tooltip"),
        ))
        .with_children(|tip| {
            tip.spawn((
                TooltipText,
                Text::new(String::new()),
                TextFont::from_font_size(13.0),
                TextColor(palette.text),
                Paint::Text,
            ));
        });
}

/// The size of the bar's text: its buttons' labels and the status line.
/// Small enough that every button fits the bar's row on a laptop window;
/// at 15 `Repeat Step` wrapped and bulged out of the bar.
pub(crate) const BAR_FONT_SIZE: f32 = 13.0;

/// A button of the bar, unlit.
pub(crate) fn button_bundle(kind: ControlButton, palette: &Palette) -> impl Bundle + use<> {
    (
        Button,
        kind,
        Node {
            padding: UiRect::axes(Val::Px(10.0), Val::Px(4.0)),
            ..default()
        },
        BackgroundColor(palette.button_idle),
    )
}

/// The text on a button of the bar: one line, never wrapped, so that a
/// button cannot grow taller than the row it sits in.
pub(crate) fn label_bundle(text: &str, palette: &Palette) -> impl Bundle + use<> {
    (
        Text::new(text),
        TextFont::from_font_size(BAR_FONT_SIZE),
        TextLayout {
            linebreak: LineBreak::NoWrap,
            ..default()
        },
        TextColor(palette.button_text),
        Paint::ButtonText,
    )
}

/// The buttons a read-only view does not have, in bar order.
const FIRING_BUTTONS: [(ControlButton, &str); 4] = [
    (ControlButton::Step, "Step"),
    (ControlButton::RepeatStep, "Repeat Step"),
    (ControlButton::Activate, "Activate"),
    (ControlButton::Reset, "Reset"),
];

/// Spawns Step, Repeat Step, Activate and Reset, in that order, as the
/// children of the bar being built.
fn spawn_firing_buttons(bar: &mut ChildSpawnerCommands, palette: &Palette) {
    for &(kind, text) in &FIRING_BUTTONS {
        bar.spawn((button_bundle(kind, palette), FiringControl))
            .with_children(|b| {
                b.spawn(label_bundle(text, palette));
            });
    }
}

/// Makes the bar match the [`ViewMode`] when it changes: the four firing
/// buttons are despawned in [`ReadOnly`](ViewMode::ReadOnly) and put back,
/// first in the bar, in [`Interactive`](ViewMode::Interactive). Does nothing
/// when the bar already matches, which is the case at start-up.
fn sync_firing_controls(
    mut commands: Commands,
    mode: Res<ViewMode>,
    theme: Res<Theme>,
    bar: Query<Entity, With<ControlBar>>,
    firing: Query<Entity, With<FiringControl>>,
) {
    let Ok(bar) = bar.single() else {
        return;
    };
    if mode.is_read_only() {
        for entity in &firing {
            commands.entity(entity).despawn();
        }
    } else if firing.is_empty() {
        let palette = theme.palette();
        let buttons: Vec<Entity> = FIRING_BUTTONS
            .iter()
            .map(|&(kind, text)| {
                commands
                    .spawn((button_bundle(kind, &palette), FiringControl))
                    .with_children(|b| {
                        b.spawn(label_bundle(text, &palette));
                    })
                    .id()
            })
            .collect();
        commands.entity(bar).insert_children(0, &buttons);
    }
}

/// Spawns or removes the buttons about inner nets to match what is shown:
/// for a remote net Panel, Descend and Window always, and Up while the
/// canvas shows an inner net. They go just before the filter banner, if
/// there is one, and the status line.
#[allow(clippy::type_complexity)]
fn sync_nest_controls(
    mut commands: Commands,
    theme: Res<Theme>,
    inner: InnerNets,
    bar: Query<(Entity, &Children), With<ControlBar>>,
    status: Query<(), Or<(With<StatusText>, With<FilterBanner>)>>,
    shown: Query<(Entity, &ControlButton), With<NestControl>>,
) {
    let Ok((bar, children)) = bar.single() else {
        return;
    };
    let Some(inner) = inner.get() else {
        return;
    };
    if !inner.offers_views() {
        return;
    }
    let up = inner.shown().is_some();
    // A page opens no window of the operating system's, so there Window
    // is not offered.
    let windows = cfg!(not(target_arch = "wasm32"));
    let wanted: Vec<(ControlButton, &str)> = [
        (true, ControlButton::Panel, "Panel"),
        (true, ControlButton::Descend, "Descend"),
        (windows, ControlButton::Window, "Window"),
        (up, ControlButton::Up, "Up"),
    ]
    .into_iter()
    .filter(|(on, _, _)| *on)
    .map(|(_, kind, text)| (kind, text))
    .collect();
    let have: Vec<ControlButton> = shown.iter().map(|(_, kind)| *kind).collect();
    if have.len() == wanted.len() && wanted.iter().all(|(kind, _)| have.contains(kind)) {
        return;
    }
    for (entity, _) in &shown {
        commands.entity(entity).despawn();
    }
    let palette = theme.palette();
    let buttons: Vec<Entity> = wanted
        .iter()
        .map(|&(kind, text)| {
            commands
                .spawn((button_bundle(kind, &palette), NestControl))
                .with_children(|b| {
                    b.spawn(label_bundle(text, &palette));
                })
                .id()
        })
        .collect();
    let at = children
        .iter()
        .position(|child| status.contains(child))
        .unwrap_or(children.len());
    // The ones being despawned are still children until the commands run.
    let before = children[..at]
        .iter()
        .filter(|child| shown.contains(**child))
        .count();
    commands.entity(bar).insert_children(at - before, &buttons);
}

/// The history, while the canvas's drawing follows it, as a descent reads
/// it: every net's histories, and the one of the net the canvas shows.
pub(crate) type FromHistory<'a> = (&'a Histories, Option<&'a NetHistory>);

/// Whether Descend and Window would act on a token hovered or selected on
/// the canvas, one that holds nets, or on a subnet place (DESIGN §3.12),
/// which the canvas could descend into. While the drawing follows the
/// history (`history`), a token or a subnet place whose net the history
/// can open at the moment shown (DESIGN §3.14).
fn nest_lit(
    inner: Option<Inners>,
    selection: Selection,
    hovered: Selection,
    history: Option<FromHistory>,
) -> bool {
    let Some(inner) = inner else {
        return false;
    };
    let net = inner.canvas();
    [selection, hovered]
        .into_iter()
        .any(|picked| match (picked, history) {
            (Selection::Token { place, token }, Some((histories, held_by))) => matches!(
                crate::histories::opening(inner, histories, held_by, place, Some(token)),
                Opening::Kept(_) | Opening::Live(..)
            ),
            (Selection::Place(place), Some((histories, held_by))) => {
                net.subnet(place).is_some()
                    && matches!(
                        crate::histories::opening(inner, histories, held_by, place, None),
                        Opening::Kept(_) | Opening::Live(..)
                    )
            }
            (Selection::Token { place, token }, None) => {
                net.inner_count(place, token).is_some()
                    && inner.descend_blocker(place, token, 0).is_none()
            }
            (Selection::Place(place), None) => {
                net.subnet(place).is_some() && inner.subnet_blocker(place).is_none()
            }
            _ => false,
        })
}

/// What a selection on the canvas names that holds an inner net: a token,
/// its first net, or a subnet place, its subnet; `None` for anything else,
/// a place that holds no subnet among them.
fn held_by(selection: Selection, inner: Inners) -> Option<(PlaceId, Holder)> {
    match selection {
        Selection::Token { place, token } => Some((place, Holder::Token { token, net: 0 })),
        Selection::Place(place)
            if inner
                .canvas()
                .place(place)
                .is_some_and(|info| info.kind == PlaceKind::Subnet) =>
        {
            Some((place, Holder::Subnet))
        }
        _ => None,
    }
}

/// Spawns the filter banner just before the status line while the token
/// filter is active, removes it when it is not, and keeps its count:
/// `5 tokens hidden by filter | clear`, with `+` when a shown place holds
/// tokens the view knows nothing of.
#[allow(clippy::too_many_arguments)]
fn sync_filter_banner(
    mut commands: Commands,
    theme: Res<Theme>,
    net: NetReader,
    hidden: Res<HiddenTokens>,
    index: Res<ViewIndex>,
    bar: Query<(Entity, &Children), With<ControlBar>>,
    status: Query<(), With<StatusText>>,
    banners: Query<Entity, With<FilterBanner>>,
    mut texts: Query<&mut Text, With<BannerText>>,
) {
    let Ok((bar, children)) = bar.single() else {
        return;
    };
    if !hidden.is_active() {
        for banner in &banners {
            commands.entity(banner).despawn();
        }
        return;
    }
    let net = net.view();
    let partial = index
        .place_order
        .iter()
        .any(|&place| hidden.is_partial(&net, place));
    let projected = net.remote().is_some_and(RemoteNet::is_projected);
    let wanted = banner_text(hidden.total(), partial, projected);
    if !banners.is_empty() {
        for mut text in &mut texts {
            if text.0 != wanted {
                text.0.clone_from(&wanted);
            }
        }
        return;
    }
    let palette = theme.palette();
    let banner = commands
        .spawn((
            button_bundle(ControlButton::ClearFilter, &palette),
            FilterBanner,
        ))
        .with_children(|b| {
            b.spawn((label_bundle(&wanted, &palette), BannerText));
        })
        .id();
    let at = children
        .iter()
        .position(|child| status.contains(child))
        .unwrap_or(children.len());
    commands.entity(bar).insert_children(at, &[banner]);
}

/// Shows the selected token's first inner net, or the selected subnet
/// place's subnet, one level down, or says on the status line why not.
/// While the drawing follows the history (`history`), the net the token or
/// the subnet place held at the moment shown, as it stood then (DESIGN
/// §3.14).
fn descend_selected(selection: Selection, inner: Option<InnersMut>, history: Option<FromHistory>) {
    let Some(mut inner) = inner else {
        return;
    };
    if let Some((histories, held_by)) = history {
        match selection {
            Selection::Token { place, token } => {
                crate::histories::descend_from_history(
                    &mut inner,
                    histories,
                    held_by,
                    place,
                    Some(token),
                );
            }
            Selection::Place(place) if inner.as_ref().canvas().subnet(place).is_some() => {
                crate::histories::descend_from_history(&mut inner, histories, held_by, place, None);
            }
            _ => {}
        }
        return;
    }
    if let Some((place, holder)) = held_by(selection, inner.as_ref()) {
        inner.descend_to(place, holder);
    }
}

/// Asks for a window on the selected token's first inner net, or on the
/// selected subnet place's subnet, at whatever level the canvas is, by the
/// rule Descend follows, or says on the status line why not.
/// While a descent opens a net as it stood at the moment shown
/// (`from_history`), the window is asked for whatever the live net holds,
/// and opens on the net the history says (DESIGN §3.14), or says why not.
fn window_on_selected(
    selection: Selection,
    inner: Option<InnersMut>,
    windows: &mut InnerWindows,
    from_history: bool,
) {
    let Some(mut inner) = inner else {
        return;
    };
    let Some((place, holder)) = held_by(selection, inner.as_ref()) else {
        return;
    };
    let blocker = if from_history {
        None
    } else {
        inner.as_ref().blocker(place, holder)
    };
    match blocker {
        Some(reason) => inner.set_notice(reason),
        None => match holder {
            Holder::Token { token, net } => windows.ask(place, token, net),
            Holder::Subnet => windows.ask_subnet(place),
        },
    }
}

/// Switches `mode` to `target`, or back to idle if it is already there.
fn toggle(mode: &mut RunMode, target: RunMode) {
    *mode = if *mode == target {
        RunMode::Idle
    } else {
        target
    };
}

/// What the bar's buttons and keys act on. A press of a button and of its
/// key both go through [`press`](BarActions::press), so a key does exactly
/// what its button does.
#[derive(SystemParam)]
pub(crate) struct BarActions<'w> {
    mode: ResMut<'w, RunMode>,
    stepper: ResMut<'w, Stepper>,
    theme: ResMut<'w, Theme>,
    view: ResMut<'w, ViewCamera>,
    inspector: ResMut<'w, Inspector>,
    reset: MessageWriter<'w, ResetNet>,
    view_mode: Res<'w, ViewMode>,
    selection: ResMut<'w, Selection>,
    inner: InnerNetsMut<'w>,
    filter_bar: ResMut<'w, FilterBar>,
    token_filter: ResMut<'w, TokenFilter>,
    panel: ResMut<'w, SidePanel>,
    windows: ResMut<'w, InnerWindows>,
    pace: ResMut<'w, Pace>,
    speed: ResMut<'w, SpeedPanel>,
    draft: ResMut<'w, SpeedDraft>,
    legend: ResMut<'w, Legend>,
    thumbnail: ResMut<'w, ThumbnailPanel>,
    activity_window: ResMut<'w, ActivityWindow>,
    history: ResMut<'w, History>,
    activities: Option<Res<'w, Activities>>,
    histories: Option<Res<'w, Histories>>,
    record: Option<Res<'w, RecordSettings>>,
    key_sheet: ResMut<'w, KeySheet>,
    aim: Option<Res<'w, crate::camera::PaneAim>>,
}

impl BarActions<'_> {
    /// Does what pressing `button`, or its key, does.
    fn press(&mut self, button: ControlButton) {
        // A read-only view has none of these buttons, nor their keys;
        // should one be added by hand, it still does nothing.
        if self.view_mode.is_read_only()
            && matches!(
                button,
                ControlButton::Step
                    | ControlButton::RepeatStep
                    | ControlButton::Activate
                    | ControlButton::Reset
            )
        {
            return;
        }
        match button {
            // Only while idle, and a press during a step is dropped rather
            // than queued (`request_step` ignores it).
            ControlButton::Step if *self.mode == RunMode::Idle => self.stepper.request_step(),
            ControlButton::Step => {}
            ControlButton::RepeatStep => toggle(&mut self.mode, RunMode::RepeatStep),
            ControlButton::Activate => toggle(&mut self.mode, RunMode::Activate),
            // When Reset is off the reset system ignores the request.
            ControlButton::Reset => {
                self.reset.write(ResetNet);
            }
            ControlButton::Theme => *self.theme = self.theme.toggled(),
            ControlButton::Fit => self.view.fit(),
            ControlButton::Inspector => self.inspector.open = !self.inspector.open,
            // With the keys for the side panel, its selection's net there
            // (DESIGN §3.5).
            ControlButton::Descend if self.keys_for_panel() => match self.panel.selection {
                Selection::Token { place, token } => self.panel.request_down(place, Some(token)),
                Selection::Place(place) => self.panel.request_down(place, None),
                _ => {}
            },
            ControlButton::Up if self.keys_for_panel() => self.panel.request_up(),
            ControlButton::PanelUp => self.panel.request_up(),
            ControlButton::Descend => {
                let follows = self.history.is_on()
                    && (self.record.as_deref().is_none_or(|record| record.drawing)
                        || self
                            .inner
                            .get()
                            .is_some_and(|inner| inner.as_ref().canvas_is_kept()));
                let held_by = self
                    .activities
                    .as_deref()
                    .and_then(Activities::canvas_name)
                    .and_then(|name| self.histories.as_deref()?.get(name.as_deref()));
                let history = self
                    .histories
                    .as_deref()
                    .filter(|_| follows)
                    .map(|histories| (histories, held_by));
                descend_selected(self.selection.clone(), self.inner.get(), history);
            }
            ControlButton::Window => {
                let from_history = self.history.is_on()
                    && (self.record.as_deref().is_none_or(|record| record.drawing)
                        || self
                            .inner
                            .get()
                            .is_some_and(|inner| inner.as_ref().canvas_is_kept()));
                window_on_selected(
                    self.selection.clone(),
                    self.inner.get(),
                    &mut self.windows,
                    from_history,
                );
            }
            ControlButton::Panel => self.panel.open = !self.panel.open,
            ControlButton::Up => {
                if let Some(mut inner) = self.inner.get() {
                    inner.ascend();
                }
            }
            ControlButton::Filter => self.filter_bar.open = !self.filter_bar.open,
            ControlButton::ClearFilter => self.token_filter.clear(),
            ControlButton::Speed => self.speed.open = !self.speed.open,
            ControlButton::Faster => {
                let step = self.pace.step_tween.saturating_sub(Pace::STEP_TWEEN_NUDGE);
                self.pace.set_step_tween(step);
            }
            ControlButton::Slower => {
                let step = self.pace.step_tween + Pace::STEP_TWEEN_NUDGE;
                self.pace.set_step_tween(step);
            }
            ControlButton::Millis => self.draft.begin(self.pace.step_tween),
            ControlButton::Legend => self.legend.open = !self.legend.open,
            ControlButton::Thumbnail => self.thumbnail.open = !self.thumbnail.open,
            ControlButton::ActivityWindow => {
                self.activity_window.open = !self.activity_window.open;
            }
            ControlButton::History => self.history.toggle(),
            ControlButton::HistoryMode => self.history.toggle_mode(),
            ControlButton::Play => {
                self.history_on();
                self.history.toggle_play();
            }
            ControlButton::HistoryBack => {
                self.history_on();
                self.history.step_back();
            }
            ControlButton::HistoryForward => {
                self.history_on();
                self.history.step_forward();
            }
            ControlButton::HistoryOldest => {
                self.history_on();
                self.history.jump_oldest();
            }
            ControlButton::HistoryNewest => self.history.jump_newest(),
            ControlButton::KeySheet => self.key_sheet.open = !self.key_sheet.open,
            // Words, and nothing to press.
            ControlButton::HistoryLine => {}
            // Keys with no button, read by `group_keys` for whichever view
            // the keys are for, as the camera reads Fit's.
            ControlButton::ToggleGroup | ControlButton::CloseGroups | ControlButton::OpenGroups => {
            }
        }
    }

    /// Whether a key is for the side panel: it is unfolded and the pointer
    /// is over its drawing.
    fn keys_for_panel(&self) -> bool {
        self.panel.open
            && self
                .aim
                .as_deref()
                .is_some_and(|aim| aim.keys == crate::camera::Aim::Panel)
    }

    /// Turns the history on at the newest if it is off, as play, a step and
    /// the jump to the oldest do before they act: its players made at once
    /// when the app keeps [`Activities`], so that the press acts on the
    /// range kept in the same frame.
    fn history_on(&mut self) {
        if self.history.is_on() {
            return;
        }
        match (
            self.activities.as_deref(),
            self.histories.as_deref(),
            self.record.as_deref(),
        ) {
            (Some(activities), Some(histories), Some(record)) => {
                self.history
                    .turn_on_at_newest(activities, histories, record);
            }
            _ => self.history.toggle(),
        }
    }
}

/// Acts on a button press.
fn press_buttons(
    buttons: Query<(&Interaction, &ControlButton), Changed<Interaction>>,
    mut act: BarActions,
) {
    for (interaction, button) in &buttons {
        if *interaction == Interaction::Pressed {
            act.press(*button);
        }
    }
}

/// Every key of [`KEYS`] does what its button does, `?` typed opens and
/// closes the key sheet, as its button does, read as the character so that
/// any keyboard layout has it, and `Escape` closes the key sheet while it
/// is open and clears the selection otherwise: `Space` toggles Repeat Step, `Right` takes one animated
/// step while idle, `R` resets, `T` toggles the theme, `I` shows or hides
/// the inspector, `K` the filter bar, `P` the side panel, `L` folds and
/// unfolds the legend, `M` hides and shows the thumbnail panel, `G` the
/// activity settings window, `H` turns the thumbnail's history on and off,
/// `E` flips it between bins and entries, `,` and `.` step it a bin or an
/// entry back and on, turning it on at the newest first, `Enter` shows the
/// selected token's first inner net, or the selected subnet place's
/// subnet, and `Backspace` goes one level back up, `-` makes a move 100 ms
/// longer and `+` (`=`) 100 ms shorter. (`F`,
/// which frames the net, is read by the camera, and `O`, `[` and `]`, which
/// open and close groups, by [`group_keys`].) Under
/// [`ViewMode::ReadOnly`], `Space`, `Right` and `R` do nothing. Keys
/// pressed in an inner window are not the bar's, nor are any while the
/// speed control's box or a legend row's box is typed in, where `Enter`
/// sets the time or sends, `Escape` drops what was typed and `Backspace`
/// takes a character off ([`speed::edit_number`] and the legend's, which
/// run after this, so that the key that ends an edit is not the bar's
/// either).
pub(crate) fn keyboard(
    keys: Res<ButtonInput<KeyCode>>,
    mut typed: MessageReader<KeyboardInput>,
    mut act: BarActions,
    legend: Option<Res<LegendDraft>>,
    inner_windows: Query<&Window, With<IsInnerWindow>>,
) {
    // Read every frame, so that a `?` typed into a box is not read later.
    let sheet_key = typed.read().any(|input| {
        input.state == ButtonState::Pressed
            && !input.repeat
            && matches!(&input.logical_key, Key::Character(typed) if typed.as_str() == SHEET_KEY)
    });
    let typing = act.draft.editing() || legend.is_some_and(|draft| draft.editing());
    if typing || inner_windows.iter().any(|window| window.focused) {
        return;
    }
    for binding in &KEYS {
        let button = binding.button;
        if button != ControlButton::Fit && !is_group_key(button) && key_pressed(&keys, button) {
            act.press(button);
        }
    }
    if sheet_key {
        act.press(ControlButton::KeySheet);
    }
    if keys.just_pressed(KeyCode::Escape) {
        if act.key_sheet.open {
            act.key_sheet.open = false;
        } else {
            act.selection.set_if_neq(Selection::None);
        }
    }
}

/// The groups' keys (DESIGN §3.13), for the view the keys are for: the
/// canvas, the side panel's drawing with the pointer over it, or the inner
/// window that has the focus, as `F` fits that view. `O` opens the
/// selected group if it is closed and closes it if it is open, `[` closes
/// every group of the view and `]` opens every one. The canvas's selected
/// group is [`Selection`]'s, the side panel's [`SidePanel::selection`]'s;
/// an inner window takes no clicks, so it has none, and `O` does nothing
/// there. None of them drives the net, so they work in a read-only view
/// too. Off while the speed control's box or a legend row's box is typed
/// in.
#[allow(clippy::too_many_arguments)]
pub(crate) fn group_keys(
    keys: Res<ButtonInput<KeyCode>>,
    aim: Option<Res<PaneAim>>,
    draft: Option<Res<SpeedDraft>>,
    legend: Option<Res<LegendDraft>>,
    selection: Res<Selection>,
    panel: Res<SidePanel>,
    windows: Res<InnerWindows>,
    mut canvas: ResMut<ClosedGroups>,
    mut panes: Query<&mut Pane>,
) {
    let typing =
        draft.is_some_and(|draft| draft.editing()) || legend.is_some_and(|draft| draft.editing());
    let pressed = [
        ControlButton::ToggleGroup,
        ControlButton::CloseGroups,
        ControlButton::OpenGroups,
    ]
    .into_iter()
    .filter(|&button| key_pressed(&keys, button));
    let pressed: Vec<ControlButton> = pressed.collect();
    if typing || pressed.is_empty() {
        return;
    }
    // The view, and the group selected in it.
    let aim = aim.map_or(Aim::Canvas, |aim| aim.keys);
    let (pane, selected) = match aim {
        Aim::Canvas => (None, Some(&*selection)),
        Aim::Panel => (panel.pane(), Some(&panel.selection)),
        Aim::Window(window) => (
            windows
                .iter()
                .find(|entry| entry.window == Some(window))
                .map(|entry| entry.pane),
            None,
        ),
    };
    let selected = match selected {
        Some(Selection::Group(group)) => Some(group.clone()),
        _ => None,
    };
    let mut in_pane = pane.and_then(|pane| panes.get_mut(pane).ok());
    let closed = match (&aim, in_pane.as_mut()) {
        (Aim::Canvas, _) => &mut *canvas,
        (_, Some(pane)) => pane.closed_groups_mut(),
        (_, None) => return,
    };
    for button in pressed {
        match button {
            ControlButton::ToggleGroup => {
                if let Some(group) = &selected {
                    closed.toggle(group);
                }
            }
            ControlButton::CloseGroups => closed.close_all(),
            ControlButton::OpenGroups => closed.open_all(),
            _ => {}
        }
    }
}

/// Colours each button by whether its mode (or its step) is on and where the pointer is,
/// and names the theme the theme button would switch to.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn style_buttons(
    mode: Res<RunMode>,
    stepper: Res<Stepper>,
    theme: Res<Theme>,
    view: Res<ViewCamera>,
    inspector: Res<Inspector>,
    filter_bar: Res<FilterBar>,
    panel: Res<SidePanel>,
    (speed, legend, thumbnail, activity_window, history, key_sheet): (
        Res<SpeedPanel>,
        Res<Legend>,
        Res<ThumbnailPanel>,
        Res<ActivityWindow>,
        Res<History>,
        Res<KeySheet>,
    ),
    selection: Res<Selection>,
    hovered: Res<Hovered>,
    net: NetReader,
    inner: InnerNets,
    (factory, histories, activities, source): (
        Option<Res<NetFactory>>,
        Option<Res<Histories>>,
        Option<Res<Activities>>,
        DrawingSource,
    ),
    mut buttons: Query<(&Interaction, &ControlButton, &mut BackgroundColor)>,
    mut theme_label: Query<&mut Text, With<ThemeButtonLabel>>,
) {
    let palette = theme.palette();
    let net = net.view();
    let reset_off = reset_blocker(factory.is_some(), &net).is_some();
    let history_of_canvas = activities
        .as_deref()
        .and_then(Activities::canvas_name)
        .and_then(|name| histories.as_deref()?.get(name.as_deref()));
    let from_history = histories
        .as_deref()
        .filter(|_| source.follows_history())
        .map(|histories| (histories, history_of_canvas));
    let nest_on = nest_lit(
        inner.get(),
        selection.clone(),
        hovered.0.clone(),
        from_history,
    );
    for (interaction, button, mut background) in &mut buttons {
        let on = match button {
            // Lit while a single step is under way.
            ControlButton::Step => *mode == RunMode::Idle && stepper.is_busy(),
            ControlButton::RepeatStep => *mode == RunMode::RepeatStep,
            ControlButton::Activate => *mode == RunMode::Activate,
            // Lit while the camera follows the net by itself.
            ControlButton::Fit => view.auto_fit,
            ControlButton::Inspector => inspector.open,
            ControlButton::Filter => filter_bar.open,
            ControlButton::Panel => panel.open,
            ControlButton::Speed => speed.open,
            ControlButton::Legend => legend.open,
            ControlButton::Thumbnail => thumbnail.open,
            ControlButton::ActivityWindow => activity_window.open,
            ControlButton::History => history.is_on(),
            ControlButton::Play => history.is_playing(),
            ControlButton::KeySheet => key_sheet.open,
            // Lit over a token they would act on.
            ControlButton::Descend | ControlButton::Window => nest_on,
            ControlButton::Reset
            | ControlButton::Theme
            | ControlButton::Up
            | ControlButton::ClearFilter
            | ControlButton::Faster
            | ControlButton::Slower
            | ControlButton::Millis
            | ControlButton::HistoryMode
            | ControlButton::HistoryBack
            | ControlButton::HistoryForward
            | ControlButton::HistoryOldest
            | ControlButton::HistoryNewest
            | ControlButton::HistoryLine
            | ControlButton::PanelUp
            | ControlButton::ToggleGroup
            | ControlButton::CloseGroups
            | ControlButton::OpenGroups => false,
        };
        let dim = match button {
            ControlButton::Reset => reset_off,
            ControlButton::PanelUp => panel.at_root(),
            ControlButton::Descend | ControlButton::Window => !nest_on,
            _ => history_blocker(*button, &history).is_some(),
        };
        let colour = match interaction {
            // Greyed out: pressing it does nothing, or says why not.
            _ if dim => palette.button_idle.with_alpha(DIM),
            Interaction::Pressed => palette.button_active,
            // The banner stands out until it is pressed.
            _ if *button == ControlButton::ClearFilter => palette.banner(),
            _ if on => palette.button_active,
            Interaction::Hovered => palette.button_hover,
            Interaction::None => palette.button_idle,
        };
        if background.0 != colour {
            background.0 = colour;
        }
    }
    let wanted = match *theme {
        Theme::Light => "Dark",
        Theme::Dark => "Light",
    };
    for mut text in &mut theme_label {
        if text.0 != wanted {
            text.0 = wanted.to_string();
        }
    }
}

/// `fired: N   state: M   mode: ...   in flight: k   F: fit`, or for a
/// remote net that is not live, its connection's phase in place of the
/// counts: `loading   mode: idle   F: fit`. While the canvas shows an inner
/// net, the breadcrumb comes first and `Backspace: up` before `F: fit`
/// (`transit > Depot/#17/cabin   fired: ...`); the canvas's notice, if any,
/// comes next. While the token filter is active it is named before those
/// last hints: `filter: class in {Bird, Mammal}`, and `, projected` while
/// the connection projects the net through it.
#[allow(clippy::too_many_arguments)]
fn update_status(
    net: NetReader,
    inner: InnerNets,
    mode: Res<RunMode>,
    view_mode: Res<ViewMode>,
    token_filter: Res<TokenFilter>,
    notes: Res<OuterNotes>,
    mut status: Query<&mut Text, With<StatusText>>,
) {
    let net = net.view();
    let inner = inner.get();
    let filter = token_filter.is_active().then(|| {
        let text = filter_text(&token_filter.effective(), |place| {
            net.place(place)
                .map(|info| info.name)
                .unwrap_or_else(|| "<unknown>".to_string())
        });
        if net.remote().is_some_and(RemoteNet::is_projected) {
            format!("{text}, projected")
        } else {
            text
        }
    });
    let outer = inner
        .and_then(Inners::canvas_view)
        .and_then(|view| notes.text(view));
    let line = status_line(
        &net,
        inner,
        *mode,
        *view_mode,
        filter.as_deref(),
        outer.as_deref(),
        notes.press_note(),
    );
    for mut text in &mut status {
        if text.0 != line {
            text.0.clone_from(&line);
        }
    }
}

/// What the status line says, `filter` the token filter's text while one
/// is active, `outer` the note of the outer firing that just touched the
/// inner net the canvas shows, `press` the note of a press of a control
/// the net did nothing for or refused (`Change: Change is not fireable`,
/// DESIGN §3.11). While the canvas shows an inner net its firings are
/// counted inner and outer, `fired: 3 inner | 5 outer`.
fn status_line(
    net: &NetView,
    inner: Option<Inners>,
    mode: RunMode,
    view_mode: ViewMode,
    filter: Option<&str>,
    outer: Option<&str>,
    press: Option<&str>,
) -> String {
    // A read-only view has no run mode to report.
    let mode = match view_mode {
        ViewMode::Interactive => mode.label(),
        ViewMode::ReadOnly => "read-only",
    };
    let remote = net.remote();
    let mut line = String::new();
    if let Some(crumb) = inner.and_then(|inner| inner.breadcrumb(inner.shown()?)) {
        line.push_str(&crumb);
        line.push_str("   ");
    }
    if let Some(notice) = inner.and_then(Inners::notice) {
        line.push_str(notice);
        line.push_str("   ");
    }
    if let Some(outer) = outer {
        line.push_str(outer);
        line.push_str("   ");
    }
    if let Some(press) = press {
        line.push_str(press);
        line.push_str("   ");
    }
    let fired = match inner.and_then(|inner| inner.fired(inner.canvas_view()?)) {
        Some((own, outer)) => fired_text(own, outer),
        None => format!("fired: {}", net.fired_count()),
    };
    let up = if inner.is_some_and(|inner| inner.shown().is_some()) {
        "Backspace: up   "
    } else {
        ""
    };
    let filter = filter.map_or_else(String::new, |filter| format!("filter: {filter}   "));
    match remote.filter(|remote| !remote.is_live()) {
        Some(remote) => line.push_str(&format!(
            "{}   mode: {}   {filter}{up}F: fit",
            remote.status(),
            mode
        )),
        None => {
            // A live net the last answer said is busy says so first.
            if let Some(busy) = remote.and_then(|remote| remote.busy()) {
                line.push_str(busy);
                line.push_str("   ");
            }
            line.push_str(&format!(
                "{fired}   state: {}   mode: {}   in flight: {}   {filter}{up}F: fit",
                net.version(),
                mode,
                net.in_flight_count(),
            ));
        }
    }
    line
}

/// The tokens the tooltip can pick: drawn ones, never one past its place's
/// capacity or one the token filter hides, each with whether its badge is
/// drawn.
/// The canvas's history discs that stand for a token, where they are
/// drawn: what a hover picks while the drawing follows the history.
type DrawnDiscs<'w, 's> = Query<
    'w,
    's,
    (
        &'static HistoryDisc,
        &'static HistoryToken,
        &'static GlobalTransform,
    ),
    Without<InPane>,
>;

type DrawnTokens<'w, 's> = Query<
    'w,
    's,
    (
        &'static TokenView,
        &'static GlobalTransform,
        Has<CountShown>,
    ),
    (
        Without<TokenOverflow>,
        Without<FilteredOut>,
        Without<HiddenForHistory>,
        Without<InPane>,
    ),
>;

/// Puts the tooltip `node` beside the pointer at `cursor`: 14 px right of it
/// and below it, or left of it when `text` would run off the window's right
/// edge, and above it when it would run off the bottom. The text's size is
/// estimated from its longest line in the bundled monospace font at 13 px,
/// since the layout has not measured it yet.
fn place_tooltip(node: &mut Node, cursor: Vec2, window: &Window, text: &str) {
    const OFFSET: f32 = 14.0;
    const CHAR_WIDTH: f32 = 7.8;
    const LINE_HEIGHT: f32 = 15.6;
    const PADDING: f32 = 6.0;
    let longest = text
        .lines()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0);
    let width = (longest as f32 * CHAR_WIDTH + 2.0 * PADDING).min(360.0);
    let height = text.lines().count().max(1) as f32 * LINE_HEIGHT + 2.0 * PADDING;
    if cursor.x + OFFSET + width <= window.width() {
        node.left = Val::Px(cursor.x + OFFSET);
        node.right = Val::Auto;
    } else {
        node.left = Val::Auto;
        node.right = Val::Px(window.width() - cursor.x + OFFSET);
    }
    if cursor.y + OFFSET + height <= window.height() {
        node.top = Val::Px(cursor.y + OFFSET);
        node.bottom = Val::Auto;
    } else {
        node.top = Val::Auto;
        node.bottom = Val::Px(window.height() - cursor.y + OFFSET);
    }
}

/// Shows what is under the pointer on the canvas, at once: a token's full
/// label (and for one that holds nets, how many tokens they hold and what
/// they are), a transition's name and state, or a place's name and count.
/// While the drawing follows the history, a place's count is the fold's, a
/// transition says its name and nothing of the live state, and the history
/// discs and the hidden live tokens have no tooltip. Nothing over the bar
/// or any other piece of UI, where [`key_tip`] and [`project_tip`] have
/// their say.
///
/// Hit-testing is done by hand, the cursor through the camera into the
/// world and then [`pick`], the same test a click uses, because three
/// shapes do not need the picking plugins.
#[allow(clippy::too_many_arguments)]
pub(crate) fn hover(
    windows: Query<&Window, With<PrimaryWindow>>,
    cameras: Query<(&Camera, &GlobalTransform), ViewCameraFilter>,
    net: NetReader,
    layout: Res<LayoutRes>,
    pointer: Res<UiPointer>,
    hidden: Res<HiddenTokens>,
    inner: InnerNets,
    source: DrawingSource,
    tokens: DrawnTokens,
    transitions: Query<(&TransitionView, &GlobalTransform), Without<InPane>>,
    places: Query<(&PlaceView, &GlobalTransform), Without<InPane>>,
    ghosts: Query<(&GhostView, &GlobalTransform), Without<InPane>>,
    (discs, histories, history): (DrawnDiscs, Option<Res<Histories>>, Option<Res<History>>),
    mut hovered: ResMut<Hovered>,
    mut tooltip: Query<&mut Node, With<Tooltip>>,
    mut tooltip_text: Query<&mut Text, With<TooltipText>>,
) {
    let Ok(mut node) = tooltip.single_mut() else {
        return;
    };
    let net = net.view();
    let mut over = Selection::None;
    let found = (|| {
        let window = windows.single().ok()?;
        let cursor = window.cursor_position()?;
        if cursor.y < BAR_HEIGHT || pointer.over_ui {
            return None;
        }
        let (camera, camera_transform) = cameras.single().ok()?;
        let world = camera.viewport_to_world_2d(camera_transform, cursor).ok()?;
        let at = |t: &GlobalTransform| t.translation().truncate();
        let picked = pick(
            &layout,
            world,
            tokens
                .iter()
                .map(|(v, t, counted)| (v.place, v.id, at(t), counted))
                .chain(
                    discs
                        .iter()
                        .map(|(disc, named, t)| (disc.place, named.token, at(t), false)),
                ),
            transitions.iter().map(|(v, t)| (v.id, at(t))),
            places.iter().map(|(v, t)| (v.id, at(t))),
            ghosts.iter().map(|(v, t)| (v.place, at(t))),
        );
        over = picked.clone();
        let state = |id| {
            transitions
                .iter()
                .find(|(v, _)| v.id == id)
                .map_or(TransitionState::Idle, |(v, _)| v.state)
        };
        // A disc of the history is its token as it was then.
        if let Selection::Token { place, token } = picked
            && !tokens.iter().any(|(view, _, _)| view.id == token)
            && let Some((_, named, _)) = discs
                .iter()
                .find(|(disc, named, _)| disc.place == place && named.token == token)
        {
            let moment = history.as_deref().and_then(History::moment);
            let count = moment
                .and_then(|moment| held_at(histories.as_deref()?, &net, place, named, moment));
            let line = inner.get().and_then(|inner| {
                let histories = histories.as_deref()?;
                where_line(inner, histories, named)
            });
            return Some((cursor, history_token_tip(named, count, line)));
        }
        Some((
            cursor,
            describe(
                &net,
                inner.get(),
                picked,
                &tokens,
                &hidden,
                source.history(),
                state,
            )?,
        ))
    })();
    // Without a window, what the pointer is over is not this system's to say.
    if !windows.is_empty() {
        hovered.set_if_neq(Hovered(over));
    }

    let Some((cursor, text)) = found else {
        if node.display != Display::None {
            node.display = Display::None;
        }
        return;
    };
    node.display = Display::Flex;
    if let Ok(window) = windows.single() {
        place_tooltip(&mut node, cursor, window, &text);
    }
    if let Ok(mut shown) = tooltip_text.single_mut()
        && shown.0 != text
    {
        shown.0 = text;
    }
}

/// Over a dim Project button in the filter bar, the tooltip says why the
/// projection would do nothing: a net in process, a transport without
/// `set_filter`, or no filter to project through (DESIGN §3.6).
fn project_tip(
    windows: Query<&Window, With<PrimaryWindow>>,
    net: NetReader,
    filter: Res<TokenFilter>,
    buttons: Query<(&Interaction, &FilterButton)>,
    mut tooltip: Query<&mut Node, With<Tooltip>>,
    mut tooltip_text: Query<&mut Text, With<TooltipText>>,
) {
    let over = buttons.iter().any(|(interaction, button)| {
        *button == FilterButton::Project && *interaction != Interaction::None
    });
    if !over {
        return;
    }
    let net = net.view();
    let (Some(why), Ok(window), Ok(mut node)) = (
        project_blocker(net.remote(), &filter),
        windows.single(),
        tooltip.single_mut(),
    ) else {
        return;
    };
    let Some(cursor) = window.cursor_position() else {
        return;
    };
    node.display = Display::Flex;
    place_tooltip(&mut node, cursor, window, why);
    if let Ok(mut shown) = tooltip_text.single_mut()
        && shown.0 != why
    {
        shown.0 = why.to_string();
    }
}

/// Over a button of the bar that answers to a key, once the pointer has
/// rested on it for [`KEY_TIP_DELAY`], the tooltip names the key, and for
/// a dim Reset, or a dim button of the history player
/// ([`history_blocker`]), says why it is dim on the next lines. Moving off
/// the button hides it at once: [`hover`] hides what no system shows.
#[allow(clippy::too_many_arguments)]
fn key_tip(
    time: Res<Time>,
    windows: Query<&Window, With<PrimaryWindow>>,
    net: NetReader,
    (factory, inner, panel): (Option<Res<NetFactory>>, InnerNets, Option<Res<SidePanel>>),
    history: Option<Res<History>>,
    buttons: Query<(Entity, &Interaction, &ControlButton)>,
    mut rested: ResMut<KeyTipRest>,
    mut tooltip: Query<&mut Node, With<Tooltip>>,
    mut tooltip_text: Query<&mut Text, With<TooltipText>>,
) {
    let Some((entity, _, &button)) = buttons
        .iter()
        .find(|(_, interaction, _)| **interaction != Interaction::None)
    else {
        rested.0 = None;
        return;
    };
    let rest = match rested.0 {
        Some((on, rest)) if on == entity => rest + time.delta(),
        _ => Duration::ZERO,
    };
    rested.0 = Some((entity, rest));
    if rest < KEY_TIP_DELAY {
        return;
    }
    let dim = match button {
        ControlButton::Reset => reset_blocker(factory.is_some(), &net.view()).map(str::to_string),
        ControlButton::PanelUp => panel
            .as_deref()
            .is_none_or(SidePanel::at_root)
            .then(|| crate::inner_views::AT_ROOT.to_string()),
        _ => history
            .as_deref()
            .and_then(|history| history_blocker(button, history)),
    };
    let mode = history.map_or(HistoryMode::default(), |history| history.mode());
    let name = canvas_net_name(&net.view(), inner.get());
    let (Some(text), Ok(window), Ok(mut node)) = (
        button_tip(button, mode, dim.as_deref(), &name),
        windows.single(),
        tooltip.single_mut(),
    ) else {
        return;
    };
    let Some(cursor) = window.cursor_position() else {
        return;
    };
    node.display = Display::Flex;
    place_tooltip(&mut node, cursor, window, &text);
    if let Ok(mut shown) = tooltip_text.single_mut()
        && shown.0 != text
    {
        shown.0 = text;
    }
}

/// Over a picture of the thumbnail row, at once, the tooltip names its net,
/// and for a pane's picture which pane it is on the next line, `pane 1`, or
/// `pane 1, side panel and window` for the picture those two share, as the
/// picture's [`tip`](ThumbnailPicture::tip) holds it while the panes have
/// pictures. Moving off hides it: [`hover`] hides what no system shows.
fn picture_tip(
    windows: Query<&Window, With<PrimaryWindow>>,
    pictures: Query<(&Interaction, &ThumbnailPicture)>,
    mut tooltip: Query<&mut Node, With<Tooltip>>,
    mut tooltip_text: Query<&mut Text, With<TooltipText>>,
) {
    let Some(text) = pictures
        .iter()
        .find(|(interaction, _)| **interaction != Interaction::None)
        .and_then(|(_, picture)| picture.tip.as_deref())
    else {
        return;
    };
    let (Ok(window), Ok(mut node)) = (windows.single(), tooltip.single_mut()) else {
        return;
    };
    let Some(cursor) = window.cursor_position() else {
        return;
    };
    node.display = Display::Flex;
    place_tooltip(&mut node, cursor, window, text);
    if let Ok(mut shown) = tooltip_text.single_mut()
        && shown.0 != text
    {
        shown.0 = text.to_string();
    }
}

/// What a button's tooltip says: the key it answers to on the first line
/// (`slower` and `faster` with what they do, and Speed with both), then, for a dim
/// button, `dim`, why it is dim. The speed control's box, which has no
/// key, says how to type in it. The history player's glyph buttons say
/// what they do with the key in brackets where they have one: `oldest`,
/// `back one (,)`, `play`, `forward one (.)`, `newest, live`, the mode by
/// `mode`, `by time (E)` or `by event (E)`, and `settings (G)`; its
/// `History` button, which has words, names its key alone, `H`. `None` for
/// a button with neither: Activate, Window, the banner.
pub(crate) fn button_tip(
    button: ControlButton,
    mode: HistoryMode,
    dim: Option<&str>,
    net: &str,
) -> Option<String> {
    let nudge = Pace::STEP_TWEEN_NUDGE.as_millis();
    let mut lines: Vec<String> = Vec::new();
    match button {
        ControlButton::Speed => {
            let (slower, faster) = (
                key_name(ControlButton::Slower)?,
                key_name(ControlButton::Faster)?,
            );
            lines.push(format!("{slower} / {faster}"));
            lines.push(format!("slower / faster: {nudge} ms more / less per move"));
        }
        ControlButton::Slower => {
            lines.extend(key_name(button).map(str::to_string));
            lines.push(format!("{nudge} ms more per move"));
        }
        ControlButton::Faster => {
            lines.extend(key_name(button).map(str::to_string));
            lines.push(format!("{nudge} ms less per move"));
        }
        ControlButton::Millis => lines.push(speed::NUMBER_TIP.to_string()),
        ControlButton::HistoryOldest => lines.push("oldest".to_string()),
        ControlButton::HistoryBack => {
            lines.push(format!("back one ({})", key_name(button)?));
            if mode == HistoryMode::Events && dim.is_none() {
                lines.push(net_event_tip(net));
            }
        }
        ControlButton::Play => lines.push("play".to_string()),
        ControlButton::HistoryForward => {
            lines.push(format!("forward one ({})", key_name(button)?));
            if mode == HistoryMode::Events && dim.is_none() {
                lines.push(net_event_tip(net));
            }
        }
        ControlButton::HistoryLine => lines.push(match mode {
            HistoryMode::Events => net_event_tip(net),
            HistoryMode::Bins => {
                format!("a step moves one bin of the record of {net}, the net on the canvas")
            }
        }),
        ControlButton::HistoryNewest => lines.push("newest, live".to_string()),
        ControlButton::PanelUp => {
            lines.push("up one level in the side panel (Backspace over it)".to_string())
        }
        ControlButton::HistoryMode => {
            let by = match mode {
                HistoryMode::Bins => "by time",
                HistoryMode::Events => "by event",
            };
            lines.push(format!("{by} ({})", key_name(button)?));
        }
        ControlButton::ActivityWindow => {
            lines.push(format!("settings ({})", key_name(button)?));
        }
        ControlButton::KeySheet => lines.push(format!("keys and the pointer ({SHEET_KEY})")),
        _ => lines.extend(key_name(button).map(str::to_string)),
    }
    lines.extend(dim.map(str::to_string));
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// What the history player's line says over it by event, and its steps
/// with it (DESIGN §3.14): a step moves through the events of `net`, the
/// net on the canvas, and what its inner nets do falls between them.
pub(crate) fn net_event_tip(net: &str) -> String {
    format!(
        "a step moves one net event: an event of {net}, the net on the canvas\n\
         what happens inside its inner nets falls between its events\n\
         to step through those, go inside one, or watch the side panel's own line"
    )
}

/// The name the history's tooltips give the net on the canvas: an inner
/// net's name within its token, or its subnet place's, or where it is when
/// it has no name of its own; the loaded net's name; or `the net in
/// process`.
pub(crate) fn canvas_net_name(net: &NetView, inner: Option<Inners>) -> String {
    let shown = inner.and_then(|inner| {
        let view = inner.canvas_view()?;
        match inner.name(view) {
            Some(name) if !name.is_empty() => Some(name.to_string()),
            _ => inner.breadcrumb(view),
        }
    });
    shown
        .or_else(|| {
            net.remote()
                .and_then(|remote| remote.outer_net_name())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "the net in process".to_string())
}

/// Why a button of the open history player that moves the position (the
/// jump to the oldest, the steps and play) does nothing: the history is on
/// with nothing to show yet, and its time text says so in the mode shown,
/// `no bin recorded yet`. `None` for every other button, and while there is
/// something to show or the history is off, when a press turns it on first.
pub(crate) fn history_blocker(button: ControlButton, history: &History) -> Option<String> {
    let moves = matches!(
        button,
        ControlButton::HistoryOldest
            | ControlButton::HistoryBack
            | ControlButton::Play
            | ControlButton::HistoryForward
    );
    (moves && history.has_nothing_to_show()).then(|| history.time_text())
}

/// What the tooltip says about whatever was picked, if anything. A token
/// the token filter hides is never picked; a place says how many of its
/// tokens match and how many are hidden while a filter is active. With the
/// `history`'s fold, while the drawing follows it, a place says the fold's
/// count and a transition its name alone.
fn describe(
    net: &NetView,
    inner: Option<Inners>,
    picked: Selection,
    tokens: &DrawnTokens,
    hidden: &HiddenTokens,
    history: Option<&petritype_activity::Activity>,
    state_of: impl Fn(petritype::TransitionId) -> TransitionState,
) -> Option<String> {
    match picked {
        Selection::None => None,
        Selection::Group(group) => Some(group_tip(net, &group, history)),
        Selection::Token { place, token } => tokens
            .iter()
            .find(|(view, _, _)| view.id == token)
            .map(|(view, _, _)| token_tip(net, inner, place, token, &view.label)),
        Selection::Transition(id) => {
            let name = net.transition(id).map(|info| info.name).unwrap_or_default();
            Some(match history {
                Some(_) => name,
                None => format!("{name}\n{}", state_label(state_of(id))),
            })
        }
        Selection::Place(id) => Some(match (history, subnet_tip(net, id)) {
            (_, Some(tip)) => tip,
            (Some(fold), None) => {
                let name = net.place(id).map(|info| info.name).unwrap_or_default();
                let count = fold.place(id).map_or(0, |p| p.count);
                format!("{name}\n{}", count_text(count))
            }
            (None, None) => place_tip(net, hidden, id),
        }),
    }
}

/// How many tokens the nets a history disc's token held held between them
/// at `moment`: by the history of each, or, when none of them has done
/// anything since the session began and the token is still there, what
/// they hold now; `None` where that cannot be known.
pub(crate) fn held_at(
    histories: &Histories,
    net: &NetView,
    place: petritype::PlaceId,
    named: &HistoryToken,
    moment: u64,
) -> Option<usize> {
    if named.nets.is_empty() {
        return None;
    }
    let counts: Option<Vec<usize>> = named
        .nets
        .iter()
        .map(|id| histories.count_at(id, moment))
        .collect();
    match counts {
        Some(counts) => Some(counts.iter().sum()),
        None if named
            .nets
            .iter()
            .all(|id| histories.get(Some(id)).is_none()) =>
        {
            net.inner_count(place, named.token)
        }
        None => None,
    }
}

/// What a history disc's tooltip says of where the first net its token
/// held is now (DESIGN §3.14): nothing for a net a token of the net the
/// canvas shows holds now; for one gone, elsewhere or out of sight, that,
/// and that it opens as it stood then when the history kept its shape, or
/// that nothing of it was kept.
pub(crate) fn where_line(
    inner: Inners,
    histories: &Histories,
    named: &HistoryToken,
) -> Option<&'static str> {
    use crate::histories::Whereabouts;
    let first = named.nets.first()?;
    let kept = histories.shape(first).is_some();
    match crate::histories::whereabouts(inner, first) {
        Whereabouts::Here => None,
        _ if !kept => Some(crate::histories::NOTHING_KEPT),
        Whereabouts::Gone => Some(NET_GONE),
        Whereabouts::Elsewhere => Some(NET_ELSEWHERE),
        Whereabouts::OutOfSight => Some(NET_OUT_OF_SIGHT),
    }
}

/// What the tooltip says of a history disc's token as it was at the moment
/// shown: its label then, cut short, or its number when the history kept
/// none; for a token that held nets how many tokens they held then, where
/// that can be known; and `line`, where its net is now ([`where_line`]).
pub(crate) fn history_token_tip(
    named: &HistoryToken,
    count: Option<usize>,
    line: Option<&str>,
) -> String {
    let mut text = match &named.label {
        Some(label) => truncate(label, TOOLTIP_CHARS),
        None => format!("token #{}", named.token.get()),
    };
    if let Some(count) = count {
        text.push('\n');
        text.push_str(&inside_text(count));
    }
    if let Some(line) = line {
        text.push('\n');
        text.push_str(line);
    }
    text
}

/// What a history disc's tooltip says of a net that no longer lives, whose
/// shape the history kept.
pub(crate) const NET_GONE: &str = "its net is gone: it opens as it stood then";
/// The same of a net that lives in another net now.
pub(crate) const NET_ELSEWHERE: &str = "its net lives elsewhere now: it opens as it stood then";
/// The same of a net the connection follows nothing that holds.
pub(crate) const NET_OUT_OF_SIGHT: &str =
    "its net is not in this net now: it opens as it stood then";

/// What the tooltip says of `token` in `place`, whose label is `label`:
/// the label, cut short, and for a token that holds nets how many tokens
/// they hold, `3 tokens inside`, the number its badge shows, then the nets
/// themselves ([`holds_lines`]), with a net's counts when a current peek
/// knows them.
fn token_tip(
    net: &NetView,
    inner: Option<Inners>,
    place: PlaceId,
    token: petritype::TokenId,
    label: &str,
) -> String {
    let mut text = truncate(label, TOOLTIP_CHARS);
    if let Some(count) = net.inner_count(place, token) {
        text.push('\n');
        text.push_str(&inside_text(count));
    }
    let nets = net.inner_nets(place, token).unwrap_or_default();
    let peeks: Vec<Option<Peek>> = nets
        .iter()
        .map(|held| {
            let inner = inner.filter(|inner| inner.peek_is_current(&held.nested_id))?;
            match inner.peek(place, token, &held.nested_id) {
                Peeked::Found(peek) => Some(peek),
                _ => None,
            }
        })
        .collect();
    for line in holds_lines(&nets, &peeks) {
        text.push('\n');
        text.push_str(&line);
    }
    text
}

/// What the tooltip says of a group, over its open frame's title or its
/// closed box (DESIGN §3.13): its name, the count of tokens in its places,
/// as its box counts them, and how to open or close it, `Walk\n3 tokens
/// inside\ngroup: O or a double-click opens or closes it`. While the
/// drawing follows the history, the count is the history's fold's.
fn group_tip(net: &NetView, group: &str, history: Option<&petritype_activity::Activity>) -> String {
    let count = match history {
        Some(fold) => history_group_count(net, fold, group),
        None => group_count(net, group),
    };
    format!(
        "{group}\n{} inside\ngroup: {} or a double-click opens or closes it",
        count_text(count),
        key_name(ControlButton::ToggleGroup).unwrap_or_default()
    )
}

/// What the tooltip says of a subnet place, `Level 1\n3 tokens inside`, the
/// count inside its subnet (DESIGN §3.12); `None` for any other place.
fn subnet_tip(net: &NetView, place: PlaceId) -> Option<String> {
    let subnet = net.subnet(place)?;
    Some(format!("{}\n{}", subnet.name, inside_text(subnet.count)))
}

/// `3 tokens inside`: the tooltip's line for the tokens inside a subnet
/// place, or the nets of a token that holds them, which its badge counts.
fn inside_text(count: usize) -> String {
    format!("{} inside", count_text(count))
}

/// What the tooltip says of a place: its name and count, `Forest\n2
/// tokens`; while a token filter is active, `Forest\n1 / 2 tokens\n1 hidden
/// by the token filter`. A port of a subnet place, whose name is unique
/// only among its subnet place's ports, says whose it is: `Lobby\n1
/// token\nport of Level 1`.
fn place_tip(net: &NetView, hidden: &HiddenTokens, place: petritype::PlaceId) -> String {
    let info = net.place(place);
    let name = info
        .as_ref()
        .map(|info| info.name.clone())
        .unwrap_or_default();
    let mut tip = format!("{name}\n{}", count_label(hidden, net, place));
    if let Some(PlaceKind::Port(subnet)) = info.map(|info| info.kind) {
        let of = net.place(subnet).map(|info| info.name).unwrap_or_default();
        tip.push_str(&format!("\nport of {of}"));
    }
    if hidden.is_active() {
        tip.push_str(&format!(
            "\n{} hidden by the token filter",
            hidden.in_place(place)
        ));
    }
    tip
}

/// `holds cabin (3 tokens)`: one net a token holds, as the tooltip and the
/// inspector say it. A token that is a net holds one with no name.
pub(crate) fn holds(name: &str, count: usize) -> String {
    let noun = if count == 1 { "token" } else { "tokens" };
    if name.is_empty() {
        format!("holds a net ({count} {noun})")
    } else {
        format!("holds {name} ({count} {noun})")
    }
}

/// What the tooltip says of the nets a token holds: for one, `holds cabin
/// (3 tokens)`, or what a current peek counted inside, `holds cabin: Door 3
/// | Doors Open 1`; for several, `holds cabin, luggage` and a line for
/// each, `cabin (3 tokens)` or `cabin: Door 3 | Doors Open 1`; for none,
/// nothing.
pub(crate) fn holds_lines(nets: &[InnerNet], peeks: &[Option<Peek>]) -> Vec<String> {
    let peek = |k: usize| peeks.get(k).and_then(Option::as_ref);
    match nets {
        [] => return Vec::new(),
        [only] => {
            return vec![match peek(0) {
                Some(peek) => holds_counts(&only.name, peek),
                None => holds(&only.name, only.count),
            }];
        }
        _ => {}
    }
    let name = |net: &InnerNet| {
        if net.name.is_empty() {
            "a net".to_string()
        } else {
            net.name.clone()
        }
    };
    let mut lines = vec![format!(
        "holds {}",
        nets.iter().map(name).collect::<Vec<_>>().join(", ")
    )];
    for (k, net) in nets.iter().enumerate() {
        let noun = if net.count == 1 { "token" } else { "tokens" };
        lines.push(match peek(k) {
            Some(peek) => holds_counts(&net.name, peek)
                .trim_start_matches("holds ")
                .to_string(),
            None => format!("{} ({} {noun})", name(net), net.count),
        });
    }
    lines
}

/// `holds cabin: Door 3 | Doors Open 1`: one net a token holds, with the
/// counts a peek into it read, places with tokens only, as the tooltip says
/// it. `|` stands for the `·` the bundled font does not have.
pub(crate) fn holds_counts(name: &str, peek: &Peek) -> String {
    let counts: Vec<String> = peek
        .places
        .iter()
        .filter(|(_, count)| *count > 0)
        .map(|(place, count)| format!("{place} {count}"))
        .collect();
    let name = if name.is_empty() { "a net" } else { name };
    if counts.is_empty() {
        format!("holds {name}: empty")
    } else {
        format!("holds {name}: {}", counts.join(" | "))
    }
}

/// A transition state as the tooltip and the inspector name it.
pub(crate) fn state_label(state: TransitionState) -> &'static str {
    match state {
        TransitionState::Idle => "idle",
        TransitionState::Fireable => "fireable",
        TransitionState::Selected => "selected",
        TransitionState::Running => "running",
        TransitionState::Failed => "failed",
        TransitionState::Disabled => "disabled",
    }
}

/// The first `max` characters of a label, with `...` if it was cut. ASCII
/// only, because Bevy's bundled font has no ellipsis glyph.
pub(crate) fn truncate(label: &str, max: usize) -> String {
    if label.chars().count() <= max {
        label.to_string()
    } else {
        let mut out: String = label.chars().take(max).collect();
        out.push_str("...");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::ScriptedTransport;
    use crate::reset::reset_blocker;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::input::ButtonState;
    use bevy::input::keyboard::{Key, KeyboardInput};
    use serde_json::Value;

    #[test]
    fn a_remote_net_that_is_not_live_shows_its_phase_and_reset_waits() {
        let (transport, _handle) = ScriptedTransport::new();
        let remote = RemoteNet::connect(transport, None, serde_json::json!({}));
        let view = NetView::of_remote(&remote);
        assert_eq!(
            status_line(
                &view,
                None,
                RunMode::Idle,
                ViewMode::Interactive,
                None,
                None,
                None
            ),
            "describing   mode: idle   F: fit"
        );
        assert_eq!(
            status_line(
                &view,
                None,
                RunMode::Idle,
                ViewMode::ReadOnly,
                None,
                None,
                None
            ),
            "describing   mode: read-only   F: fit"
        );
        assert_eq!(
            reset_blocker(false, &view),
            Some("Reset waits for the connection to the net process to be live.")
        );
    }

    #[test]
    fn the_status_line_says_where_an_inner_view_is_and_why_a_descend_did_nothing() {
        use crate::remote::testing::{answer, cabin, live_city};
        use petritype::{PlaceId, TokenId};
        let (mut remote, handle) = live_city(3);
        let (depot, bus) = (PlaceId::new(0), TokenId::new(1));
        let line = |remote: &RemoteNet, mode, outer| {
            status_line(
                &NetView::of_remote(remote),
                Some(Inners::Remote(remote)),
                RunMode::Idle,
                mode,
                None,
                outer,
                None,
            )
        };
        assert!(remote.descend(depot, bus));
        assert_eq!(
            line(&remote, ViewMode::ReadOnly, None),
            "transit > Depot/#1/cabin   syncing   mode: read-only   Backspace: up   F: fit"
        );
        answer(&handle, cabin(3));
        remote.pump();
        assert_eq!(
            line(&remote, ViewMode::Interactive, None),
            "transit > Depot/#1/cabin   fired: 0 inner | 0 outer   state: 5   mode: idle   \
             in flight: 0   Backspace: up   F: fit"
        );
        assert_eq!(
            line(&remote, ViewMode::Interactive, Some("outer: Board Depot")),
            "transit > Depot/#1/cabin   outer: Board Depot   fired: 0 inner | 0 outer   \
             state: 5   mode: idle   in flight: 0   Backspace: up   F: fit",
            "the outer firing that touched the cabin, named for a moment"
        );
        assert!(!remote.descend(depot, bus), "a passenger holds no nets");
        assert!(
            line(&remote, ViewMode::Interactive, None).starts_with(
                "transit > Depot/#1/cabin   this token holds no nets   fired: 0 inner"
            )
        );
        assert!(remote.ascend());
        assert!(
            handle.sent_requests().is_empty(),
            "the outer net was kept live: nothing to fetch"
        );
        assert_eq!(
            line(&remote, ViewMode::Interactive, None),
            "fired: 0   state: 3   mode: idle   in flight: 0   F: fit"
        );
    }

    #[test]
    fn the_status_line_says_the_net_is_busy_until_the_next_answer_or_event() {
        use crate::remote::ScriptedHandle;
        use crate::remote::testing::live_city;
        use serde_json::json;
        let (mut remote, handle) = live_city(3);
        let line = |remote: &RemoteNet| {
            status_line(
                &NetView::of_remote(remote),
                None,
                RunMode::Idle,
                ViewMode::Interactive,
                None,
                None,
                None,
            )
        };
        // The last request sent is refused with `code`.
        let refuse = |handle: &ScriptedHandle, code: &str| {
            let (id, _, _) = handle.sent_requests().pop().expect("a request was sent");
            handle.take_sent();
            let error = json!({"code": code, "message": "the net runs a transition body"});
            handle.push(json!({"id": id, "error": error}).to_string());
        };
        remote.request("step", json!({})).expect("sent");
        refuse(&handle, "timeout");
        remote.pump();
        assert_eq!(
            line(&remote),
            "the net is busy   fired: 0   state: 3   mode: idle   in flight: 0   F: fit"
        );
        assert_eq!(remote.status(), "live, the net is busy");
        // An event of the net, `fireable`, ends the words; a heartbeat would
        // not.
        handle.push(
            json!({"method": "fireable",
                   "params": {"transitions": [], "marking_version": 3, "running": false}})
            .to_string(),
        );
        remote.pump();
        assert_eq!(remote.busy(), None);
        assert_eq!(
            line(&remote),
            "fired: 0   state: 3   mode: idle   in flight: 0   F: fit"
        );
        // A gap while the net is busy: the state it owes is refused, and
        // the status line says both; a relay's gap is no event of the net.
        handle
            .push(json!({"method": "stream_gap", "params": {"reason": "reconnected"}}).to_string());
        remote.pump();
        refuse(&handle, "net_busy");
        remote.pump();
        assert_eq!(
            line(&remote),
            "syncing, the net is busy   mode: idle   F: fit"
        );
        // An answer of the net ends the words too, a success here.
        remote.request("get_log", json!({})).expect("sent");
        let (id, _, _) = handle.sent_requests().pop().expect("a request was sent");
        handle.push(json!({"id": id, "result": {"entries": []}}).to_string());
        remote.pump();
        assert_eq!(line(&remote), "syncing   mode: idle   F: fit");
    }

    #[test]
    fn the_tooltip_names_every_net_a_token_holds() {
        let net = |name: &str, count| InnerNet {
            name: name.into(),
            nested_id: String::new(),
            path: None,
            template: None,
            count,
        };
        let cabin = Peek::new(
            9,
            vec![("Door".into(), 3), ("Seats".into(), 0)],
            vec![],
            (true, false, false),
        );
        assert_eq!(
            holds_lines(&[net("cabin", 3)], &[None]),
            ["holds cabin (3 tokens)"]
        );
        assert_eq!(
            holds_lines(&[net("cabin", 3)], &[Some(cabin.clone())]),
            ["holds cabin: Door 3"]
        );
        assert_eq!(
            holds_lines(&[net("cabin", 3), net("luggage", 1)], &[Some(cabin), None]),
            ["holds cabin, luggage", "cabin: Door 3", "luggage (1 token)"]
        );
        assert!(holds_lines(&[], &[]).is_empty(), "a token without nets");
    }

    #[test]
    fn the_tooltip_says_what_a_token_holds() {
        assert_eq!(holds("cabin", 3), "holds cabin (3 tokens)");
        assert_eq!(holds("", 1), "holds a net (1 token)");
        let peek = Peek {
            marking_version: 9,
            places: vec![
                ("Door".into(), 3),
                ("Seats".into(), 0),
                ("Doors Open".into(), 1),
            ],
            fireable: vec!["Sit".into()],
            closed: true,
            open: false,
            marks_port: false,
        };
        assert_eq!(
            holds_counts("cabin", &peek),
            "holds cabin: Door 3 | Doors Open 1",
            "places with tokens only"
        );
        let empty = Peek {
            places: vec![("Door".into(), 0)],
            ..peek
        };
        assert_eq!(holds_counts("", &empty), "holds a net: empty");
    }

    #[test]
    fn the_tooltip_of_a_token_that_holds_nets_says_how_many_tokens_its_badge_counts() {
        use crate::remote::testing::{city_with_hold, live_city, live_on};
        use petritype::{PlaceId, TokenId};
        let (depot, bus) = (PlaceId::new(0), TokenId::new(1));
        let tip = |remote: &RemoteNet, place, token| {
            token_tip(
                &NetView::of_remote(remote),
                Some(Inners::Remote(remote)),
                place,
                token,
                "Bus 1",
            )
        };
        let (remote, _handle) = live_city(3);
        assert_eq!(
            tip(&remote, depot, bus),
            "Bus 1\n3 tokens inside\nholds cabin (3 tokens)"
        );
        // A passenger holds none, and says nothing of it.
        assert_eq!(tip(&remote, PlaceId::new(1), TokenId::new(2)), "Bus 1");
        // Over two nets, the count is their tokens together, as the badge's.
        let (remote, _handle) = live_on(city_with_hold(3, 2));
        assert_eq!(NetView::of_remote(&remote).inner_count(depot, bus), Some(5));
        assert_eq!(
            tip(&remote, depot, bus),
            "Bus 1\n5 tokens inside\nholds cabin, hold\ncabin (3 tokens)\nhold (2 tokens)"
        );
    }

    /// The bar, the keyboard and the mirror, headless, on a remote net live
    /// on the small transit net.
    fn remote_bar_app(view_mode: ViewMode) -> (App, crate::remote::ScriptedHandle) {
        let (remote, handle) = crate::remote::testing::live_city(3);
        (bar_app_on(remote, view_mode), handle)
    }

    /// The bar, the keyboard and the mirror, headless, on `remote`.
    fn bar_app_on(remote: RemoteNet, view_mode: ViewMode) -> App {
        use crate::mirror::MirrorPlugin;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(MirrorPlugin)
            .insert_resource(remote)
            .insert_resource(view_mode)
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<Theme>()
            .init_resource::<Inspector>()
            .init_resource::<ViewCamera>()
            .init_resource::<UiPointer>();
        build(&mut app);
        app.update();
        app.update();
        app
    }

    fn press(app: &mut App, key: KeyCode) {
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(key);
        app.update();
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.release(key);
        keys.clear();
    }

    /// The last request of `method` the app sent: `(id, params)`.
    fn sent(handle: &crate::remote::ScriptedHandle, method: &str) -> Option<(String, Value)> {
        handle
            .sent_requests()
            .into_iter()
            .rev()
            .find(|(_, m, _)| m == method)
            .map(|(id, _, params)| (id, params))
    }

    /// The buttons a read-only remote bar has whatever is selected.
    const READ_ONLY_REMOTE: [ControlButton; 8] = [
        ControlButton::Speed,
        ControlButton::Theme,
        ControlButton::Fit,
        ControlButton::Inspector,
        ControlButton::Filter,
        ControlButton::Panel,
        ControlButton::Descend,
        ControlButton::Window,
    ];

    #[test]
    fn enter_descends_and_backspace_ascends_with_their_buttons_even_read_only() {
        use crate::remote::testing::{CABIN, cabin};
        use petritype::{PlaceId, TokenId};
        let (mut app, handle) = remote_bar_app(ViewMode::ReadOnly);
        assert_eq!(
            buttons(&mut app),
            READ_ONLY_REMOTE,
            "Descend and Window are always there, dim"
        );
        *app.world_mut().resource_mut::<Selection>() = Selection::Token {
            place: PlaceId::new(0),
            token: TokenId::new(1),
        };
        app.update();
        app.update();
        assert_eq!(buttons(&mut app), READ_ONLY_REMOTE);

        press(&mut app, KeyCode::Enter);
        let remote = app.world().resource::<RemoteNet>();
        assert_eq!(remote.address().map(|a| a.nested_id.as_str()), Some(CABIN));
        let (id, params) = sent(&handle, "get_state").expect("the inner state is asked for");
        assert_eq!(params, serde_json::json!({ "nested_id": CABIN }));
        handle.push(serde_json::json!({ "id": id, "result": cabin(2) }).to_string());
        app.update();
        app.update();
        assert_eq!(
            app.world().resource::<RemoteNet>().net_name(),
            Some("cabin")
        );
        let mut descended = READ_ONLY_REMOTE.to_vec();
        descended.push(ControlButton::Up);
        assert_eq!(
            buttons(&mut app),
            descended,
            "the selection went with the outer net; Up came"
        );

        handle.take_sent();
        press(&mut app, KeyCode::Backspace);
        assert!(app.world().resource::<RemoteNet>().address().is_none());
        assert!(
            sent(&handle, "get_state").is_none(),
            "the outer net was kept live"
        );
        app.update();
        assert_eq!(
            app.world().resource::<RemoteNet>().net_name(),
            Some("transit")
        );
        assert_eq!(buttons(&mut app), READ_ONLY_REMOTE);
    }

    /// The colour of a button.
    fn colour_of(app: &mut App, kind: ControlButton) -> Color {
        let mut query = app
            .world_mut()
            .query::<(&ControlButton, &BackgroundColor)>();
        query
            .iter(app.world())
            .find(|(button, _)| **button == kind)
            .map(|(_, colour)| colour.0)
            .expect("the button is there")
    }

    #[test]
    fn descend_and_window_are_lit_over_a_token_that_holds_nets_hovered_or_selected_and_dim_otherwise()
     {
        use petritype::{PlaceId, TokenId};
        let (mut app, _handle) = remote_bar_app(ViewMode::Interactive);
        let palette = app.world().resource::<Theme>().palette();
        let dim = palette.button_idle.with_alpha(DIM);
        let (bus, passenger) = (
            Selection::Token {
                place: PlaceId::new(0),
                token: TokenId::new(1),
            },
            Selection::Token {
                place: PlaceId::new(1),
                token: TokenId::new(2),
            },
        );
        for kind in [ControlButton::Descend, ControlButton::Window] {
            assert_eq!(
                colour_of(&mut app, kind),
                dim,
                "{kind:?}: nothing to act on"
            );
        }
        // Hovered: lit, so that a user learns the net allows it.
        app.world_mut().resource_mut::<Hovered>().0 = bus.clone();
        app.update();
        for kind in [ControlButton::Descend, ControlButton::Window] {
            assert_eq!(colour_of(&mut app, kind), palette.button_active, "{kind:?}");
        }
        // A passenger holds no nets.
        app.world_mut().resource_mut::<Hovered>().0 = passenger;
        app.update();
        assert_eq!(colour_of(&mut app, ControlButton::Descend), dim);
        // Selected: lit.
        *app.world_mut().resource_mut::<Selection>() = bus;
        app.update();
        assert_eq!(
            colour_of(&mut app, ControlButton::Descend),
            palette.button_active
        );
        assert_eq!(
            colour_of(&mut app, ControlButton::Window),
            palette.button_active
        );
        // The panel button is lit while the panel is unfolded, and `P`
        // folds and unfolds it.
        assert_ne!(
            colour_of(&mut app, ControlButton::Panel),
            palette.button_active
        );
        press(&mut app, KeyCode::KeyP);
        assert!(app.world().resource::<SidePanel>().open);
        app.update();
        assert_eq!(
            colour_of(&mut app, ControlButton::Panel),
            palette.button_active
        );
        press(&mut app, KeyCode::KeyP);
        assert!(!app.world().resource::<SidePanel>().open);
    }

    #[test]
    fn the_window_button_asks_for_a_window_by_the_rule_descend_follows() {
        use petritype::{PlaceId, TokenId};
        let (mut app, _handle) = remote_bar_app(ViewMode::ReadOnly);
        *app.world_mut().resource_mut::<Selection>() = Selection::Token {
            place: PlaceId::new(1),
            token: TokenId::new(2),
        };
        app.update();
        let mut query = app
            .world_mut()
            .query::<(&ControlButton, &mut Interaction)>();
        for (button, mut interaction) in query.iter_mut(app.world_mut()) {
            if *button == ControlButton::Window {
                *interaction = Interaction::Pressed;
            }
        }
        app.update();
        assert!(app.world().resource::<InnerWindows>().is_empty());
        assert_eq!(
            app.world().resource::<RemoteNet>().notice(),
            Some("this token holds no nets"),
            "a passenger: refused, and the status line says why"
        );

        *app.world_mut().resource_mut::<Selection>() = Selection::Token {
            place: PlaceId::new(0),
            token: TokenId::new(1),
        };
        let mut query = app
            .world_mut()
            .query::<(&ControlButton, &mut Interaction)>();
        for (button, mut interaction) in query.iter_mut(app.world_mut()) {
            *interaction = if *button == ControlButton::Window {
                Interaction::Pressed
            } else {
                Interaction::None
            };
        }
        app.update();
        app.update();
        assert_eq!(app.world().resource::<InnerWindows>().len(), 1);
    }

    /// The text of the first entity with `T` and a `Text`.
    fn text_of<T: Component>(app: &mut App) -> Option<String> {
        let mut query = app.world_mut().query_filtered::<&Text, With<T>>();
        query.iter(app.world()).next().map(|text| text.0.clone())
    }

    #[test]
    fn the_banner_counts_the_hidden_tokens_and_one_click_clears_the_filter() {
        use crate::remote::testing::live_zoo;
        use petritype::PlaceId;
        let (remote, _handle) = live_zoo();
        let mut app = bar_app_on(remote, ViewMode::Interactive);
        assert!(!buttons(&mut app).contains(&ControlButton::ClearFilter));
        assert_eq!(
            text_of::<StatusText>(&mut app).as_deref(),
            Some("fired: 0   state: 3   mode: idle   in flight: 0   F: fit")
        );

        app.world_mut()
            .resource_mut::<TokenFilter>()
            .toggle("class", "Mammal".into());
        app.update();
        assert_eq!(
            buttons(&mut app)[buttons(&mut app).len() - 2..],
            [ControlButton::Window, ControlButton::ClearFilter],
            "the banner, last before the status line"
        );
        assert_eq!(
            text_of::<BannerText>(&mut app).as_deref(),
            Some("1 token hidden by filter | clear")
        );
        assert_eq!(
            text_of::<StatusText>(&mut app).as_deref(),
            Some(
                "fired: 0   state: 3   mode: idle   in flight: 0   filter: class in {Mammal}   \
                 F: fit"
            )
        );
        let tip = app
            .world_mut()
            .run_system_once(|net: NetReader, hidden: Res<HiddenTokens>| {
                place_tip(&net.view(), &hidden, PlaceId::new(0))
            })
            .unwrap();
        assert_eq!(tip, "Forest\n1 / 2 tokens\n1 hidden by the token filter");

        let mut query = app
            .world_mut()
            .query::<(&ControlButton, &mut Interaction)>();
        for (button, mut interaction) in query.iter_mut(app.world_mut()) {
            if *button == ControlButton::ClearFilter {
                *interaction = Interaction::Pressed;
            }
        }
        app.update();
        assert_eq!(
            *app.world().resource::<TokenFilter>(),
            TokenFilter::default()
        );
        app.update();
        assert!(!buttons(&mut app).contains(&ControlButton::ClearFilter));
        assert_eq!(
            app.world_mut()
                .run_system_once(|net: NetReader, hidden: Res<HiddenTokens>| {
                    place_tip(&net.view(), &hidden, PlaceId::new(0))
                })
                .unwrap(),
            "Forest\n2 tokens"
        );
    }

    #[test]
    fn k_and_the_filter_button_open_and_close_the_filter_bar_even_read_only() {
        let (mut app, _handle) = remote_bar_app(ViewMode::ReadOnly);
        press(&mut app, KeyCode::KeyK);
        assert!(app.world().resource::<FilterBar>().open);
        let mut query = app
            .world_mut()
            .query::<(&ControlButton, &mut Interaction)>();
        for (button, mut interaction) in query.iter_mut(app.world_mut()) {
            if *button == ControlButton::Filter {
                *interaction = Interaction::Pressed;
            }
        }
        app.update();
        assert!(!app.world().resource::<FilterBar>().open);
    }

    /// `A -> Go -> B`, with one token in `A`: one firing, by hand or by key.
    fn one_step_net() -> petritype::Net {
        use petritype::{NetBuilder, TakeEdge};
        let mut b = NetBuilder::new();
        let a = b.place::<u32>("A");
        let out = b.place::<u32>("B");
        b.seed(a, [1]);
        b.transition("Go", (TakeEdge(a),), (out,), |n: u32| (n,));
        b.build().expect("the net builds")
    }

    /// The bar and the keyboard, headless: no window, no renderer.
    fn bar_app(view_mode: ViewMode) -> App {
        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::{Executor, Pace};
        use std::time::Duration;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(MirrorPlugin)
            .insert_resource(NetRes(one_step_net()))
            .insert_resource(Executor::Inline)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            })
            .insert_resource(view_mode)
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<Theme>()
            .init_resource::<Inspector>()
            .init_resource::<ViewCamera>()
            .init_resource::<UiPointer>();
        build(&mut app);
        app.update();
        app
    }

    /// The buttons of the bar, left to right.
    fn buttons(app: &mut App) -> Vec<ControlButton> {
        let mut query = app.world_mut().query::<(Entity, &ControlBar)>();
        let bar = query.single(app.world()).expect("one bar").0;
        app.world()
            .get::<Children>(bar)
            .expect("the bar has children")
            .iter()
            .filter_map(|child| app.world().get::<ControlButton>(child).copied())
            .collect()
    }

    fn fired(app: &App) -> u64 {
        app.world()
            .resource::<crate::mirror::NetRes>()
            .0
            .fired_count()
    }

    /// Presses every key and every button there is, for a few frames.
    fn press_everything(app: &mut App) {
        for key in [
            KeyCode::Space,
            KeyCode::ArrowRight,
            KeyCode::KeyR,
            KeyCode::KeyT,
            KeyCode::KeyI,
            KeyCode::KeyF,
            KeyCode::Escape,
        ] {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(key);
        }
        let mut query = app.world_mut().query::<&mut Interaction>();
        for mut interaction in query.iter_mut(app.world_mut()) {
            *interaction = Interaction::Pressed;
        }
        for _ in 0..6 {
            app.update();
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .clear();
        }
    }

    #[test]
    fn a_read_only_bar_has_no_firing_control_and_no_key_or_button_fires() {
        let mut app = bar_app(ViewMode::ReadOnly);
        assert_eq!(
            buttons(&mut app),
            [
                ControlButton::Speed,
                ControlButton::Theme,
                ControlButton::Fit,
                ControlButton::Inspector,
                ControlButton::Filter
            ]
        );
        press_everything(&mut app);
        assert_eq!(fired(&app), 0);
        assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);
        assert!(!app.world().resource::<Stepper>().is_busy());
        // Hand-made firing buttons are as dead as the keys.
        app.world_mut()
            .spawn((Button, ControlButton::Activate, Interaction::Pressed));
        app.world_mut()
            .spawn((Button, ControlButton::Step, Interaction::Pressed));
        for _ in 0..4 {
            app.update();
        }
        assert_eq!(fired(&app), 0);
        assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);

        // A request through the API is dropped, not kept for later.
        app.world_mut().resource_mut::<Stepper>().request_step();
        app.update();
        *app.world_mut().resource_mut::<ViewMode>() = ViewMode::Interactive;
        for _ in 0..4 {
            app.update();
        }
        assert_eq!(fired(&app), 0);
    }

    #[test]
    fn an_interactive_bar_fires_so_the_read_only_test_means_something() {
        let mut app = bar_app(ViewMode::Interactive);
        assert_eq!(buttons(&mut app).len(), 9);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::ArrowRight);
        for _ in 0..6 {
            app.update();
        }
        assert_eq!(fired(&app), 1);
    }

    #[test]
    fn switching_the_mode_removes_and_restores_the_firing_buttons_first_in_the_bar() {
        let mut app = bar_app(ViewMode::Interactive);
        *app.world_mut().resource_mut::<ViewMode>() = ViewMode::ReadOnly;
        app.update();
        assert_eq!(buttons(&mut app).len(), 5);
        *app.world_mut().resource_mut::<ViewMode>() = ViewMode::Interactive;
        app.update();
        app.update();
        assert_eq!(
            buttons(&mut app),
            [
                ControlButton::Step,
                ControlButton::RepeatStep,
                ControlButton::Activate,
                ControlButton::Reset,
                ControlButton::Speed,
                ControlButton::Theme,
                ControlButton::Fit,
                ControlButton::Inspector,
                ControlButton::Filter
            ]
        );
    }

    // ----- the speed control ----------------------------------------------

    /// Presses the first button of `kind`, for one frame.
    fn click(app: &mut App, kind: ControlButton) {
        let mut query = app
            .world_mut()
            .query::<(&ControlButton, &mut Interaction)>();
        for (button, mut interaction) in query.iter_mut(app.world_mut()) {
            if *button == kind {
                *interaction = Interaction::Pressed;
                break;
            }
        }
        app.update();
        for (button, mut interaction) in query.iter_mut(app.world_mut()) {
            if *button == kind {
                *interaction = Interaction::None;
            }
        }
    }

    /// The bar on [`one_step_net`] at the default pace.
    fn speed_app(view_mode: ViewMode) -> App {
        let mut app = bar_app(view_mode);
        app.insert_resource(Pace::default());
        app.update();
        app
    }

    fn step_tween(app: &App) -> std::time::Duration {
        app.world().resource::<Pace>().step_tween
    }

    fn millis(n: u64) -> std::time::Duration {
        std::time::Duration::from_millis(n)
    }

    /// Whether the speed panel is open, and shown.
    fn speed_shown(app: &mut App) -> (bool, Display) {
        let mut query = app
            .world_mut()
            .query_filtered::<&Node, With<speed::SpeedPanelRoot>>();
        let display = query.single(app.world()).expect("one panel").display;
        (app.world().resource::<SpeedPanel>().open, display)
    }

    #[test]
    fn speed_opens_its_panel_and_minus_and_plus_change_the_pace_by_100_ms_within_bounds() {
        use crate::view::{Departing, Tween};
        let mut app = speed_app(ViewMode::Interactive);
        assert_eq!(speed_shown(&mut app), (false, Display::None));
        click(&mut app, ControlButton::Speed);
        assert_eq!(speed_shown(&mut app), (true, Display::Flex));
        let palette = app.world().resource::<Theme>().palette();
        assert_eq!(
            colour_of(&mut app, ControlButton::Speed),
            palette.button_active,
            "lit while open"
        );

        // A step: its token is on its way in when the pace changes.
        press(&mut app, KeyCode::ArrowRight);
        let in_flight = |app: &mut App| {
            let mut query = app.world_mut().query::<(&Departing, &Tween)>();
            query
                .single(app.world())
                .expect("a token on its way")
                .1
                .duration
        };
        assert_eq!(in_flight(&mut app), millis(700));

        click(&mut app, ControlButton::Faster);
        assert_eq!(step_tween(&app), millis(600));
        assert_eq!(
            app.world().resource::<Pace>().activate_tween,
            millis(600) * 2 / 7,
            "Activate's moves at the same ratio"
        );
        assert_eq!(
            in_flight(&mut app),
            millis(700),
            "the move under way keeps its time"
        );
        click(&mut app, ControlButton::Slower);
        assert_eq!(step_tween(&app), millis(700));

        // The keys, with the panel closed: `-` slower, `+` (`=`) faster.
        click(&mut app, ControlButton::Speed);
        assert_eq!(speed_shown(&mut app), (false, Display::None));
        press(&mut app, KeyCode::Minus);
        assert_eq!(step_tween(&app), millis(800));
        press(&mut app, KeyCode::NumpadSubtract);
        assert_eq!(step_tween(&app), millis(900));
        press(&mut app, KeyCode::Equal);
        assert_eq!(step_tween(&app), millis(800));
        press(&mut app, KeyCode::NumpadAdd);
        assert_eq!(step_tween(&app), millis(700));

        // Clamped at both ends.
        app.world_mut()
            .resource_mut::<Pace>()
            .set_step_tween(Pace::MIN_STEP_TWEEN);
        press(&mut app, KeyCode::Equal);
        click(&mut app, ControlButton::Faster);
        assert_eq!(step_tween(&app), millis(100));
        app.world_mut()
            .resource_mut::<Pace>()
            .set_step_tween(Pace::MAX_STEP_TWEEN);
        press(&mut app, KeyCode::Minus);
        click(&mut app, ControlButton::Slower);
        assert_eq!(step_tween(&app), millis(5000));

        // A read-only view drives nothing, and still sets its pace.
        let mut app = speed_app(ViewMode::ReadOnly);
        press(&mut app, KeyCode::Equal);
        assert_eq!(step_tween(&app), millis(600));
    }

    /// How far along the track the thumb is, in per cent.
    fn thumb(app: &mut App) -> f32 {
        let mut query = app
            .world_mut()
            .query_filtered::<&Node, With<speed::SpeedThumb>>();
        match query.single(app.world()).expect("one thumb").left {
            Val::Percent(at) => at,
            other => panic!("the thumb is placed in per cent, not {other:?}"),
        }
    }

    /// Whether the thumb is where `n` ms sits on the track.
    fn thumb_at(app: &mut App, n: u64) -> bool {
        (thumb(app) - 100.0 * speed::slider_share(millis(n))).abs() < 1e-3
    }

    /// Presses the track at `x`, from 0 at its left end to 1 at its right,
    /// or moves the pointer over it there, for one frame.
    fn set_track(app: &mut App, interaction: Interaction, x: f32) {
        use bevy::ui::RelativeCursorPosition;
        let mut query = app.world_mut().query_filtered::<(
            &mut Interaction,
            &mut RelativeCursorPosition,
        ), With<speed::SpeedTrack>>();
        let (mut pressed, mut cursor) = query.single_mut(app.world_mut()).expect("a track");
        *pressed = interaction;
        // Bevy measures it from the node's centre.
        cursor.normalized = Some(Vec2::new(x - 0.5, 0.0));
        cursor.cursor_over = (0.0..=1.0).contains(&x);
        app.update();
    }

    /// What the speed control's box shows.
    fn number(app: &mut App) -> String {
        text_of::<speed::SpeedText>(app).expect("the box's text")
    }

    #[test]
    fn the_slider_sets_the_pace_from_the_cursor_and_the_panel_shows_what_the_pace_holds() {
        let mut app = speed_app(ViewMode::Interactive);
        click(&mut app, ControlButton::Speed);
        assert_eq!(number(&mut app), "700 ms");
        assert!(thumb_at(&mut app, 700));
        assert!(
            (thumb(&mut app) - 50.26).abs() < 0.1,
            "just past the middle, logarithmic: seven eighths on a linear track"
        );

        // A change from code shows in the control.
        app.world_mut()
            .resource_mut::<Pace>()
            .set_step_tween(millis(2550));
        app.update();
        assert_eq!(number(&mut app), "2550 ms");
        assert!(thumb_at(&mut app, 2550));

        // A click halfway along the track: √(100 × 5000) ≈ 707 ms, to the
        // nearest 10.
        set_track(&mut app, Interaction::Pressed, 0.5);
        assert_eq!(step_tween(&app), millis(710));
        assert_eq!(number(&mut app), "710 ms");
        assert!(thumb_at(&mut app, 710));
        // Dragged on to three quarters: 266 ms, to the nearest 10.
        set_track(&mut app, Interaction::Pressed, 0.75);
        assert_eq!(step_tween(&app), millis(270));
        assert_eq!(
            app.world().resource::<Pace>().activate_tween,
            millis(270) * 2 / 7
        );
        // Released: the pointer moves over it and nothing changes.
        set_track(&mut app, Interaction::Hovered, 0.25);
        assert_eq!(step_tween(&app), millis(270));
        // `slower` and `faster` step 100 ms from wherever the slider left
        // it, and from a time no slider gives.
        click(&mut app, ControlButton::Faster);
        assert_eq!(step_tween(&app), millis(170));
        click(&mut app, ControlButton::Slower);
        assert_eq!(step_tween(&app), millis(270));
        app.world_mut()
            .resource_mut::<Pace>()
            .set_step_tween(millis(1325));
        click(&mut app, ControlButton::Slower);
        assert_eq!(step_tween(&app), millis(1425));
        press(&mut app, KeyCode::Equal);
        assert_eq!(step_tween(&app), millis(1325));
        // Dragged on past the left end, still pressed: the longest.
        set_track(&mut app, Interaction::Pressed, 0.6);
        set_track(&mut app, Interaction::Pressed, -0.4);
        assert_eq!(step_tween(&app), millis(5000));
        assert_eq!(
            app.world().resource::<Pace>().activate_tween,
            millis(5000) * 2 / 7
        );
        // Released: the pointer moves over it and nothing changes.
        set_track(&mut app, Interaction::Hovered, 0.5);
        assert_eq!(step_tween(&app), millis(5000));
    }

    // ----- the speed control's box ----------------------------------------

    /// Types `key` (`code` on the keyboard) as a window does: a
    /// `KeyboardInput` for the box, and the key pressed for the bar's
    /// keyboard, for one frame.
    fn type_key(app: &mut App, code: KeyCode, key: Key) {
        app.world_mut().write_message(KeyboardInput {
            key_code: code,
            logical_key: key,
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        });
        press(app, code);
    }

    /// Types `digits`, one a frame.
    fn type_digits(app: &mut App, digits: &str) {
        const CODES: [KeyCode; 10] = [
            KeyCode::Digit0,
            KeyCode::Digit1,
            KeyCode::Digit2,
            KeyCode::Digit3,
            KeyCode::Digit4,
            KeyCode::Digit5,
            KeyCode::Digit6,
            KeyCode::Digit7,
            KeyCode::Digit8,
            KeyCode::Digit9,
        ];
        for digit in digits.chars() {
            let code = CODES[digit.to_digit(10).expect("a digit") as usize];
            type_key(app, code, Key::Character(digit.to_string().into()));
        }
    }

    fn backspace(app: &mut App, times: usize) {
        for _ in 0..times {
            type_key(app, KeyCode::Backspace, Key::Backspace);
        }
    }

    fn enter(app: &mut App) {
        type_key(app, KeyCode::Enter, Key::Enter);
    }

    fn escape(app: &mut App) {
        type_key(app, KeyCode::Escape, Key::Escape);
    }

    /// Whether the box is being typed in.
    fn editing(app: &App) -> bool {
        app.world().resource::<SpeedDraft>().editing()
    }

    /// The colour of the box's border.
    fn number_border(app: &mut App) -> Color {
        let mut query = app
            .world_mut()
            .query_filtered::<&BorderColor, With<speed::SpeedBox>>();
        query.single(app.world()).expect("one box").top
    }

    /// A press of the left mouse button for one frame, on the first button
    /// of `on`, or on nothing of the bar's (the canvas, say).
    fn mouse_click(app: &mut App, on: Option<ControlButton>) {
        let mut query = app
            .world_mut()
            .query::<(&ControlButton, &mut Interaction)>();
        if let Some((_, mut interaction)) = query
            .iter_mut(app.world_mut())
            .find(|(button, _)| Some(**button) == on)
        {
            *interaction = Interaction::Pressed;
        }
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        for (_, mut interaction) in query.iter_mut(app.world_mut()) {
            interaction.set_if_neq(Interaction::None);
        }
        let mut mouse = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
        mouse.release(MouseButton::Left);
        mouse.clear();
    }

    #[test]
    fn a_click_on_the_time_types_it_enter_sets_it_and_escape_drops_it() {
        let mut app = speed_app(ViewMode::Interactive);
        click(&mut app, ControlButton::Speed);
        let palette = app.world().resource::<Theme>().palette();
        assert_eq!(number(&mut app), "700 ms");
        assert_eq!(number_border(&mut app), palette.button_idle);
        assert!(!editing(&app));

        click(&mut app, ControlButton::Millis);
        assert!(editing(&app));
        assert_eq!(number(&mut app), "700|", "the digits and a caret");
        assert_eq!(
            number_border(&mut app),
            palette.button_active,
            "the border in the active colour"
        );
        backspace(&mut app, 4);
        assert_eq!(number(&mut app), "|");
        backspace(&mut app, 1);
        assert_eq!(number(&mut app), "|", "nothing left to take off");
        type_digits(&mut app, "300");
        assert_eq!(number(&mut app), "300|");
        assert_eq!(step_tween(&app), millis(700), "nothing set while typing");
        enter(&mut app);
        assert!(!editing(&app));
        assert_eq!(step_tween(&app), millis(300));
        assert_eq!(
            app.world().resource::<Pace>().activate_tween,
            millis(300) * 2 / 7,
            "Activate's moves at the same ratio"
        );
        assert_eq!(number(&mut app), "300 ms");
        assert_eq!(number_border(&mut app), palette.button_idle);
        assert!(thumb_at(&mut app, 300), "the thumb follows a typed time");

        // Clamped at both ends.
        click(&mut app, ControlButton::Millis);
        backspace(&mut app, 3);
        type_digits(&mut app, "50");
        enter(&mut app);
        assert_eq!(step_tween(&app), millis(100));
        click(&mut app, ControlButton::Millis);
        type_digits(&mut app, "0000");
        assert_eq!(number(&mut app), "100000|", "six digits at most");
        enter(&mut app);
        assert_eq!(step_tween(&app), millis(5000));
        assert_eq!(number(&mut app), "5000 ms");
        assert!(thumb_at(&mut app, 5000));

        // An empty draft leaves the time alone.
        click(&mut app, ControlButton::Millis);
        backspace(&mut app, 4);
        enter(&mut app);
        assert!(!editing(&app));
        assert_eq!(step_tween(&app), millis(5000));
        assert_eq!(number(&mut app), "5000 ms");

        // Escape drops what was typed, and the box shows `Pace` again.
        click(&mut app, ControlButton::Millis);
        backspace(&mut app, 3);
        type_digits(&mut app, "9");
        assert_eq!(number(&mut app), "59|");
        escape(&mut app);
        assert!(!editing(&app));
        assert_eq!(step_tween(&app), millis(5000));
        assert_eq!(number(&mut app), "5000 ms");
        assert_eq!(number_border(&mut app), palette.button_idle);
    }

    #[test]
    fn while_the_time_is_typed_the_bars_keys_are_off_and_anything_but_a_digit_is_ignored() {
        use petritype::PlaceId;
        let mut app = speed_app(ViewMode::Interactive);
        click(&mut app, ControlButton::Speed);
        let place = Selection::Place(PlaceId::new(0));
        *app.world_mut().resource_mut::<Selection>() = place.clone();
        click(&mut app, ControlButton::Millis);
        let before = effects(&app);
        for (code, key) in [
            (KeyCode::KeyT, Key::Character("t".into())),
            (KeyCode::KeyI, Key::Character("i".into())),
            (KeyCode::KeyK, Key::Character("k".into())),
            (KeyCode::KeyP, Key::Character("p".into())),
            (KeyCode::KeyR, Key::Character("r".into())),
            (KeyCode::Space, Key::Space),
            (KeyCode::ArrowRight, Key::ArrowRight),
            (KeyCode::Minus, Key::Character("-".into())),
            (KeyCode::NumpadSubtract, Key::Character("-".into())),
            (KeyCode::Equal, Key::Character("=".into())),
            (KeyCode::NumpadAdd, Key::Character("+".into())),
        ] {
            type_key(&mut app, code, key);
            assert_eq!(effects(&app), before, "{code:?} is not the bar's");
            assert_eq!(number(&mut app), "700|", "{code:?} is not a digit");
        }
        assert_eq!(fired(&app), 0);
        // Escape ends the edit, and leaves the selection alone.
        escape(&mut app);
        assert!(!editing(&app));
        assert_eq!(*app.world().resource::<Selection>(), place);
        assert_eq!(effects(&app), before);
        // The keys are the bar's again.
        press(&mut app, KeyCode::Escape);
        assert_eq!(*app.world().resource::<Selection>(), Selection::None);
        press(&mut app, KeyCode::Minus);
        assert_eq!(step_tween(&app), millis(800));
    }

    #[test]
    fn while_the_time_is_typed_enter_does_not_descend_and_backspace_does_not_go_up() {
        use crate::remote::testing::cabin;
        use petritype::{PlaceId, TokenId};
        let (mut app, handle) = remote_bar_app(ViewMode::ReadOnly);
        click(&mut app, ControlButton::Speed);
        *app.world_mut().resource_mut::<Selection>() = Selection::Token {
            place: PlaceId::new(0),
            token: TokenId::new(1),
        };
        app.update();
        handle.take_sent();
        let descended = |app: &App| app.world().resource::<RemoteNet>().address().is_some();

        click(&mut app, ControlButton::Millis);
        backspace(&mut app, 1);
        assert_eq!(number(&mut app), "70|");
        type_digits(&mut app, "5");
        enter(&mut app);
        assert_eq!(step_tween(&app), millis(705));
        assert!(!descended(&app), "Enter set the time, and did not descend");
        assert!(sent(&handle, "get_state").is_none());

        // Not typing, Enter descends: the bus is still selected.
        press(&mut app, KeyCode::Enter);
        assert!(descended(&app));
        let (id, _) = sent(&handle, "get_state").expect("the inner state is asked for");
        handle.push(serde_json::json!({ "id": id, "result": cabin(2) }).to_string());
        app.update();
        app.update();

        click(&mut app, ControlButton::Millis);
        backspace(&mut app, 1);
        assert_eq!(number(&mut app), "70|");
        assert!(
            descended(&app),
            "Backspace took a digit off, and did not go up"
        );
        escape(&mut app);
        assert!(descended(&app));
        assert_eq!(step_tween(&app), millis(705));
        // Not typing, Backspace goes up.
        press(&mut app, KeyCode::Backspace);
        assert!(!descended(&app));
    }

    #[test]
    fn a_click_elsewhere_sets_the_typed_time_and_a_click_on_the_box_does_not() {
        let mut app = speed_app(ViewMode::Interactive);
        click(&mut app, ControlButton::Speed);
        click(&mut app, ControlButton::Millis);
        backspace(&mut app, 4);
        type_digits(&mut app, "900");
        mouse_click(&mut app, Some(ControlButton::Millis));
        assert!(editing(&app), "a click on the box goes on typing");
        assert_eq!(number(&mut app), "900|");
        mouse_click(&mut app, None);
        assert!(!editing(&app));
        assert_eq!(step_tween(&app), millis(900));
        assert_eq!(number(&mut app), "900 ms");
        assert!(thumb_at(&mut app, 900));

        // A click on `faster` sets what was typed, then goes faster from it.
        click(&mut app, ControlButton::Millis);
        backspace(&mut app, 3);
        type_digits(&mut app, "600");
        mouse_click(&mut app, Some(ControlButton::Faster));
        assert!(!editing(&app));
        assert_eq!(step_tween(&app), millis(500));

        // The panel closed under an edit, by an app: the edit is dropped,
        // and the keys are the bar's again.
        click(&mut app, ControlButton::Millis);
        type_digits(&mut app, "1");
        assert_eq!(number(&mut app), "5001|");
        app.world_mut().resource_mut::<SpeedPanel>().open = false;
        app.update();
        assert!(!editing(&app));
        assert_eq!(step_tween(&app), millis(500));
        assert_eq!(number(&mut app), "500 ms");
        press(&mut app, KeyCode::Minus);
        assert_eq!(step_tween(&app), millis(600));
    }

    // ----- the key tooltips -----------------------------------------------

    /// The bar with a window and a clock: frames of 16 ms, the pointer on
    /// the bar.
    fn tip_app(view_mode: ViewMode) -> App {
        use bevy::time::TimeUpdateStrategy;
        let mut app = speed_app(view_mode);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(millis(16)));
        let mut window = Window::default();
        window.set_cursor_position(Some(Vec2::new(100.0, 20.0)));
        app.world_mut().spawn((window, PrimaryWindow));
        app.update();
        app
    }

    /// Rests the pointer on the first button of `kind` for `frames` frames,
    /// every other button left alone.
    fn rest_on(app: &mut App, kind: Option<ControlButton>, frames: usize) {
        let mut query = app
            .world_mut()
            .query::<(&ControlButton, &mut Interaction)>();
        let mut found = false;
        for (button, mut interaction) in query.iter_mut(app.world_mut()) {
            let wanted = if Some(*button) == kind && !found {
                found = true;
                Interaction::Hovered
            } else {
                Interaction::None
            };
            interaction.set_if_neq(wanted);
        }
        for _ in 0..frames {
            app.update();
        }
    }

    /// What the tooltip says, if it is shown.
    fn tip(app: &mut App) -> Option<String> {
        let mut query = app.world_mut().query_filtered::<&Node, With<Tooltip>>();
        let shown = query.single(app.world()).expect("a tooltip").display != Display::None;
        shown.then(|| text_of::<TooltipText>(app).unwrap_or_default())
    }

    #[test]
    fn a_button_names_its_key_after_400_ms_and_a_dim_reset_says_why_after_it() {
        let mut app = tip_app(ViewMode::Interactive);
        rest_on(&mut app, Some(ControlButton::Step), 25);
        assert_eq!(tip(&mut app), None, "384 ms: not yet");
        rest_on(&mut app, Some(ControlButton::Step), 1);
        assert_eq!(tip(&mut app).as_deref(), Some("Right"), "400 ms");
        // Off the button: gone at once.
        rest_on(&mut app, None, 1);
        assert_eq!(tip(&mut app), None);
        // Another button starts the wait again.
        rest_on(&mut app, Some(ControlButton::Theme), 5);
        assert_eq!(tip(&mut app), None);
        rest_on(&mut app, Some(ControlButton::Theme), 25);
        assert_eq!(tip(&mut app).as_deref(), Some("T"));

        // This net is not resettable: the key, then why Reset is dim.
        rest_on(&mut app, Some(ControlButton::Reset), 30);
        let reset = tip(&mut app).expect("a tooltip over Reset");
        assert!(
            reset.starts_with("R\nReset is off. "),
            "the key first, then the reason: {reset}"
        );
        // Activate has no key and is never dim.
        rest_on(&mut app, Some(ControlButton::Activate), 30);
        assert_eq!(tip(&mut app), None);
        // The `?` at the bar's right end says what it opens, its key after.
        rest_on(&mut app, Some(ControlButton::KeySheet), 30);
        assert_eq!(tip(&mut app).as_deref(), Some("keys and the pointer (?)"));

        // The speed control's buttons say which way they go.
        click(&mut app, ControlButton::Speed);
        rest_on(&mut app, Some(ControlButton::Speed), 30);
        assert_eq!(
            tip(&mut app).as_deref(),
            Some("- / +\nslower / faster: 100 ms more / less per move")
        );
        let mut query = app
            .world_mut()
            .query_filtered::<&mut Window, With<PrimaryWindow>>();
        query
            .single_mut(app.world_mut())
            .unwrap()
            .set_cursor_position(Some(Vec2::new(120.0, 60.0)));
        rest_on(&mut app, Some(ControlButton::Faster), 30);
        assert_eq!(tip(&mut app).as_deref(), Some("+\n100 ms less per move"));
        rest_on(&mut app, Some(ControlButton::Slower), 30);
        assert_eq!(tip(&mut app).as_deref(), Some("-\n100 ms more per move"));
    }

    #[test]
    fn the_time_says_how_to_type_it_after_400_ms() {
        let mut app = tip_app(ViewMode::ReadOnly);
        click(&mut app, ControlButton::Speed);
        rest_on(&mut app, Some(ControlButton::Millis), 25);
        assert_eq!(tip(&mut app), None, "384 ms: not yet");
        rest_on(&mut app, Some(ControlButton::Millis), 1);
        assert_eq!(
            tip(&mut app).as_deref(),
            Some("type ms per move: Enter sets it, Escape cancels"),
            "400 ms"
        );
        // Typing in it, the tooltip stays.
        click(&mut app, ControlButton::Millis);
        rest_on(&mut app, Some(ControlButton::Millis), 26);
        assert!(editing(&app));
        assert_eq!(tip(&mut app).as_deref(), Some(speed::NUMBER_TIP));
        rest_on(&mut app, None, 1);
        assert_eq!(tip(&mut app), None);
    }

    /// What pressing a key or a button may change in [`bar_app`].
    #[derive(Debug, PartialEq)]
    struct Effects {
        mode: RunMode,
        phase: crate::run::StepPhase,
        theme: Theme,
        inspector: bool,
        filter_bar: bool,
        panel: bool,
        speed: bool,
        legend: bool,
        thumbnail: bool,
        activity_window: bool,
        history: bool,
        history_mode: HistoryMode,
        pace: Pace,
        resets: usize,
    }

    fn effects(app: &App) -> Effects {
        let world = app.world();
        Effects {
            mode: *world.resource::<RunMode>(),
            phase: world.resource::<Stepper>().phase(),
            theme: *world.resource::<Theme>(),
            inspector: world.resource::<Inspector>().open,
            filter_bar: world.resource::<FilterBar>().open,
            panel: world.resource::<SidePanel>().open,
            speed: world.resource::<SpeedPanel>().open,
            legend: world.resource::<Legend>().open,
            thumbnail: world.resource::<ThumbnailPanel>().open,
            activity_window: world.resource::<ActivityWindow>().open,
            history: world.resource::<History>().is_on(),
            history_mode: world.resource::<History>().mode(),
            pace: *world.resource::<Pace>(),
            resets: world
                .resource::<bevy::ecs::message::Messages<ResetNet>>()
                .len(),
        }
    }

    #[test]
    fn every_bound_key_is_named_in_its_buttons_tooltip_and_does_what_the_button_does() {
        for (k, binding) in KEYS.iter().enumerate() {
            assert!(
                KEYS[k + 1..]
                    .iter()
                    .all(|other| other.button != binding.button),
                "one entry per button: {:?}",
                binding.button
            );
        }
        let codes: Vec<KeyCode> = KEYS
            .iter()
            .flat_map(|binding| binding.codes.iter().copied())
            .collect();
        let distinct: std::collections::HashSet<KeyCode> = codes.iter().copied().collect();
        assert_eq!(distinct.len(), codes.len(), "no key bound twice");
        let names: Vec<(ControlButton, &str)> = KEYS
            .iter()
            .map(|binding| (binding.button, binding.name))
            .collect();
        for named in [
            (ControlButton::Step, "Right"),
            (ControlButton::RepeatStep, "Space"),
            (ControlButton::Reset, "R"),
            (ControlButton::Theme, "T"),
            (ControlButton::Fit, "F"),
            (ControlButton::Inspector, "I"),
            (ControlButton::Filter, "K"),
            (ControlButton::Descend, "Enter"),
            (ControlButton::Panel, "P"),
            (ControlButton::Up, "Backspace"),
            (ControlButton::Slower, "-"),
            (ControlButton::Faster, "+"),
            (ControlButton::Legend, "L"),
            (ControlButton::Thumbnail, "M"),
            (ControlButton::ActivityWindow, "G"),
            (ControlButton::History, "H"),
            (ControlButton::HistoryMode, "E"),
            (ControlButton::HistoryBack, ","),
            (ControlButton::HistoryForward, "."),
            (ControlButton::ToggleGroup, "O"),
            (ControlButton::CloseGroups, "["),
            (ControlButton::OpenGroups, "]"),
        ] {
            assert!(names.contains(&named), "{named:?}");
        }
        assert_eq!(names.len(), 22);
        for KeyBinding {
            button,
            codes,
            name,
            words,
            ..
        } in KEYS
        {
            assert!(
                !codes.is_empty() && !name.is_empty() && !words.is_empty(),
                "{button:?}"
            );
            let tip = button_tip(button, HistoryMode::Bins, None, "net").expect("a tooltip");
            let first = tip.lines().next().expect("a line");
            // A glyph of the history player says what it does, the key in
            // brackets after it; a button with words names the key alone.
            let in_controls = player::BUTTONS
                .iter()
                .any(|(control, _)| *control == button);
            if in_controls {
                assert!(
                    first.ends_with(&format!(" ({name})")),
                    "{button:?}: the key in brackets, {first}"
                );
            } else {
                assert_eq!(first, name, "{button:?}: the key first");
            }
        }
        for button in [
            ControlButton::Activate,
            ControlButton::Window,
            ControlButton::ClearFilter,
        ] {
            assert_eq!(
                button_tip(button, HistoryMode::Bins, None, "net"),
                None,
                "{button:?} has no key"
            );
        }
        assert_eq!(
            button_tip(ControlButton::Window, HistoryMode::Bins, Some("why"), "net").as_deref(),
            Some("why"),
            "a dim reason alone"
        );

        // Each key does what its button does. Fit's is the camera's, and
        // the groups' have no button: `group_keys` reads them for the view
        // the keys are for, tested on their own.
        for KeyBinding { button, codes, .. } in KEYS {
            if button == ControlButton::Fit || is_group_key(button) {
                continue;
            }
            let mut by_button = speed_app(ViewMode::Interactive);
            by_button.world_mut().spawn((button, Interaction::Pressed));
            by_button.update();
            let before = effects(&speed_app(ViewMode::Interactive));
            let after = effects(&by_button);
            // Descend and Up want an inner net. The history's mode flips with
            // it off, and its steps turn it on.
            if !matches!(button, ControlButton::Descend | ControlButton::Up) {
                assert_ne!(before, after, "{button:?} does something here");
            }
            for &code in codes {
                let mut by_key = speed_app(ViewMode::Interactive);
                press(&mut by_key, code);
                assert_eq!(effects(&by_key), after, "{code:?} as {button:?}");
            }
        }
    }

    /// The bar, the keyboard and the mirror, headless, on a net in process
    /// with a group, `Walk` (`Trail` and `Hike`), and the subnet place
    /// `Hut`, in none, whose own net has the group `Rest` (its port `Bed`
    /// and `Sleep`). Returns the app and the hut.
    fn grouped_bar_app() -> (App, PlaceId) {
        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::{Executor, Pace};
        use petritype::{NetBuilder, TakeEdge};
        let mut inside = NetBuilder::new();
        let rest = inside.group("Rest");
        let bed = inside.place::<u32>("Bed");
        let slept = inside.place::<u32>("Slept");
        inside.port(bed);
        inside.in_group(rest, bed);
        inside
            .transition("Sleep", (TakeEdge(bed),), (slept,), |n: u32| (n,))
            .group(rest);
        let inside = inside.build().expect("the hut builds");
        let mut b = NetBuilder::new();
        let walk = b.group("Walk");
        let trail = b.place::<u32>("Trail");
        let hut = b.subnet_place("Hut", inside);
        let bed = b.port_of::<u32>(hut, "Bed");
        b.in_group(walk, trail);
        b.seed(trail, [1]);
        b.transition("Hike", (TakeEdge(trail),), (bed,), |n: u32| (n,))
            .group(walk);
        let net = b.build().expect("the walk builds");
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(MirrorPlugin)
            .insert_resource(NetRes(net))
            .insert_resource(Executor::Inline)
            .insert_resource(Pace {
                step_tween: std::time::Duration::ZERO,
                activate_tween: std::time::Duration::ZERO,
            })
            .insert_resource(ViewMode::ReadOnly)
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<Theme>()
            .init_resource::<Inspector>()
            .init_resource::<ViewCamera>()
            .init_resource::<UiPointer>();
        build(&mut app);
        app.update();
        (app, hut.id())
    }

    #[test]
    fn o_opens_or_closes_the_selected_group_and_the_brackets_close_and_open_all_in_the_view_the_keys_are_for()
     {
        use crate::inner_views::OpenSubnetWindow;
        use std::collections::BTreeSet;
        let (mut app, hut) = grouped_bar_app();
        let canvas = |app: &App| app.world().resource::<ClosedGroups>().closed().clone();
        let walk = BTreeSet::from(["Walk".to_string()]);
        let rest = BTreeSet::from(["Rest".to_string()]);
        // Closed at the start; `O` with no group selected does nothing.
        assert_eq!(canvas(&app), walk);
        press(&mut app, KeyCode::KeyO);
        assert_eq!(canvas(&app), walk);
        // The group selected, read-only too: `O` opens it, again closes it.
        *app.world_mut().resource_mut::<Selection>() = Selection::Group("Walk".into());
        press(&mut app, KeyCode::KeyO);
        assert!(canvas(&app).is_empty());
        press(&mut app, KeyCode::KeyO);
        assert_eq!(canvas(&app), walk);
        // `]` opens every group, `[` closes every one.
        press(&mut app, KeyCode::BracketRight);
        assert!(canvas(&app).is_empty());
        press(&mut app, KeyCode::BracketLeft);
        assert_eq!(canvas(&app), walk);

        // The side panel on the hut, its own group closed at the start
        // there; with the pointer over it, the keys are its.
        app.world_mut().resource_mut::<SidePanel>().open = true;
        *app.world_mut().resource_mut::<Selection>() = Selection::Place(hut);
        for _ in 0..4 {
            app.update();
        }
        let root = app.world().resource::<SidePanel>().pane().expect("a pane");
        let panel = |app: &App| {
            app.world()
                .get::<Pane>(root)
                .expect("the panel")
                .closed_groups()
                .closed()
                .clone()
        };
        assert_eq!(panel(&app), rest);
        app.insert_resource(PaneAim {
            pointer: Aim::Panel,
            keys: Aim::Panel,
        });
        press(&mut app, KeyCode::BracketRight);
        assert!(panel(&app).is_empty(), "the panel's opened");
        assert_eq!(canvas(&app), walk, "the canvas's left alone");
        // The panel's selected group, not the canvas's.
        app.world_mut().resource_mut::<SidePanel>().selection = Selection::Group("Rest".into());
        press(&mut app, KeyCode::KeyO);
        assert_eq!(panel(&app), rest);
        assert_eq!(canvas(&app), walk);

        // An inner window on the hut, which has the focus: its own groups,
        // and no selected group there for `O`.
        app.world_mut()
            .write_message(OpenSubnetWindow { place: hut });
        for _ in 0..3 {
            app.update();
        }
        let window = app.world_mut().spawn(Window::default()).id();
        let pane = {
            let mut windows = app.world_mut().resource_mut::<InnerWindows>();
            let entry = windows.iter_mut().next().expect("a window");
            entry.window = Some(window);
            entry.pane
        };
        let in_window = |app: &App| {
            app.world()
                .get::<Pane>(pane)
                .expect("the window's pane")
                .closed_groups()
                .closed()
                .clone()
        };
        assert_eq!(in_window(&app), rest);
        app.insert_resource(PaneAim {
            pointer: Aim::Window(window),
            keys: Aim::Window(window),
        });
        press(&mut app, KeyCode::BracketRight);
        assert!(in_window(&app).is_empty());
        press(&mut app, KeyCode::KeyO);
        assert!(in_window(&app).is_empty(), "no group selected in a window");
        press(&mut app, KeyCode::BracketLeft);
        assert_eq!(in_window(&app), rest);
        assert_eq!((panel(&app), canvas(&app)), (rest, walk), "theirs alone");
    }

    #[test]
    fn the_players_buttons_say_what_they_do_with_their_keys_and_each_acts_from_the_history_off() {
        let says = |button, mode| button_tip(button, mode, None, "net");
        for (button, wanted) in [
            (ControlButton::History, "H"),
            (ControlButton::HistoryOldest, "oldest"),
            (ControlButton::HistoryBack, "back one (,)"),
            (ControlButton::Play, "play"),
            (ControlButton::HistoryForward, "forward one (.)"),
            (ControlButton::HistoryNewest, "newest, live"),
            (ControlButton::HistoryMode, "by time (E)"),
            (ControlButton::ActivityWindow, "settings (G)"),
        ] {
            assert_eq!(says(button, HistoryMode::Bins).as_deref(), Some(wanted));
        }
        assert_eq!(
            says(ControlButton::HistoryMode, HistoryMode::Events).as_deref(),
            Some("by event (E)")
        );
        // By event, the steps and the player's line say what a step moves
        // through: the events of the net on the canvas, which they name, the
        // inner nets' falling between them.
        let words = net_event_tip("transit");
        assert_eq!(
            words.lines().collect::<Vec<_>>(),
            [
                "a step moves one net event: an event of transit, the net on the canvas",
                "what happens inside its inner nets falls between its events",
                "to step through those, go inside one, or watch the side panel's own line",
            ]
        );
        let tip_of = |button, mode| button_tip(button, mode, None, "transit");
        assert_eq!(
            tip_of(ControlButton::HistoryBack, HistoryMode::Events),
            Some(format!("back one (,)\n{words}"))
        );
        assert_eq!(
            tip_of(ControlButton::HistoryForward, HistoryMode::Events),
            Some(format!("forward one (.)\n{words}"))
        );
        assert_eq!(
            tip_of(ControlButton::HistoryLine, HistoryMode::Events),
            Some(words)
        );
        assert_eq!(
            tip_of(ControlButton::HistoryLine, HistoryMode::Bins).as_deref(),
            Some("a step moves one bin of the record of transit, the net on the canvas")
        );
        // The side panel's Up, and dim at the panel's root, why.
        assert_eq!(
            button_tip(ControlButton::PanelUp, HistoryMode::Events, None, "net").as_deref(),
            Some("up one level in the side panel (Backspace over it)")
        );
        assert_eq!(
            button_tip(
                ControlButton::PanelUp,
                HistoryMode::Events,
                Some(crate::inner_views::AT_ROOT),
                "net"
            )
            .as_deref(),
            Some(
                "up one level in the side panel (Backspace over it)\n\
                 the side panel is at the net it was opened on"
            )
        );
        assert_eq!(
            player::BUTTONS.map(|(button, _)| button),
            [
                ControlButton::HistoryOldest,
                ControlButton::HistoryBack,
                ControlButton::Play,
                ControlButton::HistoryForward,
                ControlButton::HistoryNewest,
                ControlButton::HistoryMode,
                ControlButton::ActivityWindow,
            ],
            "left to right"
        );
        // The jumps have no key.
        for button in [ControlButton::HistoryOldest, ControlButton::HistoryNewest] {
            assert_eq!(key_name(button), None, "{button:?}");
        }

        // Over each, after the rest, the tooltip says it; the mode's follows
        // the mode.
        let mut app = tip_app(ViewMode::ReadOnly);
        rest_on(&mut app, Some(ControlButton::HistoryBack), 30);
        assert_eq!(
            tip(&mut app),
            Some(format!(
                "back one (,)\n{}",
                net_event_tip("the net in process")
            ))
        );
        rest_on(&mut app, Some(ControlButton::HistoryMode), 30);
        assert_eq!(tip(&mut app).as_deref(), Some("by event (E)"));
        click(&mut app, ControlButton::HistoryMode);
        rest_on(&mut app, Some(ControlButton::HistoryMode), 30);
        assert_eq!(tip(&mut app).as_deref(), Some("by time (E)"));
        rest_on(&mut app, Some(ControlButton::ActivityWindow), 30);
        assert_eq!(tip(&mut app).as_deref(), Some("settings (G)"));
        rest_on(&mut app, Some(ControlButton::History), 30);
        assert_eq!(tip(&mut app).as_deref(), Some("H"));

        // From the history off, the History button, play, the steps and the
        // jump to the oldest turn it on, by event; the jump to the newest
        // leaves it off; the mode flips with it off, to by time.
        for (button, on) in [
            (ControlButton::History, true),
            (ControlButton::Play, true),
            (ControlButton::HistoryBack, true),
            (ControlButton::HistoryForward, true),
            (ControlButton::HistoryOldest, true),
            (ControlButton::HistoryNewest, false),
            (ControlButton::HistoryMode, false),
        ] {
            let mut app = bar_app(ViewMode::ReadOnly);
            click(&mut app, button);
            let history = app.world().resource::<History>();
            assert_eq!(history.is_on(), on, "{button:?}");
            let flipped = button == ControlButton::HistoryMode;
            assert_eq!(
                history.mode() == HistoryMode::Bins,
                flipped,
                "{button:?} and the mode"
            );
        }
        // The jump to the newest turns it off from on.
        let mut app = bar_app(ViewMode::ReadOnly);
        app.world_mut().resource_mut::<History>().toggle();
        click(&mut app, ControlButton::HistoryNewest);
        assert!(!app.world().resource::<History>().is_on());
        // The cog opens and closes the window, and is lit while it is open.
        click(&mut app, ControlButton::ActivityWindow);
        assert!(app.world().resource::<ActivityWindow>().open);
        assert_eq!(
            colour_of(&mut app, ControlButton::ActivityWindow),
            Theme::default().palette().button_active
        );
        click(&mut app, ControlButton::ActivityWindow);
        assert!(!app.world().resource::<ActivityWindow>().open);
    }

    #[test]
    fn with_nothing_recorded_the_players_moves_are_dim_and_their_tooltips_say_so_in_the_mode_shown()
    {
        use crate::thumbnail::{RecordSettings, ThumbnailPlugin};
        use ControlButton::{
            HistoryBack as Back, HistoryForward as Forward, HistoryMode as Mode,
            HistoryNewest as Newest, HistoryOldest as Oldest, Play,
        };
        let mut app = tip_app(ViewMode::ReadOnly);
        app.add_plugins(ThumbnailPlugin);
        // A bin of a minute: no bin closes while the pointer rests; and no
        // step, so no entry is logged.
        app.world_mut().resource_mut::<RecordSettings>().bin = std::time::Duration::from_secs(60);
        app.update();
        click(&mut app, ControlButton::History);
        assert!(
            app.world().resource::<History>().has_nothing_to_show(),
            "on, with nothing kept"
        );
        let dim = Theme::default().palette().button_idle.with_alpha(DIM);
        for (mode, why) in [
            (HistoryMode::Bins, "no bin recorded yet"),
            (HistoryMode::Events, "no event recorded yet"),
        ] {
            if app.world().resource::<History>().mode() != mode {
                click(&mut app, Mode);
            }
            for (button, says) in [
                (Oldest, "oldest"),
                (Back, "back one (,)"),
                (Play, "play"),
                (Forward, "forward one (.)"),
            ] {
                rest_on(&mut app, Some(button), 30);
                let wanted = format!("{says}\n{why}");
                assert_eq!(tip(&mut app).as_deref(), Some(wanted.as_str()));
                assert_eq!(colour_of(&mut app, button), dim, "{button:?} dim");
            }
            // The way out and the mode act, and say nothing more.
            rest_on(&mut app, Some(Newest), 30);
            assert_eq!(tip(&mut app).as_deref(), Some("newest, live"));
            assert_ne!(colour_of(&mut app, Newest), dim);
            assert!(app.world().resource::<History>().has_nothing_to_show());
        }
        // The way out and the mode are never dim.
        let history = app.world().resource::<History>();
        for button in [Newest, Mode] {
            assert_eq!(history_blocker(button, history), None, "{button:?}");
        }
        // Off, nothing is dim: a press turns the history on first.
        click(&mut app, Newest);
        let history = app.world().resource::<History>();
        assert!(!history.is_on());
        for button in [Oldest, Back, Play, Forward] {
            assert_eq!(history_blocker(button, history), None, "{button:?} off");
        }
    }

    #[test]
    fn the_tooltip_opens_left_of_the_pointer_near_the_right_edge_and_above_it_near_the_bottom() {
        let window = Window::default();
        let (width, height) = (window.width(), window.height());
        let mut node = Node::default();
        place_tooltip(&mut node, Vec2::new(100.0, 100.0), &window, "settings (G)");
        assert_eq!((node.left, node.top), (Val::Px(114.0), Val::Px(114.0)));
        assert_eq!((node.right, node.bottom), (Val::Auto, Val::Auto));
        place_tooltip(
            &mut node,
            Vec2::new(width - 40.0, 100.0),
            &window,
            "settings (G)",
        );
        assert_eq!(
            (node.left, node.right),
            (Val::Auto, Val::Px(54.0)),
            "left of the pointer"
        );
        assert_eq!(node.top, Val::Px(114.0));
        place_tooltip(
            &mut node,
            Vec2::new(100.0, height - 10.0),
            &window,
            "newest, live",
        );
        assert_eq!(
            (node.top, node.bottom),
            (Val::Auto, Val::Px(24.0)),
            "above the pointer"
        );
        assert_eq!(node.left, Val::Px(114.0));
    }
}
