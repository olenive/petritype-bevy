//! The filter bar: a panel down the left-hand side that lists the keys of
//! the shown places and their values, and sets the [`TokenFilter`] (DESIGN
//! §3.6).
//!
//! Bevy UI, so this needs `DefaultPlugins`; it is added by
//! [`RenderPlugin`](crate::RenderPlugin). Each key is a heading with a
//! `tabs` switch, a key a token may lack marked `(may be absent)`, and below
//! it the key's values as toggles: a value on is accepted by the key's
//! `one_of`, and a key with no value on has none, so "all birds" is one
//! click and "birds and mammals" two. With `tabs` on,
//! the key's toggles give way to one tab per value and `all`, one of them
//! chosen. The values come from
//! [`NetView::distinct`](crate::NetView::distinct). A key that is a number
//! with a fraction ([`NetView::is_fraction_key`](crate::NetView::is_fraction_key))
//! is compared by order only, so no filter asks it for a value: it is
//! listed with a line saying so, and no toggles or tabs. The panel is rebuilt
//! only when what it lists changes (the keys, their values, which key has
//! tabs), and its buttons are lit from the filter every frame.

use bevy::input::mouse::MouseWheel;
use bevy::prelude::*;
use petritype::KeyValue;

use crate::controls::{BAR_HEIGHT, truncate};
use crate::filter::{FilterBar, TokenFilter, project_blocker, query_text, shown_keys};
use crate::inspector::scroll_with_wheel;
use crate::mirror::MirrorSystems;
use crate::reader::{Epoch, KeySummary, NetReader};
use crate::remote::RemoteNet;
use crate::theme::{Paint, Palette, Theme};
use crate::view::ViewIndex;

/// The width of the filter bar, in logical pixels.
pub const FILTER_BAR_WIDTH: f32 = 240.0;
/// How many values of one key the bar lists.
const MAX_VALUES: usize = 40;
/// The longest value a toggle shows.
const VALUE_CHARS: usize = 24;
/// How much of a button's colour a button that would do nothing keeps.
const DIM: f32 = 0.35;
/// What the bar says under a key that is a number with a fraction, in
/// place of its values.
const FRACTION_KEY: &str = "numbers with a fraction: not filtered by value";

/// The bar, its buttons and its scrolling.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct FilterBarPlugin;

impl Plugin for FilterBarPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, setup_bar).add_systems(
            Update,
            (
                press_filter_buttons
                    .after(MirrorSystems::Build)
                    .before(MirrorSystems::Step),
                (show_bar, rebuild_bar, style_filter_buttons, scroll_bar)
                    .chain()
                    .after(MirrorSystems::Refresh),
            ),
        );
    }
}

/// Marks the bar's root.
#[derive(Component, Debug, Clone, Copy, Default)]
pub(crate) struct FilterBarRoot;

/// What a button of the bar does.
#[derive(Component, Debug, Clone, PartialEq, Eq)]
pub(crate) enum FilterButton {
    /// Turns a value of a key on or off: [`TokenFilter::toggle`].
    Value { key: String, value: KeyValue },
    /// Turns tabs mode on or off for a key: [`TokenFilter::set_tabs`].
    Tabs(String),
    /// Chooses a tab, `None` being "all": [`TokenFilter::select_tab`].
    Tab(Option<KeyValue>),
    /// Clears the filter: [`TokenFilter::clear`].
    Clear,
    /// Turns the projection on or off: [`TokenFilter::projected`]. Dim, with
    /// a tooltip saying why, unless the net is remote, on a pipe, and the
    /// filter hides something.
    Project,
}

impl FilterButton {
    /// Whether the button is lit: its value on, its key in tabs mode, its
    /// tab chosen.
    fn lit(&self, filter: &TokenFilter) -> bool {
        match self {
            FilterButton::Value { key, value } => filter.is_on(key, value),
            FilterButton::Tabs(key) => filter.tabs.as_deref() == Some(key.as_str()),
            FilterButton::Tab(value) => filter.tabs.is_some() && filter.tab == *value,
            FilterButton::Clear => false,
            FilterButton::Project => filter.projected,
        }
    }
}

/// What the bar lists, compared to decide whether to rebuild it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Listing {
    /// Each key with its values, in order; `None` for a key that is a
    /// number with a fraction, which offers none.
    keys: Vec<(KeySummary, Option<Vec<KeyValue>>)>,
    /// The key in tabs mode.
    tabs: Option<String>,
    /// Whether the filter is active, for the clear button and its text.
    filter: Option<String>,
}

/// The bar's root: a column on the left, below the control bar, hidden
/// until opened.
fn setup_bar(mut commands: Commands, theme: Res<Theme>) {
    commands.spawn((
        FilterBarRoot,
        Node {
            position_type: PositionType::Absolute,
            top: Val::Px(BAR_HEIGHT),
            left: Val::Px(0.0),
            bottom: Val::Px(0.0),
            width: Val::Px(FILTER_BAR_WIDTH),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            row_gap: Val::Px(6.0),
            padding: UiRect::all(Val::Px(12.0)),
            overflow: Overflow::scroll_y(),
            ..default()
        },
        ScrollPosition::default(),
        BackgroundColor(theme.palette().bar),
        Paint::Bar,
        // So that the pointer over the bar is known to be over UI.
        Interaction::None,
        Name::new("petritype filter bar"),
    ));
}

/// Shows or hides the bar to match [`FilterBar::open`].
fn show_bar(bar: Res<FilterBar>, mut root: Query<&mut Node, With<FilterBarRoot>>) {
    if !bar.is_changed() {
        return;
    }
    let wanted = if bar.open {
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

/// Rebuilds the bar's rows when what it lists has changed: on opening, when
/// the net or the shown part changes, when a key gains a value, or when a
/// key goes in or out of tabs mode. The values are read only while the bar
/// is open, and only when the net may have changed.
#[allow(clippy::too_many_arguments)]
fn rebuild_bar(
    mut commands: Commands,
    net: NetReader,
    bar: Res<FilterBar>,
    filter: Res<TokenFilter>,
    index: Res<ViewIndex>,
    theme: Res<Theme>,
    root: Query<(Entity, Option<&Children>), With<FilterBarRoot>>,
    mut seen: Local<Option<(Epoch, u64, Option<u64>)>>,
    mut listed: Local<Option<Listing>>,
) {
    if !bar.open {
        *seen = None;
        *listed = None;
        return;
    }
    let Ok((root, children)) = root.single() else {
        return;
    };
    let net = net.view();
    let stamp = (
        net.epoch(),
        net.version(),
        net.remote().map(RemoteNet::revision),
    );
    let moved = *seen != Some(stamp) || index.is_changed() || bar.is_changed();
    if !moved && !filter.is_changed() {
        return;
    }
    *seen = Some(stamp);
    let keys = match (moved, listed.as_ref()) {
        (false, Some(listing)) => listing.keys.clone(),
        _ => shown_keys(&net, &index)
            .into_iter()
            .map(|key| {
                let values = (!net.is_fraction_key(&key.name)).then(|| net.distinct(&key.name));
                (key, values)
            })
            .collect(),
    };
    let names = |place| {
        net.place(place)
            .map(|info| info.name)
            .unwrap_or_else(|| "<unknown>".to_string())
    };
    let listing = Listing {
        keys,
        tabs: filter.tabs.clone(),
        filter: filter
            .is_active()
            .then(|| query_text(&filter.effective(), names)),
    };
    if listed.as_ref() == Some(&listing) {
        return;
    }
    for child in children.into_iter().flatten() {
        commands.entity(*child).despawn();
    }
    spawn_rows(&mut commands, root, &listing, &theme.palette());
    *listed = Some(listing);
}

/// The bar's rows, as children of its root.
fn spawn_rows(commands: &mut Commands, root: Entity, listing: &Listing, palette: &Palette) {
    let text = |text: String, size: f32| {
        (
            Text::new(text),
            TextFont::from_font_size(size),
            TextColor(palette.text),
            Paint::Text,
        )
    };
    commands.spawn((text("Token filter".into(), 17.0), ChildOf(root)));
    if listing.keys.is_empty() {
        commands.spawn((
            text("No place shown declares keys.".into(), 13.0),
            ChildOf(root),
        ));
    }
    for (summary, values) in &listing.keys {
        let key = &summary.name;
        let heading = commands
            .spawn((
                Node {
                    flex_direction: FlexDirection::Row,
                    justify_content: JustifyContent::SpaceBetween,
                    align_items: AlignItems::Center,
                    margin: UiRect::top(Val::Px(6.0)),
                    ..default()
                },
                ChildOf(root),
            ))
            .id();
        commands.spawn((text(summary.text(), 14.0), ChildOf(heading)));
        let Some(values) = values else {
            commands.spawn((text(FRACTION_KEY.into(), 12.0), ChildOf(root)));
            continue;
        };
        spawn_button(
            commands,
            heading,
            FilterButton::Tabs(key.clone()),
            "tabs",
            palette,
        );
        let row = commands
            .spawn((
                Node {
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: Val::Px(4.0),
                    row_gap: Val::Px(4.0),
                    ..default()
                },
                ChildOf(root),
            ))
            .id();
        let tabs = listing.tabs.as_deref() == Some(key.as_str());
        if tabs {
            spawn_button(commands, row, FilterButton::Tab(None), "all", palette);
        }
        for value in values.iter().take(MAX_VALUES) {
            let button = if tabs {
                FilterButton::Tab(Some(value.clone()))
            } else {
                FilterButton::Value {
                    key: key.clone(),
                    value: value.clone(),
                }
            };
            spawn_button(
                commands,
                row,
                button,
                &truncate(&value.to_string(), VALUE_CHARS),
                palette,
            );
        }
        if values.is_empty() {
            commands.spawn((text("no values".into(), 12.0), ChildOf(row)));
        } else if values.len() > MAX_VALUES {
            commands.spawn((
                text(format!("... and {} more", values.len() - MAX_VALUES), 12.0),
                ChildOf(row),
            ));
        }
    }
    if let Some(filter) = &listing.filter {
        commands.spawn((
            Node {
                margin: UiRect::top(Val::Px(10.0)),
                ..default()
            },
            text(format!("showing {filter}"), 12.0),
            ChildOf(root),
        ));
    }
    // The projection, offered whatever the filter: dim when it would do
    // nothing, and the tooltip says why.
    let row = commands
        .spawn((
            Node {
                flex_direction: FlexDirection::Row,
                column_gap: Val::Px(4.0),
                margin: UiRect::top(Val::Px(6.0)),
                ..default()
            },
            ChildOf(root),
        ))
        .id();
    spawn_button(commands, row, FilterButton::Project, "Project", palette);
    if listing.filter.is_some() {
        spawn_button(commands, row, FilterButton::Clear, "clear", palette);
    }
}

/// One button of the bar, with its label.
fn spawn_button(
    commands: &mut Commands,
    parent: Entity,
    button: FilterButton,
    label: &str,
    palette: &Palette,
) {
    commands
        .spawn((
            Button,
            button,
            Node {
                padding: UiRect::axes(Val::Px(8.0), Val::Px(3.0)),
                ..default()
            },
            BackgroundColor(palette.button_idle),
            ChildOf(parent),
        ))
        .with_children(|b| {
            b.spawn((
                Text::new(label),
                TextFont::from_font_size(13.0),
                TextColor(palette.button_text),
                Paint::ButtonText,
            ));
        });
}

/// Acts on a press of one of the bar's buttons. A dim Project does
/// nothing.
fn press_filter_buttons(
    buttons: Query<(&Interaction, &FilterButton), Changed<Interaction>>,
    net: NetReader,
    mut filter: ResMut<TokenFilter>,
) {
    for (interaction, button) in &buttons {
        if *interaction != Interaction::Pressed {
            continue;
        }
        match button {
            FilterButton::Project => {
                // Off is always allowed; on only when it would do something.
                if filter.projected || project_blocker(net.view().remote(), &filter).is_none() {
                    filter.projected = !filter.projected;
                }
            }
            FilterButton::Value { key, value } => filter.toggle(key, value.clone()),
            FilterButton::Tabs(key) => {
                let off = filter.tabs.as_deref() == Some(key.as_str());
                filter.set_tabs((!off).then(|| key.clone()));
            }
            FilterButton::Tab(value) => filter.select_tab(value.clone()),
            FilterButton::Clear => filter.clear(),
        }
    }
}

/// Colours each of the bar's buttons by whether it is lit and where the
/// pointer is; Project is dim while the projection would do nothing.
fn style_filter_buttons(
    filter: Res<TokenFilter>,
    theme: Res<Theme>,
    net: NetReader,
    mut buttons: Query<(&Interaction, &FilterButton, &mut BackgroundColor)>,
) {
    let palette = theme.palette();
    let project_off = project_blocker(net.view().remote(), &filter).is_some();
    for (interaction, button, mut background) in &mut buttons {
        let dim = *button == FilterButton::Project && project_off;
        let colour = match interaction {
            _ if dim => palette.button_idle.with_alpha(DIM),
            Interaction::Pressed => palette.button_active,
            _ if button.lit(&filter) => palette.button_active,
            Interaction::Hovered => palette.button_hover,
            Interaction::None => palette.button_idle,
        };
        if background.0 != colour {
            background.0 = colour;
        }
    }
}

/// The wheel scrolls the bar while the pointer is over it.
fn scroll_bar(
    mut wheel: MessageReader<MouseWheel>,
    mut root: Query<(&Interaction, &mut ScrollPosition, &ComputedNode), With<FilterBarRoot>>,
) {
    scroll_with_wheel(
        &mut wheel,
        root.iter_mut()
            .filter(|(interaction, _, _)| **interaction != Interaction::None)
            .map(|(_, scroll, computed)| (scroll, computed)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mirror::MirrorPlugin;
    use crate::remote::testing::live_zoo;

    /// The mirror and the bar, headless, on the small net with keys.
    fn bar_app() -> App {
        let (remote, _handle) = live_zoo();
        bar_app_on(|app| {
            app.insert_resource(remote);
        })
    }

    /// The mirror and the bar, headless, on the net `source` inserts.
    fn bar_app_on(source: impl FnOnce(&mut App)) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(MirrorPlugin);
        source(&mut app);
        app.init_resource::<Theme>()
            .add_message::<MouseWheel>()
            .add_plugins(FilterBarPlugin);
        app.update();
        app.update();
        app
    }

    /// Every text the bar shows.
    fn bar_texts(app: &mut App) -> Vec<String> {
        let mut query = app.world_mut().query::<&Text>();
        query.iter(app.world()).map(|text| text.0.clone()).collect()
    }

    fn filter_buttons(app: &mut App) -> Vec<FilterButton> {
        let mut query = app.world_mut().query::<&FilterButton>();
        query.iter(app.world()).cloned().collect()
    }

    fn press(app: &mut App, wanted: &FilterButton) {
        let mut query = app.world_mut().query::<(&FilterButton, &mut Interaction)>();
        let mut found = false;
        for (button, mut interaction) in query.iter_mut(app.world_mut()) {
            if button == wanted {
                *interaction = Interaction::Pressed;
                found = true;
            }
        }
        assert!(found, "no {wanted:?} in the bar");
        app.update();
    }

    fn value(key: &str, value: &str) -> FilterButton {
        FilterButton::Value {
            key: key.into(),
            value: value.into(),
        }
    }

    fn filter(app: &App) -> TokenFilter {
        app.world().resource::<TokenFilter>().clone()
    }

    /// The colour of the bar's Project button.
    fn project_colour(app: &mut App) -> Color {
        let mut query = app.world_mut().query::<(&FilterButton, &BackgroundColor)>();
        query
            .iter(app.world())
            .find(|(button, _)| **button == FilterButton::Project)
            .map(|(_, colour)| colour.0)
            .expect("a Project button")
    }

    #[test]
    fn project_is_lit_only_over_a_pipe_with_a_filter_set_and_projects_when_pressed() {
        use crate::remote::testing::live_zoo;
        let (remote, handle) = live_zoo();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(MirrorPlugin)
            .insert_resource(remote)
            .init_resource::<Theme>()
            .add_message::<MouseWheel>()
            .add_plugins(FilterBarPlugin);
        app.update();
        app.world_mut().resource_mut::<FilterBar>().open = true;
        app.update();
        app.update();
        let palette = app.world().resource::<Theme>().palette();
        let dim = palette.button_idle.with_alpha(DIM);
        assert!(filter_buttons(&mut app).contains(&FilterButton::Project));
        assert_eq!(project_colour(&mut app), dim, "no filter to project");
        press(&mut app, &FilterButton::Project);
        assert!(!filter(&app).projected, "a dim Project does nothing");

        press(&mut app, &value("class", "Mammal"));
        app.update();
        assert_ne!(project_colour(&mut app), dim, "a filter over a pipe");
        handle.take_sent();
        press(&mut app, &FilterButton::Project);
        assert!(filter(&app).projected);
        app.update();
        let methods: Vec<String> = handle
            .sent_requests()
            .into_iter()
            .map(|(_, method, _)| method)
            .collect();
        assert_eq!(methods, ["set_filter", "get_state"]);
        assert_eq!(
            project_colour(&mut app),
            palette.button_active,
            "on, lit in the active colour"
        );
    }

    #[test]
    fn project_says_why_not_for_a_net_in_process_a_connection_without_set_filter_and_no_filter() {
        use crate::remote::testing::live_zoo;
        use crate::remote::{RemoteNet, ScriptedTransport, Transport, TransportError};

        /// A pipe that takes no `set_filter`, as a transport may say.
        struct NoFilters(ScriptedTransport);
        impl Transport for NoFilters {
            fn send(&mut self, line: &str) -> Result<(), TransportError> {
                self.0.send(line)
            }
            fn receive(&mut self) -> Result<Vec<String>, TransportError> {
                self.0.receive()
            }
            fn sets_filters(&self) -> bool {
                false
            }
        }

        let mut mammals = TokenFilter::default();
        mammals.toggle("class", "Mammal".into());
        assert_eq!(
            project_blocker(None, &mammals),
            Some("projecting needs a remote net: a net in process has no connection")
        );
        let (transport, _handle) = ScriptedTransport::new();
        let no_filters = RemoteNet::connect(NoFilters(transport), None, serde_json::json!({}));
        assert_eq!(
            project_blocker(Some(&no_filters), &mammals),
            Some("projecting needs a connection that takes set_filter")
        );
        let (zoo, _handle) = live_zoo();
        assert_eq!(
            project_blocker(Some(&zoo), &TokenFilter::default()),
            Some("set a token filter to project the net through it")
        );
        assert_eq!(project_blocker(Some(&zoo), &mammals), None);
    }

    #[test]
    fn the_bar_lists_each_key_and_its_values_and_sets_the_filter() {
        let mut app = bar_app();
        assert!(filter_buttons(&mut app).is_empty(), "closed, nothing built");
        app.world_mut().resource_mut::<FilterBar>().open = true;
        app.update();
        let buttons = filter_buttons(&mut app);
        for wanted in [
            FilterButton::Tabs("species".into()),
            FilterButton::Tabs("class".into()),
            value("species", "Robin"),
            value("species", "Fox"),
            value("class", "Bird"),
            value("class", "Mammal"),
        ] {
            assert!(buttons.contains(&wanted), "no {wanted:?} in {buttons:?}");
        }
        assert!(!buttons.contains(&FilterButton::Clear));

        // One click: all mammals; the button is lit, and clear is offered.
        press(&mut app, &value("class", "Mammal"));
        assert!(filter(&app).is_on("class", &"Mammal".into()));
        app.update();
        let lit = {
            let palette = app.world().resource::<Theme>().palette();
            let mut query = app.world_mut().query::<(&FilterButton, &BackgroundColor)>();
            query
                .iter(app.world())
                .filter(|(_, colour)| colour.0 == palette.button_active)
                .map(|(button, _)| button.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(lit, [value("class", "Mammal")]);
        assert!(filter_buttons(&mut app).contains(&FilterButton::Clear));

        // Tabs for `class`: its toggles give way to "all" and one tab a value.
        press(&mut app, &FilterButton::Tabs("class".into()));
        assert_eq!(filter(&app).tabs.as_deref(), Some("class"));
        assert!(
            !filter(&app).is_active(),
            "the class one_of went with the toggles"
        );
        let buttons = filter_buttons(&mut app);
        assert!(buttons.contains(&FilterButton::Tab(None)));
        assert!(buttons.contains(&FilterButton::Tab(Some("Bird".into()))));
        assert!(!buttons.contains(&value("class", "Bird")));
        assert!(
            buttons.contains(&value("species", "Robin")),
            "other keys stay"
        );

        press(&mut app, &FilterButton::Tab(Some("Bird".into())));
        assert_eq!(
            filter(&app).effective(),
            petritype::Query::from(petritype::Filter::one_of("class", ["Bird"]))
        );
        press(&mut app, &FilterButton::Clear);
        assert_eq!(filter(&app), TokenFilter::default());
        let buttons = filter_buttons(&mut app);
        assert!(
            buttons.contains(&value("class", "Bird")),
            "tabs mode is off"
        );
    }

    /// A key a token may lack is listed as one that may be absent, and its
    /// values are those the tokens have, none made up for the token that
    /// lacks it: from a remote net (`"optional": true`) as from a net in
    /// process (a key function returning an `Option`).
    #[test]
    fn a_key_that_may_be_absent_is_listed_so_with_only_the_values_there_are() {
        use crate::mirror::NetRes;
        use crate::remote::testing::{live_on, zoo};
        use petritype::NetBuilder;
        use serde_json::json;

        let check = |app: &mut App| {
            app.world_mut().resource_mut::<FilterBar>().open = true;
            app.update();
            let texts = bar_texts(app);
            assert!(
                texts.contains(&"courier (may be absent)".to_string()),
                "{texts:?}"
            );
            assert!(texts.contains(&"class".to_string()), "{texts:?}");
            let couriers: Vec<KeyValue> = filter_buttons(app)
                .into_iter()
                .filter_map(|button| match button {
                    FilterButton::Value { key, value } if key == "courier" => Some(value),
                    _ => None,
                })
                .collect();
            assert_eq!(couriers, [KeyValue::from("Ada")]);
        };

        let mut state = zoo();
        state["topology"]["places"][0]["keys"] = json!([
            {"name": "species", "kind": "string"}, {"name": "class", "kind": "string"},
            {"name": "courier", "kind": "string", "optional": true},
        ]);
        state["marking"]["places"]["Forest"]["tokens"][0]["keys"]["courier"] = json!("Ada");
        let (remote, _handle) = live_on(state);
        let mut app = bar_app_on(|app| {
            app.insert_resource(remote);
        });
        check(&mut app);

        let mut b = NetBuilder::new();
        let forest = b.place::<(&'static str, Option<&'static str>)>("Forest");
        b.key(
            forest,
            "class",
            |(class, _): &(&'static str, Option<&'static str>)| *class,
        );
        b.key(
            forest,
            "courier",
            |(_, courier): &(&'static str, Option<&'static str>)| courier.map(str::to_string),
        );
        b.seed(forest, [("Bird", Some("Ada")), ("Mammal", None)]);
        let net = b.build().expect("the forest builds");
        let mut app = bar_app_on(|app| {
            app.insert_resource(NetRes(net));
        });
        check(&mut app);
    }

    /// A key that is a number with a fraction offers no filter by value,
    /// neither toggles nor tabs, and the bar says so under it; the other
    /// keys keep theirs. The kind the place declares says so, from a remote
    /// net (`"real"`) as from a net in process, before any token has a
    /// value.
    #[test]
    fn a_key_with_a_fraction_offers_no_filter_by_value() {
        use crate::mirror::NetRes;
        use crate::remote::testing::{live_on, zoo};
        use petritype::NetBuilder;
        use serde_json::json;

        let offers_weight = |buttons: &[FilterButton]| {
            buttons.iter().any(|button| match button {
                FilterButton::Value { key, .. } | FilterButton::Tabs(key) => key == "weight",
                _ => false,
            })
        };
        let open = |app: &mut App| {
            app.world_mut().resource_mut::<FilterBar>().open = true;
            app.update();
        };

        for seeded in [true, false] {
            let mut state = zoo();
            state["topology"]["places"][0]["keys"] = json!([
                {"name": "species", "kind": "string"}, {"name": "class", "kind": "string"},
                {"name": "weight", "kind": "real"},
            ]);
            let forest = &mut state["marking"]["places"]["Forest"];
            if seeded {
                forest["tokens"][0]["keys"]["weight"] = json!(0.02);
                forest["tokens"][1]["keys"]["weight"] = json!(6.5);
            } else {
                *forest = json!({"count": 0, "tokens": []});
            }
            let (remote, _handle) = live_on(state);
            let mut app = bar_app_on(|app| {
                app.insert_resource(remote);
            });
            open(&mut app);
            let buttons = filter_buttons(&mut app);
            assert!(!offers_weight(&buttons), "{seeded}: {buttons:?}");
            assert!(buttons.contains(&FilterButton::Tabs("class".into())));
            assert_eq!(buttons.contains(&value("class", "Bird")), seeded);
            let texts = bar_texts(&mut app);
            assert!(texts.contains(&"weight".to_string()), "{seeded}: {texts:?}");
            assert!(
                texts.contains(&FRACTION_KEY.to_string()),
                "{seeded}: {texts:?}"
            );
        }

        for seeded in [true, false] {
            let mut b = NetBuilder::new();
            let forest = b.place::<(&'static str, f64)>("Forest");
            b.key(forest, "class", |(class, _): &(&'static str, f64)| *class);
            b.key(forest, "weight", |(_, weight): &(&'static str, f64)| {
                *weight
            });
            if seeded {
                b.seed(forest, [("Bird", 0.02), ("Mammal", 6.5)]);
            }
            let net = b.build().expect("the forest builds");
            let mut app = bar_app_on(|app| {
                app.insert_resource(NetRes(net));
            });
            open(&mut app);
            let buttons = filter_buttons(&mut app);
            assert!(!offers_weight(&buttons), "{seeded}: {buttons:?}");
            assert!(buttons.contains(&FilterButton::Tabs("class".into())));
            assert_eq!(buttons.contains(&value("class", "Bird")), seeded);
            assert!(
                bar_texts(&mut app).contains(&FRACTION_KEY.to_string()),
                "{seeded}"
            );
        }
    }
}
