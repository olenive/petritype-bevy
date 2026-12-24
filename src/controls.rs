//! The control bar, the keyboard, and the hover tooltip.
//!
//! Bevy UI, so this needs `DefaultPlugins`; it is added by
//! [`RenderPlugin`](crate::RenderPlugin). Everything it does goes through
//! [`RunMode`], [`Stepper::request_fire`], [`Stepper::request_step`],
//! [`Theme`], [`ViewCamera`],
//! [`Inspector`] and [`Selection`], which the tests can set directly.
//!
//! Fire launches one firing, the one the net chooses, and Step every firing
//! that can start now; Repeat Fire repeats Fire, each once the last is
//! drawn. Their tooltips say so in plain words. Under [`ViewMode::ReadOnly`]
//! the buttons that change the net (Fire, Step, Repeat Fire, Activate,
//! Reset) are not spawned, and the keys for them (`Right`, `S`, `Space`,
//! `R`) do nothing. Theme, Fit, the inspector button and the status line
//! stay. [`sync_firing_controls`] spawns or removes the five buttons when
//! the mode changes at run time.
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

use crate::abandoned::{Abandoned, Within};
use crate::activity_window::ActivityWindow;
use crate::camera::{Aim, PaneAim, UiPointer, ViewCamera};
use crate::clock::NetClock;
use crate::clock_rate::{self, ClockOffered, ClockRatePanel, RateDraft};
use crate::filter::{
    FilterBar, HiddenTokens, TokenFilter, banner_text, count_label, count_text, project_blocker,
    query_text,
};
use crate::filter_bar::FilterButton;
use crate::groups::{ClosedGroups, group_count, history_group_count};
use crate::histories::{Histories, NetHistory, Opening};
use crate::history_view::HiddenForHistory;
use crate::history_view::{HistoryDisc, HistoryToken};
use crate::inner_nets::{Holder, InnerNets, InnerNetsMut, Inners, InnersMut, Peeked};
use crate::inner_views::{Hovered, InnerWindows, OpensWindows, SidePanel};
use crate::key_sheet::{self, KeySheet, SHEET_KEY, SheetHeading, SheetRow};
use crate::legend::{Legend, LegendDraft};
use crate::log_window::{self, LogWindow};
use crate::marked::{self, Mark, Marked, Said};
use crate::mirror::{LayoutRes, MirrorSystems};
use crate::pane::{OuterNotes, Pane, fired_text};
use crate::pane_render::IsInnerWindow;
use crate::player;
use crate::reader::{Epoch, HolderSummary, InnerNet, NetReader, NetView, TransitionSummary};
use crate::remote::{Peek, RemoteNet};
use crate::render::{self, ViewCameraFilter};
use crate::reset::{NetFactory, ResetNet, reset_blocker};
use crate::run::ClockRequest;
use crate::run::{Action, Pace, RunMode, Stepper, ViewMode};
use crate::selection::{FiringStats, Inspector, Selection, pick, pick_cell};
use crate::speed::{self, SpeedDraft, SpeedPanel};
use crate::theme::{Paint, Palette, Theme};
use crate::thumbnail::{
    Activities, DrawingSource, History, HistoryMode, RecordSettings, ThumbnailSystems,
};
use crate::thumbnail_panel::{self, ThumbnailPanel, ThumbnailPicture};
use crate::view::{
    CountShown, FilteredOut, GhostView, InPane, PlaceView, ReachCellView, TokenOverflow, TokenView,
    TransitionState, TransitionView, ViewIndex,
};
use crate::viewer_log::ViewerLog;
use crate::waiting::WaitReason;

/// The height of the control bar, in logical pixels.
pub const BAR_HEIGHT: f32 = 40.0;
/// The longest token label the tooltip shows before it is cut, and the
/// longest line the history frame's caption shows.
pub(crate) const TOOLTIP_CHARS: usize = 120;
/// The longest note of a landing the status line shows before it is cut.
const NOTE_CHARS: usize = 60;
/// How much of a button's colour a button that would do nothing keeps.
pub(crate) const DIM: f32 = 0.35;
/// How long the pointer rests on a button before its tooltip names the key
/// it answers to. A node's tooltip on the canvas comes at once.
pub(crate) const KEY_TIP_DELAY: Duration = Duration::from_millis(400);

/// What a button in the bar does.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ControlButton {
    /// One animated firing, the one the net chooses, while idle:
    /// [`Stepper::request_fire`].
    Fire,
    /// One animated maximal step, every firing that can start now, while
    /// idle: [`Stepper::request_step`].
    Step,
    /// Toggles [`RunMode::RepeatFire`].
    RepeatFire,
    /// Toggles [`RunMode::Activate`].
    Activate,
    /// `A`: moves a simulated clock to the next instant something is due
    /// ([`ClockRequest::Advance`]). In the bar only while the clock's
    /// controls are offered ([`ClockOffered`]).
    Advance,
    /// Opens or closes the clock rate's panel under it
    /// ([`ClockRatePanel::open`]). In the bar as Advance is.
    ClockRate,
    /// In the clock rate's panel, `stand still`: rate 0
    /// ([`ClockRequest::StandStill`]).
    StandStill,
    /// In the clock rate's panel, `slower`: the next rate down.
    RateSlower,
    /// In the clock rate's panel, `faster`: the next rate up.
    RateFaster,
    /// In the clock rate's panel, the rate, in a box to type it in: a
    /// press starts the edit ([`RateDraft::begin`]). It has no key.
    RateBox,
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
    /// `J`: shows and hides the log window ([`LogWindow::open`]), opened by
    /// it with every kind of line. A key only, with no button; a click on
    /// the refusal's line opens it with the refusals alone.
    Log,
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
pub(crate) const KEYS: [KeyBinding; 25] = [
    bind(
        ControlButton::Fire,
        &[KeyCode::ArrowRight],
        "Right",
        "fire one transition, while idle",
        SheetHeading::Run,
    ),
    bind(
        ControlButton::Step,
        &[KeyCode::KeyS],
        "S",
        "all that can fire now, while idle",
        SheetHeading::Run,
    ),
    bind(
        ControlButton::RepeatFire,
        &[KeyCode::Space],
        "Space",
        "Repeat Fire on or off",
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
        ControlButton::Advance,
        &[KeyCode::KeyA],
        "A",
        "move the clock to what is next due",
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
        ControlButton::Log,
        &[KeyCode::KeyJ],
        "J",
        "show or hide the viewer's log",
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
            sync_clock_controls
                .after(sync_firing_controls)
                .after(MirrorSystems::Refresh)
                .before(style_buttons),
            // The keyboard before the speed control's box, so that the
            // Enter or Escape that ends an edit is not the bar's too; the
            // buttons after it, so that a click elsewhere sets what was
            // typed before the click acts.
            (
                keyboard
                    .before(speed::edit_number)
                    .before(clock_rate::edit_rate),
                group_keys
                    .before(speed::edit_number)
                    .before(clock_rate::edit_rate),
                press_buttons
                    .after(speed::edit_number)
                    .after(clock_rate::edit_rate),
            )
                .after(MirrorSystems::Build)
                .before(MirrorSystems::Step),
            (
                style_buttons,
                update_status,
                // After the history moves, so that a place's tooltip reads
                // the frame's fold while the drawing follows it.
                (
                    hover,
                    project_tip,
                    key_tip,
                    picture_tip,
                    status_tip,
                    log_window::refusal_tip,
                )
                    .chain()
                    .after(ThumbnailSystems),
            )
                .after(MirrorSystems::Refresh),
        ),
    );
    speed::build(app);
    clock_rate::build(app);
    thumbnail_panel::build(app);
    player::build(app);
    key_sheet::build(app);
    log_window::build(app);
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
            // Its words are spans of their own ([`draw_pieces`]); the
            // pointer over it shows the sentences behind them.
            bar.spawn((
                StatusText,
                StatusSentences::default(),
                Interaction::None,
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
/// at 15 `Repeat Fire` wrapped and bulged out of the bar.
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
const FIRING_BUTTONS: [(ControlButton, &str); 5] = [
    (ControlButton::Fire, "Fire"),
    (ControlButton::Step, "Step"),
    (ControlButton::RepeatFire, "Repeat Fire"),
    (ControlButton::Activate, "Activate"),
    (ControlButton::Reset, "Reset"),
];

/// Spawns Fire, Step, Repeat Fire, Activate and Reset, in that order, as
/// the children of the bar being built.
fn spawn_firing_buttons(bar: &mut ChildSpawnerCommands, palette: &Palette) {
    for &(kind, text) in &FIRING_BUTTONS {
        bar.spawn((button_bundle(kind, palette), FiringControl))
            .with_children(|b| {
                b.spawn(label_bundle(text, palette));
            });
    }
}

/// Makes the bar match the [`ViewMode`] when it changes: the five firing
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

/// One of the clock's controls in the bar, Advance and Clock: there only
/// while they are offered ([`ClockOffered`]).
#[derive(Component, Debug)]
struct ClockControl;

/// Spawns Advance and Clock, with the clock rate's panel under Clock,
/// right after the firing buttons while the clock's controls are offered
/// ([`ClockOffered`]), and removes them while they are not.
fn sync_clock_controls(
    mut commands: Commands,
    theme: Res<Theme>,
    offered: Res<ClockOffered>,
    bar: Query<(Entity, &Children), With<ControlBar>>,
    firing: Query<(), With<FiringControl>>,
    shown: Query<Entity, With<ClockControl>>,
) {
    let Ok((bar, children)) = bar.single() else {
        return;
    };
    if offered.0 == !shown.is_empty() {
        return;
    }
    if !offered.0 {
        for entity in &shown {
            commands.entity(entity).despawn();
        }
        return;
    }
    let palette = theme.palette();
    let advance = commands
        .spawn((
            button_bundle(ControlButton::Advance, &palette),
            ClockControl,
        ))
        .with_children(|b| {
            b.spawn(label_bundle("Advance", &palette));
        })
        .id();
    let rate = commands
        .spawn((
            button_bundle(ControlButton::ClockRate, &palette),
            ClockControl,
        ))
        .with_children(|b| {
            b.spawn(label_bundle("Clock", &palette));
            clock_rate::spawn_panel(b, &palette);
        })
        .id();
    let at = children
        .iter()
        .rposition(|child| firing.contains(child))
        .map_or(0, |last| last + 1);
    commands.entity(bar).insert_children(at, &[advance, rate]);
}

/// Spawns or removes the buttons about inner nets to match what is shown:
/// for a remote net Panel and Descend always, Window where the viewer opens
/// windows of the operating system's ([`OpensWindows`]), and Up while the
/// canvas shows an inner net. They go just before the filter banner, if
/// there is one, and the status line.
#[allow(clippy::type_complexity)]
fn sync_nest_controls(
    mut commands: Commands,
    theme: Res<Theme>,
    inner: InnerNets,
    opens_windows: Res<OpensWindows>,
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
    let windows = opens_windows.0;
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
    abandoned: Option<Res<'w, Abandoned>>,
    clock: ClockActions<'w>,
    log: ResMut<'w, ViewerLog>,
    log_window: ResMut<'w, LogWindow>,
}

/// What the controls of a simulated clock act on.
#[derive(SystemParam)]
pub(crate) struct ClockActions<'w> {
    offered: Res<'w, ClockOffered>,
    panel: ResMut<'w, ClockRatePanel>,
    draft: ResMut<'w, RateDraft>,
    requests: MessageWriter<'w, ClockRequest>,
}

impl BarActions<'_> {
    /// Does what pressing `button`, or its key, does.
    fn press(&mut self, button: ControlButton) {
        // A read-only view has none of these buttons, nor their keys;
        // should one be added by hand, it still does nothing.
        if self.view_mode.is_read_only()
            && matches!(
                button,
                ControlButton::Fire
                    | ControlButton::Step
                    | ControlButton::RepeatFire
                    | ControlButton::Activate
                    | ControlButton::Reset
                    | ControlButton::Advance
                    | ControlButton::ClockRate
                    | ControlButton::StandStill
                    | ControlButton::RateSlower
                    | ControlButton::RateFaster
                    | ControlButton::RateBox
            )
        {
            return;
        }
        if drives(button) {
            ViewerLog::clear_refusal(&mut self.log);
        }
        // While a function the engine abandoned has not returned, the net
        // launches nothing: Fire, Step, Repeat Fire and Activate are dim and
        // start nothing a refusal would answer, though a mode on is still
        // turned off. Activate starts where a run waits for the return.
        let refusing = self.abandoned.as_deref().is_some_and(Abandoned::refusing);
        let refusing_a_run = self
            .abandoned
            .as_deref()
            .is_some_and(Abandoned::refusing_a_run);
        match button {
            // Only while idle, and a press during a Fire or a Step is
            // dropped rather than queued (`request_fire` and `request_step`
            // ignore it).
            ControlButton::Fire if *self.mode == RunMode::Idle && !refusing => {
                self.stepper.request_fire()
            }
            ControlButton::Step if *self.mode == RunMode::Idle && !refusing => {
                self.stepper.request_step()
            }
            ControlButton::Fire | ControlButton::Step => {}
            ControlButton::RepeatFire if refusing && *self.mode != RunMode::RepeatFire => {}
            ControlButton::Activate if refusing_a_run && *self.mode != RunMode::Activate => {}
            ControlButton::RepeatFire => toggle(&mut self.mode, RunMode::RepeatFire),
            ControlButton::Activate => toggle(&mut self.mode, RunMode::Activate),
            // When Reset is off the reset system ignores the request.
            ControlButton::Reset => {
                self.reset.write(ResetNet);
            }
            // The clock's controls, and Advance's key, act only while they
            // are offered: a simulated clock a connection can move.
            ControlButton::Advance
            | ControlButton::ClockRate
            | ControlButton::StandStill
            | ControlButton::RateSlower
            | ControlButton::RateFaster
            | ControlButton::RateBox
                if !self.clock.offered.0 => {}
            ControlButton::Advance => {
                self.clock.requests.write(ClockRequest::Advance);
            }
            ControlButton::ClockRate => self.clock.panel.open = !self.clock.panel.open,
            ControlButton::StandStill => {
                self.clock.requests.write(ClockRequest::StandStill);
            }
            ControlButton::RateSlower => {
                self.clock.requests.write(ClockRequest::Slower);
            }
            ControlButton::RateFaster => {
                self.clock.requests.write(ClockRequest::Faster);
            }
            ControlButton::RateBox => self.clock.draft.begin(),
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
            ControlButton::Log if self.log_window.open => self.log_window.open = false,
            ControlButton::Log => self.log_window.show(None),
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

/// Whether a press of `button` asks something of the net: then the last
/// refusal's line goes, whatever comes of the press. A button that changes
/// only the view leaves it to be read.
fn drives(button: ControlButton) -> bool {
    matches!(
        button,
        ControlButton::Fire
            | ControlButton::Step
            | ControlButton::RepeatFire
            | ControlButton::Activate
            | ControlButton::Reset
            | ControlButton::Advance
            | ControlButton::StandStill
            | ControlButton::RateSlower
            | ControlButton::RateFaster
    )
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
/// is open and clears the selection otherwise: `Space` toggles Repeat Fire,
/// `Right` fires one transition and `S` takes one maximal step while idle,
/// `R` resets, `T` toggles the theme, `I` shows or hides
/// the inspector, `K` the filter bar, `P` the side panel, `L` folds and
/// unfolds the legend, `M` hides and shows the thumbnail panel, `G` the
/// activity settings window, `H` turns the thumbnail's history on and off,
/// `J` shows and hides the log window, `E` flips the history between bins
/// and entries, `,` and `.` step it a bin or an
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
    let typing = act.draft.editing()
        || act.clock.draft.editing()
        || legend.is_some_and(|draft| draft.editing());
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
    (draft, rate): (Option<Res<SpeedDraft>>, Option<Res<RateDraft>>),
    legend: Option<Res<LegendDraft>>,
    selection: Res<Selection>,
    panel: Res<SidePanel>,
    windows: Res<InnerWindows>,
    mut canvas: ResMut<ClosedGroups>,
    mut panes: Query<&mut Pane>,
) {
    let typing = draft.is_some_and(|draft| draft.editing())
        || rate.is_some_and(|draft| draft.editing())
        || legend.is_some_and(|draft| draft.editing());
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
    (speed, legend, thumbnail, activity_window, history, key_sheet, clock_panel): (
        Res<SpeedPanel>,
        Res<Legend>,
        Res<ThumbnailPanel>,
        Res<ActivityWindow>,
        Res<History>,
        Res<KeySheet>,
        Res<ClockRatePanel>,
    ),
    selection: Res<Selection>,
    hovered: Res<Hovered>,
    net: NetReader,
    inner: InnerNets,
    (factory, histories, activities, source, abandoned): (
        Option<Res<NetFactory>>,
        Option<Res<Histories>>,
        Option<Res<Activities>>,
        DrawingSource,
        Res<Abandoned>,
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
            // Lit while a single Fire, or a Step, is under way.
            ControlButton::Fire => {
                *mode == RunMode::Idle && stepper.under_way() == Some(Action::Fire)
            }
            ControlButton::Step => {
                *mode == RunMode::Idle && stepper.under_way() == Some(Action::Step)
            }
            ControlButton::RepeatFire => *mode == RunMode::RepeatFire,
            ControlButton::Activate => *mode == RunMode::Activate,
            // Lit while the camera follows the net by itself.
            ControlButton::Fit => view.auto_fit,
            ControlButton::Inspector => inspector.open,
            ControlButton::Filter => filter_bar.open,
            ControlButton::Panel => panel.open,
            ControlButton::Speed => speed.open,
            ControlButton::ClockRate => clock_panel.open,
            ControlButton::Legend => legend.open,
            ControlButton::Thumbnail => thumbnail.open,
            ControlButton::ActivityWindow => activity_window.open,
            ControlButton::History => history.is_on(),
            ControlButton::Play => history.is_playing(),
            ControlButton::KeySheet => key_sheet.open,
            // A key with no button to light.
            ControlButton::Log => false,
            // Lit over a token they would act on.
            ControlButton::Descend | ControlButton::Window => nest_on,
            ControlButton::Reset
            | ControlButton::Theme
            | ControlButton::Up
            | ControlButton::ClearFilter
            | ControlButton::Faster
            | ControlButton::Slower
            | ControlButton::Millis
            | ControlButton::Advance
            | ControlButton::StandStill
            | ControlButton::RateSlower
            | ControlButton::RateFaster
            | ControlButton::RateBox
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
            // The net launches nothing while a function it abandoned has not
            // returned, and a run waits for some.
            ControlButton::Fire | ControlButton::Step | ControlButton::RepeatFire => {
                abandoned.refusing()
            }
            ControlButton::Activate => abandoned.refusing_a_run(),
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

/// `fired: N   state: M   mode: ...   in flight: k   F: fit`, with `reserved:
/// r` before `in flight` while firings are reserved, and `between tries: b`
/// while firings are between tries; or for a remote net that is not live, its
/// connection's phase in place of the counts: `loading   mode: idle   F: fit`.
/// While the canvas shows an inner net, the breadcrumb comes first and
/// `Backspace: up` before `F: fit` (`transit > Depot/#17/cabin   fired: ...`);
/// the canvas's notice, if any, comes next. While the token filter is active it
/// is named before those last hints: `filter: class in {"Bird", "Mammal"}`, and
/// `, projected` while the connection projects the net through it. A net
/// with nothing of its own in flight says what it waits for, if anything
/// ([`WaitingWords`]): `waiting: ` and a line composed from the answer's
/// fields, cut where long, a remote net's as its wire last told it. Until a
/// function the engine abandoned returns, the line says so first, and for a
/// moment when it does ([`Abandoned::standing`],
/// [`Abandoned::returned_note`]); for a moment before that, a fault, one
/// that went wrong as it ended ([`Abandoned::late_note`]).
///
/// The line is drawn in pieces, a name from the net and a Petri net term
/// each told apart from ordinary words ([`marked::colour`]), and the
/// library's sentence of each line composed in place of one is kept for the
/// hover ([`status_tip`]).
#[allow(clippy::too_many_arguments)]
fn update_status(
    mut commands: Commands,
    net: NetReader,
    inner: InnerNets,
    (mode, view_mode, theme): (Res<RunMode>, Res<ViewMode>, Res<Theme>),
    token_filter: Res<TokenFilter>,
    notes: Res<OuterNotes>,
    abandoned: Res<Abandoned>,
    stats: Res<FiringStats>,
    mut waiting: Local<WaitingWords>,
    mut status: Query<(Entity, &mut StatusSentences, Option<&Children>), With<StatusText>>,
    mut spans: Query<(&mut TextSpan, &mut TextColor)>,
) {
    let waiting = waiting.of(&net.outer());
    let net = net.view();
    let inner = inner.get();
    let filter = token_filter.is_active().then(|| {
        let text = query_text(&token_filter.effective(), |place| {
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
    let refused = abandoned.standing(abandoned.now());
    let plain: Vec<Said> = [
        refused.as_deref(),
        abandoned.late_note(),
        abandoned.returned_note(),
        outer.as_deref(),
    ]
    .into_iter()
    .flatten()
    .map(|text| Said::as_is(text.to_owned()))
    .collect();
    let said: Vec<&Said> = plain.iter().chain(waiting).collect();
    let landed = stats
        .last_landing()
        .and_then(|landing| landing.note.as_deref());
    let lines: Vec<&Marked> = said.iter().map(|said| &said.line).collect();
    let line = status_pieces(
        &net,
        inner,
        *mode,
        *view_mode,
        filter.as_deref(),
        &lines,
        landed,
    );
    let sentences: Vec<String> = said
        .iter()
        .filter_map(|said| said.sentence.clone())
        .collect();
    let palette = theme.palette();
    for (entity, mut kept, children) in &mut status {
        if kept.0 != sentences {
            kept.0.clone_from(&sentences);
        }
        draw_pieces(
            &mut commands,
            entity,
            children,
            &mut spans,
            line.pieces(),
            &palette,
        );
    }
}

/// The sentences of the library's that the status line's composed lines
/// stand for, in the order the line says them, which its hover shows
/// ([`status_tip`]); empty where the line composed none.
#[derive(Component, Debug, Default)]
pub(crate) struct StatusSentences(pub(crate) Vec<String>);

/// Draws `pieces` as the spans of the text `entity`, whose spans are
/// `children`, one span a piece in its mark's colour ([`marked::colour`]):
/// a span is changed only where its text or colour differs, and spans are
/// added or taken away to match the count.
pub(crate) fn draw_pieces(
    commands: &mut Commands,
    entity: Entity,
    children: Option<&Children>,
    spans: &mut Query<(&mut TextSpan, &mut TextColor)>,
    pieces: &[(String, Mark)],
    palette: &Palette,
) {
    let have: Vec<Entity> = children
        .map(|children| {
            children
                .iter()
                .filter(|child| spans.contains(*child))
                .collect()
        })
        .unwrap_or_default();
    for (index, (text, mark)) in pieces.iter().enumerate() {
        let colour = marked::colour(*mark, palette);
        match have.get(index) {
            Some(&span) => {
                if let Ok((mut shown, mut painted)) = spans.get_mut(span) {
                    if shown.0 != *text {
                        shown.0.clone_from(text);
                    }
                    if painted.0 != colour {
                        painted.0 = colour;
                    }
                }
            }
            None => {
                commands.entity(entity).with_child((
                    TextSpan::new(text.clone()),
                    TextFont::from_font_size(BAR_FONT_SIZE),
                    TextColor(colour),
                ));
            }
        }
    }
    for &extra in have.iter().skip(pieces.len()) {
        commands.entity(extra).despawn();
    }
}

/// Over the status line, at once, the tooltip says the library's own
/// sentence of each line the status line composed in its place, one to a
/// line ([`StatusSentences`]); nothing where it composed none. Moving off
/// hides it: [`hover`] hides what no system shows.
fn status_tip(
    windows: Query<&Window, With<PrimaryWindow>>,
    status: Query<(&Interaction, &StatusSentences), With<StatusText>>,
    mut tooltip: Query<&mut Node, With<Tooltip>>,
    mut tooltip_text: Query<&mut Text, With<TooltipText>>,
) {
    let Some(text) = status
        .iter()
        .find(|(interaction, sentences)| {
            **interaction != Interaction::None && !sentences.0.is_empty()
        })
        .map(|(_, sentences)| sentences.0.join("\n"))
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
    place_tooltip(&mut node, cursor, window, &text);
    if let Ok(mut shown) = tooltip_text.single_mut()
        && shown.0 != text
    {
        shown.0 = text;
    }
}

/// What the status line says, `filter` the token filter's text while one
/// is active, and `notes` what it says before the counts, in order: a
/// function the engine abandoned that has not returned, one that just went
/// wrong as it ended, one that just returned, the outer firing that just
/// touched the inner net the canvas shows, and what the net waits for
/// (DESIGN §5); a refusal has its own line under this one
/// ([`log_window`](crate::log_window)). While the canvas
/// shows an inner net its firings are counted inner and outer, `fired: 3
/// inner | 5 outer`. Beside the count, the note the transition function of
/// the last landing handed back, `landed`, as text: `fired: 3   note: held
/// for the parade`.
#[cfg(test)]
fn status_line(
    net: &NetView,
    inner: Option<Inners>,
    mode: RunMode,
    view_mode: ViewMode,
    filter: Option<&str>,
    notes: &[&str],
    landed: Option<&str>,
) -> String {
    let notes: Vec<Marked> = notes.iter().map(|note| Marked::of_plain(*note)).collect();
    let notes: Vec<&Marked> = notes.iter().collect();
    status_pieces(net, inner, mode, view_mode, filter, &notes, landed).text()
}

/// The status line ([`status_line`]) in pieces, each note's as it is
/// marked and the rest ordinary words.
fn status_pieces(
    net: &NetView,
    inner: Option<Inners>,
    mode: RunMode,
    view_mode: ViewMode,
    filter: Option<&str>,
    notes: &[&Marked],
    landed: Option<&str>,
) -> Marked {
    // A read-only view has no run mode to report.
    let mode = match view_mode {
        ViewMode::Interactive => mode.label(),
        ViewMode::ReadOnly => "read-only",
    };
    let remote = net.remote();
    let mut said = Marked::default();
    let mut line = String::new();
    if let Some(crumb) = inner.and_then(|inner| inner.breadcrumb(inner.shown()?)) {
        line.push_str(&crumb);
        line.push_str("   ");
    }
    if let Some(notice) = inner.and_then(Inners::notice) {
        line.push_str(notice);
        line.push_str("   ");
    }
    for note in notes {
        said = said
            .plain(std::mem::take(&mut line))
            .then((*note).clone())
            .plain("   ");
    }
    let mut fired = match inner.and_then(|inner| inner.fired(inner.canvas_view()?)) {
        Some((own, outer)) => fired_text(own, outer),
        None => format!("fired: {}", net.counts().landed),
    };
    if let Some(note) = landed {
        fired.push_str(&format!("   note: {}", truncate(note, NOTE_CHARS)));
    }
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
            // Firings reserved and between tries, while there are any,
            // beside those in flight.
            let mut reserved = match net.reserved_count() {
                0 => String::new(),
                count => format!("reserved: {count}   "),
            };
            match net.between_tries_count() {
                0 => {}
                count => reserved.push_str(&format!("between tries: {count}   ")),
            }
            // The net's clock, where there is something to say of it.
            let clock = clock_words(net.clock(), crate::clock::now())
                .map_or_else(String::new, |words| format!("{words}   "));
            line.push_str(&format!(
                "{fired}   state: {}   mode: {}   {reserved}in flight: {}   {clock}{filter}{up}F: fit",
                net.version(),
                mode,
                net.in_flight_count(),
            ));
        }
    }
    said.plain(line)
}

/// What the status line says of the net's clock at `now`, the viewer's own
/// time: for a simulated clock its reading and its rate, `clock 06:10
/// stands still` at rate 0 or `clock 06:10 x60`; for any clock, while
/// something is due, `next due 06:30`. Nothing for the real clock with
/// nothing due. `x` stands for the `×` the bundled font does not have.
pub(crate) fn clock_words(clock: Option<NetClock>, now: std::time::SystemTime) -> Option<String> {
    let clock = clock?;
    let reading = clock.reading(now);
    let mut words = Vec::new();
    if let Some(rate) = clock.rate {
        let at = crate::clock::instant_words(reading, reading);
        words.push(if clock.stands_still() {
            format!("clock {at} stands still")
        } else {
            format!("clock {at} {}{rate}", crate::render::TIMES)
        });
    }
    if let Some(due) = clock.next_due {
        words.push(format!(
            "next due {}",
            crate::clock::instant_words(due, reading)
        ));
    }
    (!words.is_empty()).then(|| words.join("   "))
}

/// How much of what a net waits for the status line says: the line is cut
/// as long texts are ([`truncate`]) after this many characters, so that
/// where it is, said last and innermost first, is what goes first.
const WAITING_CHARS: usize = 160;

/// The words of what a net waits for as its source gives them, cut where
/// long ([`WAITING_CHARS`]): what the status line shows where the
/// answer's fields do not all read.
#[cfg(test)]
fn waiting_said(words: &str) -> String {
    truncate(words, WAITING_CHARS)
}

/// What a net waits for while nothing of its own is in flight, or, whatever
/// is, for something that has come due in a net a firing holds
/// ([`NetWaits::held`](crate::waiting::NetWaits::held)), as the
/// status line says it: `waiting: ` and a line composed from the answer's
/// fields, cut where long, with its words on the hover
/// ([`NetWaits::said`](crate::waiting::NetWaits::said)). A net in
/// process's ([`Net::waiting`](petritype::Net::waiting)) is worked out
/// again only when what is enabled or due may have changed, or as the
/// net's clock comes to the instant the answer names or anything is next
/// due; a remote net's is what its wire last told
/// ([`RemoteNet::waiting_at`]).
#[derive(Default)]
struct WaitingWords {
    key: Option<(Epoch, crate::reader::EnabledKey)>,
    said: Option<Said>,
    /// The next instant at which the answer may be another: that of the
    /// answer, if it names one ([`NetWaits::at`](crate::waiting::NetWaits::at)),
    /// or the next anything is due, whichever is first; none that had come
    /// as the net was asked.
    again_at: Option<crate::clock::LaunchTime>,
}

impl WaitingWords {
    /// What the status line says for `outer`, the outer net.
    fn of(&mut self, outer: &NetView) -> Option<&Said> {
        if let Some(remote) = outer.remote() {
            self.key = None;
            self.again_at = None;
            let now = crate::clock::now();
            let idle = outer.in_flight_count() == 0;
            self.said = remote
                .waiting_at(now)
                .filter(|waits| idle || waits.held)
                .map(|waits| waits.said(outer.reading_at(now), WAITING_CHARS));
            return self.said.as_ref();
        }
        let key = (outer.epoch(), outer.enabled_key());
        // Something in a net inside comes due with no change the key sees.
        let reading = outer.reading();
        let come = self.again_at.is_some_and(|at| reading >= at);
        if self.key != Some(key) || come {
            let idle = outer.in_flight_count() == 0;
            let next_due = outer.clock().and_then(|clock| clock.next_due);
            // With a firing in flight, only what has come due can wait for
            // it to let a net go.
            let waits = (idle || next_due.is_some_and(|due| due <= reading))
                .then(|| outer.waiting())
                .flatten()
                .filter(|waits| idle || waits.held);
            self.again_at = [waits.as_ref().and_then(|waits| waits.at), next_due]
                .into_iter()
                .flatten()
                .filter(|at| *at > reading)
                .min();
            self.said = waits.map(|waits| waits.said(reading, WAITING_CHARS));
            self.key = Some(key);
        }
        self.said.as_ref()
    }
}

/// The tokens the tooltip can pick: drawn ones, never one past the tokens
/// its place draws or one the token filter hides, each with whether its
/// badge is drawn.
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

/// Shows the tooltip holding `text` by the pointer, for a system of
/// another module that says why a piece of UI is dim; nothing without a
/// window, a pointer or a tooltip.
pub(crate) fn show_tooltip(
    windows: &Query<&Window, With<PrimaryWindow>>,
    tooltip: &mut Query<&mut Node, With<Tooltip>>,
    tooltip_text: &mut Query<&mut Text, With<TooltipText>>,
    text: &str,
) {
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
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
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
    (discs, histories, history, abandoned, cells): (
        DrawnDiscs,
        Option<Res<Histories>>,
        Option<Res<History>>,
        Res<Abandoned>,
        Query<(&ReachCellView, &GlobalTransform), Without<InPane>>,
    ),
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
        // A cell is named as a port is, and stands for the place that
        // holds it.
        if let Some(cell) = pick_cell(&layout, world, cells.iter().map(|(c, t)| (c, at(t)))) {
            over = Selection::Place(cell.place);
            return Some((cursor, cell_tip(&net, cell)));
        }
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
        let within = Within::canvas(inner.get());
        let still = |id| {
            within
                .as_ref()
                .and_then(|within| abandoned.not_returned(within, id))
        };
        Some((
            cursor,
            describe(
                &net,
                inner.get(),
                picked,
                &tokens,
                &hidden,
                source.history(),
                (state, still),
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

/// What Reset's tooltip adds while a function the engine abandoned has not
/// returned.
pub(crate) const RESET_KEEPS_REFUSING: &str = "a reset does not lift this";

/// Over a button of the bar that answers to a key, once the pointer has rested
/// on it for [`KEY_TIP_DELAY`], the tooltip names the key, and for a dim Reset,
/// or a dim button of the history player ([`history_blocker`]), says why it is
/// dim on the next lines. Until a function the engine abandoned returns, Fire,
/// Step and Repeat Fire, and Activate where a run would not wait for the
/// return, are dim and say so as the status line does,
/// and Reset says it too, and that a reset does not lift it. Moving off the
/// button hides it at once: [`hover`] hides what no system shows.
#[allow(clippy::too_many_arguments)]
fn key_tip(
    time: Res<Time>,
    windows: Query<&Window, With<PrimaryWindow>>,
    net: NetReader,
    (factory, inner, panel): (Option<Res<NetFactory>>, InnerNets, Option<Res<SidePanel>>),
    history: Option<Res<History>>,
    abandoned: Res<Abandoned>,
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
    let refused = abandoned.standing(abandoned.now());
    let dim = match button {
        ControlButton::Reset => reset_blocker(factory.is_some(), &net.view())
            .map(str::to_string)
            .or_else(|| refused.map(|line| format!("{line}\n{RESET_KEEPS_REFUSING}"))),
        ControlButton::Fire | ControlButton::Step | ControlButton::RepeatFire => refused,
        ControlButton::Activate => refused.filter(|_| abandoned.refusing_a_run()),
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

/// The text of the first `T` in `world`, as drawn: its own text, then its
/// spans' in order, which the status line's pieces are ([`draw_pieces`]).
#[cfg(test)]
pub(crate) fn drawn_text<T: Component>(world: &mut World) -> Option<String> {
    let mut texts = world.query_filtered::<(&Text, Option<&Children>), With<T>>();
    let (text, children) = texts.iter(world).next()?;
    let children: Vec<Entity> = children.map(|c| c.iter().collect()).unwrap_or_default();
    let mut line = text.0.clone();
    let mut spans = world.query::<&TextSpan>();
    for child in children {
        if let Ok(span) = spans.get(world, child) {
            line.push_str(&span.0);
        }
    }
    Some(line)
}

/// What a button's tooltip says: the key it answers to on the first line
/// (`slower` and `faster` with what they do, and Speed with both), then, for a dim
/// button, `dim`, why it is dim (and for Reset, which a function the
/// engine abandoned does not dim, that the net refuses and a reset does
/// not lift it). The speed control's box, which has no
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
        ControlButton::Advance => {
            lines.extend(key_name(button).map(str::to_string));
            lines.push("the clock moves to the next instant something is due".to_string());
        }
        ControlButton::ClockRate => {
            lines.push("the clock's rate: stand still, slower, faster, or typed".to_string());
        }
        ControlButton::StandStill => {
            lines.push("rate 0: the clock moves only by Advance".to_string());
        }
        ControlButton::RateSlower => lines.push("the next rate down".to_string()),
        ControlButton::RateFaster => lines.push("the next rate up".to_string()),
        ControlButton::RateBox => lines.push(clock_rate::RATE_TIP.to_string()),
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
        ControlButton::Fire | ControlButton::Step | ControlButton::RepeatFire => {
            lines.push(format!("{} ({})", firing_tip(button)?, key_name(button)?));
        }
        _ => lines.extend(key_name(button).map(str::to_string)),
    }
    lines.extend(dim.map(str::to_string));
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// What the Fire, Step and Repeat Fire buttons do, in words for a reader
/// who does not know the literature, as their tooltips say it.
pub(crate) fn firing_tip(button: ControlButton) -> Option<&'static str> {
    match button {
        ControlButton::Fire => Some("Fire: one transition fires, the one the net chooses"),
        ControlButton::Step => Some("Step: every transition that can fire now fires, at once"),
        ControlButton::RepeatFire => {
            Some("Repeat Fire: Fire again and again, each once the last is drawn")
        }
        _ => None,
    }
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
/// count and a transition no state ([`transition_tip`]).
fn describe(
    net: &NetView,
    inner: Option<Inners>,
    picked: Selection,
    tokens: &DrawnTokens,
    hidden: &HiddenTokens,
    history: Option<&petritype_activity::Activity>,
    (state_of, still_of): (
        impl Fn(petritype::TransitionId) -> TransitionState,
        impl Fn(petritype::TransitionId) -> Option<String>,
    ),
) -> Option<String> {
    match picked {
        Selection::None => None,
        Selection::Group(group) => Some(group_tip(net, &group, history)),
        Selection::Token { place, token } => tokens
            .iter()
            .find(|(view, _, _)| view.id == token)
            .map(|(view, _, _)| token_tip(net, inner, place, token, &view.label)),
        Selection::Transition(id) => {
            let state = history.is_none().then(|| state_of(id));
            let why = state
                .is_some_and(said_why)
                .then(|| crate::waiting::reason(net, id))
                .flatten();
            Some(transition_tip(
                net.transition(id).as_ref(),
                state.map(|state| state_line_of(net, id, state, why.as_ref())),
                history.is_none().then(|| still_of(id)).flatten().as_deref(),
            ))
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
pub(crate) fn token_tip(
    net: &NetView,
    inner: Option<Inners>,
    place: PlaceId,
    token: petritype::TokenId,
    label: &str,
) -> String {
    let mut text = truncate(label, TOOLTIP_CHARS);
    if let Some(holders) = HolderSummary::words(&net.token_holders(place, token)) {
        text.push_str("\nheld by ");
        text.push_str(&holders);
    }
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
    let mut tip = format!(
        "{name}\n{}",
        count_label(hidden, net, place, net.held_in(place))
    );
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

/// What the tooltip says over a cell of a place that holds nets (DESIGN
/// §3.16): the place reached, by its name in the nets, and where they are,
/// `Orders In` and `in the nets Field's tokens hold`.
pub(crate) fn cell_tip(net: &NetView, cell: &ReachCellView) -> String {
    let holder = net
        .place(cell.place)
        .map(|info| info.name)
        .unwrap_or_default();
    format!("{}\nin the nets {holder}'s tokens hold", cell.name)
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

/// What the tooltip says of a transition: its name; its state
/// ([`state_line`]), unless the drawing follows the history; `still`,
/// while its abandoned function has not returned (`ran out of time (limit
/// 0.05 s) or was cancelled; its function has not returned`); then a line
/// for each row its box has under the name, in the box's order, starting
/// with what the row shows and saying what it is (`x3: auto-concurrency,
/// up to 3 firings reserved, in flight or between tries at once`), as
/// petritype-dot's tooltip does.
pub(crate) fn transition_tip(
    summary: Option<&TransitionSummary>,
    state: Option<String>,
    still: Option<&str>,
) -> String {
    let mut lines = vec![
        summary
            .map(|summary| summary.name.clone())
            .unwrap_or_default(),
    ];
    lines.extend(state);
    lines.extend(still.map(str::to_string));
    if let Some(summary) = summary {
        lines.extend(
            render::rows_of(summary)
                .into_iter()
                .skip(1)
                .map(|row| format!("{}: {}", row.text, row.what)),
        );
    }
    lines.join("\n")
}

/// Whether a transition drawn in `state` may be said by why it does not
/// launch: one waiting, and one idle whose priority function or timing
/// failed.
pub(crate) fn said_why(state: TransitionState) -> bool {
    matches!(state, TransitionState::Waiting | TransitionState::Idle)
}

/// What the tooltip and the inspector say of a transition drawn
/// [`TransitionState::Reserved`].
pub(crate) const RESERVED_LINE: &str = "a firing reserved, waiting for its launch";

/// What the tooltip and the inspector say of a transition drawn
/// [`TransitionState::Reserved`] for a firing between tries, none reserved.
pub(crate) const BETWEEN_TRIES_LINE: &str = "a firing between tries, waiting for its next try";

/// The state of `transition` of `net`, drawn `state`, as the tooltip and
/// the inspector say it: [`state_line`], but for one drawn reserved, how the
/// firing stands that its state is said by ([`NetView::firing_waits`]):
/// [`RESERVED_LINE`], [`BETWEEN_TRIES_LINE`], or for one whose cancel was
/// asked, which waits for neither, that it was.
pub(crate) fn state_line_of(
    net: &NetView,
    transition: petritype::TransitionId,
    state: TransitionState,
    why: Option<&WaitReason>,
) -> String {
    let waits = net
        .firing_waits(transition)
        .filter(|_| state == TransitionState::Reserved);
    match waits.map(|waits| (waits.between_tries, waits.cancel_asked)) {
        Some((false, true)) => "a firing reserved, its cancel asked".to_string(),
        Some((true, true)) => "a firing between tries, its cancel asked".to_string(),
        Some((true, false)) => BETWEEN_TRIES_LINE.to_string(),
        Some((false, false)) | None => state_line(state, why),
    }
}

/// A transition's state as the tooltip and the inspector say it: for one
/// that is waiting, why, `outranked by Dismiss (priority 1)`, `waits for the
/// clock, due 06:30` or `waiting for a free token`, where `why` says; for
/// one idle whose guard, a filter, priority function or timing failed,
/// that; for one with a
/// firing reserved,
/// [`RESERVED_LINE`]; otherwise its [`state_label`].
pub(crate) fn state_line(state: TransitionState, why: Option<&WaitReason>) -> String {
    match (state, why) {
        (TransitionState::Waiting, Some(why))
        | (
            TransitionState::Idle,
            Some(
                why @ (WaitReason::PriorityFailed
                | WaitReason::TimingFailed
                | WaitReason::EnablingFailed),
            ),
        ) => why.to_string(),
        (TransitionState::Reserved, _) => RESERVED_LINE.to_string(),
        (state, _) => state_label(state).to_string(),
    }
}

/// A transition state as the tooltip and the inspector name it.
pub(crate) fn state_label(state: TransitionState) -> &'static str {
    match state {
        TransitionState::Idle => "idle",
        TransitionState::Enabled => "enabled",
        TransitionState::Waiting => "waiting",
        TransitionState::Selected => "selected",
        TransitionState::Running => "running",
        TransitionState::Reserved => "reserved",
        TransitionState::Failed => "failed",
        TransitionState::SwitchedOff => "switched off",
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
                &[],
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
                &[],
                None
            ),
            "describing   mode: read-only   F: fit"
        );
        assert_eq!(
            reset_blocker(false, &view),
            Some("Reset waits for the connection to the net process to be live.")
        );
    }

    /// The status line counts the firings in flight, not the transitions:
    /// two firings of one transition are two, in process and over the wire,
    /// a firing launched before the viewer joined among them.
    #[test]
    fn the_status_line_counts_the_firings_in_flight() {
        use crate::remote::testing::{city, live_on};
        use petritype::{Lent, NetBuilder, TakeArc};

        let in_flight = |view: &NetView| {
            status_line(
                view,
                None,
                RunMode::Idle,
                ViewMode::Interactive,
                None,
                &[],
                None,
            )
            .split("   ")
            .find(|part| part.starts_with("in flight: "))
            .map(str::to_string)
        };
        let gate = crate::gate::Gate::default();
        let held = gate.clone();
        let mut b = NetBuilder::new();
        let jobs = b.place::<u32>("Jobs");
        b.seed(jobs, [1, 2]);
        let work = b
            .transition(
                "Work",
                (TakeArc::new(jobs).named("job"),),
                (),
                move |_: Lent<u32>| held.wait(),
            )
            .auto_concurrency(2)
            .id();
        let mut net = b.build().expect("the net builds");
        let first = net.fire(work).expect("launches").expect("named");
        let second = net.fire(work).expect("launches again").expect("named");
        assert_eq!(
            in_flight(&NetView::of_local(&net)).as_deref(),
            Some("in flight: 2")
        );
        gate.open();
        net.wait(&[first, second]).expect("of this net");

        let mut state = city(2);
        state["transitions"]["Board Depot"]["in_flight"] = serde_json::json!([
            {"firing": 7, "launched_at": "2026-12-08T10:00:00.000Z", "tokens": []},
            {"firing": 8, "launched_at": "2026-12-08T10:00:01.000Z", "tokens": []}
        ]);
        let (remote, _handle) = live_on(state);
        assert_eq!(
            in_flight(&NetView::of_remote(&remote)).as_deref(),
            Some("in flight: 2")
        );
    }

    /// A transition with a firing reserved is said so, on hover and in the
    /// inspector: `reserved` by name, and as its state a firing reserved,
    /// waiting for its launch, whatever else is said of it.
    #[test]
    fn a_reserved_transition_is_said_to_wait_for_its_launch() {
        assert_eq!(state_label(TransitionState::Reserved), "reserved");
        assert_eq!(
            state_line(TransitionState::Reserved, None),
            "a firing reserved, waiting for its launch"
        );
        assert_eq!(
            state_line(TransitionState::Reserved, Some(&WaitReason::FreeToken)),
            RESERVED_LINE,
            "a reason to wait is said of a waiting transition only"
        );
        assert_eq!(
            transition_tip(
                None,
                Some(state_line(TransitionState::Reserved, None)),
                None
            ),
            format!("\n{RESERVED_LINE}")
        );
    }

    /// The status line counts the firings between tries apart from those
    /// reserved and in flight, while there are any; and the hover over a
    /// transition with a firing between tries says so as its state, then
    /// its tries and its switch-off in petritype-dot's words: on
    /// `workshop`, a bowl's first coat failed, over the wire.
    #[test]
    fn the_status_line_counts_the_firings_between_tries_and_the_hover_says_one() {
        use crate::remote::testing::live_workshop;
        let mut remote = live_workshop();
        let line = |remote: &RemoteNet| {
            status_line(
                &NetView::of_remote(remote),
                None,
                RunMode::Idle,
                ViewMode::Interactive,
                None,
                &[],
                None,
            )
        };
        assert!(
            !line(&remote).contains("between tries"),
            "{}",
            line(&remote)
        );
        for (method, params) in [
            (
                "inject",
                serde_json::json!({"place": "Rough", "token": "Bowl"}),
            ),
            ("fire", serde_json::json!({"transition": "Polish"})),
        ] {
            remote.request(method, params).expect("sent");
            remote.pump();
        }
        assert!(
            line(&remote).contains("   between tries: 1   in flight: 0   ")
                && !line(&remote).contains("reserved"),
            "{}",
            line(&remote)
        );
        let view = NetView::of_remote(&remote);
        let polish = petritype::TransitionId::new(5);
        let tip = transition_tip(
            view.transition(polish).as_ref(),
            Some(state_line_of(
                &view,
                polish,
                TransitionState::Reserved,
                None,
            )),
            None,
        );
        assert_eq!(
            tip.lines().take(3).collect::<Vec<_>>(),
            [
                "Polish",
                BETWEEN_TRIES_LINE,
                "tries 2, waits 1s doubling: tries: a firing's function is started up to 2 \
                 times, each try after one that failed or ran out of its real-time limit once \
                 the wait is over",
            ]
        );
        assert!(tip.ends_with(
            "switched off when failed: a firing that fails, a cancel excepted, switches the \
             transition off"
        ));
    }

    /// The status line counts the firings reserved beside those in flight,
    /// while there are any, and says when what is left waits for a launch:
    /// for a net in process in the library's words once Activate stops
    /// with only reservations left; for a remote net in the wire's words
    /// once its run stopped for it (`execution_stopped`, reason `waiting`,
    /// its `waiting` a `launch`), whatever the clock does, until a launch;
    /// a run stopped `no_enabled_transitions` waits for nothing.
    #[test]
    fn the_status_line_counts_the_reservations_and_says_a_run_waits_for_a_launch() {
        use crate::remote::testing::{city, live_on};
        use petritype::{Lent, NetBuilder, TakeArc};

        let mut b = NetBuilder::new();
        let jobs = b.place::<u32>("Jobs");
        b.seed(jobs, [1, 2]);
        b.transition(
            "Approve",
            (TakeArc::new(jobs).named("job"),),
            (),
            |_: Lent<u32>| {},
        )
        .auto_concurrency(2)
        .waits_for_launch();
        let mut app = bar_app_on_net(b.build().expect("a desk"), ViewMode::Interactive);
        let line = text_of::<StatusText>(&mut app).expect("the status line");
        assert!(!line.contains("reserved"), "nothing reserved: {line}");
        *app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);
        let line = text_of::<StatusText>(&mut app).expect("the status line");
        assert!(
            line.starts_with("waiting: firing 1 of Approve waits for its launch   fired: 0   "),
            "{line}"
        );
        assert!(line.contains("   reserved: 2   in flight: 0   "), "{line}");

        let mut state = city(2);
        state["transitions"]["Board Depot"]["reserved"] = serde_json::json!([
            {"firing": 4, "reserved_at": "2026-12-08T10:00:00.000Z", "tokens": []}
        ]);
        let (mut remote, handle) = live_on(state);
        let line = |remote: &RemoteNet| {
            status_line(
                &NetView::of_remote(remote),
                None,
                RunMode::Idle,
                ViewMode::Interactive,
                None,
                &[],
                None,
            )
        };
        assert!(
            line(&remote).contains("   reserved: 1   in flight: 0   "),
            "{}",
            line(&remote)
        );
        let waiting = |remote: &RemoteNet| {
            WaitingWords::default()
                .of(&NetView::of_remote(remote))
                .map(|said| said.line.text())
        };
        assert_eq!(waiting(&remote), None, "nothing told");
        let tell = |method: &str, params: serde_json::Value| {
            handle.push(serde_json::json!({"method": method, "params": params}).to_string());
        };
        tell(
            "execution_stopped",
            serde_json::json!({"reason": "no_enabled_transitions", "marking_stamp": 3,
                               "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert_eq!(waiting(&remote), None, "nothing waits");
        let words = "firing 4 of transition \"Board Depot\" waits for a launch";
        tell(
            "execution_stopped",
            serde_json::json!({"reason": "waiting", "marking_stamp": 3, "running": false, "running_stamp": 0,
                               "waiting": {"kind": "launch", "words": words, "firing": 4,
                                           "transition": "Board Depot"}}),
        );
        remote.pump();
        let said = Some("waiting: firing 4 of Board Depot waits for its launch".to_string());
        assert_eq!(waiting(&remote), said);
        tell(
            "clock",
            serde_json::json!({"now": "2026-12-08T10:00:05.000Z", "rate": 0,
                               "marking_stamp": 3, "running": false, "running_stamp": 0}),
        );
        tell(
            "enabled",
            serde_json::json!({"transitions": {}, "marking_stamp": 3, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert_eq!(waiting(&remote), said, "a launch, whatever the clock says");
        tell(
            "launched",
            serde_json::json!({"firing": 4, "transition": "Board Depot",
                               "launched_at": "2026-12-08T10:00:05.000Z",
                               "marking_stamp": 4, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert_eq!(waiting(&remote), None, "launched");
    }

    /// A wait that lacks a field its kind always carries is no wait the
    /// viewer shows: a stop that carries one is skipped, the wait told
    /// before it standing, and a state that carries one is not read, the
    /// connection closing with the field named, as for any field the
    /// protocol always sends.
    #[test]
    fn a_remote_wait_that_lacks_a_field_is_refused_and_not_shown() {
        use crate::remote::testing::{answer, city, describe, live_on};
        use serde_json::json;
        let words = "firing 4 of transition \"Board Depot\" waits for a launch";
        let mut state = city(2);
        state["waiting"] = json!({"kind": "launch", "words": words, "firing": 4,
                                  "transition": "Board Depot"});
        let (mut remote, handle) = live_on(state.clone());
        let said = |remote: &RemoteNet| {
            WaitingWords::default()
                .of(&NetView::of_remote(remote))
                .map(|said| said.line.text())
        };
        let launch = Some("waiting: firing 4 of Board Depot waits for its launch".to_string());
        assert_eq!(said(&remote), launch, "the state's");
        handle.push(
            json!({"method": "execution_stopped", "params": {
                "reason": "waiting", "marking_stamp": 3, "running": false, "running_stamp": 0,
                "waiting": {"kind": "clock", "words": "waits for the clock",
                            "at": "2026-12-08T11:00:00.000Z", "what": "fire",
                            "transition": "Board Depot"}}})
            .to_string(),
        );
        remote.pump();
        assert_eq!(
            said(&remote),
            launch,
            "the stop without `switched_off` skipped"
        );
        // A stop `waiting` that says nothing of what for is skipped too.
        handle.push(
            json!({"method": "execution_stopped", "params": {
                "reason": "waiting", "marking_stamp": 3, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        remote.pump();
        assert_eq!(said(&remote), launch, "the stop without `waiting` skipped");

        let (transport, handle) = ScriptedTransport::new();
        let mut remote = RemoteNet::connect(transport, None, json!({}));
        remote.pump();
        answer(&handle, describe("transit"));
        remote.pump();
        answer(
            &handle,
            json!({"status": "loaded", "generation": 1, "marking_stamp": 3, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        state["waiting"]
            .as_object_mut()
            .expect("a wait")
            .remove("firing");
        answer(&handle, state);
        remote.pump();
        assert!(!remote.is_live(), "{}", remote.status());
        assert!(
            remote.status().contains("missing field `firing` of a wait"),
            "{}",
            remote.status()
        );
    }

    /// What a remote net waits for is what its wire last told, in the
    /// wire's words, while nothing of the net's own is in flight, as for a
    /// net in process: a state's `waiting` once live, an `idle`'s, a stop's.
    /// A line that may change it ends it: an `enabled` or a `clock` for any
    /// wait but a launch, and any change of a net; so does a clock that
    /// moves once it reads a wait's instant. A heartbeat changes nothing. A
    /// state asked for before such a line was heard says nothing.
    #[test]
    fn a_remote_net_says_what_its_wire_last_told_until_a_line_may_change_it() {
        use crate::remote::testing::{answer, city, live_on};
        use serde_json::json;
        let at_eleven = "waits for the clock: transition \"Board Depot\" is due to fire at \
                         2026-12-08T11:00:00.000Z";
        let clock_wait = json!({"kind": "clock", "words": at_eleven,
                                "at": "2026-12-08T11:00:00.000Z", "what": "fire",
                                "transition": "Board Depot", "switched_off": false});
        let mut state = city(2);
        state["waiting"] = clock_wait.clone();
        let (mut remote, handle) = live_on(state);
        let said = |remote: &RemoteNet| {
            WaitingWords::default()
                .of(&NetView::of_remote(remote))
                .map(|said| said.line.text())
        };
        // The runner's own words, which the hover shows.
        let sentence = |remote: &RemoteNet| {
            WaitingWords::default()
                .of(&NetView::of_remote(remote))
                .and_then(|said| said.sentence.clone())
        };
        let tell = |method: &str, params: Value| {
            handle.push(json!({"method": method, "params": params}).to_string());
        };
        assert_eq!(
            said(&remote).as_deref(),
            Some("waiting: the clock: Board Depot is due to fire at 11:00"),
            "the state's"
        );
        assert_eq!(sentence(&remote), Some(format!("waiting: {at_eleven}")));
        // The state's clock is the real one: a day on by the viewer's own
        // time, its reading is past eleven.
        let a_day_on = crate::clock::now() + Duration::from_secs(86_400);
        assert!(remote.waiting_at(crate::clock::now()).is_some());
        assert_eq!(remote.waiting_at(a_day_on), None, "its instant read");
        tell(
            "enabled",
            json!({"transitions": {}, "marking_stamp": 3, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert_eq!(
            said(&remote),
            None,
            "an `enabled` may move the clock's wait"
        );

        let free = "transition \"Board Depot\" waits for a free token: a firing of transition \
                    \"Sit\" is in flight in net \"Cabin\" (nested_id 7), which a token it would \
                    take at place \"Depot\" carries, until it lands, and every arc passes over a \
                    token whose net, at any depth, has a firing in flight";
        tell(
            "idle",
            json!({"idle_since": "2026-12-08T10:00:00.000Z", "marking_stamp": 3,
                   "running": true, "running_stamp": 1,
                   "waiting": {"kind": "free_token", "words": free, "transition": "Board Depot",
                               "token": {"place": "Depot", "id": "1"}, "use": "take",
                               "holder": {"transition": "Sit", "path": cabin_steps(),
                                          "nested_id": "7", "state": "in_flight"}}}),
        );
        tell(
            "heartbeat",
            json!({"reserved": 0, "in_flight": 0, "between_tries": 0, "abandoned": 0,
                   "marking_stamp": 3, "running": true, "running_stamp": 1}),
        );
        remote.pump();
        assert_eq!(
            said(&remote).as_deref(),
            Some(
                "waiting: Board Depot waits for a free token: token 1 at Depot, which it would \
                 take, carrying a net with a firing of Sit in flight in Depot/#1/cabin"
            ),
            "the idle's, through a heartbeat"
        );
        assert_eq!(sentence(&remote), Some(format!("waiting: {free}")));
        tell(
            "idle",
            json!({"idle_since": "2026-12-08T10:00:00.000Z", "marking_stamp": 3,
                   "running": true, "running_stamp": 1}),
        );
        remote.pump();
        assert_eq!(said(&remote), None, "idle with nothing to wait for");

        // A run that came to its instant on a clock that moves with
        // something due that it left behind: due since then, though by the
        // reading carried here it is a moment ahead, until a line may
        // change it; and so beside `until_reached`, with what is next due.
        for (stamp, reason) in [(1, "waiting"), (3, "until_reached")] {
            let ahead = "2126-12-08T11:00:00.000Z";
            let mut left = clock_wait.clone();
            left["at"] = json!(ahead);
            tell(
                "execution_stopped",
                json!({"reason": reason, "marking_stamp": 3, "running": false,
                       "running_stamp": stamp + 1, "next_due": ahead, "waiting": left}),
            );
            remote.pump();
            assert!(said(&remote).is_some(), "{reason}");
            let a_century_on = crate::clock::now() + Duration::from_secs(101 * 366 * 86_400);
            assert!(remote.waiting_at(a_century_on).is_some(), "{reason}");
            let due = remote.clock().and_then(|clock| clock.next_due);
            assert_eq!(due, crate::clock::parse(ahead), "{reason}");
            tell(
                "enabled",
                json!({"transitions": {}, "marking_stamp": 3, "running": false,
                       "running_stamp": stamp + 1}),
            );
            remote.pump();
            assert_eq!(said(&remote), None, "{reason}: an `enabled` may change it");
        }

        let launch = "firing 4 of transition \"Board Depot\" waits for a launch";
        tell(
            "idle",
            json!({"idle_since": null, "marking_stamp": 3, "running": false, "running_stamp": 4,
                   "waiting": {"kind": "launch", "words": launch, "firing": 4,
                               "transition": "Board Depot", "clock": clock_wait}}),
        );
        remote.pump();
        assert_eq!(
            said(&remote).as_deref(),
            Some("waiting: firing 4 of Board Depot waits for its launch")
        );
        assert_eq!(sentence(&remote), Some(format!("waiting: {launch}")));
        assert_eq!(
            remote.waiting_at(a_day_on),
            None,
            "what is due beside the launch can then launch"
        );
        // An `enabled` ends it where something could launch, and no other.
        let enabled = |degree: u32, firable: bool| {
            json!({"transitions": {"Board Depot": {"enabling_degree": degree,
                       "waiting_for_free_token": degree == 0, "firable": firable,
                       "waiting_for_thread": false}},
                   "marking_stamp": 3, "running": false, "running_stamp": 4})
        };
        for (degree, firable) in [(1, false), (0, true)] {
            tell("enabled", enabled(degree, firable));
            remote.pump();
            assert!(said(&remote).is_some(), "degree {degree}, {firable}");
        }
        tell("enabled", enabled(1, true));
        remote.pump();
        assert_eq!(said(&remote), None, "Board Depot can launch");
        tell(
            "idle",
            json!({"idle_since": null, "marking_stamp": 3, "running": false, "running_stamp": 4,
                   "waiting": {"kind": "launch", "words": launch, "firing": 4,
                               "transition": "Board Depot"}}),
        );
        remote.pump();
        assert!(said(&remote).is_some());
        tell(
            "removed",
            json!({"place": "Platform@Depot", "id": "2", "marking_stamp": 4,
                   "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert_eq!(said(&remote), None, "a change of the net");

        // A gap: the state is asked for again, and a `clock` is heard
        // before its answer, which then says nothing.
        let mut later = city(2);
        later["marking_stamp"] = json!(9);
        later["waiting"] = json!({"kind": "launch", "words": launch, "firing": 4,
                                  "transition": "Board Depot"});
        tell(
            "removed",
            json!({"place": "Platform@Depot", "id": "2", "marking_stamp": 8,
                   "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert!(!remote.is_live(), "reading the state again");
        tell(
            "clock",
            json!({"now": "2026-12-08T10:00:05.000Z", "rate": 0, "marking_stamp": 4,
                   "running": false, "running_stamp": 0}),
        );
        remote.pump();
        answer(&handle, later.clone());
        remote.pump();
        assert!(remote.is_live());
        assert_eq!(said(&remote), None, "a line heard since it was asked");

        // Asked again with nothing heard since: its `waiting` stands, but
        // not while a firing of the net's own is in flight.
        later["marking_stamp"] = json!(12);
        tell(
            "removed",
            json!({"place": "Platform@Depot", "id": "2", "marking_stamp": 11,
                   "running": false, "running_stamp": 0}),
        );
        remote.pump();
        answer(&handle, later.clone());
        remote.pump();
        assert_eq!(
            said(&remote).as_deref(),
            Some("waiting: firing 4 of Board Depot waits for its launch")
        );
        later["marking_stamp"] = json!(15);
        later["transitions"]["Board Depot"]["in_flight"] = json!([
            {"firing": 5, "launched_at": "2026-12-08T10:00:00.000Z", "tokens": []}
        ]);
        tell(
            "removed",
            json!({"place": "Platform@Depot", "id": "2", "marking_stamp": 14,
                   "running": false, "running_stamp": 0}),
        );
        remote.pump();
        answer(&handle, later);
        remote.pump();
        assert!(remote.waiting_at(crate::clock::now()).is_some());
        assert_eq!(said(&remote), None, "a firing of its own in flight");
    }

    /// What `bakery`, loaded at 06:00 on a clock standing still, waits for,
    /// said on the status line in the line the same net in process
    /// composes from its answer's fields, and on the hover in its runner's
    /// words, which are those of the net in process with `quote` for the
    /// quote around a name, each runtime quoting its own way: the clock, by
    /// the state; advanced and run, the clock again, by the stop; advanced
    /// and run once more, `Open`'s launch, until the clock reads the instant
    /// of what is due beside it, which can then launch. `settle` hands the runner's lines to `remote` until
    /// what it names holds.
    fn says_what_bakery_waits_for(mut remote: RemoteNet, quote: &str, settle: &mut Settle) {
        use crate::remote::testing::{bakery_net, six};
        use petritype::drivers::{Limits, Mode, run};
        let said = |remote: &RemoteNet| {
            WaitingWords::default()
                .of(&NetView::of_remote(remote))
                .map(|said| (said.line.text(), said.sentence.clone()))
        };
        let as_said = |twin: &petritype::Net, waiting: Option<petritype::Waiting>| {
            let waiting = waiting.expect("the net waits");
            let local =
                crate::waiting::NetWaits::of_local(twin, &waiting).said(twin.now(), WAITING_CHARS);
            let words = waiting.words().replace('"', quote);
            Some((local.line.text(), Some(format!("waiting: {words}"))))
        };
        let minutes = |minutes: u64| six() + Duration::from_secs(60 * minutes);
        let reads = |minutes: petritype::SystemTime| {
            move |remote: &RemoteNet| NetView::of_remote(remote).reading() == minutes
        };
        let stopped = |remote: &RemoteNet| {
            !remote.running() && remote.waiting_at(crate::clock::now()).is_some()
        };
        let mut twin = bakery_net(0.0);

        assert_eq!(said(&remote), as_said(&twin, twin.waiting()), "the state's");
        assert_eq!(
            said(&remote).map(|(line, _)| line).as_deref(),
            Some("waiting: the clock: Stir is due to fire at 06:10")
        );

        remote
            .request("advance", serde_json::json!({}))
            .expect("sent");
        settle(&mut remote, "06:10", &reads(minutes(10)));
        assert_eq!(said(&remote), None, "the clock moved");
        remote
            .request("start", serde_json::json!({}))
            .expect("sent");
        settle(&mut remote, "the run's stop", &stopped);
        twin.advance().expect("06:10");
        let summary = run(&mut twin, Mode::Concurrent, Limits::default()).expect("the run");
        assert_eq!(said(&remote), as_said(&twin, summary.waiting), "the stop's");
        assert!(said(&remote).is_some_and(|(line, _)| line.contains("Open")));

        remote
            .request("advance", serde_json::json!({}))
            .expect("sent");
        settle(&mut remote, "06:30", &reads(minutes(30)));
        remote
            .request("start", serde_json::json!({}))
            .expect("sent");
        settle(&mut remote, "the run's stop", &stopped);
        twin.advance().expect("06:30");
        let summary = run(&mut twin, Mode::Concurrent, Limits::default()).expect("the run");
        let launch = as_said(&twin, summary.waiting);
        assert_eq!(said(&remote), launch, "the stop's");
        assert!(said(&remote).is_some_and(|(line, _)| line.contains("waits for its launch")));

        remote
            .request("advance", serde_json::json!({}))
            .expect("sent");
        settle(&mut remote, "06:40", &reads(minutes(40)));
        assert_eq!(said(&remote), None, "Stir can fire");
        twin.advance().expect("06:40");
        assert_eq!(twin.waiting(), None, "as the library says");
    }

    /// What hands a runner's lines to a remote net until what it names, the
    /// second argument, holds.
    type Settle<'a> = dyn FnMut(&mut RemoteNet, &str, &dyn Fn(&RemoteNet) -> bool) + 'a;

    /// `Carried`, timed twenty seconds on, in the net of the token of
    /// `Shelf`, a passive place that no run fires in.
    fn shelf() -> petritype::Net {
        use petritype::{Lent, Net, NetBuilder, Stepping, TakeArc, Timing};
        let mut carried = NetBuilder::new();
        let bell = carried.place::<u32>("Bell");
        carried.seed(bell, [1]);
        carried
            .transition(
                "Carried",
                (TakeArc::new(bell).named("bell"),),
                (),
                |_: Lent<u32>| {},
            )
            .inline()
            .timing(Timing::after(Duration::from_secs(20)));
        let mut b = NetBuilder::new();
        let shelf = b.place_nested::<Net>("Shelf");
        b.stepping(shelf, Stepping::Passive);
        b.seed(shelf, [carried.build().expect("the net carried")]);
        b.build().expect("a shelf")
    }

    /// A run given an instant, on a clock standing still, that stops at
    /// something due by then that it could not bring about, `Carried` in a
    /// passive place's net: the status line says it has been due since
    /// then, composed from the fields, the same for the Rust runner's stop
    /// and for the library's run in process, with each one's words on the
    /// hover.
    #[test]
    fn a_run_given_an_instant_says_what_has_been_due_since() {
        use crate::remote::testing::{EIGHT, live_carrying, stand_at_eight};
        use petritype::drivers::{Limits, Mode, run};
        let eight = crate::clock::parse(EIGHT).expect("an instant");
        let until = eight + Duration::from_secs(60);
        let line = "waiting: the clock: Carried has been due to fire since 08:00:20 (in Shelf/#0/)";

        let mut twin = shelf();
        stand_at_eight(&mut twin);
        let limits = Limits {
            until: Some(until),
            ..Limits::default()
        };
        let summary = run(&mut twin, Mode::Sequential, limits).expect("the run");
        let waiting = summary.waiting.expect("the run waits");
        let petritype::Waiting::Clock(clock) = &waiting else {
            panic!("the clock: {waiting:?}");
        };
        assert!(
            clock.at <= twin.now(),
            "at or before the reading: {waiting}"
        );
        let local =
            crate::waiting::NetWaits::of_local(&twin, &waiting).said(twin.now(), WAITING_CHARS);
        assert_eq!(local.line.text(), line, "in process");
        assert!(
            local
                .sentence
                .as_deref()
                .is_some_and(|words| words.contains("has been due to fire since")),
            "{local:?}"
        );

        let entry =
            petritype_runner::NetEntry::new("shelf", |_: &petritype_runner::Params| Ok(shelf()));
        let mut remote = live_carrying(vec![entry], "shelf");
        remote
            .request(
                "start",
                serde_json::json!({"until": "2026-12-14T08:01:00.000Z"}),
            )
            .expect("sent");
        for _ in 0..5 {
            remote.pump();
        }
        assert!(!remote.running(), "the run stopped");
        let said = WaitingWords::default()
            .of(&NetView::of_remote(&remote))
            .cloned()
            .expect("the stop says what the net waits for");
        assert_eq!(said.line.text(), line, "the Rust runner's stop");
        assert!(
            said.sentence
                .as_deref()
                .is_some_and(|words| words.contains("has been due to fire since")),
            "{said:?}"
        );
    }

    /// A net of `Bay`, whose token carries a till with `Charge` due twenty
    /// seconds on; `Move` takes the token, its function at `gate`.
    /// Where there is a `form`, `Sign` takes it, waiting for its launch.
    fn bay(gate: &crate::gate::Gate, form: bool) -> petritype::Net {
        use petritype::{Lent, Net, NetBuilder, Stepping, TakeArc, Timing};
        let mut till = NetBuilder::new();
        let orders = till.place::<u32>("Orders");
        till.seed(orders, [7]);
        till.transition(
            "Charge",
            (TakeArc::new(orders).named("order"),),
            (),
            |_: Lent<u32>| {},
        )
        .inline()
        .timing(Timing::after(Duration::from_secs(20)));
        let mut b = NetBuilder::new();
        let bay = b.place_nested::<Net>("Bay");
        b.stepping(bay, Stepping::OuterFirst);
        let moved = b.place_nested::<Net>("Moved");
        b.seed(bay, [till.build().expect("a till")]);
        let held = gate.clone();
        b.transition(
            "Move",
            (TakeArc::new(bay).named("till"),),
            (moved.named("moved").passing_on("till"),),
            move |till: Lent<Net>| {
                held.wait();
                (till.pass_on(),)
            },
        );
        if form {
            let forms = b.place::<u32>("Forms");
            b.seed(forms, [1]);
            b.transition(
                "Sign",
                (TakeArc::new(forms).named("form"),),
                (),
                |_: Lent<u32>| {},
            )
            .waits_for_launch();
        }
        b.build().expect("a bay")
    }

    /// Something that comes due in a net a firing holds is said on the
    /// status line while that firing is in flight, with the firing, the same
    /// line for the Rust runner's state and for the net in process, each
    /// one's words on the hover, the net in process naming itself as
    /// everywhere. On a clock that moves it goes on being said, though its
    /// instant has passed, until a line changes it.
    #[test]
    fn what_is_due_in_a_net_a_firing_holds_is_said_until_a_line_changes_it() {
        use crate::remote::testing::{EIGHT, live_carrying, stand_at_eight};
        let line = "waiting: the clock: Charge has been due to fire since 08:00:20, its net held \
                    by firing 1 of Move (in Bay/#0/)";
        let gate = crate::gate::Gate::default();
        let mut words = WaitingWords::default();

        // A firing reserved goes first, and is not said while one is in
        // flight.
        let mut signing = bay(&gate, true);
        stand_at_eight(&mut signing);
        for _ in 0..2 {
            signing
                .fire(None)
                .expect("launched or reserved")
                .expect("named");
        }
        signing.advance().expect("08:00:20");
        assert!(matches!(
            signing.waiting(),
            Some(petritype::Waiting::Launch(_))
        ));
        assert_eq!(
            WaitingWords::default().of(&NetView::of_local(&signing)),
            None
        );

        let mut twin = bay(&gate, false);
        stand_at_eight(&mut twin);
        let firing = twin.fire(None).expect("Move launches").expect("named");
        assert_eq!(words.of(&NetView::of_local(&twin)), None, "nothing due yet");
        twin.advance().expect("08:00:20");
        let said = words
            .of(&NetView::of_local(&twin))
            .cloned()
            .expect("said, though Move is in flight");
        assert_eq!(words.again_at, None, "not worked out again every frame");
        assert_eq!(said.line.text(), line, "in process");
        let sentence = said.sentence.expect("the library's words");
        assert!(
            sentence.contains(
                "its net held by firing 1 of transition \"Move\" of the net in process, until it \
                 lands"
            ),
            "{sentence}"
        );

        let held = gate.clone();
        let entry = petritype_runner::NetEntry::new("bay", move |_: &petritype_runner::Params| {
            Ok(bay(&held, false))
        });
        let mut remote = live_carrying(vec![entry], "bay");
        for method in ["fire", "advance", "get_state"] {
            remote.request(method, serde_json::json!({})).expect("sent");
            remote.pump();
        }
        assert_eq!(NetView::of_remote(&remote).in_flight_count(), 1);
        let said = WaitingWords::default()
            .of(&NetView::of_remote(&remote))
            .cloned()
            .expect("the state says it");
        assert_eq!(said.line.text(), line, "the Rust runner's state");
        assert!(
            said.sentence
                .as_deref()
                .is_some_and(|words| words.contains("of net \"bay\", until it lands")),
            "{said:?}"
        );

        // The same state on a clock that moves.
        let mut state = crate::remote::testing::city(2);
        let eight = crate::clock::parse(EIGHT).expect("an instant");
        state["clock"] = serde_json::json!({"kind": "simulated", "now": "2026-12-14T08:00:30.000Z",
                                            "rate": 1});
        state["transitions"]["Board Depot"]["in_flight"] = serde_json::json!([
            {"firing": 4, "launched_at": EIGHT, "tokens": []}
        ]);
        state["waiting"] = serde_json::json!({"kind": "clock", "words": "w",
            "at": "2026-12-14T08:00:20.000Z", "what": "fire", "transition": "Sit",
            "switched_off": false, "path": cabin_steps(), "nested_id": "7",
            "holder": {"firing": 4, "transition": "Board Depot", "state": "in_flight"}});
        let (mut remote, handle) = crate::remote::testing::live_on(state);
        let said = |remote: &RemoteNet| {
            WaitingWords::default()
                .of(&NetView::of_remote(remote))
                .map(|said| said.line.text())
        };
        assert!(NetView::of_remote(&remote).reading() >= eight + Duration::from_secs(30));
        let line = "waiting: the clock: Sit has been due to fire since 08:00:20, its net held by \
                    firing 4 of Board Depot (in Depot/#1/cabin)";
        assert_eq!(said(&remote).as_deref(), Some(line));
        for _ in 0..3 {
            remote.pump();
            assert_eq!(said(&remote).as_deref(), Some(line), "a frame later");
        }
        let later = crate::clock::now() + Duration::from_secs(3600);
        assert!(remote.waiting_at(later).is_some(), "an hour later");
        handle.push(
            serde_json::json!({"method": "failed", "params": {
                "firing": 4, "transition": "Board Depot", "kind": "transition_function",
                "error": "the doors stuck", "put_back": [], "marking_stamp": 4,
                "running": false, "running_stamp": 0}})
            .to_string(),
        );
        remote.pump();
        assert_eq!(said(&remote), None, "the firing let go");

        gate.open();
        twin.wait(&[firing]).expect("Move lands");
        assert!(
            words
                .of(&NetView::of_local(&twin))
                .is_none_or(|said| !said.line.text().contains("held by")),
            "in process too"
        );
    }

    /// A net in process is asked again as its clock comes to the instant its
    /// answer names, in a net inside, which no change of the net tells,
    /// though something has long been due in a passive place's net, which no
    /// call can bring about.
    #[test]
    fn a_wait_named_in_a_net_inside_ends_as_the_clock_comes_to_it() {
        use petritype::{Clock, Lent, ManualTime, Net, NetBuilder, Stepping, TakeArc, Timing};
        let start = petritype::SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let hand = ManualTime::new(start);
        let due_in = |name: &'static str, seconds: u64| {
            let mut b = NetBuilder::new();
            let bell = b.place::<u32>("Bell");
            b.seed(bell, [1]);
            b.transition(
                name,
                (TakeArc::new(bell).named("bell"),),
                (),
                |_: Lent<u32>| {},
            )
            .timing(Timing::after(Duration::from_secs(seconds)));
            b.build().expect("a net")
        };
        let mut b = NetBuilder::new();
        b.clock(Clock::simulated(start).rate(1.0).source(hand.clone()));
        let shelf = b.place_nested::<Net>("Shelf");
        b.stepping(shelf, Stepping::Passive);
        b.seed(shelf, [due_in("Never", 20)]);
        let tills = b.place_nested::<Net>("Tills");
        b.seed(tills, [due_in("Ring", 40)]);
        let net = b.build().expect("the net builds");
        let mut words = WaitingWords::default();
        let mut said = |net: &petritype::Net| {
            words
                .of(&NetView::of_local(net))
                .map(|said| said.line.text())
        };
        hand.move_on(Duration::from_secs(30));
        let line = said(&net).expect("it waits for Ring");
        assert!(line.contains("Ring is due to fire at"), "{line}");
        hand.move_on(Duration::from_secs(11));
        assert_eq!(net.waiting(), None, "Ring can fire");
        assert_eq!(said(&net), None);
    }

    /// [`says_what_bakery_waits_for`] over the Rust runner's state machine
    /// in process, whose every answer comes at once.
    #[test]
    fn a_remote_net_says_what_it_waits_for_as_the_net_in_process_does() {
        let remote = crate::remote::testing::live_bakery();
        says_what_bakery_waits_for(remote, "\"", &mut |remote, what, holds| {
            remote.pump();
            assert!(holds(remote), "{what}");
        });
    }

    /// [`says_what_bakery_waits_for`] under each runner in a process of its
    /// own, from the environment `just test` gives the suite; each line
    /// they write wakes the test.
    #[test]
    fn under_each_runner_a_remote_net_says_what_it_waits_for_as_in_process() {
        use crate::remote::testing::{SIX, StillAt, runner_command};
        for (runtime, quote) in [("rust", "\""), ("python", "'")] {
            let Some(command) = runner_command(runtime, "tests.protocol_nets.bakery") else {
                eprintln!("skipping: no {runtime} runner in the environment");
                continue;
            };
            let child = crate::remote::ChildTransport::spawn(command).expect("the runner starts");
            let mut remote =
                RemoteNet::connect(StillAt(child, SIX), Some("bakery"), serde_json::json!({}));
            let (woken, heard) = std::sync::mpsc::channel();
            remote.set_wake(crate::remote::Wake::new(move || {
                let _ = woken.send(());
            }));
            let mut settle =
                |remote: &mut RemoteNet, what: &str, holds: &dyn Fn(&RemoteNet) -> bool| {
                    loop {
                        remote.pump();
                        if holds(remote) {
                            return;
                        }
                        assert!(
                            !matches!(remote.phase(), crate::remote::Phase::Closed(_)),
                            "{runtime}: {what}: {}",
                            remote.status()
                        );
                        heard
                            .recv_timeout(Duration::from_secs(60))
                            .unwrap_or_else(|_| panic!("{runtime}: {what} did not come"));
                    }
                };
            settle(&mut remote, "the net", &|remote: &RemoteNet| {
                remote.is_live()
            });
            says_what_bakery_waits_for(remote, quote, &mut settle);
        }
    }

    /// The path to the cabin, a step down from the bus in `Depot`.
    fn cabin_steps() -> Value {
        serde_json::json!([{"place": "Depot", "token": "1", "net": "cabin"}])
    }

    #[test]
    fn the_status_line_says_where_an_inner_view_is_and_why_a_descend_did_nothing() {
        use crate::remote::testing::{answer, cabin, live_city};
        use petritype::{PlaceId, TokenId};
        let (mut remote, handle) = live_city(3);
        let (depot, bus) = (PlaceId::new(0), TokenId::new(1));
        let line = |remote: &RemoteNet, mode, outer: Option<&str>| {
            status_line(
                &NetView::of_remote(remote),
                Some(Inners::Remote(remote)),
                RunMode::Idle,
                mode,
                None,
                outer.as_slice(),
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
                &[],
                None,
            )
        };
        // The last request sent is refused with `code`.
        let refuse = |handle: &ScriptedHandle, code: &str| {
            let (id, _, _) = handle.sent_requests().pop().expect("a request was sent");
            handle.take_sent();
            let error = json!({"code": code, "message": "the net runs a transition function"});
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
        // An event of the net, `enabled`, ends the words; a heartbeat would
        // not.
        handle.push(
            json!({"method": "enabled",
                   "params": {"transitions": {"Board Depot": {"enabling_degree": 0,
                                                              "waiting_for_free_token": false,
                                                              "firable": false, "waiting_for_thread": false}},
                              "marking_stamp": 3, "running": false, "running_stamp": 0}})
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

    /// A transition's tooltip gives its name and its state, then a line for
    /// each row its box has under the name, in the box's order, each
    /// starting with what the row shows, and none for a row it lacks; while
    /// the drawing follows the history, no state.
    #[test]
    fn the_tooltip_says_what_each_row_of_a_transitions_box_is() {
        use petritype::{Guard, Lent, NetBuilder, Priority, TakeArc};

        let mut b = NetBuilder::new();
        let orders = b.place::<u32>("Orders");
        let plates = b.place::<u32>("Plates");
        let cook = b
            .transition(
                "Cook",
                (TakeArc::new(orders).named("order"),),
                (plates.named("plate"),),
                |order: Lent<u32>| (*order,),
            )
            .auto_concurrency(3)
            .priority(5.0)
            .guard(Guard::function("hot", ("order",), |_: &u32| true))
            .id();
        let plate = b
            .transition(
                "Plate",
                (TakeArc::new(plates).named("plate"),),
                (),
                |_: Lent<u32>| {},
            )
            .auto_concurrency(2)
            .per_thread(10)
            .id();
        let serve = b
            .transition(
                "Serve",
                (TakeArc::new(orders).named("order"),),
                (),
                |_: Lent<u32>| {},
            )
            .priority(Priority::function("urgency", ("order",), |order: &u32| {
                f64::from(*order)
            }))
            .guard(Guard::function("paid", ("order",), |_: &u32| true))
            .id();
        let net = b.build().expect("the net builds");
        let view = NetView::of_local(&net);
        let tip = |id, state: Option<TransitionState>| {
            transition_tip(
                view.transition(id).as_ref(),
                state.map(|state| state_label(state).to_string()),
                None,
            )
        };
        assert_eq!(
            tip(cook, Some(TransitionState::Idle)),
            "Cook\nidle\n\
             x3: auto-concurrency, up to 3 firings reserved, in flight or between tries at once\n\
             priority 5: holds back transitions of lower priority in this net\n\
             [hot]: guard, which must pass for the transition to be enabled"
        );
        assert_eq!(
            tip(plate, Some(TransitionState::Running)),
            "Plate\nrunning\n\
             x2: auto-concurrency, up to 2 firings reserved, in flight or between tries at once\n\
             10 per thread: 10 of its calls share one of the run's threads"
        );
        assert_eq!(
            tip(serve, None),
            "Serve\n\
             priority urgency: holds back transitions of lower priority in this net\n\
             [paid]: guard, which must pass for the transition to be enabled",
            "following the history"
        );
        assert_eq!(
            transition_tip(
                view.transition(cook).as_ref(),
                Some(state_label(TransitionState::Failed).to_string()),
                Some(
                    "ran out of time (limit 0.05 s) or was cancelled; its function has not returned"
                ),
            ),
            "Cook\nfailed\n\
             ran out of time (limit 0.05 s) or was cancelled; its function has not returned\n\
             x3: auto-concurrency, up to 3 firings reserved, in flight or between tries at once\n\
             priority 5: holds back transitions of lower priority in this net\n\
             [hot]: guard, which must pass for the transition to be enabled",
            "under its state while its abandoned function has not returned"
        );
        let bare = transition_tip(None, Some("idle".to_string()), None);
        assert_eq!(bare, "\nidle", "a transition the net does not have");
    }

    /// Over a cell, the tooltip names the place of the nets it stands for
    /// and the place that holds them, as it names a port and its subnet
    /// place (DESIGN §3.16): in process and over the wire alike, on
    /// `trays`.
    #[test]
    fn the_tooltip_names_a_cell_and_the_place_that_holds_it() {
        let (net, remote) = crate::remote::testing::conformance_net("trays");
        let field = net.place_named("Field").expect("Field");
        let cell = ReachCellView {
            place: field,
            name: "Shots Out".to_string(),
        };
        let expected = "Shots Out\nin the nets Field's tokens hold";
        assert_eq!(cell_tip(&NetView::of_local(&net), &cell), expected);
        assert_eq!(cell_tip(&NetView::of_remote(&remote), &cell), expected);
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
            marking_stamp: 9,
            places: vec![
                ("Door".into(), 3),
                ("Seats".into(), 0),
                ("Doors Open".into(), 1),
            ],
            enabled: vec!["Sit".into()],
            encapsulated: true,
            exposed: false,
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
        bar_app_with(App::new(), remote, view_mode)
    }

    /// The same on `app`, which keeps the resources it was given.
    fn bar_app_with(mut app: App, remote: RemoteNet, view_mode: ViewMode) -> App {
        use crate::mirror::MirrorPlugin;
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

    /// Where the viewer opens no window of the operating system's, as in a
    /// page, the bar offers Panel and Descend and no Window.
    #[test]
    fn the_bar_offers_no_window_where_the_viewer_opens_none() {
        use crate::inner_views::OpensWindows;
        let (remote, _handle) = crate::remote::testing::live_city(3);
        let mut app = App::new();
        app.insert_resource(OpensWindows(false));
        let mut app = bar_app_with(app, remote, ViewMode::ReadOnly);
        let shown = buttons(&mut app);
        assert_eq!(
            shown,
            READ_ONLY_REMOTE[..READ_ONLY_REMOTE.len() - 1],
            "Panel and Descend, and no Window"
        );
        assert!(!shown.contains(&ControlButton::Window));
    }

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
    /// The text of the first `T`, as drawn: its own text, then its spans'
    /// in order.
    fn text_of<T: Component>(app: &mut App) -> Option<String> {
        drawn_text::<T>(app.world_mut())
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
                "fired: 0   state: 3   mode: idle   in flight: 0   filter: class in {\"Mammal\"}   \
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
        one_step_net_gated(&crate::gate::Gate::opened())
    }

    /// [`one_step_net`], `Go`'s transition function waiting at `gate`.
    fn one_step_net_gated(gate: &crate::gate::Gate) -> petritype::Net {
        use petritype::{Lent, NetBuilder, TakeArc};
        let going = gate.clone();
        let mut b = NetBuilder::new();
        let a = b.place::<u32>("A");
        let out = b.place::<u32>("B");
        b.seed(a, [1]);
        b.transition(
            "Go",
            (TakeArc::new(a).named("n"),),
            (out.named("out").passing_on("n"),),
            move |n: Lent<u32>| {
                going.wait();
                (n.pass_on(),)
            },
        );
        b.build().expect("the net builds")
    }

    /// The bar and the keyboard, headless: no window, no renderer.
    fn bar_app(view_mode: ViewMode) -> App {
        bar_app_on_net(one_step_net(), view_mode)
    }

    /// [`bar_app`] on `net`.
    fn bar_app_on_net(net: petritype::Net, view_mode: ViewMode) -> App {
        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::{Executor, Pace};
        use std::time::Duration;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(MirrorPlugin)
            .insert_resource(NetRes(net))
            .insert_resource(Executor::Blocking)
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
            .counts()
            .landed
    }

    /// A yard whose one ship's net has a firing in flight that the program
    /// launched through a scope (petritype's own test of the rule), its
    /// transition function held at a gate: `Unload`, which takes the ship,
    /// is enabled and cannot launch. The status line says what the net
    /// waits for in the library's words rather than reading as a net at
    /// rest, and Activate waits, awake, as the library's run waits for every
    /// firing in flight in its tree; once the function returns, the
    /// viewer's catch-up, which reaches the nets inside as a runner's wake
    /// does, lands the inner firing, the words go, Activate unloads the ship
    /// and then goes idle.
    #[test]
    fn activate_waits_for_a_firing_in_flight_inside_and_says_what_the_net_waits_for() {
        use crate::mirror::NetRes;
        use petritype::{Lent, Net, NetBuilder, ReadArc, Stepping, TakeArc};
        let gate = crate::gate::Gate::default();
        let looking = gate.clone();
        let mut inner = NetBuilder::new();
        let cargo = inner.place::<u32>("Cargo");
        let checks = inner.place::<()>("Checks");
        inner.port(cargo);
        inner.seed(cargo, [7]);
        inner.seed(checks, [()]);
        let inspect = inner
            .transition(
                "Inspect",
                (
                    TakeArc::new(checks).named("check"),
                    ReadArc::new(cargo).named("cargo"),
                ),
                (),
                move |_: Lent<()>, _: &u32| looking.wait(),
            )
            .id();
        let mut b = NetBuilder::new();
        b.exposed();
        let yard = b.place_nested::<Net>("Yard");
        let docked = b.place_nested::<Net>("Docked");
        b.seed(yard, [inner.build().expect("a ship")]);
        b.stepping(yard, Stepping::Passive);
        b.stepping(docked, Stepping::Passive);
        b.transition(
            "Unload",
            (TakeArc::new(yard).named("ship"),),
            (docked.named("docked").passing_on("ship"),),
            |ship: Lent<Net>| (ship.pass_on(),),
        );
        let mut app = bar_app_on_net(b.build().expect("a yard"), ViewMode::Interactive);
        fn net(app: &mut App) -> &mut petritype::Net {
            &mut app.world_mut().resource_mut::<NetRes>().into_inner().0
        }
        let carrier = net(&mut app).tokens(yard.id()).next().expect("the ship").0;
        // In flight until its function returns: the yard is passive, so no
        // choice of the viewer's launches anything in the ship.
        net(&mut app)
            .nested_scope(yard.id(), carrier, |nets| nets[0].1.fire(inspect))
            .expect("the ship")
            .expect("Inspect launches")
            .expect("named");
        let why = net(&mut app).waiting().expect("Unload waits for Inspect");

        *app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(
            (
                *app.world().resource::<RunMode>(),
                app.world().resource::<crate::run::ClockSleep>().0
            ),
            (RunMode::Activate, false),
            "Activate waits for Inspect, awake, as a run does"
        );
        assert_eq!(fired(&app), 0, "nothing launched");
        let line = text_of::<StatusText>(&mut app).expect("the status line");
        let ship = net(&mut app).nested(yard.id(), carrier).expect("the ship")[0]
            .1
            .id();
        assert!(
            line.starts_with(
                "waiting: Unload waits for a free token: token 0 at Yard, which it would take, \
                 carrying a net with firing 1 of Inspect in flight in Yard/#0/   fired: 0   "
            ),
            "{line}"
        );
        let words = crate::said::waiting(net(&mut app), &why);
        assert!(
            words.starts_with(&format!(
                "transition \"Unload\" waits for a free token: a firing of transition \
                 \"Inspect\" is in flight in the net with nested_id {ship}, which a token it \
                 would take at place \"Yard\" carries, until it lands"
            )),
            "{words}"
        );
        let petritype::Waiting::FreeToken(free) = &why else {
            panic!("Unload waits for a free token: {why:?}");
        };
        let holder = free.holder.as_ref().expect("Inspect holds the ship");
        assert_eq!(
            (free.name.as_str(), holder.name.as_str(), holder.state),
            ("Unload", "Inspect", petritype::HolderState::InFlight),
            "{why}"
        );

        gate.let_through(1);
        let unloaded = (0..500).any(|_| {
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(2));
            fired(&app) == 1
        });
        assert!(unloaded, "Inspect lands, and Activate unloads the ship");
        app.update();
        assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);
        assert!(net(&mut app).waiting().is_none(), "nothing waits");
        let line = text_of::<StatusText>(&mut app).expect("the status line");
        assert!(line.starts_with("fired: 1   "), "nothing waits: {line}");
    }

    /// 2027-01-15T08:00:00Z.
    fn nine() -> std::time::SystemTime {
        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000)
    }

    /// A net on a clock standing still at nine holding, in a passive place
    /// `Shelf`, a net that holds a till in its place `Tills`, a place a step
    /// enters: two levels inside, the till's `Charge`, inline, of two tries,
    /// has failed its first at nine and waits between tries, switched off, its
    /// net-time deadline a second on. What the net waits for, in the longest
    /// words.
    fn till_two_levels_inside() -> petritype::Net {
        use petritype::{Lent, Net, NetBuilder, Stepping, TakeArc, Timing};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;
        let mut till = NetBuilder::new();
        let orders = till.place::<u32>("Orders");
        let paid = till.place::<u32>("Paid");
        till.seed(orders, [1]);
        let declined = AtomicBool::new(false);
        let charge = till
            .transition(
                "Charge",
                (TakeArc::new(orders).named("order"),),
                (paid.named("paid"),),
                move |order: Lent<u32>| -> Result<(u32,), std::io::Error> {
                    if declined.swap(true, Ordering::SeqCst) {
                        Ok((*order,))
                    } else {
                        Err(std::io::Error::other("declined"))
                    }
                },
            )
            .inline()
            .tries(2)
            .wait_between_tries(Timing::after(Duration::from_secs(10)))
            .net_time_deadline(Timing::after(Duration::from_secs(1)))
            .id();
        let mut yard = NetBuilder::new();
        let tills = yard.place_nested::<Net>("Tills");
        yard.seed(tills, [till.build().expect("a till")]);
        let mut b = NetBuilder::new();
        b.clock(petritype::Clock::simulated(nine()));
        let shelf = b.place_nested::<Net>("Shelf");
        b.stepping(shelf, Stepping::Passive);
        b.seed(shelf, [yard.build().expect("a yard")]);
        let mut net = b.build().expect("a shop");
        let carried = net.tokens(shelf.id()).next().expect("the yard").0;
        net.nested_scope(shelf.id(), carried, |nets| {
            let yard = &mut *nets[0].1;
            let carried = yard.tokens(tills.id()).next().expect("the till").0;
            yard.nested_scope(tills.id(), carried, |nets| {
                let till = &mut *nets[0].1;
                let firing = till.fire(charge).expect("Charge fires").expect("named");
                assert!(firing.is_between_tries());
                till.switch_off(charge).expect("switched off");
            })
            .expect("the till's net");
        })
        .expect("the yard's net");
        net
    }

    /// The longest words of what a net waits for, of a switched-off firing
    /// between tries whose deadline is due, in a net two levels inside, are
    /// longer than the status line says ([`WAITING_CHARS`]); the line
    /// composed from the answer's fields says the instant, what is due and
    /// where whole, and the words go on its hover, whole too.
    #[test]
    fn the_status_line_says_a_long_wait_whole_from_its_fields() {
        let head = "waits for the clock: firing 1 of transition \"Charge\" waits between tries for \
                    its transition to be switched on, and reaches its net_time_deadline at \
                    2027-01-15T08:00:01.000Z";
        let net = till_two_levels_inside();
        let waiting = net.waiting().expect("the net waits");
        let petritype::Waiting::Clock(clock) = &waiting else {
            panic!("the clock: {waiting:?}");
        };
        assert_eq!(
            (
                clock.at,
                clock.what,
                clock.name.as_str(),
                clock.switched_off,
                clock.path.len()
            ),
            (
                nine() + std::time::Duration::from_secs(1),
                petritype::DueKind::Deadline(petritype::FiringId::new(1)),
                "Charge",
                true,
                2
            ),
            "{waiting}"
        );
        assert_eq!(
            clock.words,
            format!("{head}{IN_TILLS} (in the net of token 0 of place \"Shelf\")")
        );
        assert!(head.chars().count() > WAITING_CHARS, "longer than the cut");
        let words = clock.words.clone();
        let mut app = bar_app_on_net(net, ViewMode::Interactive);
        let line = text_of::<StatusText>(&mut app).expect("the status line");
        assert!(
            line.starts_with(
                "waiting: the clock: firing 1 of Charge reaches its net-time deadline at \
                 08:00:01, between tries and switched off (in Shelf/#0/ > Tills/#0/)   fired: 0   "
            ),
            "{line}"
        );
        let sentences = app
            .world_mut()
            .query::<&StatusSentences>()
            .single(app.world())
            .expect("one status line")
            .0
            .clone();
        assert_eq!(sentences, [format!("waiting: {words}")]);
    }

    /// The status line's spans, in order, each with its colour.
    fn status_spans(app: &mut App) -> Vec<(String, Color)> {
        let world = app.world_mut();
        let children: Vec<Entity> = world
            .query_filtered::<&Children, With<StatusText>>()
            .single(world)
            .map(|children| children.iter().collect())
            .unwrap_or_default();
        let mut spans = world.query::<(&TextSpan, &TextColor)>();
        children
            .into_iter()
            .filter_map(|child| spans.get(world, child).ok())
            .map(|(span, colour)| (span.0.clone(), colour.0))
            .collect()
    }

    /// The status line draws its words in pieces: a name from the net and
    /// a Petri net term each in the colour the one rule gives it
    /// ([`marked::colour`]), ordinary words in the bar's text colour, and
    /// in the other theme's colours once the theme changes. Over the line,
    /// at once, the tooltip says the library's own words of what the net
    /// waits for; over a line that composed nothing, it says nothing.
    #[test]
    fn the_status_line_marks_names_and_terms_and_its_hover_says_the_librarys_words() {
        use petritype::{Lent, TakeArc};
        let mut net = placed(false, |b| {
            let desk = b.place::<u32>("Desk");
            b.seed(desk, [1]);
            b.transition(
                "Hold",
                (TakeArc::new(desk).named("desk"),),
                (),
                |_: Lent<u32>| {},
            )
            .waits_for_launch();
        });
        let hold = net.transition_named("Hold").expect("Hold");
        net.fire(hold).expect("Hold fires").expect("reserved");
        let mut app = bar_app_on_net(net, ViewMode::Interactive);
        let theme = *app.world().resource::<Theme>();
        for theme in [theme, theme.toggled()] {
            *app.world_mut().resource_mut::<Theme>() = theme;
            app.update();
            let palette = theme.palette();
            let (plain, name, term) = (
                marked::colour(Mark::Plain, &palette),
                marked::colour(Mark::Name, &palette),
                marked::colour(Mark::Term, &palette),
            );
            assert!(
                name != plain && term != plain && name != term,
                "names and terms told apart from ordinary words, and from each other"
            );
            let spans = status_spans(&mut app);
            assert_eq!(
                spans[..6],
                [
                    ("waiting: ".to_string(), plain),
                    ("firing 1".to_string(), term),
                    (" of ".to_string(), plain),
                    ("Hold".to_string(), name),
                    (" waits for its ".to_string(), plain),
                    ("launch".to_string(), term),
                ],
                "{theme:?}"
            );
            assert!(
                spans[6].0.starts_with("   fired: 0   ") && spans[6].1 == plain,
                "the rest in ordinary words: {spans:?}"
            );
            assert_eq!(spans.len(), 7, "{spans:?}");
        }

        let mut window = Window::default();
        window.set_cursor_position(Some(Vec2::new(300.0, 20.0)));
        app.world_mut().spawn((window, PrimaryWindow));
        let over = |app: &mut App, interaction: Interaction| {
            let mut status = app
                .world_mut()
                .query_filtered::<&mut Interaction, With<StatusText>>();
            *status.single_mut(app.world_mut()).expect("the status line") = interaction;
            app.update();
            tip(app)
        };
        assert_eq!(
            over(&mut app, Interaction::Hovered).as_deref(),
            Some("waiting: firing 1 of transition \"Hold\" waits for a launch"),
            "at once"
        );
        assert_eq!(
            over(&mut app, Interaction::None),
            None,
            "moving off hides it"
        );

        let mut idle = bar_app_on_net(placed(false, |_| {}), ViewMode::Interactive);
        let mut window = Window::default();
        window.set_cursor_position(Some(Vec2::new(300.0, 20.0)));
        idle.world_mut().spawn((window, PrimaryWindow));
        assert_eq!(
            over(&mut idle, Interaction::Hovered),
            None,
            "nothing composed, nothing to say"
        );
    }

    /// A composed line longer than [`WAITING_CHARS`] is cut there, as long
    /// texts are ([`truncate`]), so that where it is, said last, goes
    /// first: a firing reserved of a transition with a long name, in a net
    /// inside. The words stay whole on the hover.
    #[test]
    fn a_long_composed_wait_is_cut_where_it_is_first() {
        use petritype::{Lent, TakeArc};
        let name = format!("Hold{}", "s".repeat(140));
        let mut net = placed(true, |b| {
            let desk = b.place::<u32>("Desk");
            b.seed(desk, [1]);
            b.transition(
                &name,
                (TakeArc::new(desk).named("desk"),),
                (),
                |_: Lent<u32>| {},
            )
            .waits_for_launch();
        });
        in_placed(&mut net, true, |net| {
            let hold = net.transition_named(&name).expect("Hold");
            net.fire(hold).expect("Hold fires").expect("reserved");
        });
        let whole = format!("firing 1 of {name} waits for its launch{IN_TILLS_LINE}");
        assert!(whole.chars().count() > WAITING_CHARS);
        let cut: String = whole.chars().take(WAITING_CHARS).collect();
        let words = format!("firing 1 of transition {name:?} waits for a launch{IN_TILLS}");
        says_it_waits(net, &truncate(&words, WAITING_CHARS), &format!("{cut}..."));
    }

    /// What a net in process waits for is worked out again once its clock
    /// passes the instant next due, so the status line never names an
    /// instant past: on a clock that moves, `Ping`, timed, in a subnet,
    /// comes due with nothing else changing, and the words go.
    #[test]
    fn the_status_line_says_what_a_net_waits_for_no_longer_once_it_comes_due() {
        use petritype::{Clock, Lent, ManualTime, NetBuilder, TakeArc, Timing};
        use std::time::Duration;
        let hand = ManualTime::new(nine());
        let mut desk = NetBuilder::new();
        let bell = desk.place::<u32>("Bell");
        desk.seed(bell, [1]);
        desk.transition(
            "Ping",
            (TakeArc::new(bell).named("bell"),),
            (),
            |_: Lent<u32>| {},
        )
        .inline()
        .timing(Timing::after(Duration::from_secs(10)));
        let mut b = NetBuilder::new();
        b.clock(Clock::simulated(nine()).rate(1.0).source(hand.clone()));
        b.subnet_place("Desk", desk.build().expect("a desk"));
        let mut app = bar_app_on_net(b.build().expect("a shop"), ViewMode::Interactive);
        let line = text_of::<StatusText>(&mut app).expect("the status line");
        assert!(
            line.starts_with(
                "waiting: the clock: Ping is due to fire at 08:00:10 (in Desk)   fired: 0   "
            ),
            "{line}"
        );
        hand.move_on(Duration::from_secs(10));
        app.update();
        let line = text_of::<StatusText>(&mut app).expect("the status line");
        assert!(line.starts_with("fired: 0   "), "Ping can launch: {line}");
    }

    /// Words are cut after [`WAITING_CHARS`] characters whatever they
    /// say, a quoted name included, and kept whole where they fit.
    #[test]
    fn waiting_words_are_cut_after_a_count_of_characters() {
        let long = format!(
            "firing 1 of transition \"In{}spect\" waits for a launch",
            "s".repeat(150)
        );
        let cut: String = long.chars().take(WAITING_CHARS).collect();
        assert_eq!(waiting_said(&long), format!("{cut}..."));
        let fits = "x".repeat(WAITING_CHARS);
        assert_eq!(waiting_said(&fits), fits);
    }

    /// Where a net [`placed`] inside holds what it declared, as the library
    /// says it: the token by its number.
    const IN_TILLS: &str = " (in the net of token 0 of place \"Tills\")";

    /// Where the status line says a net inside [`placed`] is.
    const IN_TILLS_LINE: &str = " (in Tills/#0/)";

    /// A net on a clock standing still at nine, `declare` declaring in it,
    /// or, `inside`, in the net of its one token in `Tills`, a place a step
    /// enters.
    fn placed(inside: bool, declare: impl FnOnce(&mut petritype::NetBuilder)) -> petritype::Net {
        use petritype::{Clock, Net, NetBuilder};
        let mut b = NetBuilder::new();
        b.clock(Clock::simulated(nine()));
        if inside {
            let mut held = NetBuilder::new();
            declare(&mut held);
            let tills = b.place_nested::<Net>("Tills");
            b.seed(tills, [held.build().expect("the net inside")]);
        } else {
            declare(&mut b);
        }
        b.build().expect("a net")
    }

    /// `act` on what a net [`placed`] declared: the net, or the net inside.
    fn in_placed<R>(
        net: &mut petritype::Net,
        inside: bool,
        act: impl FnOnce(&mut petritype::Net) -> R,
    ) -> R {
        if !inside {
            return act(net);
        }
        let tills = net.place_named("Tills").expect("Tills");
        let token = net.tokens(tills).next().expect("its token").0;
        net.nested_scope(tills, token, |nets| act(&mut *nets[0].1))
            .expect("the net inside")
    }

    /// What `net` waits for: in the library's words, each net named as the
    /// wire names it, `said`, cut where long, and whole on the status
    /// line's hover; on the line, composed from the answer's fields,
    /// `composed`, with the counts after it, where nothing of the net's own
    /// is in flight, as the line says it only then. The answer, for its
    /// fields.
    #[track_caller]
    fn says_it_waits(net: petritype::Net, said: &str, composed: &str) -> petritype::Waiting {
        let why = net.waiting().expect("the net waits");
        let words = crate::said::waiting(&net, &why);
        assert_eq!(
            waiting_said(&words),
            said,
            "the library's words, each net named as the wire names it: {why}"
        );
        let own_in_flight = !net.in_flight().is_empty();
        let mut app = bar_app_on_net(net, ViewMode::Interactive);
        let line = text_of::<StatusText>(&mut app).expect("the status line");
        let sentences = app
            .world_mut()
            .query::<&StatusSentences>()
            .single(app.world())
            .expect("one status line")
            .0
            .clone();
        if own_in_flight {
            assert!(!line.contains("waiting: "), "{line}");
            assert!(sentences.is_empty(), "{sentences:?}");
        } else {
            assert!(
                line.starts_with(&format!("waiting: {composed}   fired: 0   ")),
                "{line}"
            );
            assert_eq!(sentences, [format!("waiting: {words}")], "on the hover");
        }
        why
    }

    /// The instant `seconds` after nine, as the library writes it.
    fn nine_and(seconds: u64) -> String {
        format!("2027-01-15T08:00:{seconds:02}.000Z")
    }

    /// `Charge`, inline, takes the order in `Orders`, two tries `wait`
    /// seconds apart, its net-time deadline `deadline` seconds after its
    /// launch where given, its first call declining.
    fn till(b: &mut petritype::NetBuilder, wait: u64, deadline: Option<u64>) {
        use petritype::{Lent, TakeArc, Timing};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;
        let orders = b.place::<u32>("Orders");
        let paid = b.place::<u32>("Paid");
        b.seed(orders, [1]);
        let declined = AtomicBool::new(false);
        let mut charge = b.transition(
            "Charge",
            (TakeArc::new(orders).named("order"),),
            (paid.named("paid"),),
            move |order: Lent<u32>| -> Result<(u32,), std::io::Error> {
                if declined.swap(true, Ordering::SeqCst) {
                    Ok((*order,))
                } else {
                    Err(std::io::Error::other("declined"))
                }
            },
        );
        charge
            .inline()
            .tries(2)
            .wait_between_tries(Timing::after(Duration::from_secs(wait)));
        if let Some(deadline) = deadline {
            charge.net_time_deadline(Timing::after(Duration::from_secs(deadline)));
        }
    }

    /// `Charge` of a net [`placed`] fired once, its first try declined, and
    /// switched off where `off`.
    fn charge_once(net: &mut petritype::Net, inside: bool, off: bool) {
        in_placed(net, inside, |till| {
            let charge = till.transition_named("Charge").expect("Charge");
            let firing = till.fire(charge).expect("Charge fires").expect("named");
            assert!(firing.is_between_tries());
            if off {
                till.switch_off(charge).expect("switched off");
            }
        });
    }

    /// A firing reserved, in the net and in a net inside: the library's
    /// words, and the firing, its transition and where in the fields.
    #[test]
    fn the_status_line_says_a_net_waits_for_a_launch() {
        use petritype::{Lent, TakeArc};
        for inside in [false, true] {
            let mut net = placed(inside, |b| {
                let desk = b.place::<u32>("Desk");
                b.seed(desk, [1]);
                b.transition(
                    "Hold",
                    (TakeArc::new(desk).named("desk"),),
                    (),
                    |_: Lent<u32>| {},
                )
                .waits_for_launch();
            });
            in_placed(&mut net, inside, |net| {
                let hold = net.transition_named("Hold").expect("Hold");
                net.fire(hold).expect("Hold fires").expect("reserved");
            });
            let (at, line) = if inside {
                (IN_TILLS, IN_TILLS_LINE)
            } else {
                ("", "")
            };
            let said = format!("firing 1 of transition \"Hold\" waits for a launch{at}");
            let composed = format!("firing 1 of Hold waits for its launch{line}");
            let petritype::Waiting::Launch(launch) = says_it_waits(net, &said, &composed) else {
                panic!("a launch");
            };
            assert_eq!(
                (
                    launch.firing,
                    launch.name.as_str(),
                    launch.path.len(),
                    launch.clock
                ),
                (
                    petritype::FiringId::new(1),
                    "Hold",
                    usize::from(inside),
                    None
                )
            );
        }
    }

    /// Each thing due on the clock, in the net and in a net inside: the
    /// words, cut where long, and what is due and when in the fields.
    #[test]
    fn the_status_line_says_what_a_net_waits_for_on_the_clock() {
        use petritype::{ExternalState, Guard, Lent, NetBuilder, TakeArc, Timing};
        use std::time::Duration;
        fn ping(b: &mut NetBuilder) {
            let bell = b.place::<u32>("Bell");
            b.seed(bell, [1]);
            b.transition(
                "Ping",
                (TakeArc::new(bell).named("bell"),),
                (),
                |_: Lent<u32>| {},
            )
            .inline()
            .timing(Timing::after(Duration::from_secs(10)));
        }
        // `Look` takes the sky once it is clear, which it never is, asked
        // again every five seconds; `Slow`, due later, keeps the net
        // waiting for the clock.
        fn looking(b: &mut NetBuilder) {
            let sky = b.place::<u32>("Sky");
            b.seed(sky, [1]);
            b.transition(
                "Look",
                (TakeArc::new(sky).named("sky"),),
                (),
                |_: Lent<u32>| {},
            )
            .inline()
            .guard(Guard::function("clear", ("sky",), |_: &u32| false))
            .reads_external_state(ExternalState::new().recheck_every(Duration::from_secs(5)));
            let q = b.place::<u32>("Q");
            b.seed(q, [1]);
            b.transition("Slow", (TakeArc::new(q).named("q"),), (), |_: Lent<u32>| {})
                .inline()
                .timing(Timing::after(Duration::from_secs(20)));
        }
        let charge = |inside: bool, deadline: Option<u64>, off: bool| {
            let mut net = placed(inside, |b| till(b, 20, deadline));
            charge_once(&mut net, inside, off);
            net
        };
        let first = petritype::FiringId::new(1);
        let switched_off = format!(
            "waits for the clock: firing 1 of transition \"Charge\" waits between tries for its \
             transition to be switched on, and reaches its net_time_deadline at {}",
            nine_and(10)
        );
        assert!(switched_off.chars().count() > WAITING_CHARS);
        for inside in [false, true] {
            let (at, line) = if inside {
                (IN_TILLS, IN_TILLS_LINE)
            } else {
                ("", "")
            };
            let cases = [
                (
                    placed(inside, ping),
                    format!(
                        "waits for the clock: transition \"Ping\" is due to fire at {}",
                        nine_and(10)
                    ),
                    "the clock: Ping is due to fire at 08:00:10",
                    ("Ping", petritype::DueKind::Fire, 10, false),
                ),
                (
                    placed(inside, looking),
                    format!(
                        "waits for the clock: transition \"Look\" is due to be asked again at {}",
                        nine_and(5)
                    ),
                    "the clock: Look is due to be asked again at 08:00:05",
                    ("Look", petritype::DueKind::Recheck, 5, false),
                ),
                (
                    charge(inside, None, false),
                    format!(
                        "waits for the clock: the next try of firing 1 of transition \"Charge\" \
                         is due at {}",
                        nine_and(20)
                    ),
                    "the clock: the next try of firing 1 of Charge at 08:00:20",
                    ("Charge", petritype::DueKind::Try(first), 20, false),
                ),
                (
                    charge(inside, Some(10), false),
                    format!(
                        "waits for the clock: firing 1 of transition \"Charge\" reaches its \
                         net_time_deadline at {}",
                        nine_and(10)
                    ),
                    "the clock: firing 1 of Charge reaches its net-time deadline at 08:00:10",
                    ("Charge", petritype::DueKind::Deadline(first), 10, false),
                ),
                (
                    charge(inside, Some(10), true),
                    switched_off.clone(),
                    "the clock: firing 1 of Charge reaches its net-time deadline at 08:00:10, \
                     between tries and switched off",
                    ("Charge", petritype::DueKind::Deadline(first), 10, true),
                ),
            ];
            for (net, words, composed, (name, due, seconds, off)) in cases {
                let said = truncate(&format!("{words}{at}"), WAITING_CHARS);
                let composed = format!("{composed}{line}");
                let petritype::Waiting::Clock(clock) = says_it_waits(net, &said, &composed) else {
                    panic!("the clock: {said}");
                };
                assert_eq!(
                    (
                        clock.name.as_str(),
                        clock.what,
                        clock.at,
                        clock.switched_off,
                        clock.path.len()
                    ),
                    (
                        name,
                        due,
                        nine() + std::time::Duration::from_secs(seconds),
                        off,
                        usize::from(inside)
                    ),
                    "{said}"
                );
            }
        }
    }

    /// A firing between tries whose transition is switched off and which
    /// has no deadline waits for the switch, which no clock brings, in the
    /// net and in a net inside.
    #[test]
    fn the_status_line_says_a_net_waits_for_a_transition_to_be_switched_on() {
        for inside in [false, true] {
            let mut net = placed(inside, |b| till(b, 20, None));
            charge_once(&mut net, inside, true);
            let (at, line) = if inside {
                (IN_TILLS, IN_TILLS_LINE)
            } else {
                ("", "")
            };
            let petritype::Waiting::Switch(switch) = says_it_waits(
                net,
                &format!(
                    "firing 1 of transition \"Charge\" waits between tries for its transition \
                     to be switched on{at}"
                ),
                &format!("firing 1 of Charge, between tries, waits to be switched on{line}"),
            ) else {
                panic!("the switch");
            };
            assert_eq!(
                (switch.firing, switch.name.as_str(), switch.path.len()),
                (petritype::FiringId::new(1), "Charge", usize::from(inside))
            );
        }
    }

    /// A transition whose every token is read by a firing in flight, in the
    /// net and in a net inside: the words, cut where long, and the token,
    /// its use and the firing that reads it in the fields.
    #[test]
    fn the_status_line_says_a_net_waits_for_a_token_being_read() {
        use petritype::{Lent, ReadArc, TakeArc};
        let gate = crate::gate::Gate::default();
        let whole = "transition \"Change\" waits for a free token: firing 1 of transition \"Look\" \
                     reads a token it would take, until it lands, and a firing that takes a \
                     token needs it alone, and one being read is held, shared, until its firing \
                     lands. Fire it again once that firing has landed";
        for inside in [false, true] {
            let looking = gate.clone();
            let mut net = placed(inside, move |b| {
                let light = b.place::<u32>("Light");
                let looks = b.place::<()>("Looks");
                b.seed(light, [1]);
                b.seed(looks, [()]);
                b.transition(
                    "Look",
                    (
                        TakeArc::new(looks).named("look"),
                        ReadArc::new(light).named("light"),
                    ),
                    (),
                    move |_: Lent<()>, _: &u32| looking.wait(),
                );
                b.transition(
                    "Change",
                    (TakeArc::new(light).named("light"),),
                    (),
                    |_: Lent<u32>| {},
                );
            });
            in_placed(&mut net, inside, |net| {
                let look = net.transition_named("Look").expect("Look");
                net.fire(look).expect("Look launches").expect("named");
            });
            let (at, line) = if inside {
                (IN_TILLS, IN_TILLS_LINE)
            } else {
                ("", "")
            };
            let said = truncate(&format!("{whole}{at}"), WAITING_CHARS);
            let composed = format!(
                "Change waits for a free token: token 0 at Light, which it would take, read by \
                 firing 1 of Look{line}"
            );
            let petritype::Waiting::FreeToken(free) = says_it_waits(net, &said, &composed) else {
                panic!("a free token");
            };
            let holder = free.holder.expect("Look reads the light");
            assert_eq!(
                (
                    free.name.as_str(),
                    free.token.name.as_str(),
                    free.token_use,
                    holder.firing,
                    holder.name.as_str(),
                    holder.state
                ),
                (
                    "Change",
                    "Light",
                    petritype::TokenUse::Take,
                    petritype::FiringId::new(1),
                    "Look",
                    petritype::HolderState::Reads
                )
            );
        }
        gate.open();
    }

    /// A transition whose token carries a net with a firing in flight, in
    /// the net and in a net inside: the net is said as the wire names one
    /// no template built, by its nested id, and the words, two hundred
    /// characters and more, are cut; the token and the firing in flight
    /// are in the fields.
    #[test]
    fn the_status_line_says_a_net_waits_for_a_firing_in_a_tokens_net() {
        use petritype::{Lent, Net, NetBuilder, ReadArc, Stepping, TakeArc};
        let gate = crate::gate::Gate::default();
        for inside in [false, true] {
            let looking = gate.clone();
            let mut net = placed(inside, move |b| {
                let mut ship = NetBuilder::new();
                let cargo = ship.place::<u32>("Cargo");
                let checks = ship.place::<()>("Checks");
                ship.port(cargo);
                ship.seed(cargo, [7]);
                ship.seed(checks, [()]);
                ship.transition(
                    "Inspect",
                    (
                        TakeArc::new(checks).named("check"),
                        ReadArc::new(cargo).named("cargo"),
                    ),
                    (),
                    move |_: Lent<()>, _: &u32| looking.wait(),
                );
                let yard = b.place_nested::<Net>("Yard");
                let docked = b.place_nested::<Net>("Docked");
                b.seed(yard, [ship.build().expect("a ship")]);
                b.stepping(yard, Stepping::Passive);
                b.stepping(docked, Stepping::Passive);
                b.transition(
                    "Unload",
                    (TakeArc::new(yard).named("ship"),),
                    (docked.named("docked").passing_on("ship"),),
                    |ship: Lent<Net>| (ship.pass_on(),),
                );
            });
            let ship_net = in_placed(&mut net, inside, |yard| {
                let place = yard.place_named("Yard").expect("Yard");
                let ship = yard.tokens(place).next().expect("the ship").0;
                yard.nested_scope(place, ship, |nets| {
                    let ship = &mut *nets[0].1;
                    let inspect = ship.transition_named("Inspect").expect("Inspect");
                    ship.fire(inspect)
                        .expect("Inspect launches")
                        .expect("named");
                    ship.id()
                })
                .expect("the ship")
            });
            let at = if inside { IN_TILLS } else { "" };
            let whole = format!(
                "transition \"Unload\" waits for a free token: a firing of transition \"Inspect\" \
                 is in flight in the net with nested_id {ship_net}, which a token it would take \
                 at place \"Yard\" carries, until it lands, and every arc passes over a token \
                 whose net, at any depth, has a firing in flight, so that the firing lands in a \
                 net no firing of the net around it has. Fire it again once that firing has \
                 landed{at}"
            );
            let said = truncate(&whole, WAITING_CHARS);
            assert!(said.ends_with("..."), "{said}");
            let composed = if inside {
                "Unload waits for a free token: token 0 at Yard, which it would take, carrying a \
                 net with firing 1 of Inspect in flight in Tills/#0/ > Yard/#0/ (in Tills/#0/)"
            } else {
                "Unload waits for a free token: token 0 at Yard, which it would take, carrying a \
                 net with firing 1 of Inspect in flight in Yard/#0/"
            };
            let petritype::Waiting::FreeToken(free) = says_it_waits(net, &said, composed) else {
                panic!("a free token");
            };
            let holder = free.holder.expect("Inspect, in flight in the ship");
            assert_eq!(
                (
                    free.name.as_str(),
                    free.token.name.as_str(),
                    holder.name.as_str(),
                    holder.state
                ),
                (
                    "Unload",
                    "Yard",
                    "Inspect",
                    petritype::HolderState::InFlight
                )
            );
        }
        gate.open();
    }

    /// A net in a token a firing reads, held still while it is read, with
    /// something enabled, in the net and in a net inside: the token by its
    /// number and the reader by its firing, in the words and the fields.
    #[test]
    fn the_status_line_says_a_net_waits_for_a_net_held_still_while_it_is_read() {
        use petritype::{Lent, Net, NetBuilder, ReadArc, TakeArc};
        let gate = crate::gate::Gate::default();
        let whole = "a net of token 0 of place \"Shelf\" has something enabled and is held still: \
                     firing 1 of transition \"Inspect\" reads the token that carries it, until it \
                     lands";
        for inside in [false, true] {
            let looking = gate.clone();
            let mut net = placed(inside, move |b| {
                let mut kept = NetBuilder::new();
                let ticks = kept.place::<u32>("Ticks");
                kept.seed(ticks, [1]);
                kept.transition(
                    "Tick",
                    (TakeArc::new(ticks).named("tick"),),
                    (),
                    |_: Lent<u32>| {},
                )
                .inline();
                let shelf = b.place_nested::<Net>("Shelf");
                let looks = b.place::<()>("Looks");
                b.seed(shelf, [kept.build().expect("a net on the shelf")]);
                b.seed(looks, [()]);
                b.transition(
                    "Inspect",
                    (
                        TakeArc::new(looks).named("look"),
                        ReadArc::new(shelf).named("shelf"),
                    ),
                    (),
                    move |_: Lent<()>, _: &Net| looking.wait(),
                );
            });
            in_placed(&mut net, inside, |net| {
                let inspect = net.transition_named("Inspect").expect("Inspect");
                net.fire(inspect).expect("Inspect launches").expect("named");
            });
            let (at, line) = if inside {
                (IN_TILLS, IN_TILLS_LINE)
            } else {
                ("", "")
            };
            let said = truncate(&format!("{whole}{at}"), WAITING_CHARS);
            let composed = format!(
                "the net of token 0 at Shelf is held still with something enabled, read by \
                 firing 1 of Inspect{line}"
            );
            let petritype::Waiting::Held(held) = says_it_waits(net, &said, &composed) else {
                panic!("held still");
            };
            assert_eq!(
                (
                    held.token.as_ref().map(|token| token.name.as_str()),
                    held.holder.name.as_str(),
                    held.holder.state,
                    held.path.len()
                ),
                (
                    Some("Shelf"),
                    "Inspect",
                    petritype::HolderState::Reads,
                    usize::from(inside)
                )
            );
        }
        gate.open();
    }

    /// A launch of the net's choice is one call of the net, which chooses
    /// only what can launch now and launches it whole: a launch refused
    /// after the choice does not reach the viewer. While `Look`'s
    /// transition function runs it is drawn in flight
    /// and the light it reads stays in its place; Activate launches `Change`
    /// on the other light, and the status line says nothing of a launch.
    #[test]
    fn a_launch_is_the_nets_choice_launched_whole_beside_a_firing_that_reads() {
        use crate::gate::Gate;
        use crate::mirror::NetRes;
        use crate::view::{TokenView, TransitionState, TransitionView};
        use crate::viewer_log::ViewerLog;
        use petritype::{Lent, NetBuilder, ReadArc, TakeArc};
        let gate = Gate::default();
        let looking = gate.clone();
        let mut b = NetBuilder::new();
        let light = b.place::<u32>("Light");
        let looks = b.place::<()>("Looks");
        b.seed(light, [1, 2]);
        b.seed(looks, [()]);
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
            .id();
        b.transition(
            "Change",
            (TakeArc::new(light).named("light"),),
            (),
            |_: Lent<u32>| {},
        );
        let mut app = bar_app_on_net(b.build().expect("a lamp"), ViewMode::Interactive);
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .fire(look)
            .expect("Look launches")
            .expect("named");
        app.update();
        let mut transitions = app.world_mut().query::<&TransitionView>();
        let running: Vec<_> = transitions
            .iter(app.world())
            .filter(|view| view.state == TransitionState::Running)
            .map(|view| view.id)
            .collect();
        assert_eq!(running, [look], "Look is drawn in flight");
        let mut tokens = app.world_mut().query::<&TokenView>();
        let lit = tokens
            .iter(app.world())
            .filter(|token| token.place == light.id())
            .count();
        assert_eq!(lit, 2, "the light Look reads is drawn in its place");

        *app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
        app.world_mut()
            .run_system_once(crate::run::activate)
            .expect("Activate runs");
        assert_eq!(fired(&app), 1, "Change took the light no one reads");
        assert_eq!(
            app.world().resource::<ViewerLog>().refusal(),
            None,
            "nothing refused"
        );
        assert_eq!(*app.world().resource::<RunMode>(), RunMode::Activate);
        app.update();
        let line = text_of::<StatusText>(&mut app).expect("the status line");
        assert!(line.starts_with("fired: 1   "), "{line}");

        gate.open();
        update_until(&mut app, "Look lands", |app| {
            *app.world().resource::<RunMode>() == RunMode::Idle
        });
        assert_eq!(fired(&app), 3, "Look, then Change on the light it read");
    }

    /// A net of one transition, `Dry`, which takes the pot on `Rack` and
    /// puts it on `Shelf`; its transition function waits at `gate`, so that
    /// the test says when it returns, and counts its returns in `returned`,
    /// and its real-time limit is `limit`, counted in real time. Resettable.
    fn drying(
        limit: std::time::Duration,
        gate: &crate::gate::Gate,
        returned: &std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> petritype::Net {
        use petritype::{Lent, NetBuilder, TakeArc};
        use std::sync::Arc;
        use std::sync::atomic::Ordering;
        let (gate, returned) = (gate.clone(), Arc::clone(returned));
        let mut b = NetBuilder::new();
        b.resettable();
        let rack = b.place::<u32>("Rack");
        let shelf = b.place::<u32>("Shelf");
        b.seed(rack, [1]);
        b.transition(
            "Dry",
            (TakeArc::new(rack).named("pot"),),
            (shelf.named("pot").passing_on("pot"),),
            move |pot: Lent<u32>| {
                gate.wait();
                returned.fetch_add(1, Ordering::SeqCst);
                (pot.pass_on(),)
            },
        )
        .real_time_limit(limit);
        b.build().expect("the net builds")
    }

    /// Updates `app`, napping a millisecond between frames, until `done`
    /// holds; fails after [`PATIENCE`], which only a hang outlasts.
    fn update_until(app: &mut App, what: &str, mut done: impl FnMut(&mut App) -> bool) {
        let started = std::time::Instant::now();
        while !done(app) {
            assert!(started.elapsed() < PATIENCE, "{what} did not come");
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// The firings a net in process launched, landed and failed.
    fn counts_of(app: &App) -> petritype::Counts {
        app.world().resource::<crate::mirror::NetRes>().0.counts()
    }

    /// What a net in process lists as abandoned, through the reader.
    fn abandoned_of(app: &App) -> Vec<crate::reader::AbandonedFiring> {
        NetView::of_local(&app.world().resource::<crate::mirror::NetRes>().0).abandoned()
    }

    /// Every event the mirror has emitted, oldest first.
    #[derive(Resource, Default)]
    struct Seen(Vec<petritype::Event>);

    /// Keeps what the mirror emits in [`Seen`].
    fn record(mut events: MessageReader<crate::mirror::PetritypeEvent>, mut seen: ResMut<Seen>) {
        seen.0.extend(events.read().map(|event| event.0.clone()));
    }

    /// A step asked for and its frames taken: whatever it launched.
    fn step_once(app: &mut App) {
        app.world_mut().resource_mut::<Stepper>().request_fire();
        app.update();
        app.update();
    }

    /// Steps a firing of `Dry` that runs out of time, on a thread, as a net in
    /// process would: the net notices it at its next frame and fails it, drawn
    /// as any failure is, its pot back on the rack. Until its abandoned
    /// function returns, a step is refused and said on the status line, and
    /// nothing launches; once it returns, the net says so and a step launches
    /// again. The limit passes by the clock; the function returns when the
    /// test opens its gate, so nothing else depends on how long a frame
    /// takes. Run twice.
    #[test]
    fn a_firing_out_of_time_fails_and_no_step_launches_until_its_function_returns() {
        use crate::mirror::NetRes;
        use crate::run::Executor;
        use crate::view::{TransitionState, TransitionView};
        use crate::viewer_log::ViewerLog;
        use petritype::{Event, FailureKind};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;
        for round in 0..2 {
            let returned = Arc::new(AtomicUsize::new(0));
            let gate = crate::gate::Gate::default();
            let net = drying(Duration::from_millis(20), &gate, &returned);
            let dry = net.transition_named("Dry").expect("Dry");
            let rack = net.place_named("Rack").expect("Rack");
            let mut app = bar_app_on_net(net, ViewMode::Interactive);
            app.insert_resource(Executor::Threads);
            app.init_resource::<Seen>().add_systems(Update, record);

            app.world_mut().resource_mut::<Stepper>().request_fire();
            let mut drawn_failed = false;
            update_until(&mut app, "the time-out", |app| {
                let mut views = app.world_mut().query::<&TransitionView>();
                drawn_failed |= views
                    .iter(app.world())
                    .any(|view| view.id == dry && view.state == TransitionState::Failed);
                counts_of(app).failed == 1
            });
            assert_eq!(
                returned.load(Ordering::SeqCst),
                0,
                "round {round}: still drying"
            );
            // What the mirror emitted this frame is read the next.
            app.update();
            let seen = &app.world().resource::<Seen>().0;
            assert!(
                seen.iter().any(|event| matches!(
                    event,
                    Event::Failed { transition, kind: FailureKind::TimedOut, .. } if *transition == dry
                )),
                "round {round}: the failure is told as out of time: {seen:?}"
            );
            update_until(&mut app, "the failure drawn", |app| {
                let mut views = app.world_mut().query::<&TransitionView>();
                drawn_failed |= views
                    .iter(app.world())
                    .any(|view| view.id == dry && view.state == TransitionState::Failed);
                drawn_failed
            });
            assert_eq!(
                app.world().resource::<NetRes>().0.count(rack),
                1,
                "the pot is back"
            );
            let abandoned = abandoned_of(&app);
            assert_eq!(
                abandoned.len(),
                1,
                "round {round}: its function is abandoned"
            );
            assert_eq!(abandoned[0].transition, dry);

            step_once(&mut app);
            assert_eq!(
                counts_of(&app).launched,
                1,
                "round {round}: the step is refused"
            );
            let notes = app.world().resource::<ViewerLog>();
            assert_eq!(
                notes.refusal(),
                Some("nothing launches until the function of firing 1 of Dry returns"),
                "round {round}: the refusal is said"
            );
            let sentence = notes.refusal_said().and_then(|said| said.sentence.clone());
            assert!(
                sentence
                    .as_deref()
                    .is_some_and(|sentence| sentence.contains(
                        "has not returned, and neither its net, the nets around it nor the nets \
                     inside them launch anything until it returns: it was abandoned when its \
                     firing ran out of time"
                    )),
                "round {round}: in the library's words on the hover: {sentence:?}"
            );
            assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);

            // Let through, it returns, counted just before: the net notices
            // the return at a frame after it.
            gate.open();
            update_until(&mut app, "the function's return", |app| {
                returned.load(Ordering::SeqCst) == 1 && abandoned_of(app).is_empty()
            });
            app.update();
            let seen = &app.world().resource::<Seen>().0;
            assert!(
                seen.iter().any(|event| matches!(
                    event,
                    Event::FunctionReturned { transition, .. } if *transition == dry
                )),
                "round {round}: its return is told"
            );
            assert_eq!(counts_of(&app).landed, 0, "what it returned went nowhere");

            step_once(&mut app);
            assert_eq!(
                counts_of(&app).launched,
                2,
                "round {round}: a step launches again"
            );
        }
    }

    /// A reset builds a new net, and a function the old one abandoned
    /// still keeps it from launching until the function returns, when the
    /// test opens the gate it waits at; the new net's firing ids go on from
    /// the old one's.
    #[test]
    fn a_reset_keeps_the_refusal_while_an_abandoned_function_runs() {
        use crate::mirror::NetRes;
        use crate::reset::{NetFactory, ResetNet};
        use crate::run::Executor;
        use crate::viewer_log::ViewerLog;
        use petritype::FiringId;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;
        for round in 0..2 {
            let returned = Arc::new(AtomicUsize::new(0));
            let gate = crate::gate::Gate::default();
            let limit = Duration::from_millis(20);
            let mut app = bar_app_on_net(drying(limit, &gate, &returned), ViewMode::Interactive);
            app.insert_resource(Executor::Threads);
            let (builds, built) = (Arc::clone(&returned), gate.clone());
            app.insert_resource(NetFactory::new(move || {
                Ok::<_, petritype::BuildError>(drying(limit, &built, &builds))
            }));

            app.world_mut().resource_mut::<Stepper>().request_fire();
            update_until(&mut app, "the time-out", |app| counts_of(app).failed == 1);
            let before = app.world().resource::<NetRes>().0.id();
            app.world_mut().write_message(ResetNet);
            app.update();
            let net = &app.world().resource::<NetRes>().0;
            assert_ne!(net.id(), before, "round {round}: a new net");
            assert_eq!(net.next_firing_id(), FiringId::new(2), "its ids go on");
            assert_eq!(
                abandoned_of(&app).len(),
                1,
                "round {round}: it lists the function"
            );

            step_once(&mut app);
            assert_eq!(
                counts_of(&app).launched,
                0,
                "round {round}: the step is refused"
            );
            let note = app
                .world()
                .resource::<ViewerLog>()
                .refusal()
                .map(str::to_owned);
            assert_eq!(
                note.as_deref(),
                Some("nothing launches until the function of firing 1 of Dry returns"),
                "round {round}: the refusal is said"
            );

            gate.open();
            update_until(&mut app, "the function's return", |app| {
                returned.load(Ordering::SeqCst) == 1 && abandoned_of(app).is_empty()
            });
            step_once(&mut app);
            assert_eq!(
                counts_of(&app).launched,
                1,
                "round {round}: a step launches again"
            );
        }
    }

    /// Boxes packed by `Pack`, whose function is async and returns at once:
    /// two in `Boxes`, none in `Packed`.
    fn packing() -> petritype::Net {
        use petritype::{Loan, NetBuilder, TakeArc};
        let mut b = NetBuilder::new();
        let boxes = b.place::<u32>("Boxes");
        let packed = b.place::<u32>("Packed");
        b.seed(boxes, [1, 2]);
        b.transition_async(
            "Pack",
            (TakeArc::new(boxes).named("box"),),
            (packed.named("box").passing_on("box"),),
            |boxed: Loan<u32>| async move { (boxed.pass_on(),) },
        );
        b.build().expect("the net builds")
    }

    /// Under the blocking executor, the frame that launches an async
    /// function waits for it on Bevy's task pool, which runs it on threads
    /// of its own: Fire lands it within the frame.
    #[test]
    fn under_the_blocking_executor_an_async_function_lands_within_the_frame() {
        let mut app = bar_app_on_net(packing(), ViewMode::Interactive);
        click(&mut app, ControlButton::Fire);
        app.update();
        let counts = counts_of(&app);
        assert_eq!((counts.launched, counts.landed), (1, 1));
    }

    /// A launch of an async function that no executor takes, the program
    /// having taken the viewer's spawner off, and a wait that an executor
    /// of the calling thread would block for, as a browser's is, are
    /// refused, and the status line says so in the library's words: Repeat
    /// Fire and Activate stop, and a Fire and a Step launch nothing, the
    /// step refused wherever an async function is firable, so nothing is
    /// left in flight for the executor. Nothing hangs and nothing panics.
    #[test]
    fn a_launch_with_no_spawner_and_a_wait_that_would_block_are_refused_and_said() {
        use crate::mirror::NetRes;
        let mut app = bar_app_on_net(packing(), ViewMode::Interactive);
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .clear_spawner()
            .expect("the outermost net");
        for mode in [RunMode::RepeatFire, RunMode::Activate] {
            *app.world_mut().resource_mut::<RunMode>() = mode;
            app.update();
            app.update();
            assert_eq!(
                *app.world().resource::<RunMode>(),
                RunMode::Idle,
                "{mode:?}"
            );
            assert_eq!(counts_of(&app).launched, 0, "{mode:?}");
            let said = log_window::refusal_drawn(&mut app);
            assert_eq!(
                said, "Pack could not launch: no executor took its async transition function",
                "{mode:?}"
            );
            let sentence = app
                .world()
                .resource::<ViewerLog>()
                .refusal_said()
                .and_then(|said| said.sentence.clone())
                .unwrap_or_default();
            assert!(
                sentence.starts_with("transition \"Pack\" cannot launch: its function is async")
                    && sentence.contains("no spawner"),
                "{mode:?}: on the hover: {sentence}"
            );
        }

        // The program's executor of the calling thread, as a browser's is.
        let queue = crate::gate::TaskQueue::default();
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .set_spawner(queue.spawner())
            .expect("the outermost net");
        click(&mut app, ControlButton::Fire);
        app.update();
        assert_eq!(counts_of(&app).launched, 0, "refused before it launches");
        let said = log_window::refusal_drawn(&mut app);
        assert!(
            said.starts_with("a wait for a firing of Pack would block"),
            "{said}"
        );
        click(&mut app, ControlButton::Step);
        app.update();
        assert_eq!(counts_of(&app).launched, 0, "refused before it launches");
        assert!(
            app.world().resource::<NetRes>().0.in_flight().is_empty(),
            "nothing in flight"
        );
        let said = log_window::refusal_drawn(&mut app);
        assert!(
            said.starts_with("a wait for a firing of Pack would block"),
            "{said}"
        );
        assert_eq!(queue.run(), 0, "nothing handed to the executor");
    }

    /// Activate fires the net's choice, `Label`, whose function runs on a
    /// thread, and launches a step beside it. Under the blocking executor,
    /// on a net handed over with an executor of the calling thread, that
    /// step is refused before it launches anything, `Pack`'s async function
    /// being firable: the status line says so, Activate stops, and nothing
    /// is left in flight.
    #[test]
    fn activates_step_is_refused_before_it_launches_where_an_async_function_is_firable() {
        use crate::mirror::NetRes;
        use petritype::{Lent, Loan, NetBuilder, TakeArc};
        let mut b = NetBuilder::new();
        let boxes = b.place::<u32>("Boxes");
        let labelled = b.place::<u32>("Labelled");
        let packed = b.place::<u32>("Packed");
        b.seed(boxes, [1, 2]);
        b.transition(
            "Label",
            (TakeArc::new(boxes).named("box"),),
            (labelled.named("box"),),
            |boxed: Lent<u32>| (*boxed,),
        );
        b.transition_async(
            "Pack",
            (TakeArc::new(boxes).named("box"),),
            (packed.named("box").passing_on("box"),),
            |boxed: Loan<u32>| async move { (boxed.pass_on(),) },
        );
        let mut net = b.build().expect("the net builds");
        let queue = crate::gate::TaskQueue::default();
        net.set_spawner(queue.spawner()).expect("the outermost net");
        let mut app = bar_app_on_net(net, ViewMode::Interactive);
        *app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
        app.update();
        assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);
        let counts = counts_of(&app);
        assert_eq!(
            (counts.launched, counts.landed),
            (1, 1),
            "Label alone, landed within the frame"
        );
        assert!(
            app.world().resource::<NetRes>().0.in_flight().is_empty(),
            "nothing in flight"
        );
        assert_eq!(queue.run(), 0, "nothing handed to the executor");
        let said = log_window::refusal_drawn(&mut app);
        assert!(
            said.starts_with("a wait for a firing of Pack would block"),
            "{said}"
        );
    }

    /// A remote runtime's refusals of an async function, `no_spawner` and
    /// `wait_would_block`, are said on the status line in the net's words,
    /// as every refusal is, and stop Repeat Fire.
    #[test]
    fn a_remote_no_spawner_or_wait_would_block_is_said_and_stops_repeat_fire() {
        use crate::remote::testing::live_city;
        use serde_json::json;
        for (code, message) in [
            (
                "no_spawner",
                "transition \"Board Depot\" cannot launch: its function is async, and its tree \
                 has no spawner to hand its task to",
            ),
            (
                "wait_would_block",
                "a wait for a firing of transition \"Board Depot\" would block: its function is \
                 async, and its executor runs tasks only on the calling thread",
            ),
        ] {
            let (remote, handle) = live_city(3);
            let mut app = bar_app_on(remote, ViewMode::Interactive);
            handle.take_sent();
            *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatFire;
            app.update();
            let (id, method, _) = handle.sent_requests().pop().expect("a request was sent");
            assert_eq!(method, "fire", "{code}");
            handle.take_sent();
            handle.push(json!({"id": id, "error": {"code": code, "message": message}}).to_string());
            app.update();
            app.update();
            assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle, "{code}");
            assert_eq!(log_window::refusal_drawn(&mut app), message, "{code}");
        }
    }

    /// A key that failed as an answer's change was made is said from the
    /// answer's fields, each name in the names' colour, where its net is
    /// after it, and the runner's words on the hover; an answer whose code
    /// has no fields is said in the runner's words.
    #[test]
    fn a_failed_key_is_said_from_the_answers_fields_with_its_words_on_the_hover() {
        use crate::remote::testing::{cabin_path, live_city};
        use serde_json::json;
        let words = "KeyRefused: the key \"aboard\" of token 3 in place \"Door\" cannot be read";
        for (inside, line) in [
            (json!({}), "key aboard of token 3 at Door failed"),
            (
                json!({"path": cabin_path(), "nested_id": "7"}),
                "key aboard of token 3 at Door failed (in Depot/#1/cabin)",
            ),
            (
                json!({"nested_id": "7"}),
                "key aboard of token 3 at Door failed (in the net with nested_id 7)",
            ),
        ] {
            let (remote, handle) = live_city(3);
            let mut app = bar_app_on(remote, ViewMode::Interactive);
            handle.take_sent();
            app.world_mut().resource_mut::<Stepper>().request_fire();
            app.update();
            let (id, _) = sent(&handle, "fire").expect("sent");
            let mut data = json!({"key": "aboard", "place": "Door", "token": "3"});
            for (name, value) in inside.as_object().expect("an object") {
                data[name] = value.clone();
            }
            let error = json!({"code": "key_failed", "message": words, "data": data});
            handle.push(json!({"id": id, "error": error}).to_string());
            app.update();
            app.update();
            assert_eq!(log_window::refusal_drawn(&mut app), line);
            let mut sentences = app.world_mut().query::<&log_window::RefusalSentence>();
            let sentence = sentences
                .single(app.world())
                .expect("the line")
                .0
                .as_deref();
            assert_eq!(sentence, Some(words));
            let palette = Theme::default().palette();
            let name = marked::colour(Mark::Name, &palette);
            let mut spans = app.world_mut().query::<(&TextSpan, &TextColor)>();
            for named in ["aboard", "Door"] {
                assert!(
                    spans
                        .iter(app.world())
                        .any(|(span, colour)| span.0 == named && colour.0 == name),
                    "{named}"
                );
            }
        }
    }

    /// [`drying`], its transition function running until `gate` opens
    /// rather than for a set time, so that a test says when it returns, on
    /// a simulated clock that stands still, so that the time it says since
    /// a launch is always `0.0 s` however busy the machine. Its real-time
    /// limit is counted in real time all the same.
    fn held_drying(
        limit: std::time::Duration,
        gate: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> petritype::Net {
        held_drying_with(limit, gate, |_| {})
    }

    /// [`held_drying`], `Dry` set further by `set`.
    fn held_drying_with(
        limit: std::time::Duration,
        gate: &std::sync::Arc<std::sync::atomic::AtomicBool>,
        set: impl FnOnce(&mut petritype::TransitionBuilder<'_>),
    ) -> petritype::Net {
        use petritype::{Clock, Lent, NetBuilder, TakeArc};
        use std::sync::atomic::Ordering;
        let gate = std::sync::Arc::clone(gate);
        let mut b = NetBuilder::new();
        b.resettable();
        b.clock(Clock::simulated(
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000),
        ));
        let rack = b.place::<u32>("Rack");
        let shelf = b.place::<u32>("Shelf");
        b.seed(rack, [1]);
        let mut dry = b.transition(
            "Dry",
            (TakeArc::new(rack).named("pot"),),
            (shelf.named("pot").passing_on("pot"),),
            move |pot: Lent<u32>| {
                while !gate.load(Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                (pot.pass_on(),)
            },
        );
        dry.real_time_limit(limit);
        set(&mut dry);
        b.build().expect("the net builds")
    }

    /// Beside an abandoned function whose transition a failure switched off,
    /// which a run waits for, Activate is lit, says nothing of a refusal and
    /// turns on and stays on until the function has returned, when it finds
    /// nothing to fire; Fire, Step and Repeat Fire stay dim and start
    /// nothing. The status line says the function has not returned all the
    /// while.
    #[test]
    fn activate_is_lit_beside_an_abandoned_function_a_run_waits_for() {
        use crate::run::Executor;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        let gate = Arc::new(AtomicBool::new(false));
        let net = held_drying_with(millis(20), &gate, |dry| {
            dry.switched_off_when_failed(true);
        });
        let mut app = bar_app_on_net(net, ViewMode::Interactive);
        app.insert_resource(Executor::Threads);
        let mut window = Window::default();
        window.set_cursor_position(Some(Vec2::new(100.0, 20.0)));
        app.world_mut().spawn((window, PrimaryWindow));
        app.world_mut().resource_mut::<Stepper>().request_fire();
        update_until(&mut app, "the time-out", |app| counts_of(app).failed == 1);
        app.update();
        let dim = Theme::default().palette().button_idle.with_alpha(DIM);
        for button in [
            ControlButton::Fire,
            ControlButton::Step,
            ControlButton::RepeatFire,
        ] {
            assert_eq!(colour_of(&mut app, button), dim, "{button:?}");
            click(&mut app, button);
            assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);
        }
        assert_ne!(colour_of(&mut app, ControlButton::Activate), dim, "lit");
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(millis(100)));
        rest_on(&mut app, Some(ControlButton::Activate), 5);
        assert_eq!(tip(&mut app), None, "nothing to say of it");
        rest_on(&mut app, None, 1);
        click(&mut app, ControlButton::Activate);
        for _ in 0..5 {
            app.update();
            assert_eq!(*app.world().resource::<RunMode>(), RunMode::Activate);
            assert!(first_said(&mut app).starts_with("launches refused: Dry ran out of time"));
        }
        gate.store(true, Ordering::SeqCst);
        update_until(&mut app, "the function's return", |app| {
            *app.world().resource::<RunMode>() == RunMode::Idle
        });
        assert!(abandoned_of(&app).is_empty(), "returned");
    }

    /// A refusal's line stands while the view alone is changed, and goes at
    /// the next press, by key or button, of a control that drives the net,
    /// whatever comes of it; the status line keeps its usual text.
    #[test]
    fn a_refusals_line_stands_until_the_next_press_that_drives_the_net() {
        let refused = "Change: Change is not enabled";
        let mut app = bar_app(ViewMode::Interactive);
        app.insert_resource(crate::reset::NetFactory::new(|| {
            Err::<petritype::Net, _>("no factory here".to_string())
        }));
        let tell = |app: &mut App| {
            app.world_mut()
                .resource_mut::<ViewerLog>()
                .refuse(refused.to_string());
            app.update();
        };
        tell(&mut app);
        for key in [
            KeyCode::KeyT,
            KeyCode::KeyI,
            KeyCode::KeyM,
            KeyCode::KeyG,
            KeyCode::Minus,
        ] {
            press(&mut app, key);
            assert_eq!(log_window::refusal_drawn(&mut app), refused, "{key:?}");
        }
        assert!(first_said(&mut app).starts_with("fired: "));
        for key in [
            KeyCode::ArrowRight,
            KeyCode::KeyS,
            KeyCode::Space,
            KeyCode::KeyR,
        ] {
            tell(&mut app);
            press(&mut app, key);
            assert_eq!(log_window::refusal_drawn(&mut app), "", "{key:?}");
        }
        for button in [ControlButton::Fire, ControlButton::Activate] {
            tell(&mut app);
            let mut buttons = app
                .world_mut()
                .query::<(&ControlButton, &mut Interaction)>();
            for (each, mut interaction) in buttons.iter_mut(app.world_mut()) {
                if *each == button {
                    *interaction = Interaction::Pressed;
                }
            }
            app.update();
            assert_eq!(log_window::refusal_drawn(&mut app), "", "{button:?}");
        }
    }

    /// What the status line says first, up to its first gap.
    fn first_said(app: &mut App) -> String {
        let line = text_of::<StatusText>(app).expect("the status line");
        line.split("   ").next().unwrap_or_default().to_string()
    }

    /// While a function the engine abandoned has not returned, a press of the
    /// dim Fire, Repeat Fire or Activate, or of Fire's key, starts nothing the
    /// net would refuse: no launch is tried, so no refusal is noted, and no
    /// mode turns on; a mode already on still turns off.
    #[test]
    fn a_dim_launch_button_starts_nothing_while_an_abandoned_function_runs() {
        use crate::run::Executor;
        use crate::viewer_log::ViewerLog;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        let gate = Arc::new(AtomicBool::new(false));
        let mut app = bar_app_on_net(held_drying(millis(20), &gate), ViewMode::Interactive);
        app.insert_resource(Executor::Threads);
        app.world_mut().resource_mut::<Stepper>().request_fire();
        update_until(&mut app, "the time-out", |app| counts_of(app).failed == 1);
        app.update();
        assert!(app.world().resource::<Abandoned>().refusing());
        let noted = |app: &App| {
            app.world()
                .resource::<ViewerLog>()
                .refusal()
                .map(str::to_string)
        };
        assert_eq!(noted(&app), None);

        for button in [
            ControlButton::Fire,
            ControlButton::RepeatFire,
            ControlButton::Activate,
        ] {
            click(&mut app, button);
            app.update();
            assert_eq!(
                *app.world().resource::<RunMode>(),
                RunMode::Idle,
                "{button:?}"
            );
            assert_eq!(noted(&app), None, "{button:?}: no step tried");
        }
        press(&mut app, KeyCode::ArrowRight);
        app.update();
        assert_eq!(noted(&app), None, "Right: no step tried");
        assert_eq!(counts_of(&app).launched, 1, "nothing launched since");

        *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatFire;
        click(&mut app, ControlButton::RepeatFire);
        assert_eq!(
            *app.world().resource::<RunMode>(),
            RunMode::Idle,
            "turned off"
        );
        gate.store(true, Ordering::SeqCst);
    }

    /// A try on a thread that runs out of time with a try left, and whose
    /// wait between tries then answers no instant, fails its firing as a
    /// function the net is given that failed, and leaves its function
    /// abandoned as timed out, which is why it was let go: the status line
    /// says it ran out of time.
    #[test]
    fn a_function_out_of_time_whose_wait_then_fails_is_said_to_have_run_out_of_time() {
        use crate::run::Executor;
        use petritype::{Event, FailureKind, Timing};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::SystemTime;
        let gate = Arc::new(AtomicBool::new(false));
        let net = held_drying_with(millis(20), &gate, |dry| {
            dry.tries(2).wait_between_tries(Timing::wait_function(
                "never",
                (),
                |_: SystemTime, _: u32| None,
            ));
        });
        let mut app = bar_app_on_net(net, ViewMode::Interactive);
        app.insert_resource(Executor::Threads);
        app.init_resource::<Seen>().add_systems(Update, record);
        app.world_mut().resource_mut::<Stepper>().request_fire();
        update_until(&mut app, "the failure", |app| counts_of(app).failed == 1);
        // What the mirror emitted this frame is read the next.
        app.update();
        let seen = &app.world().resource::<Seen>().0;
        assert!(
            seen.iter().any(|event| matches!(
                event,
                Event::Failed {
                    kind: FailureKind::NetFunction,
                    abandoned: true,
                    ..
                }
            )),
            "the firing fails as the function the net is given: {seen:?}"
        );
        let abandoned = abandoned_of(&app);
        assert_eq!(abandoned.len(), 1, "its function has not returned");
        assert_eq!(abandoned[0].kind, Some(FailureKind::TimedOut));
        assert_eq!(
            first_said(&mut app),
            "launches refused: Dry ran out of time (limit 0.02 s), and its function has not \
             returned, 0.0 s"
        );
        gate.store(true, Ordering::SeqCst);
        update_until(&mut app, "the function's return", |app| {
            abandoned_of(app).is_empty()
        });
    }

    /// `Dry`'s real-time limit in [`cracking`], on real time moved by hand.
    const DRY_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

    /// The most a test waits to hear that a function began or returned.
    const PATIENCE: std::time::Duration = std::time::Duration::from_secs(20);

    /// What the status line and the log say of a cracked pot's abandoned
    /// function, the first firing of `Dry`.
    const CRACKED: &str = "firing 1 of Dry: its abandoned function failed as it ended: \
                           panicked: Cracked bowl broke as it cooled";

    /// `pot` on `Rack`, and `Dry`, which passes it on to `Shelf` on a
    /// thread of its own, with a real-time limit of [`DRY_LIMIT`] on real
    /// time read from `hand`, which the test moves. Its function says it has
    /// begun on `begun`, waits at `gate`, then returns, or, for a pot whose
    /// name begins with "Cracked", panics, as the workshop's `Dry` does.
    fn cracking(
        pot: &str,
        hand: &petritype::ManualTime,
        gate: &crate::gate::Gate,
        begun: std::sync::mpsc::Sender<()>,
    ) -> petritype::Net {
        use petritype::{Clock, Lent, NetBuilder, TakeArc};
        let gate = gate.clone();
        let mut b = NetBuilder::new();
        b.clock(Clock::real().source(hand.clone()));
        let rack = b.place::<String>("Rack");
        let shelf = b.place::<String>("Shelf");
        b.seed(rack, [pot.to_string()]);
        b.transition(
            "Dry",
            (TakeArc::new(rack).named("pot"),),
            (shelf.named("pot").passing_on("pot"),),
            move |pot: Lent<String>| {
                let _ = begun.send(());
                gate.wait();
                if pot.starts_with("Cracked") {
                    panic!("{} broke as it cooled", *pot);
                }
                (pot.pass_on(),)
            },
        )
        .real_time_limit(DRY_LIMIT);
        b.build().expect("the net builds")
    }

    /// Runs the app's frames on the test's own thread, so that the log the
    /// test captures there hears every system.
    fn on_one_thread(app: &mut App) {
        app.edit_schedule(Update, |schedule| {
            schedule.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
        });
    }

    /// One frame of `app`, and what it logged.
    fn logged_frame(app: &mut App) -> String {
        use bevy::log::{tracing, tracing_subscriber};
        use std::sync::{Arc, Mutex};
        #[derive(Clone, Default)]
        struct Logged(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Logged {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().expect("the log").extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let logged = Logged::default();
        let writer = logged.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, || app.update());
        String::from_utf8(logged.0.lock().expect("the log").clone()).expect("text")
    }

    /// What the viewer says once an abandoned `Dry` returned, `log` that
    /// frame's: a cracked pot's function, `cracked`, failed as it ended, a
    /// fault, warned of in the log and said first on the status line, before
    /// its return; a pot that dried well is said only to have returned.
    #[track_caller]
    fn assert_return_said(app: &mut App, log: &str, cracked: bool, source: &str) {
        assert!(
            !app.world().resource::<Abandoned>().refusing(),
            "{source}: it returned"
        );
        let line = text_of::<StatusText>(app).expect("the status line");
        let mut said = line.split("   ");
        if cracked {
            assert!(
                log.lines()
                    .any(|line| line.contains("WARN") && line.contains(CRACKED)),
                "{source}: warned of in the log: {log}"
            );
            assert_eq!(said.next(), Some(CRACKED), "{source}: {line}");
        } else {
            assert!(
                !log.contains("its abandoned function failed"),
                "{source}: no fault: {log}"
            );
        }
        let returned = said.next().unwrap_or_default();
        assert!(
            returned.starts_with("Dry's function returned after ")
                && returned.ends_with(": the net launches again"),
            "{source}: {line}"
        );
    }

    /// In process: `Dry`'s function runs out of its real-time limit and is
    /// abandoned. A cracked pot's then panics as it ends, which the net
    /// tells with its return (`FunctionReturned`'s `error`): a fault,
    /// warned of in the log and said on the status line with its firing,
    /// its transition and its error, before the return is. A pot that
    /// dries well returns with no error, and only its return is said, as
    /// before. Real time is moved by hand, and the function's start and its
    /// return are heard, never waited for by time.
    #[test]
    fn in_process_an_abandoned_function_that_fails_as_it_ends_is_said_as_a_fault() {
        use crate::mirror::NetRes;
        use crate::run::Executor;
        use std::sync::mpsc;
        for (pot, cracked) in [("Bowl", false), ("Cracked bowl", true)] {
            let hand = petritype::ManualTime::new(
                std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000),
            );
            let gate = crate::gate::Gate::default();
            let (began, begun) = mpsc::channel();
            let mut net = cracking(pot, &hand, &gate, began);
            let (returned, heard) = mpsc::channel();
            net.wake_on_return(move || {
                let _ = returned.send(());
            });
            let dry = net.transition_named("Dry").expect("Dry");
            let mut app = bar_app_on_net(net, ViewMode::Interactive);
            app.insert_resource(Executor::Threads);
            on_one_thread(&mut app);
            app.world_mut()
                .resource_mut::<NetRes>()
                .0
                .fire(dry)
                .expect("Dry fires")
                .expect("named");
            begun.recv_timeout(PATIENCE).expect("its function begins");
            hand.move_on(DRY_LIMIT + std::time::Duration::from_secs(1));
            app.update();
            assert!(
                app.world().resource::<Abandoned>().refusing(),
                "{pot}: abandoned"
            );
            gate.open();
            heard.recv_timeout(PATIENCE).expect("its function returns");
            let log = logged_frame(&mut app);
            assert_return_said(&mut app, &log, cracked, pot);
        }
    }

    /// On the Rust runner's state machine: the same, the runner told the
    /// limit by a tick and the return as its loop is woken, and the fault
    /// read from `function_returned`'s `error`.
    #[test]
    fn on_the_runner_an_abandoned_function_that_fails_as_it_ends_is_said_as_a_fault() {
        use crate::remote::testing::SharedRunner;
        use petritype_runner::{Input, NetEntry};
        use serde_json::json;
        use std::sync::mpsc;
        for (pot, cracked) in [("Bowl", false), ("Cracked bowl", true)] {
            let hand = petritype::ManualTime::new(
                std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000),
            );
            let gate = crate::gate::Gate::default();
            let (began, begun) = mpsc::channel();
            let entry = {
                let (hand, gate) = (hand.clone(), gate.clone());
                NetEntry::new("drying", move |_: &petritype_runner::Params| {
                    Ok(cracking(pot, &hand, &gate, began.clone()))
                })
            };
            let (runner, heard) = SharedRunner::carrying(vec![entry]);
            let remote = RemoteNet::connect(runner.clone(), Some("drying"), json!({}));
            let mut app = bar_app_on(remote, ViewMode::Interactive);
            on_one_thread(&mut app);
            for _ in 0..3 {
                app.update();
            }
            assert!(app.world().resource::<RemoteNet>().is_live());
            app.world_mut()
                .resource_mut::<RemoteNet>()
                .request("fire", json!({"transition": "Dry"}))
                .expect("sent");
            begun.recv_timeout(PATIENCE).expect("its function begins");
            hand.move_on(DRY_LIMIT + std::time::Duration::from_secs(1));
            runner.feed(Input::Tick);
            app.update();
            assert!(
                app.world().resource::<Abandoned>().refusing(),
                "{pot}: abandoned"
            );
            gate.open();
            heard.recv_timeout(PATIENCE).expect("its function returns");
            runner.feed(Input::Returned);
            let log = logged_frame(&mut app);
            assert_return_said(&mut app, &log, cracked, pot);
        }
    }

    /// A `function_returned` with an `error` among the lines the first
    /// frame reads, as when a relay's stream is joined just as a function
    /// returns, is told too: the first frame says it, before the next frame
    /// forgets what the last one read.
    #[test]
    fn a_late_error_the_first_frame_reads_is_said() {
        use crate::remote::testing::live_city;
        use serde_json::json;
        let (remote, handle) = live_city(1);
        handle.push(
            json!({"method": "function_returned", "params": {
                "firing": 2, "transition": "Board Depot", "error": "panicked: the door jammed",
                "marking_stamp": 4, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        let mut app = bar_app_on(remote, ViewMode::Interactive);
        let said = "firing 2 of Board Depot: its abandoned function failed as it ended: \
                    panicked: the door jammed";
        assert_eq!(app.world().resource::<Abandoned>().late_note(), Some(said));
        assert_eq!(first_said(&mut app), said);
    }

    /// A firing that fails twice is told whole: `Charge`'s try is declined,
    /// and its wait between tries then answers no instant, so the firing
    /// fails with the wait's error and the try's after it, past a `;`. The
    /// log, where Repeat Fire says why it stopped, and the inspector's last
    /// failure each carry both, in process, where the failure is the
    /// library's `FiringFailed` with its `later`.
    #[test]
    fn a_firing_that_fails_twice_is_told_whole_in_the_log_and_the_inspector() {
        use crate::selection::FiringStats;
        let net = charging(false);
        let charge = net.transition_named("Charge").expect("Charge");
        let mut app = bar_app_on_net(net, ViewMode::Interactive);
        on_one_thread(&mut app);
        let both = CHARGED_TWICE;
        *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatFire;
        let mut log = String::new();
        for _ in 0..10 {
            log.push_str(&logged_frame(&mut app));
            if *app.world().resource::<RunMode>() == RunMode::Idle {
                break;
            }
        }
        assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);
        assert_eq!(
            app.world().resource::<FiringStats>().last_failure(charge),
            Some(both),
            "the inspector's last failure"
        );
        assert!(
            log.lines()
                .any(|line| line.contains("Repeat Fire stopped: ")
                    && line.ends_with(&format!(" failed: {both}"))),
            "{log}"
        );
    }

    /// How `Charge`'s firing in [`charging`] fails: the wait's error, then
    /// the try's.
    const CHARGED_TWICE: &str = "the wait_between_tries of firing 1 of transition \"Charge\" \
                                 answered no instant a clock keeps; its try had failed: declined";

    /// A card on `Cards`, and `Charge`, which takes it and is declined, with
    /// a try left and a wait between tries that answers no instant: its
    /// firing fails with the wait's error and the try's after it. Its
    /// function runs within the launch when `inline`, else on a thread.
    fn charging(inline: bool) -> petritype::Net {
        use petritype::{Lent, NetBuilder, TakeArc, Timing};
        use std::time::SystemTime;
        let mut b = NetBuilder::new();
        let cards = b.place::<u32>("Cards");
        b.seed(cards, [1]);
        let mut charge = b.transition(
            "Charge",
            (TakeArc::new(cards).named("card"),),
            (),
            |_: Lent<u32>| Err::<(), _>(std::io::Error::other("declined")),
        );
        charge.tries(2).wait_between_tries(Timing::wait_function(
            "never",
            (),
            |_: SystemTime, _: u32| None,
        ));
        if inline {
            charge.inline();
        }
        b.build().expect("the net builds")
    }

    /// What the log says once Repeat Fire has stopped on `Charge`'s
    /// failure, `log` the frames' up to then: the line names the transition
    /// and carries its failure whole, the wait's and the try's.
    #[track_caller]
    fn assert_stop_logged(app: &App, log: &str, source: &str) {
        assert_eq!(
            *app.world().resource::<RunMode>(),
            RunMode::Idle,
            "{source}: stopped"
        );
        assert!(
            log.lines().any(|line| {
                line.contains("Repeat Fire stopped: transition \"Charge\" ")
                    && line.ends_with(&format!(" failed: {CHARGED_TWICE}"))
            }),
            "{source}: {log}"
        );
    }

    /// In process: Repeat Fire stops on `Charge`'s failure, whether its
    /// function runs within the launch or on a thread, and the log says so
    /// with the transition and the failure whole. The firing lands within
    /// the frame that launches it (`Executor::Blocking`).
    #[test]
    fn in_process_a_firing_that_stops_repeat_fire_is_logged_with_its_failure_whole() {
        for inline in [true, false] {
            let source = if inline { "inline" } else { "on a thread" };
            let mut app = bar_app_on_net(charging(inline), ViewMode::Interactive);
            on_one_thread(&mut app);
            *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatFire;
            let mut log = String::new();
            for _ in 0..10 {
                log.push_str(&logged_frame(&mut app));
                if *app.world().resource::<RunMode>() == RunMode::Idle {
                    break;
                }
            }
            assert_stop_logged(&app, &log, source);
        }
    }

    /// On the Rust runner's state machine: the same, the failure read from
    /// the answer to `fire` for a function that runs within the launch, and
    /// from its `failed` for one on a thread, whose return the runner's loop
    /// is told once it is heard, never waited for by time.
    #[test]
    fn on_the_runner_a_firing_that_stops_repeat_fire_is_logged_with_its_failure_whole() {
        use crate::remote::testing::SharedRunner;
        use crate::run::FiringPhase;
        use petritype_runner::{Input, NetEntry};
        use serde_json::json;
        for inline in [true, false] {
            let source = if inline { "inline" } else { "on a thread" };
            let entry = NetEntry::new("till", move |_: &petritype_runner::Params| {
                Ok(charging(inline))
            });
            let (runner, heard) = SharedRunner::carrying(vec![entry]);
            let remote = RemoteNet::connect(runner.clone(), Some("till"), json!({}));
            let mut app = bar_app_on(remote, ViewMode::Interactive);
            app.insert_resource(Pace {
                step_tween: std::time::Duration::ZERO,
                activate_tween: std::time::Duration::ZERO,
            });
            on_one_thread(&mut app);
            for _ in 0..3 {
                app.update();
            }
            assert!(app.world().resource::<RemoteNet>().is_live(), "{source}");
            *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatFire;
            let mut log = logged_frame(&mut app);
            assert_eq!(
                app.world().resource::<Stepper>().phase(),
                FiringPhase::Requested,
                "{source}: fire is sent"
            );
            if !inline {
                heard.recv_timeout(PATIENCE).expect("its function returns");
                runner.feed(Input::Returned);
            }
            for _ in 0..10 {
                log.push_str(&logged_frame(&mut app));
                if *app.world().resource::<RunMode>() == RunMode::Idle {
                    break;
                }
            }
            assert_stop_logged(&app, &log, source);
        }
    }

    /// A remote firing in a net inside the loaded net that failed within
    /// the `fire` that launched it stops Repeat Fire, and the log says
    /// where it was as the breadcrumb writes it, by the answer's path, or by
    /// its net's nested id where the answer gives no path, with its error
    /// whole.
    #[test]
    fn a_remote_firing_inside_that_stops_repeat_fire_is_logged_where_it_was() {
        use crate::remote::testing::live_city;
        use serde_json::json;
        let error = "panicked: the door jammed; then its placement function failed: \
                     panicked: no seat";
        for (whereabouts, within) in [
            (
                json!({"path": [{"place": "Depot", "token": "17", "net": "cabin"}],
                       "nested_id": "7"}),
                "Depot/#17/cabin",
            ),
            (json!({"nested_id": "7"}), "the net with nested_id 7"),
        ] {
            let (remote, handle) = live_city(3);
            let mut app = bar_app_on(remote, ViewMode::Interactive);
            on_one_thread(&mut app);
            handle.take_sent();
            *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatFire;
            app.update();
            let (id, method, _) = handle.sent_requests().pop().expect("a request was sent");
            assert_eq!(method, "fire", "{within}");
            handle.take_sent();
            let mut firing = json!({"firing": 5, "transition": "Open", "status": "failed",
                                    "kind": "transition_function", "error": error});
            if let (Some(firing), Value::Object(whereabouts)) =
                (firing.as_object_mut(), whereabouts)
            {
                firing.extend(whereabouts);
            }
            handle.push(
                json!({"id": id, "result": {"firings": [firing],
                                            "marking_stamp": 3, "running": false, "running_stamp": 0}})
                .to_string(),
            );
            let mut log = String::new();
            for _ in 0..5 {
                log.push_str(&logged_frame(&mut app));
                if *app.world().resource::<RunMode>() == RunMode::Idle {
                    break;
                }
            }
            assert_eq!(
                *app.world().resource::<RunMode>(),
                RunMode::Idle,
                "{within}"
            );
            let said =
                format!("Repeat Fire stopped: transition \"Open\" in {within} failed: {error}");
            assert!(
                log.lines().any(|line| line.ends_with(&said)),
                "{within}: {log}"
            );
        }
    }

    /// While a function the engine abandoned has not returned, the status line
    /// says so first, by why as the net says it, with its time counted from its
    /// launch; Fire, Step, Repeat Fire and Activate are dim and say why; Reset
    /// says it too, and that a reset does not lift it; and a reset carries the
    /// line on, its launch, and so its time, kept. Once the function returns,
    /// the line says so for a moment, and the buttons are lit again. The net's
    /// clock is simulated and stands still, so that the time said since the
    /// launch is the same whenever it is written. Run twice, so that a timing
    /// it depends on would show.
    #[test]
    fn an_abandoned_function_is_said_and_dims_the_launches_until_it_returns_across_a_reset() {
        use crate::reset::{NetFactory, ResetNet};
        use crate::run::Executor;
        use bevy::time::TimeUpdateStrategy;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        for round in 0..2 {
            let gate = Arc::new(AtomicBool::new(false));
            let limit = millis(20);
            let mut app = bar_app_on_net(held_drying(limit, &gate), ViewMode::Interactive);
            app.insert_resource(Executor::Threads);
            let builds = Arc::clone(&gate);
            app.insert_resource(NetFactory::new(move || {
                Ok::<_, petritype::BuildError>(held_drying(limit, &builds))
            }));
            app.insert_resource(TimeUpdateStrategy::ManualDuration(millis(100)));
            let mut window = Window::default();
            window.set_cursor_position(Some(Vec2::new(100.0, 20.0)));
            app.world_mut().spawn((window, PrimaryWindow));
            app.update();
            let dim = app
                .world()
                .resource::<Theme>()
                .palette()
                .button_idle
                .with_alpha(DIM);
            let launches = [
                ControlButton::Fire,
                ControlButton::Step,
                ControlButton::RepeatFire,
                ControlButton::Activate,
            ];
            for button in launches {
                assert_ne!(colour_of(&mut app, button), dim, "{button:?} lit");
            }

            app.world_mut().resource_mut::<Stepper>().request_fire();
            update_until(&mut app, "the time-out", |app| counts_of(app).failed == 1);
            let standing = "launches refused: Dry ran out of time (limit 0.02 s), and its \
                            function has not returned, ";
            // The net's clock stands still, so its time since the launch
            // is always nought.
            assert_eq!(
                first_said(&mut app),
                format!("{standing}0.0 s"),
                "round {round}: said at the frame the net noticed"
            );
            let launched_at = abandoned_of(&app)[0].launched_at;
            assert!(
                launched_at.is_some(),
                "its launch, which its time counts from"
            );
            for button in launches {
                assert_eq!(colour_of(&mut app, button), dim, "{button:?} dim");
            }
            assert_ne!(colour_of(&mut app, ControlButton::Reset), dim);

            // Each says why as the status line does, Reset that a reset
            // does not lift it.
            for (button, key) in [
                (
                    ControlButton::Fire,
                    "Fire: one transition fires, the one the net chooses (Right)\n",
                ),
                (
                    ControlButton::Step,
                    "Step: every transition that can fire now fires, at once (S)\n",
                ),
                (
                    ControlButton::RepeatFire,
                    "Repeat Fire: Fire again and again, each once the last is drawn (Space)\n",
                ),
                (ControlButton::Activate, ""),
                (ControlButton::Reset, "R\n"),
            ] {
                rest_on(&mut app, Some(button), 5);
                assert_eq!(first_said(&mut app), format!("{standing}0.0 s"));
                let mut wanted = format!("{key}{standing}0.0 s");
                if button == ControlButton::Reset {
                    wanted.push_str("\na reset does not lift this");
                }
                assert_eq!(tip(&mut app), Some(wanted), "{button:?}");
            }
            rest_on(&mut app, None, 1);

            app.world_mut().write_message(ResetNet);
            app.update();
            let after = first_said(&mut app);
            assert!(
                after.starts_with(standing),
                "round {round}: the new net refuses too: {after}"
            );
            assert_eq!(
                abandoned_of(&app)[0].launched_at,
                launched_at,
                "its time goes on from its launch"
            );
            for button in launches {
                assert_eq!(colour_of(&mut app, button), dim, "{button:?} dim still");
            }

            gate.store(true, Ordering::SeqCst);
            update_until(&mut app, "the function's return", |app| {
                abandoned_of(app).is_empty() && !first_said(app).starts_with("launches refused")
            });
            let said = first_said(&mut app);
            assert!(
                said.starts_with("Dry's function returned after ")
                    && said.ends_with(" s: the net launches again"),
                "round {round}: {said}"
            );
            for button in launches {
                assert_ne!(colour_of(&mut app, button), dim, "{button:?} lit again");
            }
            for _ in 0..30 {
                app.update();
            }
            assert!(
                !first_said(&mut app).contains("returned"),
                "for a moment: {}",
                first_said(&mut app)
            );
        }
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
            .spawn((Button, ControlButton::Fire, Interaction::Pressed));
        for _ in 0..4 {
            app.update();
        }
        assert_eq!(fired(&app), 0);
        assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);

        // A request through the API is dropped, not kept for later.
        app.world_mut().resource_mut::<Stepper>().request_fire();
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
        assert_eq!(buttons(&mut app).len(), 10);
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
                ControlButton::Fire,
                ControlButton::Step,
                ControlButton::RepeatFire,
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
        use crate::run::Executor;
        use crate::view::{Departing, Tween};
        // Go waits at the gate, so that its token is still on its way in
        // while the pace changes: the net lands a firing whose function has
        // returned in the frame after, and a token passed on then goes on
        // out.
        let gate = crate::gate::Gate::default();
        let mut app = bar_app_on_net(one_step_net_gated(&gate), ViewMode::Interactive);
        app.insert_resource(Executor::Threads)
            .insert_resource(Pace::default());
        app.update();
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
        gate.open();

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
        rest_on(&mut app, Some(ControlButton::Fire), 25);
        assert_eq!(tip(&mut app), None, "384 ms: not yet");
        rest_on(&mut app, Some(ControlButton::Fire), 1);
        assert_eq!(
            tip(&mut app).as_deref(),
            Some("Fire: one transition fires, the one the net chooses (Right)"),
            "400 ms: what it does, for a reader who does not know the literature, and its key"
        );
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
        phase: crate::run::FiringPhase,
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
        log_window: LogWindow,
        resets: usize,
        clock_requests: usize,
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
            log_window: *world.resource::<LogWindow>(),
            resets: world
                .resource::<bevy::ecs::message::Messages<ResetNet>>()
                .len(),
            clock_requests: world
                .resource::<bevy::ecs::message::Messages<ClockRequest>>()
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
            (ControlButton::Fire, "Right"),
            (ControlButton::Step, "S"),
            (ControlButton::RepeatFire, "Space"),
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
            (ControlButton::Advance, "A"),
            (ControlButton::Log, "J"),
        ] {
            assert!(names.contains(&named), "{named:?}");
        }
        assert_eq!(names.len(), 25);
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
            if let Some(does) = firing_tip(button) {
                assert_eq!(
                    first,
                    format!("{does} ({name})"),
                    "{button:?}: what it does, the key in brackets"
                );
            } else if in_controls {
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
            // Descend and Up want an inner net, and Advance a simulated
            // clock, which `advance_moves_a_simulated_clock_by_its_key_and_its_button`
            // tries. The history's mode flips with it off, and its steps
            // turn it on.
            if !matches!(
                button,
                ControlButton::Descend | ControlButton::Up | ControlButton::Advance
            ) {
                assert_ne!(before, after, "{button:?} does something here");
            }
            for &code in codes {
                let mut by_key = speed_app(ViewMode::Interactive);
                press(&mut by_key, code);
                assert_eq!(effects(&by_key), after, "{code:?} as {button:?}");
            }
        }
    }

    /// E1, E3: Advance and Clock stand right after the firing buttons for
    /// a net on a simulated clock, and not for the real clock nor in a
    /// read-only view; Advance's key and its button move the clock to the
    /// next instant something is due, and Clock opens the panel whose
    /// buttons set the rate.
    #[test]
    fn advance_moves_a_simulated_clock_by_its_key_and_its_button() {
        use crate::mirror::NetRes;
        use crate::remote::testing::{bakery_net, six};

        let now = |app: &App| app.world().resource::<NetRes>().0.now();
        let rate = |app: &App| app.world().resource::<NetRes>().0.clock_rate();
        let at = |minutes: u64| six() + std::time::Duration::from_secs(60 * minutes);
        let mut app = bar_app_on_net(bakery_net(0.0), ViewMode::Interactive);
        app.update();
        let shown = buttons(&mut app);
        let reset = shown
            .iter()
            .position(|button| *button == ControlButton::Reset)
            .expect("Reset");
        assert_eq!(
            shown[reset + 1..reset + 3],
            [ControlButton::Advance, ControlButton::ClockRate]
        );
        press(&mut app, KeyCode::KeyA);
        app.update();
        assert_eq!(now(&app), at(10), "Stir is due at 06:10");
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .fire(None)
            .expect("Stir");
        click(&mut app, ControlButton::Advance);
        app.update();
        assert_eq!(now(&app), at(30), "Open is due at 06:30");
        click(&mut app, ControlButton::ClockRate);
        assert!(app.world().resource::<ClockRatePanel>().open);
        click(&mut app, ControlButton::RateFaster);
        app.update();
        assert_eq!(rate(&app), Some(0.5));
        click(&mut app, ControlButton::StandStill);
        app.update();
        assert_eq!(rate(&app), Some(0.0));

        for (net, mode) in [
            (one_step_net(), ViewMode::Interactive),
            (bakery_net(0.0), ViewMode::ReadOnly),
        ] {
            let mut app = bar_app_on_net(net, mode);
            app.update();
            let shown = buttons(&mut app);
            assert!(
                !shown.contains(&ControlButton::Advance)
                    && !shown.contains(&ControlButton::ClockRate),
                "{mode:?}: {shown:?}"
            );
            let before = app.world().resource::<NetRes>().0.now();
            press(&mut app, KeyCode::KeyA);
            app.update();
            if mode == ViewMode::ReadOnly {
                assert_eq!(now(&app), before, "a read-only view moves no clock");
            }
            assert_eq!(
                app.world().resource::<ViewerLog>().refusal(),
                None,
                "{mode:?}: nothing asked, nothing refused"
            );
        }
    }

    /// The bar, the keyboard and the mirror, headless, on a net in process
    /// with a group, `Walk` (`Trail` and `Hike`), and the subnet place
    /// `Hut`, in none, whose own net has the group `Rest` (its port `Bed`
    /// and `Sleep`). Returns the app and the hut.
    fn grouped_bar_app() -> (App, PlaceId) {
        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::{Executor, Pace};
        use petritype::{Lent, NetBuilder, TakeArc};
        let mut inside = NetBuilder::new();
        let rest = inside.group("Rest");
        let bed = inside.place::<u32>("Bed");
        let slept = inside.place::<u32>("Slept");
        inside.port(bed);
        inside.in_group(rest, bed);
        inside
            .transition(
                "Sleep",
                (TakeArc::new(bed).named("n"),),
                (slept.named("slept").passing_on("n"),),
                |n: Lent<u32>| (n.pass_on(),),
            )
            .group(rest);
        let inside = inside.build().expect("the hut builds");
        let mut b = NetBuilder::new();
        let walk = b.group("Walk");
        let trail = b.place::<u32>("Trail");
        let hut = b.subnet_place("Hut", inside);
        let bed = b.port_of::<u32>(hut, "Bed");
        b.in_group(walk, trail);
        b.seed(trail, [1]);
        b.transition(
            "Hike",
            (TakeArc::new(trail).named("n"),),
            (bed.named("bed").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        )
        .group(walk);
        let net = b.build().expect("the walk builds");
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(MirrorPlugin)
            .insert_resource(NetRes(net))
            .insert_resource(Executor::Blocking)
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
