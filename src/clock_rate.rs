//! The controls of a simulated clock (DESIGN §5): Advance, which moves the
//! clock to the next instant something is due, and Clock, whose panel,
//! dropped down under it as the speed control's is, sets the clock's rate.
//!
//! They are in the bar only while the net's clock is simulated, the view
//! interactive, and the connection, for a remote net, one that can move a
//! clock ([`RemoteNet::moves_clock`](crate::RemoteNet::moves_clock)): never
//! for the real clock, which nobody moves, nor over a relay, which has no
//! route for it ([`ClockOffered`]). Advance has a key, `A`.
//!
//! The panel reads `clock rate`, then `stand still`, rate 0, a `slower`
//! button, the rate itself and a `faster` button, which step through
//! [`CLOCK_RATES`](crate::run::CLOCK_RATES). The rate is a box to type in,
//! as the speed control's time is: a click on it shows what is typed with
//! a caret, `60|`, a digit or a point is added, `Backspace` takes one off,
//! `Enter` sets the rate and `Escape` drops what was typed; a click
//! anywhere else sets it as `Enter` does. While it is typed in, the bar's
//! keys are off ([`RateDraft::editing`]). Everything shown is read back
//! from the net's clock, so a rate set elsewhere shows here too.

use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::prelude::*;
use bevy::ui::{FocusPolicy, OverrideClip};

use crate::controls::{BAR_FONT_SIZE, ControlButton, button_bundle, label_bundle};
use crate::mirror::MirrorSystems;
use crate::reader::{NetReader, NetView};
use crate::run::{ClockRequest, ViewMode};
use crate::theme::{Paint, Palette, Theme};
use crate::viewer_log::ViewerLog;

/// The most characters the box takes: more than any rate needs, few
/// enough that the box does not grow without end.
const DRAFT_CHARS: usize = 8;
/// What the tooltip says over the box, once the pointer has rested on it.
pub(crate) const RATE_TIP: &str = "type a rate, 0 or more: Enter sets it, Escape cancels";

/// Whether the clock's controls are offered: the net's clock is
/// simulated, the view interactive, and a remote net's connection can move
/// a clock. Worked out each frame ([`offer`]); the bar draws the controls,
/// and their buttons and key act, only while it holds.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct ClockOffered(pub(crate) bool);

/// Whether the clock rate's panel is open under the Clock button. Closed
/// at first.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClockRatePanel {
    /// Whether the panel is shown.
    pub open: bool,
}

/// What is being typed into the rate's box: its characters while it is
/// edited, nothing while it shows the clock's rate.
#[derive(Resource, Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct RateDraft(Option<String>);

impl RateDraft {
    /// Whether the box is being typed in, which turns the bar's keys off.
    pub(crate) fn editing(&self) -> bool {
        self.0.is_some()
    }

    /// Starts typing, from nothing, unless an edit is under way, which
    /// keeps what it has.
    pub(crate) fn begin(&mut self) {
        if self.0.is_none() {
            self.0 = Some(String::new());
        }
    }

    /// What the box shows while it is edited: what is typed and a caret,
    /// `60|`.
    fn shown(&self) -> Option<String> {
        self.0.as_ref().map(|typed| format!("{typed}|"))
    }
}

/// The panel's root, a child of the Clock button.
#[derive(Component, Debug)]
pub(crate) struct ClockRatePanelRoot;

/// The box the rate is shown and typed in: [`ControlButton::RateBox`].
#[derive(Component, Debug)]
pub(crate) struct RateBox;

/// The text in the [`RateBox`]: the clock's rate, `60`, or while it is
/// edited what has been typed, `6|`.
#[derive(Component, Debug)]
pub(crate) struct RateText;

/// Whether the clock's controls are offered for `net`, the outer net, in a
/// view that is read-only or not ([`ClockOffered`]).
pub(crate) fn offered(net: &NetView, read_only: bool) -> bool {
    !read_only
        && net.clock().is_some_and(|clock| clock.is_simulated())
        && net.remote().is_none_or(crate::RemoteNet::moves_clock)
}

/// The panel's systems, and whether the controls are offered, worked out
/// before the bar's keys and buttons act.
pub(crate) fn build(app: &mut App) {
    app.init_resource::<ClockOffered>()
        .init_resource::<ClockRatePanel>()
        .init_resource::<RateDraft>()
        .add_message::<KeyboardInput>()
        .add_message::<ClockRequest>()
        .add_systems(
            Update,
            (
                (offer, edit_rate)
                    .chain()
                    .after(MirrorSystems::Build)
                    .before(MirrorSystems::Step),
                (show_panel, show_rate).after(MirrorSystems::Refresh),
            ),
        );
}

/// Works out [`ClockOffered`], and closes the panel and drops an edit
/// while the controls are not offered.
fn offer(
    net: NetReader,
    mode: Res<ViewMode>,
    mut offered_now: ResMut<ClockOffered>,
    mut panel: ResMut<ClockRatePanel>,
    mut draft: ResMut<RateDraft>,
) {
    let wanted = offered(&net.outer(), mode.is_read_only());
    offered_now.set_if_neq(ClockOffered(wanted));
    if !wanted {
        if panel.open {
            panel.open = false;
        }
        if draft.editing() {
            draft.0 = None;
        }
    }
}

/// Spawns the panel, hidden, as a child of the Clock button being built:
/// placed just under the button, as the speed control's is.
pub(crate) fn spawn_panel(button: &mut ChildSpawnerCommands, palette: &Palette) {
    button
        .spawn((
            ClockRatePanelRoot,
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
            Interaction::None,
            FocusPolicy::Block,
            GlobalZIndex(9),
            // Over the refusal's line, which stands under the bar too.
            ZIndex(2),
            OverrideClip,
            Name::new("petritype clock rate panel"),
        ))
        .with_children(|panel| {
            panel.spawn((
                Text::new("clock rate"),
                TextFont::from_font_size(13.0),
                TextColor(palette.text),
                Paint::Text,
            ));
            for (kind, text) in [
                (ControlButton::StandStill, "stand still"),
                (ControlButton::RateSlower, "slower"),
            ] {
                panel
                    .spawn(button_bundle(kind, palette))
                    .with_children(|b| {
                        b.spawn(label_bundle(text, palette));
                    });
            }
            panel
                .spawn((
                    ControlButton::RateBox,
                    RateBox,
                    Node {
                        min_width: Val::Px(56.0),
                        padding: UiRect::axes(Val::Px(6.0), Val::Px(2.0)),
                        border: UiRect::all(Val::Px(1.0)),
                        border_radius: BorderRadius::all(Val::Px(3.0)),
                        ..default()
                    },
                    BorderColor::all(palette.button_idle),
                    Interaction::None,
                    FocusPolicy::Block,
                    Name::new("petritype clock rate number"),
                ))
                .with_children(|b| {
                    b.spawn((
                        RateText,
                        Text::new(String::new()),
                        TextFont::from_font_size(BAR_FONT_SIZE),
                        TextColor(palette.text),
                        Paint::Text,
                    ));
                });
            panel
                .spawn(button_bundle(ControlButton::RateFaster, palette))
                .with_children(|b| {
                    b.spawn(label_bundle("faster", palette));
                });
        });
}

/// A rate as the box shows it: `60`, `0.5`, `0`.
pub(crate) fn rate_text(rate: f64) -> String {
    let rate = if rate == 0.0 { 0.0 } else { rate };
    rate.to_string()
}

/// The rate typed, `typed`, as a rate a clock can have: a finite number, 0
/// or more; `None` for anything else, which leaves the rate alone.
pub(crate) fn typed_rate(typed: &str) -> Option<f64> {
    typed
        .parse::<f64>()
        .ok()
        .filter(|rate| rate.is_finite() && *rate >= 0.0)
        .map(|rate| if rate == 0.0 { 0.0 } else { rate })
}

/// Shows or hides the panel to match [`ClockRatePanel::open`].
fn show_panel(panel: Res<ClockRatePanel>, mut root: Query<&mut Node, With<ClockRatePanelRoot>>) {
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

/// While the box is edited: a digit or a point typed is added to the
/// draft (up to [`DRAFT_CHARS`]), `Backspace` takes the last one off,
/// `Enter` sets the rate from it and `Escape` drops it; anything else is
/// ignored. A press of a mouse button anywhere but on the box sets the
/// rate as `Enter` does. The panel closed under an edit drops it. The edit
/// itself starts with a press on the box, through
/// [`ControlButton::RateBox`].
pub(crate) fn edit_rate(
    mut typed: MessageReader<KeyboardInput>,
    mouse: Option<Res<ButtonInput<MouseButton>>>,
    panel: Res<ClockRatePanel>,
    boxes: Query<&Interaction, With<RateBox>>,
    mut draft: ResMut<RateDraft>,
    mut requests: MessageWriter<ClockRequest>,
    mut log: ResMut<ViewerLog>,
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
    let Some(chars) = draft.0.as_mut() else {
        return;
    };
    let mut set = |chars: &str, requests: &mut MessageWriter<ClockRequest>| {
        if let Some(rate) = typed_rate(chars) {
            ViewerLog::clear_refusal(&mut log);
            requests.write(ClockRequest::Rate(rate));
        }
    };
    for key in typed {
        match key {
            Key::Character(text) if text.chars().all(|c| c.is_ascii_digit() || c == '.') => {
                for c in text.chars() {
                    if chars.len() < DRAFT_CHARS {
                        chars.push(c);
                    }
                }
            }
            Key::Backspace => {
                chars.pop();
            }
            Key::Enter => {
                set(chars, &mut requests);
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
        set(chars, &mut requests);
        draft.0 = None;
    }
}

/// Puts the clock's rate in the box, or what is being typed, and paints
/// the box's border in the theme's active colour while it is edited.
fn show_rate(
    net: NetReader,
    draft: Res<RateDraft>,
    theme: Res<Theme>,
    mut boxes: Query<(&Interaction, &mut BorderColor), With<RateBox>>,
    mut texts: Query<&mut Text, With<RateText>>,
) {
    let palette = theme.palette();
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
    let rate = net.outer().clock().and_then(|clock| clock.rate);
    let wanted = draft
        .shown()
        .or_else(|| rate.map(rate_text))
        .unwrap_or_default();
    for mut text in &mut texts {
        if text.0 != wanted {
            text.0.clone_from(&wanted);
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[derive(Debug, Clone)]
    enum DraftOp {
        Begin,
        SetPanelOpen(bool),
        PressChar(char),
        ReleaseChar(char),
        Backspace,
        Enter,
        Escape,
        ClickOutside,
        ClickOnBox,
    }

    fn finite_non_negative_rate() -> BoxedStrategy<f64> {
        prop_oneof![
            2 => Just(0.0),
            1 => Just(-0.0),
            2 => prop::sample::select(vec![
                0.5,
                1.0,
                2.0,
                60.0,
                3600.0,
                f64::MIN_POSITIVE,
                f64::from_bits(1),
                f64::MAX,
            ]),
            5 => any::<f64>()
                .prop_filter("finite", |r| r.is_finite())
                .prop_map(f64::abs),
        ]
        .boxed()
    }

    fn rate_like_string() -> BoxedStrategy<String> {
        let alphabet: Vec<char> = "0123456789.-+eE NainfI".chars().collect();
        prop::collection::vec(prop::sample::select(alphabet), 0..=24)
            .prop_map(|chars| chars.into_iter().collect())
            .boxed()
    }

    fn draft_op_strategy() -> BoxedStrategy<DraftOp> {
        let key_chars: Vec<char> = "0123456789.-a +".chars().collect();
        prop_oneof![
            3 => Just(DraftOp::Begin),
            2 => any::<bool>().prop_map(DraftOp::SetPanelOpen),
            6 => prop::sample::select(key_chars.clone()).prop_map(DraftOp::PressChar),
            2 => prop::sample::select(key_chars).prop_map(DraftOp::ReleaseChar),
            3 => Just(DraftOp::Backspace),
            2 => Just(DraftOp::Enter),
            2 => Just(DraftOp::Escape),
            2 => Just(DraftOp::ClickOutside),
            2 => Just(DraftOp::ClickOnBox),
        ]
        .boxed()
    }

    fn key_input(logical_key: Key, state: ButtonState) -> KeyboardInput {
        KeyboardInput {
            key_code: KeyCode::Digit0,
            logical_key,
            state,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        }
    }

    #[test]
    fn typed_rate_normalizes_negative_zero_and_rejects_invalid() {
        for zero in ["0", "0.0", "-0", "-0.0", "+0.0", "0.", ".0"] {
            let parsed = typed_rate(zero).expect("zero is a valid rate");
            assert_eq!(parsed.to_bits(), 0.0_f64.to_bits(), "{zero}");
            assert!(!parsed.is_sign_negative(), "{zero}");
        }
        assert_eq!(rate_text(-0.0), "0");
        assert_eq!(rate_text(0.0), "0");
        assert_eq!(rate_text(60.0), "60");
        assert_eq!(rate_text(0.5), "0.5");

        for invalid in [
            "",
            ".",
            "-1",
            "-0.0001",
            "NaN",
            "nan",
            "-NaN",
            "inf",
            "+inf",
            "-inf",
            "infinity",
            "-infinity",
            "1.2.3",
            " 1",
            "1 ",
        ] {
            assert_eq!(typed_rate(invalid), None, "{invalid}");
        }
    }

    proptest! {
        #![proptest_config(crate::prop::config(128))]

        #[test]
        fn typed_rate_always_returns_finite_non_negative_positive_zero(
            arbitrary in any::<String>(),
            rate_like in rate_like_string(),
        ) {
            for candidate in [&arbitrary, &rate_like] {
                if let Some(rate) = typed_rate(candidate) {
                    prop_assert!(rate.is_finite());
                    prop_assert!(rate >= 0.0);
                    prop_assert!(!rate.is_sign_negative());
                }
            }
        }

        #[test]
        fn rate_text_and_typed_rate_round_trip_finite_non_negative_rates(
            rate in finite_non_negative_rate(),
        ) {
            let text = rate_text(rate);
            prop_assert!(!text.starts_with('-'));
            let parsed = typed_rate(&text);
            let expected = if rate == 0.0 { 0.0 } else { rate };
            prop_assert_eq!(parsed.map(f64::to_bits), Some(expected.to_bits()));
        }

        #[test]
        fn typed_rate_rejects_negative_and_non_finite_numbers(
            positive in any::<f64>()
                .prop_filter("finite non-zero", |r| r.is_finite() && *r != 0.0)
                .prop_map(f64::abs),
            non_finite in prop::sample::select(vec![f64::NAN, f64::INFINITY, f64::NEG_INFINITY]),
        ) {
            let neg_text = (-positive).to_string();
            prop_assert_eq!(typed_rate(&neg_text), None);
            let bad_text = non_finite.to_string();
            prop_assert_eq!(typed_rate(&bad_text), None);
        }
    }

    proptest! {
        #![proptest_config(crate::prop::config(64))]

        #[test]
        fn rate_draft_editing_matches_model_and_keeps_invariants(
            start_open in any::<bool>(),
            ops in prop::collection::vec(draft_op_strategy(), 0..=40),
        ) {
            let mut world = World::new();
            world.insert_resource(ClockRatePanel { open: start_open });
            world.init_resource::<RateDraft>();
            world.init_resource::<ButtonInput<MouseButton>>();
            world.init_resource::<Messages<KeyboardInput>>();
            world.init_resource::<Messages<ClockRequest>>();
            world.init_resource::<ViewerLog>();
            let box_entity = world.spawn((RateBox, Interaction::None)).id();

            let mut schedule = Schedule::new(Update);
            schedule.add_systems(edit_rate);

            let mut cursor = world
                .resource::<Messages<ClockRequest>>()
                .get_cursor_current();
            let mut model: Option<String> = None;
            let mut panel_open = start_open;

            for op in ops {
                let mut expected_rate: Option<f64> = None;
                match op {
                    DraftOp::Begin => {
                        world.resource_mut::<RateDraft>().begin();
                        // `begin` starts editing from empty, or preserves an edit in progress.
                        let pre_editing = world.resource::<RateDraft>().editing();
                        prop_assert!(pre_editing);
                        if model.is_none() {
                            model = Some(String::new());
                        }
                        schedule.run(&mut world);
                        if !panel_open {
                            model = None;
                        }
                    }
                    DraftOp::SetPanelOpen(open) => {
                        panel_open = open;
                        world.resource_mut::<ClockRatePanel>().open = open;
                        schedule.run(&mut world);
                        if !panel_open {
                            model = None;
                        }
                    }
                    DraftOp::PressChar(ch) => {
                        let key = Key::Character(ch.to_string().into());
                        world.write_message(key_input(key, ButtonState::Pressed));
                        schedule.run(&mut world);
                        if panel_open {
                            if let Some(chars) = model.as_mut()
                                && (ch.is_ascii_digit() || ch == '.')
                                && chars.len() < DRAFT_CHARS
                            {
                                chars.push(ch);
                            }
                        } else {
                            model = None;
                        }
                    }
                    DraftOp::ReleaseChar(ch) => {
                        let key = Key::Character(ch.to_string().into());
                        world.write_message(key_input(key, ButtonState::Released));
                        schedule.run(&mut world);
                        if !panel_open {
                            model = None;
                        }
                    }
                    DraftOp::Backspace => {
                        world.write_message(key_input(Key::Backspace, ButtonState::Pressed));
                        schedule.run(&mut world);
                        if panel_open {
                            if let Some(chars) = model.as_mut() {
                                chars.pop();
                            }
                        } else {
                            model = None;
                        }
                    }
                    DraftOp::Enter => {
                        world.write_message(key_input(Key::Enter, ButtonState::Pressed));
                        schedule.run(&mut world);
                        if panel_open {
                            if let Some(chars) = model.take() {
                                expected_rate = typed_rate(&chars);
                            }
                        } else {
                            model = None;
                        }
                    }
                    DraftOp::Escape => {
                        world.write_message(key_input(Key::Escape, ButtonState::Pressed));
                        schedule.run(&mut world);
                        model = None;
                    }
                    DraftOp::ClickOutside => {
                        *world.get_mut::<Interaction>(box_entity).unwrap() = Interaction::None;
                        world
                            .resource_mut::<ButtonInput<MouseButton>>()
                            .press(MouseButton::Left);
                        schedule.run(&mut world);
                        let mut mouse = world.resource_mut::<ButtonInput<MouseButton>>();
                        mouse.release(MouseButton::Left);
                        mouse.clear();
                        if panel_open {
                            if let Some(chars) = model.take() {
                                expected_rate = typed_rate(&chars);
                            }
                        } else {
                            model = None;
                        }
                    }
                    DraftOp::ClickOnBox => {
                        *world.get_mut::<Interaction>(box_entity).unwrap() = Interaction::Pressed;
                        world
                            .resource_mut::<ButtonInput<MouseButton>>()
                            .press(MouseButton::Left);
                        schedule.run(&mut world);
                        *world.get_mut::<Interaction>(box_entity).unwrap() = Interaction::None;
                        let mut mouse = world.resource_mut::<ButtonInput<MouseButton>>();
                        mouse.release(MouseButton::Left);
                        mouse.clear();
                        if !panel_open {
                            model = None;
                        }
                    }
                }

                let draft = world.resource::<RateDraft>();
                prop_assert_eq!(draft.editing(), model.is_some());
                let expected_shown = model.as_ref().map(|typed| format!("{typed}|"));
                prop_assert_eq!(draft.shown(), expected_shown);
                if let Some(shown) = draft.shown() {
                    prop_assert!(shown.ends_with('|'));
                    prop_assert!(shown.len() <= DRAFT_CHARS + 1);
                    let valid_body = shown[..shown.len() - 1]
                        .chars()
                        .all(|c| c.is_ascii_digit() || c == '.');
                    prop_assert!(valid_body);
                }

                let emitted: Vec<ClockRequest> = cursor
                    .read(world.resource::<Messages<ClockRequest>>())
                    .copied()
                    .collect();
                match expected_rate {
                    Some(rate) => {
                        prop_assert_eq!(emitted.len(), 1);
                        let matched = match emitted[0] {
                            ClockRequest::Rate(actual) => {
                                prop_assert!(actual.is_finite());
                                prop_assert!(actual >= 0.0);
                                prop_assert!(!actual.is_sign_negative());
                                actual.to_bits() == rate.to_bits()
                            }
                            _ => false,
                        };
                        prop_assert!(matched);
                    }
                    None => {
                        prop_assert!(emitted.is_empty());
                    }
                }
            }
        }
    }
}
