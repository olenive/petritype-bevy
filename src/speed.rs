//! The speed control: the Speed button's panel, dropped down under it, that
//! sets how long a token's move takes (DESIGN §3.9).
//!
//! Bevy UI, so this needs `DefaultPlugins`; it is added with the control
//! bar by [`RenderPlugin`](crate::RenderPlugin). The panel reads `ms per
//! move`, then a `slower` button, a slider (a track with a thumb: a click
//! or a drag on it sets the time; further right is faster), a `faster`
//! button and the time itself, `700 ms` by default. The track is logarithmic, so that
//! halving the time is the same slide wherever the thumb is, and it snaps
//! to 10 ms. `slower` is 100 ms more per move and `faster` 100 ms less; the
//! `-` and `+` keys do the same, slower and faster, whether the panel is
//! open or not.
//!
//! The time is a box to type in: a click on it shows its digits with a
//! caret, `700|`, a digit is added, `Backspace` takes one off, `Enter`
//! sets the time and `Escape` drops what was typed; a click anywhere else
//! sets it as `Enter` does. While it is typed in, the bar's keys are off
//! ([`SpeedDraft::editing`]).
//!
//! Everything goes through [`Pace::set_step_tween`], which keeps Activate's
//! moves at the same ratio to a step's, and everything shown is read back
//! from [`Pace`], so a change an app makes shows here too. The panel stays
//! open until Speed is pressed again.
//!
//! The buttons, the slider and the box are hand-rolled on `Interaction`,
//! `RelativeCursorPosition` and `KeyboardInput`, like the rest of the bar:
//! no experimental widgets.

use std::time::Duration;

use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::prelude::*;
use bevy::ui::{FocusPolicy, OverrideClip, RelativeCursorPosition};

use crate::controls::{BAR_FONT_SIZE, ControlButton, button_bundle, label_bundle};
use crate::mirror::MirrorSystems;
use crate::run::Pace;
use crate::theme::{Paint, Palette, Theme};

/// How wide the slider's track is, in logical pixels.
const TRACK_WIDTH: f32 = 160.0;
/// How high the slider's track is: room to press it, the rail drawn
/// across its middle.
const TRACK_HEIGHT: f32 = 20.0;
/// How wide and high the slider's thumb is.
const THUMB: f32 = 12.0;
/// What the slider snaps to: fine enough that at the fast end, where 100
/// ms is a fifth of the track, every stretch of it sets a time of its own.
const SLIDER_SNAP: Duration = Duration::from_millis(10);
/// The most digits the box takes: more than any time it sets needs, few
/// enough that the box does not grow without end.
const DRAFT_DIGITS: usize = 6;
/// What the tooltip says over the box, once the pointer has rested on it.
pub(crate) const NUMBER_TIP: &str = "type ms per move: Enter sets it, Escape cancels";

/// Whether the speed control's panel is open under the Speed button. Closed
/// at first; the Speed button opens and closes it.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SpeedPanel {
    /// Whether the panel is shown.
    pub open: bool,
}

/// What is being typed into the speed control's box: its digits while it
/// is edited, nothing while it shows what [`Pace`] holds.
#[derive(Resource, Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct SpeedDraft(Option<String>);

impl SpeedDraft {
    /// Whether the box is being typed in, which turns the bar's keys off.
    pub(crate) fn editing(&self) -> bool {
        self.0.is_some()
    }

    /// Starts typing from the digits of `step`, unless an edit is under
    /// way, which keeps what it has.
    pub(crate) fn begin(&mut self, step: Duration) {
        if self.0.is_none() {
            self.0 = Some(step.as_millis().to_string());
        }
    }

    /// What the box shows while it is edited: the digits and a caret,
    /// `700|`.
    fn shown(&self) -> Option<String> {
        self.0.as_ref().map(|digits| format!("{digits}|"))
    }
}

/// The panel's root, a child of the Speed button.
#[derive(Component, Debug)]
pub(crate) struct SpeedPanelRoot;

/// The slider's track, which a click or a drag sets the time from.
#[derive(Component, Debug)]
pub(crate) struct SpeedTrack;

/// The line along the track.
#[derive(Component, Debug)]
struct SpeedRail;

/// The slider's thumb, at the time [`Pace`] holds.
#[derive(Component, Debug)]
pub(crate) struct SpeedThumb;

/// The box the time is shown and typed in: [`ControlButton::Millis`].
#[derive(Component, Debug)]
pub(crate) struct SpeedBox;

/// The text in the [`SpeedBox`]: the time [`Pace`] holds, `700 ms`, or
/// while it is edited what has been typed, `700|`.
#[derive(Component, Debug)]
pub(crate) struct SpeedText;

/// The panel's systems: the box and then the slider before the mirror
/// steps, so that a change applies to the moves started in the same frame
/// (the bar orders its keyboard before the box and its buttons after it),
/// and the panel shown once everything else has moved.
pub(crate) fn build(app: &mut App) {
    app.init_resource::<SpeedPanel>()
        .init_resource::<SpeedDraft>()
        .add_message::<KeyboardInput>()
        .add_systems(
            Update,
            (
                (edit_number, drag_track)
                    .chain()
                    .after(MirrorSystems::Build)
                    .before(MirrorSystems::Step),
                (show_panel, show_pace).after(MirrorSystems::Refresh),
            ),
        );
}

/// Spawns the panel, hidden, as a child of the Speed button being built:
/// placed just under the button, above every other piece of UI but the
/// tooltip.
pub(crate) fn spawn_panel(button: &mut ChildSpawnerCommands, palette: &Palette, pace: &Pace) {
    button
        .spawn((
            SpeedPanelRoot,
            Node {
                position_type: PositionType::Absolute,
                top: Val::Percent(100.0),
                left: Val::Px(0.0),
                margin: UiRect::top(Val::Px(8.0)),
                display: Display::None,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(8.0),
                padding: UiRect::all(Val::Px(8.0)),
                ..default()
            },
            BackgroundColor(palette.bar),
            Paint::Bar,
            // So that the pointer over the panel is known to be over UI,
            // and no click falls through it.
            Interaction::None,
            FocusPolicy::Block,
            GlobalZIndex(9),
            // Over the refusal's line, which stands under the bar too.
            ZIndex(2),
            // It hangs below the bar, which clips what does not fit in it
            // (DESIGN §10): without this the bar's clip inherited from its
            // ancestors cuts it away whole.
            OverrideClip,
            Name::new("petritype speed panel"),
        ))
        .with_children(|panel| {
            panel.spawn((
                Text::new("ms per move"),
                TextFont::from_font_size(13.0),
                TextColor(palette.text),
                Paint::Text,
            ));
            panel
                .spawn(button_bundle(ControlButton::Slower, palette))
                .with_children(|b| {
                    b.spawn(label_bundle("slower", palette));
                });
            panel
                .spawn((
                    SpeedTrack,
                    Node {
                        width: Val::Px(TRACK_WIDTH),
                        height: Val::Px(TRACK_HEIGHT),
                        align_items: AlignItems::Center,
                        ..default()
                    },
                    Interaction::None,
                    RelativeCursorPosition::default(),
                    FocusPolicy::Block,
                    Name::new("petritype speed slider"),
                ))
                .with_children(|track| {
                    track.spawn((
                        SpeedRail,
                        Node {
                            width: Val::Percent(100.0),
                            height: Val::Px(4.0),
                            ..default()
                        },
                        BackgroundColor(palette.button_idle),
                    ));
                    track.spawn((
                        SpeedThumb,
                        Node {
                            position_type: PositionType::Absolute,
                            top: Val::Px((TRACK_HEIGHT - THUMB) / 2.0),
                            left: Val::Percent(100.0 * slider_share(pace.step_tween)),
                            margin: UiRect::left(Val::Px(-THUMB / 2.0)),
                            width: Val::Px(THUMB),
                            height: Val::Px(THUMB),
                            border_radius: BorderRadius::MAX,
                            ..default()
                        },
                        BackgroundColor(palette.button_active),
                    ));
                });
            panel
                .spawn(button_bundle(ControlButton::Faster, palette))
                .with_children(|b| {
                    b.spawn(label_bundle("faster", palette));
                });
            // A press on the box goes through the bar's buttons, which
            // start the edit; no background, so that it reads as a field.
            panel
                .spawn((
                    ControlButton::Millis,
                    SpeedBox,
                    Node {
                        min_width: Val::Px(64.0),
                        padding: UiRect::axes(Val::Px(6.0), Val::Px(2.0)),
                        border: UiRect::all(Val::Px(1.0)),
                        border_radius: BorderRadius::all(Val::Px(3.0)),
                        ..default()
                    },
                    BorderColor::all(palette.button_idle),
                    Interaction::None,
                    FocusPolicy::Block,
                    Name::new("petritype speed number"),
                ))
                .with_children(|b| {
                    b.spawn((
                        SpeedText,
                        Text::new(millis_text(pace.step_tween)),
                        TextFont::from_font_size(BAR_FONT_SIZE),
                        TextColor(palette.text),
                        Paint::Text,
                    ));
                });
        });
}

/// `700 ms`: a step's move as the panel shows it.
pub(crate) fn millis_text(step: Duration) -> String {
    format!("{} ms", step.as_millis())
}

/// The longest and the shortest step move, in seconds, and the natural
/// logarithm of their ratio: the track's length in the units it is
/// measured in.
fn track_ends() -> (f64, f64, f64) {
    let (min, max) = (
        Pace::MIN_STEP_TWEEN.as_secs_f64(),
        Pace::MAX_STEP_TWEEN.as_secs_f64(),
    );
    (min, max, (max / min).ln())
}

/// Where along the track, from 0 to 1, a step's move of `step` sits:
/// logarithmic from [`Pace::MAX_STEP_TWEEN`] at the left end to
/// [`Pace::MIN_STEP_TWEEN`] at the right, so that further right is faster
/// and equal distances are equal ratios (the middle is √(100 × 5000) ≈ 707
/// ms), clamped to the track.
pub(crate) fn slider_share(step: Duration) -> f32 {
    let (min, max, length) = track_ends();
    let seconds = step.as_secs_f64().clamp(min, max);
    ((max / seconds).ln() / length) as f32
}

/// The step's move a point `share` of the way along the track stands for:
/// the inverse of [`slider_share`], to the nearest 10 ms, so that every
/// stretch of the track sets a time of its own even at the fast end, where
/// a 100 ms step is a fifth of it.
pub(crate) fn slider_value(share: f32) -> Duration {
    if share.is_nan() {
        return Pace::DEFAULT_STEP_TWEEN;
    }
    let (min, max, length) = track_ends();
    let seconds = max * (-f64::from(share.clamp(0.0, 1.0)) * length).exp();
    let snap = SLIDER_SNAP.as_secs_f64();
    Duration::from_secs_f64((seconds / snap).round() * snap)
        .clamp(Duration::from_secs_f64(min), Duration::from_secs_f64(max))
}

/// The time typed in the box, `digits`, as the step's move it sets:
/// clamped by [`Pace::set_step_tween`]; `None` for an empty draft, which
/// leaves the time alone.
fn typed_step(digits: &str) -> Option<Duration> {
    digits.parse::<u64>().ok().map(Duration::from_millis)
}

/// Shows or hides the panel to match [`SpeedPanel::open`].
fn show_panel(panel: Res<SpeedPanel>, mut root: Query<&mut Node, With<SpeedPanelRoot>>) {
    let wanted = if panel.open {
        Display::Flex
    } else {
        Display::None
    };
    for mut node in &mut root {
        if node.display != wanted {
            node.display = wanted;
        }
    }
}

/// While the box is edited: a digit typed is added to the draft (up to
/// [`DRAFT_DIGITS`]), `Backspace` takes the last one off, `Enter` sets the
/// time from it and `Escape` drops it; anything else typed is ignored. A
/// press of a mouse button anywhere but on the box sets the time as
/// `Enter` does, before the press does whatever it does there. The panel
/// closed under an edit (by an app) drops it. The edit itself starts with
/// a press on the box, through [`ControlButton::Millis`].
pub(crate) fn edit_number(
    mut typed: MessageReader<KeyboardInput>,
    mouse: Option<Res<ButtonInput<MouseButton>>>,
    panel: Res<SpeedPanel>,
    boxes: Query<&Interaction, With<SpeedBox>>,
    mut draft: ResMut<SpeedDraft>,
    mut pace: ResMut<Pace>,
) {
    // Read every frame, so that nothing typed before an edit lands in it.
    let typed: Vec<&Key> = typed
        .read()
        .filter(|input| input.state == ButtonState::Pressed)
        .map(|input| &input.logical_key)
        .collect();
    if !draft.editing() {
        return;
    }
    if !panel.open {
        draft.0 = None;
        return;
    }
    let Some(digits) = draft.0.as_mut() else {
        return;
    };
    for key in typed {
        match key {
            Key::Character(text) if text.chars().all(|c| c.is_ascii_digit()) => {
                for digit in text.chars() {
                    if digits.len() < DRAFT_DIGITS {
                        digits.push(digit);
                    }
                }
            }
            Key::Backspace => {
                digits.pop();
            }
            Key::Enter => {
                if let Some(step) = typed_step(digits) {
                    pace.set_step_tween(step);
                }
                draft.0 = None;
                return;
            }
            Key::Escape => {
                draft.0 = None;
                return;
            }
            _ => {}
        }
    }
    let pressed = mouse.is_some_and(|mouse| mouse.get_just_pressed().next().is_some());
    if pressed && boxes.iter().all(|over| *over == Interaction::None) {
        if let Some(step) = typed_step(digits) {
            pace.set_step_tween(step);
        }
        draft.0 = None;
    }
}

/// While the track is pressed, the time follows the pointer along it: a
/// click sets it, and a drag, which keeps the track pressed until the
/// button is released wherever the pointer goes, moves it.
fn drag_track(
    tracks: Query<(&Interaction, &RelativeCursorPosition), With<SpeedTrack>>,
    mut pace: ResMut<Pace>,
) {
    for (interaction, cursor) in &tracks {
        if *interaction != Interaction::Pressed {
            continue;
        }
        // From the left end, 0, to the right, 1: Bevy measures it from the
        // node's centre.
        let Some(at) = cursor.normalized else {
            continue;
        };
        let wanted = slider_value(at.x + 0.5);
        if pace.step_tween != wanted {
            pace.set_step_tween(wanted);
        }
    }
}

/// Puts the thumb where [`Pace`] says and the time beside it, or what is
/// being typed, and paints the rail and the thumb in the theme's button
/// colours and the box's border in its active colour while it is edited.
fn show_pace(
    pace: Res<Pace>,
    draft: Res<SpeedDraft>,
    theme: Res<Theme>,
    mut thumbs: Query<(&mut Node, &mut BackgroundColor), With<SpeedThumb>>,
    mut rails: Query<&mut BackgroundColor, (With<SpeedRail>, Without<SpeedThumb>)>,
    mut boxes: Query<(&Interaction, &mut BorderColor), With<SpeedBox>>,
    mut texts: Query<&mut Text, With<SpeedText>>,
) {
    let palette = theme.palette();
    let left = Val::Percent(100.0 * slider_share(pace.step_tween));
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
    for (interaction, mut border) in &mut boxes {
        let wanted = BorderColor::all(match interaction {
            _ if draft.editing() => palette.button_active,
            Interaction::None => palette.button_idle,
            Interaction::Hovered | Interaction::Pressed => palette.button_hover,
        });
        if *border != wanted {
            *border = wanted;
        }
    }
    let wanted = draft
        .shown()
        .unwrap_or_else(|| millis_text(pace.step_tween));
    for mut text in &mut texts {
        if text.0 != wanted {
            text.0.clone_from(&wanted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn millis(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn the_track_is_logarithmic_from_the_longest_move_at_the_left_to_the_shortest_at_the_right() {
        assert_eq!(slider_share(Pace::MAX_STEP_TWEEN), 0.0);
        assert_eq!(slider_share(Pace::MIN_STEP_TWEEN), 1.0);
        assert_eq!(slider_value(0.0), Pace::MAX_STEP_TWEEN);
        assert_eq!(slider_value(1.0), Pace::MIN_STEP_TWEEN);

        // The middle is √(100 × 5000) ≈ 707.1 ms, and the quarter points
        // are 50^(1/4) ≈ 2.66 times apart: equal distances, equal ratios.
        let at = |share: f64| Duration::from_secs_f64(5.0 / 50f64.powf(share));
        assert!((slider_share(at(0.5)) - 0.5).abs() < 1e-6);
        assert!((at(0.5).as_secs_f64() - (0.1f64 * 5.0).sqrt()).abs() < 1e-9);
        assert_eq!(slider_value(0.5), millis(710), "707.1 ms, snapped");
        assert!((slider_share(at(0.25)) - 0.25).abs() < 1e-6);
        assert_eq!(slider_value(0.25), millis(1880), "1880.3 ms, snapped");
        assert!((slider_share(at(0.75)) - 0.75).abs() < 1e-6);
        assert_eq!(slider_value(0.75), millis(270), "265.9 ms, snapped");
        // Halving the time is the same slide at either end.
        let halving = |from: u64| slider_share(millis(from / 2)) - slider_share(millis(from));
        assert!((halving(5000) - halving(200)).abs() < 1e-6);

        // Clamped past both ends.
        assert_eq!(
            slider_share(Duration::from_secs(60)),
            0.0,
            "clamped to the track"
        );
        assert_eq!(slider_share(Duration::ZERO), 1.0);
        assert_eq!(slider_value(-3.0), Pace::MAX_STEP_TWEEN);
        assert_eq!(slider_value(2.5), Pace::MIN_STEP_TWEEN);

        // Snapped to 10 ms, all along the track.
        for k in 0..=1000 {
            let step = slider_value(k as f32 / 1000.0);
            assert_eq!(step.as_nanos() % 10_000_000, 0, "{step:?} at {k}/1000");
            assert!((Pace::MIN_STEP_TWEEN..=Pace::MAX_STEP_TWEEN).contains(&step));
        }
        // Every multiple of 10 ms there and back.
        for n in (100..=5000).step_by(10) {
            let step = millis(n);
            assert_eq!(
                slider_value(slider_share(step)),
                step,
                "{n} ms there and back"
            );
        }
        assert_eq!(millis_text(Pace::default().step_tween), "700 ms");
    }

    #[test]
    fn a_draft_starts_from_the_time_shows_a_caret_and_sets_nothing_when_empty() {
        let mut draft = SpeedDraft::default();
        assert!(!draft.editing());
        assert_eq!(draft.shown(), None);
        draft.begin(millis(700));
        assert!(draft.editing());
        assert_eq!(draft.shown().as_deref(), Some("700|"));
        draft.0 = Some("25".into());
        draft.begin(millis(900));
        assert_eq!(
            draft.shown().as_deref(),
            Some("25|"),
            "an edit under way keeps what it has"
        );
        assert_eq!(typed_step("300"), Some(millis(300)));
        assert_eq!(typed_step("007"), Some(millis(7)));
        assert_eq!(typed_step(""), None);
    }

    mod prop_tests {
        use proptest::prelude::*;

        use super::*;

        fn wild_share() -> impl Strategy<Value = f32> {
            prop_oneof![
                any::<f32>(),
                -100.0f32..=100.0,
                0.0f32..=1.0,
                Just(f32::NAN),
                Just(f32::INFINITY),
                Just(f32::NEG_INFINITY),
                Just(0.0),
                Just(-0.0),
                Just(1.0),
            ]
        }

        proptest! {
            #![proptest_config(crate::prop::config(256))]

            #[test]
            fn slider_value_is_safe_bounded_and_snapped_for_any_float(
                share in wild_share(),
            ) {
                let step = slider_value(share);
                prop_assert!((Pace::MIN_STEP_TWEEN..=Pace::MAX_STEP_TWEEN).contains(&step));
                prop_assert_eq!(step.as_nanos() % SLIDER_SNAP.as_nanos(), 0);

                if share.is_nan() {
                    prop_assert_eq!(step, Pace::DEFAULT_STEP_TWEEN);
                } else if share <= 0.0 {
                    prop_assert_eq!(step, Pace::MAX_STEP_TWEEN);
                } else if share >= 1.0 {
                    prop_assert_eq!(step, Pace::MIN_STEP_TWEEN);
                }
            }

            #[test]
            fn slider_share_and_value_are_bounded_and_antitonic(
                s1 in -5.0f32..=5.0,
                s2 in -5.0f32..=5.0,
                ms1 in 0u64..=60_000,
                ms2 in 0u64..=60_000,
            ) {
                let (s_lo, s_hi) = if s1 <= s2 { (s1, s2) } else { (s2, s1) };
                let v_lo = slider_value(s_lo);
                let v_hi = slider_value(s_hi);
                prop_assert!((Pace::MIN_STEP_TWEEN..=Pace::MAX_STEP_TWEEN).contains(&v_lo));
                prop_assert!((Pace::MIN_STEP_TWEEN..=Pace::MAX_STEP_TWEEN).contains(&v_hi));
                prop_assert!(v_lo >= v_hi);

                let d_lo = Duration::from_millis(ms1.min(ms2));
                let d_hi = Duration::from_millis(ms1.max(ms2));
                let sh_lo = slider_share(d_lo);
                let sh_hi = slider_share(d_hi);
                prop_assert!(sh_lo.is_finite() && (0.0..=1.0).contains(&sh_lo));
                prop_assert!(sh_hi.is_finite() && (0.0..=1.0).contains(&sh_hi));
                prop_assert!(sh_lo >= sh_hi);
            }

            #[test]
            fn slider_round_trips_every_10ms_step_in_range(
                step_index in 10u64..=500,
            ) {
                let step = Duration::from_millis(step_index * 10);
                prop_assert_eq!(slider_value(slider_share(step)), step);
            }
        }
    }
}
