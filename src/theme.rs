//! Light and dark: one [`Palette`] per [`Theme`], and the system that
//! repaints everything tagged with a [`Paint`] role when the theme changes.
//!
//! The theme is data, not rendering, so [`ThemePlugin`] runs under
//! `MinimalPlugins` too: it touches `ClearColor`, `TextColor` and
//! `BackgroundColor`, which are plain components. The colours that live in
//! render assets (place and token materials, transition sprites) are
//! repainted by [`RenderPlugin`](crate::RenderPlugin).

use bevy::prelude::*;

/// Which palette the app is drawn with.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Theme {
    /// Dark ink on a pale page.
    Light,
    /// Pale ink on a dark page — the default.
    #[default]
    Dark,
}

impl Theme {
    /// The other one.
    pub fn toggled(self) -> Self {
        match self {
            Theme::Light => Theme::Dark,
            Theme::Dark => Theme::Light,
        }
    }

    /// The colours this theme draws with.
    pub fn palette(self) -> Palette {
        match self {
            Theme::Light => Palette::LIGHT,
            Theme::Dark => Palette::DARK,
        }
    }
}

/// How opaque node fills and labels are, out of 255: enough to read, and
/// little enough that an arc drawn under them still shows faintly.
pub const NODE_ALPHA: u8 = 217;

/// Every colour the app draws with, for one theme.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    /// The page behind everything: the `ClearColor`.
    pub page: Color,
    /// A place's fill. Node fills are slightly see-through, so an arc
    /// that passes under a node still shows faintly.
    pub place_fill: Color,
    /// A place's outline.
    pub place_outline: Color,
    /// A place's fill while a firing takes its inputs from it.
    pub place_input: Color,
    /// A place's fill while a firing puts its outputs into it.
    pub place_output: Color,
    /// A transition that cannot fire.
    pub transition_idle: Color,
    /// A transition that could fire.
    pub transition_enabled: Color,
    /// A transition the Fire or Step under way launched.
    pub transition_selected: Color,
    /// A transition whose function is running.
    pub transition_running: Color,
    /// A transition with a firing reserved, waiting for its launch, and
    /// none in flight: violet, apart from the gold of a running one, and
    /// outlined in dashes ([`held_reserved`](Palette::held_reserved)).
    pub transition_reserved: Color,
    /// The dashed ring round a token a firing reserved holds, and the
    /// dashed outline of a transition with a reservation: a deeper tone of
    /// [`transition_reserved`](Palette::transition_reserved), which reads
    /// on a place's fill and on a token.
    pub held_reserved: Color,
    /// The solid ring round a token a firing in flight holds (one a read
    /// arc reads): a deeper tone of the running gold, which reads on a
    /// place's fill and on a token.
    pub held_running: Color,
    /// A transition whose firing just failed.
    pub transition_failed: Color,
    /// A transition switched off.
    pub transition_switched_off: Color,
    /// A token.
    pub token: Color,
    /// An arc that moves tokens.
    pub arc: Color,
    /// An input arc that leaves its tokens in their place: a read, survey
    /// or inhibitor arc.
    pub arc_read: Color,
    /// Text, on the page and in the bar.
    pub text: Color,
    /// A place's or transition's name and count: [`text`](Self::text),
    /// slightly see-through like the node fills.
    pub label: Color,
    /// The control bar.
    pub bar: Color,
    /// A button at rest.
    pub button_idle: Color,
    /// A button under the pointer.
    pub button_hover: Color,
    /// A button whose mode is on, or that is being pressed.
    pub button_active: Color,
    /// The text on a button.
    pub button_text: Color,
    /// The hover tooltip's background.
    pub tooltip: Color,
    /// The ring around the node or token the inspector is showing.
    pub selection: Color,
    /// The dotted outline of a group's frame: faint, so it gathers the
    /// group's nodes without competing with them.
    pub group_frame: Color,
    /// A group's title.
    pub group_title: Color,
}

impl Palette {
    /// The light palette.
    pub const LIGHT: Palette = Palette {
        page: Color::srgb_u8(250, 250, 250),
        place_fill: Color::srgba_u8(214, 236, 255, NODE_ALPHA),
        place_outline: Color::srgb_u8(43, 108, 176),
        place_input: Color::srgba_u8(255, 224, 150, NODE_ALPHA),
        place_output: Color::srgba_u8(178, 236, 196, NODE_ALPHA),
        transition_idle: Color::srgba_u8(226, 232, 240, NODE_ALPHA),
        transition_enabled: Color::srgba_u8(154, 230, 180, NODE_ALPHA),
        transition_selected: Color::srgba_u8(246, 173, 85, NODE_ALPHA),
        transition_running: Color::srgba_u8(246, 224, 94, NODE_ALPHA),
        transition_reserved: Color::srgba_u8(214, 188, 250, NODE_ALPHA),
        held_reserved: Color::srgb_u8(128, 90, 213),
        held_running: Color::srgb_u8(214, 158, 46),
        transition_failed: Color::srgba_u8(252, 129, 129, NODE_ALPHA),
        transition_switched_off: Color::srgba_u8(203, 213, 224, NODE_ALPHA),
        token: Color::srgb_u8(26, 54, 93),
        arc: Color::srgb_u8(45, 55, 72),
        arc_read: Color::srgb_u8(160, 174, 192),
        text: Color::srgb_u8(26, 32, 44),
        label: Color::srgba_u8(26, 32, 44, NODE_ALPHA),
        bar: Color::srgb_u8(237, 242, 247),
        button_idle: Color::srgb_u8(226, 232, 240),
        button_hover: Color::srgb_u8(203, 213, 224),
        button_active: Color::srgb_u8(144, 205, 244),
        button_text: Color::srgb_u8(26, 32, 44),
        tooltip: Color::srgb_u8(255, 255, 255),
        selection: Color::srgb_u8(184, 50, 128),
        group_frame: Color::srgba_u8(43, 108, 176, 90),
        group_title: Color::srgba_u8(43, 108, 176, 200),
    };

    /// The dark palette.
    pub const DARK: Palette = Palette {
        page: Color::srgb_u8(26, 27, 31),
        place_fill: Color::srgba_u8(30, 58, 86, NODE_ALPHA),
        place_outline: Color::srgb_u8(99, 179, 237),
        place_input: Color::srgba_u8(116, 66, 16, NODE_ALPHA),
        place_output: Color::srgba_u8(34, 84, 61, NODE_ALPHA),
        transition_idle: Color::srgba_u8(45, 55, 72, NODE_ALPHA),
        transition_enabled: Color::srgba_u8(39, 103, 73, NODE_ALPHA),
        transition_selected: Color::srgba_u8(192, 86, 33, NODE_ALPHA),
        transition_running: Color::srgba_u8(183, 121, 31, NODE_ALPHA),
        transition_reserved: Color::srgba_u8(85, 60, 154, NODE_ALPHA),
        held_reserved: Color::srgb_u8(183, 148, 244),
        held_running: Color::srgb_u8(246, 224, 94),
        transition_failed: Color::srgba_u8(197, 48, 48, NODE_ALPHA),
        transition_switched_off: Color::srgba_u8(74, 85, 104, NODE_ALPHA),
        token: Color::srgb_u8(247, 250, 252),
        arc: Color::srgb_u8(160, 174, 192),
        arc_read: Color::srgb_u8(74, 85, 104),
        text: Color::srgb_u8(226, 232, 240),
        label: Color::srgba_u8(226, 232, 240, NODE_ALPHA),
        bar: Color::srgb_u8(45, 55, 72),
        button_idle: Color::srgb_u8(74, 85, 104),
        button_hover: Color::srgb_u8(113, 128, 150),
        button_active: Color::srgb_u8(49, 130, 206),
        button_text: Color::srgb_u8(247, 250, 252),
        tooltip: Color::srgb_u8(45, 55, 72),
        selection: Color::srgb_u8(246, 135, 179),
        group_frame: Color::srgba_u8(99, 179, 237, 80),
        group_title: Color::srgba_u8(99, 179, 237, 200),
    };

    /// An arc whose `does` this version does not know: a neutral grey as
    /// light as the arc colour and the read arc's together, so that it is
    /// neither of them in either theme.
    pub fn arc_unknown(&self) -> Color {
        let (arc, read) = (self.arc.to_srgba(), self.arc_read.to_srgba());
        let grey = (arc.red + arc.green + arc.blue + read.red + read.green + read.blue) / 6.0;
        Color::srgb(grey, grey, grey)
    }

    /// The ring round a token that holds nets: the badge's colour, the
    /// place outline's, opaque, which stands off the place's fill as the
    /// place's own outline does and off the token in either theme.
    pub fn nets_ring(&self) -> Color {
        self.badge()
    }

    /// The disc of the badge on a token that holds nets, shown while it is
    /// hovered or selected: the place outline's colour, opaque, which
    /// stands off both the token and the place's fill in either theme.
    pub fn badge(&self) -> Color {
        self.place_outline.with_alpha(1.0)
    }

    /// The count on that badge, and the outline around it: the page's
    /// colour, which contrasts with the disc in either theme.
    pub fn badge_text(&self) -> Color {
        self.page.with_alpha(1.0)
    }

    /// The banner that says how many tokens the token filter hides: the
    /// colour of a transition a Fire or a Step launched, opaque, which stands out of
    /// the bar in either theme and reads with the button text on it.
    pub fn banner(&self) -> Color {
        self.transition_selected.with_alpha(1.0)
    }

    /// The ring around an inner place an outer firing just touched (DESIGN
    /// §3.5): the colour of a transition a step chose, the one firing,
    /// opaque.
    pub fn firing(&self) -> Color {
        self.transition_selected.with_alpha(1.0)
    }

    /// The side panel's backdrop: the page a quarter darker, opaque. A
    /// pane's drawing sits on the page's colour, since its camera clears to
    /// it, so the backdrop shows only where the drawing does not cover it.
    /// The panel wore the bar's colour throughout at first, which in the
    /// dark theme is the idle transition's fill, and the first look on
    /// screen (2026-10-13) found every box that could not fire gone into
    /// it.
    pub fn panel(&self) -> Color {
        let page = self.page.to_srgba();
        Color::srgb(page.red * 0.75, page.green * 0.75, page.blue * 0.75)
    }

    /// The colour a [`Paint`] role stands for.
    pub fn of(&self, paint: Paint) -> Color {
        match paint {
            Paint::Text => self.text,
            Paint::Label => self.label,
            Paint::ButtonText => self.button_text,
            Paint::Bar => self.bar,
            Paint::Tooltip => self.tooltip,
            Paint::Selection => self.selection,
            Paint::GroupTitle => self.group_title,
            Paint::Panel => self.panel(),
            Paint::Active => self.button_active,
        }
    }
}

/// Which palette colour an entity is painted with.
///
/// Put one on an entity with a `TextColor` (which is then what is painted)
/// or with only a `BackgroundColor`, and the theme system keeps that colour
/// equal to the palette's, now and after every theme change. Colours that depend on state as well as theme (transitions,
/// places, buttons) are painted by their own systems instead.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Paint {
    /// [`Palette::text`].
    Text,
    /// [`Palette::label`]: the names and counts drawn beside nodes.
    Label,
    /// [`Palette::button_text`].
    ButtonText,
    /// [`Palette::bar`].
    Bar,
    /// [`Palette::tooltip`].
    Tooltip,
    /// [`Palette::selection`]. The selection ring is a gizmo, redrawn every
    /// frame in `palette.of(Paint::Selection)`, so it follows the theme
    /// without any entity carrying this role.
    Selection,
    /// [`Palette::group_title`]: the name over a group's frame.
    GroupTitle,
    /// [`Palette::panel`]: the side panel's backdrop.
    Panel,
    /// [`Palette::button_active`]: the colour of what the history lights,
    /// the inspector's `live` row while the drawing follows it.
    Active,
}

/// The [`Theme`] resource, `ClearColor`, and the system that applies the
/// palette to every [`Paint`]ed entity. Part of
/// [`RenderPlugin`](crate::RenderPlugin); add it alone to test themes
/// headless.
#[derive(Debug, Default, Clone, Copy)]
pub struct ThemePlugin;

impl Plugin for ThemePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Theme>()
            .init_resource::<ClearColor>()
            .add_systems(Update, apply_paint);
    }
}

/// Repaints everything when the theme changes, and anything newly
/// [`Paint`]ed whenever it appears.
fn apply_paint(
    theme: Res<Theme>,
    mut clear: ResMut<ClearColor>,
    mut painted: Query<(
        Ref<Paint>,
        Option<&mut TextColor>,
        Option<&mut BackgroundColor>,
    )>,
) {
    let palette = theme.palette();
    let all = theme.is_changed();
    if all {
        clear.0 = palette.page;
    }
    for (paint, text, background) in &mut painted {
        if !all && !paint.is_added() {
            continue;
        }
        let colour = palette.of(*paint);
        // A UI text node carries a `BackgroundColor` too (Bevy's `Node`
        // requires one), so the role colours the text and leaves the
        // background alone; only an entity without text is filled.
        if let Some(mut text) = text {
            text.0 = colour;
        } else if let Some(mut background) = background {
            background.0 = colour;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_THEMES: [Theme; 2] = [Theme::Light, Theme::Dark];
    const ALL_PAINTS: [Paint; 9] = [
        Paint::Text,
        Paint::Label,
        Paint::ButtonText,
        Paint::Bar,
        Paint::Tooltip,
        Paint::Selection,
        Paint::GroupTitle,
        Paint::Panel,
        Paint::Active,
    ];

    fn channels_in_unit_range(colour: Color) -> bool {
        let s = colour.to_srgba();
        [s.red, s.green, s.blue, s.alpha]
            .into_iter()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(&v))
    }

    fn is_opaque(colour: Color) -> bool {
        colour.to_srgba().alpha.to_bits() == 1.0_f32.to_bits()
    }

    #[test]
    fn built_in_themes_and_palettes_satisfy_colour_invariants() {
        for theme in ALL_THEMES {
            assert_eq!(theme.toggled().toggled(), theme);
            assert_ne!(theme.toggled(), theme);

            let p = theme.palette();
            let opaque_fields = [
                p.page,
                p.place_outline,
                p.held_reserved,
                p.held_running,
                p.token,
                p.arc,
                p.arc_read,
                p.text,
                p.bar,
                p.button_idle,
                p.button_hover,
                p.button_active,
                p.button_text,
                p.tooltip,
                p.selection,
            ];
            for colour in opaque_fields {
                assert!(channels_in_unit_range(colour), "{theme:?}: {colour:?}");
                assert!(is_opaque(colour), "{theme:?}: {colour:?}");
            }

            let node_alpha_fields = [
                p.place_fill,
                p.place_input,
                p.place_output,
                p.transition_idle,
                p.transition_enabled,
                p.transition_selected,
                p.transition_running,
                p.transition_reserved,
                p.transition_failed,
                p.transition_switched_off,
                p.label,
            ];
            for colour in node_alpha_fields {
                assert!(channels_in_unit_range(colour), "{theme:?}: {colour:?}");
                assert_eq!(
                    colour.to_srgba().to_u8_array()[3],
                    NODE_ALPHA,
                    "{theme:?}: {colour:?}"
                );
            }

            for colour in [p.group_frame, p.group_title] {
                assert!(channels_in_unit_range(colour), "{theme:?}: {colour:?}");
                let alpha = colour.to_srgba().alpha;
                assert!(alpha > 0.0 && alpha < 1.0, "{theme:?}: {colour:?}");
            }

            let derived_opaque = [
                p.arc_unknown(),
                p.nets_ring(),
                p.badge(),
                p.badge_text(),
                p.banner(),
                p.firing(),
                p.panel(),
            ];
            for colour in derived_opaque {
                assert!(channels_in_unit_range(colour), "{theme:?}: {colour:?}");
                assert!(is_opaque(colour), "{theme:?}: {colour:?}");
            }

            let unknown = p.arc_unknown().to_srgba();
            assert_eq!(unknown.red.to_bits(), unknown.green.to_bits());
            assert_eq!(unknown.green.to_bits(), unknown.blue.to_bits());
            assert_ne!(p.arc_unknown(), p.arc);
            assert_ne!(p.arc_unknown(), p.arc_read);

            let page = p.page.to_srgba();
            let panel = p.panel().to_srgba();
            assert!(panel.red < page.red && panel.green < page.green && panel.blue < page.blue);

            assert_eq!(p.nets_ring(), p.badge());
            assert_eq!(p.banner(), p.firing());

            for paint in ALL_PAINTS {
                assert!(channels_in_unit_range(p.of(paint)), "{theme:?}: {paint:?}");
            }
        }
    }

    mod prop_tests {
        use proptest::prelude::*;

        use super::*;

        fn srgba_strategy() -> impl Strategy<Value = Color> {
            (0.0f32..=1.0, 0.0f32..=1.0, 0.0f32..=1.0, 0.0f32..=1.0)
                .prop_map(|(r, g, b, a)| Color::srgba(r, g, b, a))
        }

        fn theme_strategy() -> impl Strategy<Value = Theme> {
            prop_oneof![Just(Theme::Light), Just(Theme::Dark)]
        }

        proptest! {
            #![proptest_config(crate::prop::config(128))]

            #[test]
            fn theme_toggled_is_fixpoint_free_involution(theme in theme_strategy()) {
                prop_assert_ne!(theme.toggled(), theme);
                prop_assert_eq!(theme.toggled().toggled(), theme);
            }

            #[test]
            fn palette_derived_colours_preserve_channel_and_alpha_invariants(
                base in theme_strategy(),
                page in srgba_strategy(),
                arc in srgba_strategy(),
                arc_read in srgba_strategy(),
                place_outline in srgba_strategy(),
                transition_selected in srgba_strategy(),
            ) {
                let mut palette = base.palette();
                palette.page = page;
                palette.arc = arc;
                palette.arc_read = arc_read;
                palette.place_outline = place_outline;
                palette.transition_selected = transition_selected;

                let unknown = palette.arc_unknown();
                prop_assert!(channels_in_unit_range(unknown));
                prop_assert!(is_opaque(unknown));
                let unknown_s = unknown.to_srgba();
                prop_assert_eq!(unknown_s.red.to_bits(), unknown_s.green.to_bits());
                prop_assert_eq!(unknown_s.green.to_bits(), unknown_s.blue.to_bits());

                let panel = palette.panel();
                prop_assert!(channels_in_unit_range(panel));
                prop_assert!(is_opaque(panel));
                let page_s = page.to_srgba();
                let panel_s = panel.to_srgba();
                prop_assert!(panel_s.red <= page_s.red);
                prop_assert!(panel_s.green <= page_s.green);
                prop_assert!(panel_s.blue <= page_s.blue);
                prop_assert!((panel_s.red - page_s.red * 0.75).abs() <= 1e-6);
                prop_assert!((panel_s.green - page_s.green * 0.75).abs() <= 1e-6);
                prop_assert!((panel_s.blue - page_s.blue * 0.75).abs() <= 1e-6);

                for derived in [
                    palette.nets_ring(),
                    palette.badge(),
                    palette.badge_text(),
                    palette.banner(),
                    palette.firing(),
                ] {
                    prop_assert!(channels_in_unit_range(derived));
                    prop_assert!(is_opaque(derived));
                }
                prop_assert_eq!(palette.nets_ring(), palette.badge());
                prop_assert_eq!(palette.banner(), palette.firing());

                for paint in ALL_PAINTS {
                    prop_assert!(channels_in_unit_range(palette.of(paint)));
                }
            }
        }
    }
}
