//! Keys and the token filter, headless (DESIGN §3.6).
//!
//! The remote tests play a Rust-shaped runner on the protocol's conformance
//! net `wildlife` through a [`ScriptedHandle`], with the shapes of protocol
//! §13 as `petritype-runner` sends them (transcript
//! `06_keys_query_filter.json`): species in habitats, each carrying the keys
//! `species`, `class` and `diet`. One drives the Rust runner's own state
//! machine in process over `wildlife`, the core's example included by path,
//! as the runner's example binary includes it; the last runs the same net in
//! process. After every update the token entities must be the mirror's
//! tokens, hidden ones included: the filter marks entities, it never
//! despawns them. The tests at the end project the connection through the
//! filter (`set_filter`), on the scripted runner and on the Rust runner's
//! own lines: then the hidden tokens are not the mirror's at all, and the
//! counts are kept true.

mod common;

use common::*;
use petritype::{Count, Filter, KeyKind, KeyValue, Parameter, Query};
use petritype_bevy::{
    ArcSummary, ArcView, ArcViewKind, CanvasClick, Executor, FilterBar, FilterSummary, FilteredOut,
    GroupsAtStart, HiddenTokens, InputArc, InputDoes, KeySummary, LayoutRes, NetRes, Stepper,
    ToBevy, TokenFilter, ViewFilter,
};

const FOREST: PlaceId = PlaceId::new(0);
const WETLAND: PlaceId = PlaceId::new(1);
const SAVANNA: PlaceId = PlaceId::new(2);
const REEF: PlaceId = PlaceId::new(3);
const TUNDRA: PlaceId = PlaceId::new(4);
const MIGRATING: PlaceId = PlaceId::new(5);
const MIGRATE: TransitionId = TransitionId::new(0);
const DECLINE: TransitionId = TransitionId::new(3);

/// The seed's tokens, by id: `(place, species, class, diet)`.
const SEED: [(&str, &str, &str, &str); 9] = [
    ("Forest", "Robin", "Bird", "Insectivore"),
    ("Forest", "Fox", "Mammal", "Omnivore"),
    ("Wetland", "Robin", "Bird", "Insectivore"),
    ("Wetland", "Heron", "Bird", "Carnivore"),
    ("Savanna", "Zebra", "Mammal", "Herbivore"),
    ("Savanna", "Gecko", "Reptile", "Insectivore"),
    ("Reef", "Clownfish", "Fish", "Omnivore"),
    ("Tundra", "Fox", "Mammal", "Omnivore"),
    ("Tundra", "Arctic Hare", "Mammal", "Herbivore"),
];

const HABITATS: [&str; 6] = [
    "Forest",
    "Wetland",
    "Savanna",
    "Reef",
    "Tundra",
    "Migrating",
];

fn keys_json(species: &str, class: &str, diet: &str) -> Value {
    json!({"species": species, "class": class, "diet": diet})
}

fn label(species: &str) -> String {
    format!("Species {{ name: {species:?}, .. }}")
}

fn species_token(id: usize) -> Value {
    let (_, species, class, diet) = SEED[id];
    json!({"id": id.to_string(), "label": label(species), "keys": keys_json(species, class, diet)})
}

fn rust_describe() -> Value {
    json!({"protocol_version": 4, "runtime": "rust", "runtime_version": "0.1.0",
           "nets": [{"name": "wildlife", "mode": "manual", "params": []}]})
}

/// The seed as `get_state` sends it at `version`, each place and
/// transition in the group `group` gives for its name, if any, the groups
/// declared in the order of their first members. `listed` caps how many
/// tokens of each place are listed, the counts staying true.
fn wildlife_state(version: u64, listed: usize, group: fn(&str) -> Option<&'static str>) -> Value {
    let mut marking = serde_json::Map::new();
    for habitat in HABITATS {
        let tokens: Vec<Value> = (0..SEED.len())
            .filter(|&id| SEED[id].0 == habitat)
            .map(species_token)
            .collect();
        let count = tokens.len();
        let tokens: Vec<Value> = tokens.into_iter().take(listed).collect();
        marking.insert(
            habitat.to_string(),
            json!({"count": count, "tokens": tokens}),
        );
    }
    let mut groups: Vec<&str> = Vec::new();
    let mut node = |name: &str, fields: Value| {
        let mut node = fields;
        node["name"] = json!(name);
        if let Some(group) = group(name) {
            node["group"] = json!(group);
            if !groups.contains(&group) {
                groups.push(group);
            }
        }
        node
    };
    let places: Vec<Value> = HABITATS
        .iter()
        .map(|habitat| {
            node(
                habitat,
                json!({"type_name": "wildlife::Species", "serializable": true,
                       "keys": [{"name": "species", "kind": "string"},
                                {"name": "class", "kind": "string"},
                                {"name": "diet", "kind": "string"}]}),
            )
        })
        .collect();
    let transitions: Vec<Value> = ["Migrate", "Settle", "Spread", "Decline"]
        .into_iter()
        .map(|transition| node(transition, wire_transition(transition)))
        .collect();
    let mut topology = json!({
        "places": places,
        "transitions": transitions,
        "arcs": [
            {"name": "species", "place": "Forest", "transition": "Migrate", "direction": "in",
             "does": "take",
             "filter": {"function": "equal", "key": "class", "value": "Bird"}},
            {"name": "migrating", "place": "Migrating", "transition": "Migrate",
             "direction": "out", "count": 1},
            {"name": "species", "place": "Migrating", "transition": "Settle", "direction": "in",
             "does": "take"},
            {"name": "forest", "place": "Forest", "transition": "Settle",
             "direction": "out", "count": 1},
            {"name": "wetland", "place": "Wetland", "transition": "Settle",
             "direction": "out", "count": 1},
            {"name": "species", "place": "Savanna", "transition": "Spread", "direction": "in",
             "does": "take",
             "filter": {"function": "equal", "key": "class", "parameter": "season"}},
            {"name": "reef", "place": "Reef", "transition": "Spread", "direction": "out", "count": 1},
            {"name": "species", "place": "Savanna", "transition": "Spread",
             "direction": "out", "count": 1},
            {"name": "species", "place": "Forest", "transition": "Decline", "direction": "in",
             "does": "take"},
            {"name": "species", "place": "Forest", "transition": "Decline",
             "direction": "out", "count": 1},
        ],
        "tie_break": "first_declared",
    });
    if !groups.is_empty() {
        topology["groups"] = json!(groups);
    }
    json!({
        "protocol_version": 4, "runtime": "rust", "net": "wildlife", "generation": 1,
        "marking_stamp": version, "running": false, "running_stamp": 0,
        "topology": topology,
        "transitions": {},
        "marking": {"places": marking},
        "progress": {"counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0},
                     "last_landed": null, "last_progress_at": null},
        "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
    })
}

/// Every place and transition in no group, as `wildlife` declares them.
fn plain(_: &str) -> Option<&'static str> {
    None
}

/// An app live on the scripted seed, every token listed.
fn live() -> (App, ScriptedHandle) {
    live_with(usize::MAX, plain)
}

fn live_with(listed: usize, group: fn(&str) -> Option<&'static str>) -> (App, ScriptedHandle) {
    live_starting(listed, group, GroupsAtStart::default())
}

/// The same, its groups as `start` says.
fn live_starting(
    listed: usize,
    group: fn(&str) -> Option<&'static str>,
    start: GroupsAtStart,
) -> (App, ScriptedHandle) {
    let (mut app, handle) = scripted(Some("wildlife"));
    app.insert_resource(start);
    connect(
        &mut app,
        &handle,
        rust_describe(),
        python_load(1),
        wildlife_state(0, listed, group),
    );
    (app, handle)
}

fn keys_of(app: &mut App, place: PlaceId, token: u64) -> Option<Vec<(String, KeyValue)>> {
    app.world_mut()
        .run_system_once(move |net: NetReader| {
            net.view().keys(place, TokenId::new(token)).map(|keys| {
                keys.iter()
                    .map(|(name, value)| (name.to_string(), value.clone()))
                    .collect()
            })
        })
        .expect("the reader runs")
}

fn filter(app: &mut App) -> Mut<'_, TokenFilter> {
    app.world_mut().resource_mut::<TokenFilter>()
}

/// The species of the drawn tokens, by place: the token entities the
/// filter does not hide, sorted.
fn drawn(app: &mut App) -> Vec<(PlaceId, String)> {
    let shown: Vec<(PlaceId, TokenId)> = {
        let mut query = app
            .world_mut()
            .query_filtered::<&TokenView, Without<FilteredOut>>();
        query
            .iter(app.world())
            .map(|view| (view.place, view.id))
            .collect()
    };
    let mut drawn: Vec<(PlaceId, String)> = shown
        .into_iter()
        .map(|(place, token)| {
            let species = keys_of(app, place, token.get())
                .and_then(|keys| {
                    keys.into_iter()
                        .find(|(name, _)| name == "species")
                        .map(|(_, value)| value.to_string())
                })
                .unwrap_or_default();
            (place, species)
        })
        .collect();
    drawn.sort();
    drawn
}

/// `(matching, count)` of each place, in place order, as the count labels
/// read them.
fn counts(app: &mut App, places: &'static [PlaceId]) -> Vec<(usize, usize)> {
    app.world_mut()
        .run_system_once(move |net: NetReader, hidden: Res<HiddenTokens>| {
            let view = net.view();
            places
                .iter()
                .map(|&place| (hidden.matching(&view, place), view.count(place)))
                .collect::<Vec<(usize, usize)>>()
        })
        .expect("the reader runs")
}

fn hidden(app: &App) -> HiddenTokens {
    app.world().resource::<HiddenTokens>().clone()
}

const ALL: [PlaceId; 6] = [FOREST, WETLAND, SAVANNA, REEF, TUNDRA, MIGRATING];

fn mammals() -> Vec<(PlaceId, String)> {
    vec![
        (FOREST, "Fox".into()),
        (SAVANNA, "Zebra".into()),
        (TUNDRA, "Arctic Hare".into()),
        (TUNDRA, "Fox".into()),
    ]
}

/// The core example's own mammals, for the tests that run that net in
/// process: twenty species since its second edition, eight of them mammals,
/// in place order. The scripted seed above is a nine-token sketch of the
/// first edition and keeps [`mammals`].
fn core_mammals() -> Vec<(PlaceId, String)> {
    vec![
        (FOREST, "Deer".into()),
        (FOREST, "Fox".into()),
        (WETLAND, "Otter".into()),
        (SAVANNA, "Lion".into()),
        (SAVANNA, "Zebra".into()),
        (TUNDRA, "Arctic Hare".into()),
        (TUNDRA, "Fox".into()),
        (TUNDRA, "Lemming".into()),
    ]
}

// ----- keys on the wire ----------------------------------------------------------

#[test]
fn keys_are_read_from_a_state_a_produced_entry_an_added_and_a_mutated() {
    let (mut app, handle) = live();
    let places = read(&mut app, |view| view.places());
    assert_eq!(
        places[0].keys,
        ["species", "class", "diet"].map(|name| KeySummary::new(name, KeyKind::Str, false))
    );
    assert_eq!(
        keys_of(&mut app, FOREST, 0),
        Some(vec![
            ("species".into(), "Robin".into()),
            ("class".into(), "Bird".into()),
            ("diet".into(), "Insectivore".into()),
        ]),
        "in the order the place declares, not the wire's"
    );
    assert_eq!(keys_of(&mut app, WETLAND, 0), None, "not in that place");

    // A produced token with no fill, and its keys.
    notify(
        &handle,
        "launched",
        json!({"firing": 1, "transition": "Migrate",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "species", "place": "Forest", "id": "0", "does": "take"}],
               "marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    notify(
        &handle,
        "landed",
        json!({"firing": 1, "transition": "Migrate",
               "produced": [{"arc": "migrating", "place": "Migrating", "id": "9",
                             "label": label("Robin"),
                             "keys": keys_json("Robin", "Bird", "Insectivore")}],
               "duration_ms": 0.1, "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(
        keys_of(&mut app, MIGRATING, 9).map(|keys| keys[1].1.clone()),
        Some("Bird".into())
    );

    // A key value that is not one is dropped with its key.
    notify(
        &handle,
        "added",
        json!({"place": "Reef", "id": "10", "label": label("Shark"),
               "keys": {"species": "Shark", "class": "Fish", "diet": "Carnivore", "teeth": [1, 2]},
               "marking_stamp": 3, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    let shark = keys_of(&mut app, REEF, 10).expect("the shark has keys");
    assert_eq!(shark.len(), 3);
    assert_eq!(shark[2], ("diet".into(), "Carnivore".into()));

    notify(
        &handle,
        "mutated",
        json!({"place": "Reef", "id": "10", "label": label("Great White"),
               "keys": {"species": "Great White", "class": "Fish", "diet": "Carnivore"},
               "marking_stamp": 4, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(
        keys_of(&mut app, REEF, 10).map(|keys| keys[0].1.clone()),
        Some("Great White".into()),
        "the keys as they stand after the change"
    );
    assert_eq!(read(&mut app, |view| view.version()), 4);
}

#[test]
fn hidden_moves_the_version_and_the_count_and_nothing_else() {
    let (mut app, handle) = live();
    let before = marking(&mut app);
    let seen = app.world().resource::<Seen>().0.len();
    for (version, kind) in [(1, "added"), (2, "added"), (3, "mutated"), (4, "removed")] {
        notify(
            &handle,
            "hidden",
            json!({"kind": kind, "place": "Forest", "marking_stamp": version,
                   "running": false, "running_stamp": 0}),
        );
    }
    update(&mut app);
    assert_eq!(read(&mut app, |view| view.version()), 4);
    assert_eq!(
        read(&mut app, |view| view.count(FOREST)),
        3,
        "two in, one out"
    );
    assert_eq!(marking(&mut app), before, "nothing of the tokens is told");
    assert_eq!(app.world().resource::<Seen>().0.len(), seen, "no events");
    assert!(take_requests(&handle).is_empty(), "no gap, no resync");
    // The next version still applies: the hidden ones moved it.
    notify(
        &handle,
        "removed",
        json!({"place": "Forest", "id": "1", "marking_stamp": 5, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(read(&mut app, |view| view.count(FOREST)), 2);
    assert!(take_requests(&handle).is_empty());
}

#[test]
fn keyed_arcs_are_read_with_their_filters_and_drawn() {
    let (mut app, _handle) = live();
    let arcs = read(&mut app, |view| view.arcs());
    let keyed: Vec<&ArcSummary> = arcs
        .iter()
        .filter(|arc| arc.input().is_some_and(|input| input.filtered))
        .collect();
    assert_eq!(keyed.len(), 2);
    let ArcSummary::Input {
        place,
        transition,
        does,
        count,
        filter,
        ..
    } = keyed[0]
    else {
        panic!("an input arc");
    };
    assert_eq!(
        (*place, *transition, *does, *count),
        (FOREST, MIGRATE, InputDoes::Take, Count::One)
    );
    assert_eq!(
        filter.as_ref(),
        Some(&FilterSummary::of(&Filter::equal("class", "Bird")))
    );
    let ArcSummary::Input {
        does,
        count,
        filter,
        ..
    } = keyed[1]
    else {
        panic!("an input arc");
    };
    assert_eq!((*does, *count), (InputDoes::Take, Count::One));
    assert_eq!(
        filter.as_ref(),
        Some(&FilterSummary::of(&Filter::equal(
            "class",
            Parameter::named("season")
        ))),
        "a comparison with a net parameter, as declared"
    );
    // An arc that has no filter carries none: `Decline`'s take.
    assert!(arcs.iter().any(|arc| matches!(
        arc,
        ArcSummary::Input {
            place: FOREST,
            transition,
            does: InputDoes::Take,
            filter: None,
            ..
        } if *transition == DECLINE
    )));

    let mut query = app.world_mut().query::<&ArcView>();
    let kinds: Vec<ArcViewKind> = query.iter(app.world()).map(|arc| arc.kind).collect();
    let one = |does| InputArc::new(does, Count::One).with_filter();
    let keyed = ArcViewKind::Input(one(InputDoes::Take));
    assert_eq!(kinds.iter().filter(|&&kind| kind == keyed).count(), 2);
}

// ----- the token filter --------------------------------------------------------------

#[test]
fn the_mammal_tab_draws_fox_zebra_and_hare_and_counts_the_rest() {
    let (mut app, _handle) = live();
    assert_eq!(drawn(&mut app).len(), 9);
    assert!(!hidden(&app).is_active());
    assert_eq!(counts(&mut app, &ALL)[0], (2, 2));

    {
        let mut filter = filter(&mut app);
        filter.set_tabs(Some("class".into()));
        filter.select_tab(Some("Mammal".into()));
    }
    update(&mut app);
    assert_eq!(drawn(&mut app), mammals());
    let hidden = hidden(&app);
    assert!(hidden.is_active());
    assert_eq!(hidden.total(), 5);
    assert_eq!(
        counts(&mut app, &ALL),
        [(1, 2), (0, 2), (1, 2), (0, 1), (2, 2), (0, 0)]
    );
    assert_eq!(marking(&mut app).len(), 9, "hidden is not absent");

    // "all" shows everything again, tabs mode on.
    filter(&mut app).select_tab(None);
    update(&mut app);
    assert_eq!(drawn(&mut app).len(), 9);
    assert!(!app.world().resource::<HiddenTokens>().is_active());

    // Two toggles: birds and mammals.
    {
        let mut filter = filter(&mut app);
        filter.set_tabs(None);
        filter.toggle("class", "Bird".into());
        filter.toggle("class", "Mammal".into());
    }
    update(&mut app);
    assert_eq!(drawn(&mut app).len(), 7);
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 2);

    // One click clears it all.
    filter(&mut app).clear();
    update(&mut app);
    assert_eq!(drawn(&mut app).len(), 9);
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 0);
}

#[test]
fn tokens_that_arrive_or_change_are_judged_as_they_come() {
    let (mut app, handle) = live();
    filter(&mut app).toggle("class", "Bird".into());
    update(&mut app);
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 6);

    // A bird arrives drawn, a fish hidden.
    notify(
        &handle,
        "added",
        json!({"place": "Forest", "id": "10", "label": label("Owl"),
               "keys": keys_json("Owl", "Bird", "Carnivore"), "marking_stamp": 1,
               "running": false, "running_stamp": 0}),
    );
    notify(
        &handle,
        "added",
        json!({"place": "Forest", "id": "11", "label": label("Trout"),
               "keys": keys_json("Trout", "Fish", "Carnivore"), "marking_stamp": 2,
               "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert!(drawn(&mut app).contains(&(FOREST, "Owl".into())));
    assert!(!drawn(&mut app).contains(&(FOREST, "Trout".into())));
    assert_eq!(counts(&mut app, &[FOREST]), [(2, 4)]);

    // A replace that changes a key: the heron stops being a bird.
    notify(
        &handle,
        "mutated",
        json!({"place": "Wetland", "id": "3", "keys": keys_json("Heron", "Reptile", "Carnivore"),
               "marking_stamp": 3, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert!(!drawn(&mut app).contains(&(WETLAND, "Heron".into())));
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 8);

    // A hidden token that leaves is no longer counted.
    notify(
        &handle,
        "removed",
        json!({"place": "Forest", "id": "11", "marking_stamp": 4, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 7);
}

/// Every habitat and transition in the group `Wild`, but `Tundra` in
/// `Cold`, which no transition of `Wild` touches.
fn wild_and_cold(name: &str) -> Option<&'static str> {
    match name {
        "Tundra" => Some("Cold"),
        _ => Some("Wild"),
    }
}

#[test]
fn the_token_filter_composes_with_the_view_filter() {
    // The open drawing: every shown place's tokens drawn as discs.
    let (mut app, _handle) = live_starting(usize::MAX, wild_and_cold, GroupsAtStart::Open);
    filter(&mut app).toggle("class", "Bird".into());
    update(&mut app);
    assert_eq!(drawn(&mut app).len(), 3);
    assert_eq!(
        app.world().resource::<HiddenTokens>().total(),
        6,
        "everything shown, everything counted"
    );

    // The view filter takes Tundra out of the view: its tokens have no
    // entities (so the mirror's tokens are no longer all drawn), and are
    // neither drawn nor counted as hidden.
    *app.world_mut().resource_mut::<ViewFilter>() = ViewFilter::group("Wild");
    app.update();
    assert!(
        !app.world()
            .resource::<ViewIndex>()
            .places
            .contains_key(&TUNDRA)
    );
    assert_eq!(
        drawn(&mut app),
        [
            (FOREST, "Robin".into()),
            (WETLAND, "Heron".into()),
            (WETLAND, "Robin".into())
        ]
    );
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 4);
    assert_eq!(app.world().resource::<HiddenTokens>().in_place(TUNDRA), 0);

    // And back: a rebuilt view is judged again.
    *app.world_mut().resource_mut::<ViewFilter>() = ViewFilter::All;
    update(&mut app);
    assert_eq!(drawn(&mut app).len(), 3);
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 6);
}

// ----- selection, inspector --------------------------------------------------------------

#[test]
fn a_hidden_token_cannot_be_selected_and_one_that_becomes_hidden_is_deselected() {
    let (mut app, handle) = live();
    filter(&mut app).toggle("class", "Mammal".into());
    update(&mut app);

    // Set by hand, refused.
    let robin = Selection::Token {
        place: FOREST,
        token: token(0),
    };
    *app.world_mut().resource_mut::<Selection>() = robin.clone();
    update(&mut app);
    assert_eq!(*app.world().resource::<Selection>(), Selection::None);
    assert!(
        take_requests(&handle)
            .iter()
            .all(|(_, m, _)| m != "get_token"),
        "a hidden token's value is never asked for"
    );

    // A click where it would be picks nothing of it.
    let at = {
        let mut query = app.world_mut().query::<(&TokenView, &Transform)>();
        query
            .iter(app.world())
            .find(|(view, _)| view.id == token(0))
            .map(|(_, at)| at.translation.truncate())
            .expect("the robin has an entity")
    };
    app.world_mut().write_message(CanvasClick { world: at });
    update(&mut app);
    assert!(
        !matches!(
            *app.world().resource::<Selection>(),
            Selection::Token { token: t, .. } if t == token(0)
        ),
        "{:?}",
        app.world().resource::<Selection>()
    );

    // The fox, shown, is selected; hiding it deselects it.
    let fox = Selection::Token {
        place: FOREST,
        token: token(1),
    };
    *app.world_mut().resource_mut::<Selection>() = fox.clone();
    update(&mut app);
    assert_eq!(*app.world().resource::<Selection>(), fox);
    {
        let mut filter = filter(&mut app);
        filter.clear();
        filter.toggle("class", "Bird".into());
    }
    update(&mut app);
    assert_eq!(*app.world().resource::<Selection>(), Selection::None);

    // A selected token that is gone stays selected, as before.
    *app.world_mut().resource_mut::<Selection>() = robin.clone();
    update(&mut app);
    notify(
        &handle,
        "removed",
        json!({"place": "Forest", "id": "0", "marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(*app.world().resource::<Selection>(), robin);
}

// ----- distinct ----------------------------------------------------------------------------

#[test]
fn distinct_comes_from_the_mirror_and_from_the_process_when_it_knows_less() {
    let (mut app, handle) = live();
    assert_eq!(
        read(&mut app, |view| view.distinct("class")),
        ["Bird", "Mammal", "Reptile", "Fish"].map(KeyValue::from)
    );
    assert!(remote(&app).knows_every_token());
    app.world_mut().resource_mut::<FilterBar>().open = true;
    update(&mut app);
    assert!(
        take_requests(&handle).is_empty(),
        "the mirror knows every token: nothing to ask"
    );

    // One token listed per place: the mirror knows only some.
    let (mut app, handle) = live_with(1, plain);
    assert!(!remote(&app).knows_every_token());
    assert_eq!(
        read(&mut app, |view| view.distinct("diet")),
        ["Insectivore", "Herbivore", "Omnivore"].map(KeyValue::from),
        "only the listed tokens' values"
    );
    app.world_mut().resource_mut::<FilterBar>().open = true;
    update(&mut app);
    let asked: Vec<(String, Value)> = take_requests(&handle)
        .into_iter()
        .filter(|(_, method, _)| method == "distinct")
        .map(|(id, _, params)| (id, params))
        .collect();
    assert_eq!(
        asked.iter().map(|(_, p)| p.clone()).collect::<Vec<_>>(),
        [
            json!({"key": "species"}),
            json!({"key": "class"}),
            json!({"key": "diet"})
        ]
    );
    respond(
        &handle,
        &asked[2].0,
        json!({"marking_stamp": 0, "key": "diet",
               "running": false, "running_stamp": 0,
               "values": ["Insectivore", "Omnivore", "Carnivore", "Herbivore"]}),
    );
    update(&mut app);
    assert_eq!(
        read(&mut app, |view| view.distinct("diet")),
        ["Insectivore", "Omnivore", "Carnivore", "Herbivore"].map(KeyValue::from),
        "the process's answer, in its order"
    );
    // Asked once per key: open again at the same version, nothing.
    app.world_mut().resource_mut::<FilterBar>().open = false;
    update(&mut app);
    app.world_mut().resource_mut::<FilterBar>().open = true;
    update(&mut app);
    assert!(
        take_requests(&handle)
            .iter()
            .all(|(_, method, _)| method != "distinct")
    );
    // A value that arrives later is added after the answer's.
    notify(
        &handle,
        "added",
        json!({"place": "Reef", "id": "20", "label": label("Coral"),
               "keys": keys_json("Coral", "Fish", "Filter feeder"), "marking_stamp": 1,
               "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(
        read(&mut app, |view| view.distinct("diet")).last(),
        Some(&KeyValue::from("Filter feeder"))
    );
    // A capped place's count reads as a lower bound.
    filter(&mut app).toggle("class", "Mammal".into());
    update(&mut app);
    assert!(
        app.world_mut()
            .run_system_once(|net: NetReader, hidden: Res<HiddenTokens>| {
                hidden.is_partial(&net.view(), TUNDRA)
            })
            .expect("the reader runs")
    );
}

#[test]
fn a_query_is_sent_with_names_and_read_in_ids() {
    let (mut app, handle) = live();
    take_requests(&handle);
    app.world_mut().resource_mut::<RemoteNet>().query(
        &Query::from(Filter::equal("class", "Mammal")).in_places([FOREST, TUNDRA]),
        2,
    );
    let (id, params) = one_request(&handle, "query");
    assert_eq!(
        params,
        json!({"filter": {"function": "equal", "key": "class", "value": "Mammal"},
               "places": ["Forest", "Tundra"],
               "token_limit": 2}),
        "the places beside the filter"
    );
    respond(
        &handle,
        &id,
        json!({"marking_stamp": 0, "count": 3, "running": false, "running_stamp": 0, "matches": [
            {"place": "Forest", "token": species_token(1),
             "json": {"name": "Fox", "class": "Mammal"}},
            {"place": "Tundra", "token": species_token(7)},
        ]}),
    );
    update(&mut app);
    let answer = remote(&app).query_answer().expect("an answer").clone();
    assert_eq!((answer.count, answer.matches.len()), (3, 2));
    assert_eq!(
        (answer.matches[0].place, answer.matches[0].token),
        (FOREST, token(1))
    );
    assert_eq!(
        answer.matches[1].keys.get("species"),
        Some(&KeyValue::from("Fox"))
    );
    assert!(answer.matches[0].json.is_some() && answer.matches[1].json.is_none());
}

// ----- the Rust runner in process, and the net in process --------------------------------

/// The protocol's conformance net `wildlife`, the core's own example, as the
/// runner's example binary includes it. It belongs to petritype-rs, so
/// `cargo fmt` here leaves it alone.
#[path = "../../petritype-rs/petritype/examples/wildlife/net.rs"]
#[allow(dead_code, unreachable_pub)]
#[rustfmt::skip]
mod wildlife_net;

fn wildlife(_: &Params) -> Result<Net, LoadError> {
    wildlife_net::build_wildlife()
        .map(|wildlife| wildlife.net)
        .map_err(|error| LoadError::Other(error.to_string()))
}

/// One step, run until the stepper is ready again.
fn step(app: &mut App) {
    app.world_mut().resource_mut::<Stepper>().request_fire();
    for _ in 0..8 {
        update(app);
    }
    assert_eq!(
        FirePhase::of(app.world().resource::<Stepper>()),
        FirePhase::Ready
    );
}

/// The spec's done-when, on the runner's own lines: the Mammal tab, the
/// counts and the hidden total, and a migration that moves the robin while
/// the filter stands.
#[test]
fn the_rust_runners_wildlife_through_the_mammal_tab() {
    let mut app = headless(RemoteNet::connect(
        OwnerTransport::carrying(vec![NetEntry::new("wildlife", wildlife)]),
        Some("wildlife"),
        json!({}),
    ));
    for _ in 0..4 {
        update(&mut app);
    }
    assert_eq!(phase(&app), Phase::Live);
    {
        let mut filter = filter(&mut app);
        filter.set_tabs(Some("class".into()));
        filter.select_tab(Some("Mammal".into()));
    }
    update(&mut app);
    assert_eq!(drawn(&mut app), core_mammals());
    assert_eq!(
        counts(&mut app, &ALL),
        [(2, 4), (1, 4), (2, 4), (0, 4), (3, 4), (0, 0)]
    );
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 12);

    app.world_mut()
        .resource_mut::<RemoteNet>()
        .request("set_param", json!({"param": "season", "value": "Autumn"}))
        .expect("sent");
    update(&mut app);
    step(&mut app);
    assert_eq!(
        read(&mut app, |view| view.count(MIGRATING)),
        1,
        "the robin is migrating"
    );
    assert_eq!(drawn(&mut app), core_mammals(), "the filter stands");
    assert_eq!(
        counts(&mut app, &ALL),
        [(2, 3), (1, 4), (2, 4), (0, 4), (3, 4), (0, 1)]
    );
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 12);
    assert_eq!(
        *app.world().resource::<TokenFilter>(),
        TokenFilter {
            query: Query::new(),
            tabs: Some("class".into()),
            tab: Some("Mammal".into()),
            projected: false,
        }
    );
}

#[test]
fn a_net_in_process_is_filtered_by_its_own_keys() {
    let wildlife = wildlife_net::build_wildlife().expect("the net builds");
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins(MirrorPlugin)
        .insert_resource(Executor::Blocking)
        .insert_resource(Pace {
            step_tween: Duration::ZERO,
            activate_tween: Duration::ZERO,
        })
        .insert_resource(NetRes(wildlife.net));
    app.update();
    assert_eq!(
        read(&mut app, |view| view.distinct("class")),
        ["Bird", "Mammal", "Fish", "Reptile"].map(KeyValue::from)
    );
    let keys: Vec<String> = read(&mut app, |view| view.places())[4]
        .keys
        .iter()
        .map(|key| key.name.clone())
        .collect();
    assert_eq!(keys, ["species", "class", "diet", "population"]);
    {
        let mut filter = filter(&mut app);
        filter.set_tabs(Some("class".into()));
        filter.select_tab(Some("Mammal".into()));
    }
    app.update();
    assert_eq!(drawn(&mut app), core_mammals());
    assert_eq!(
        counts(&mut app, &ALL),
        [(2, 4), (1, 4), (2, 4), (0, 4), (3, 4), (0, 0)]
    );

    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .set_param("season", String::from("Autumn"))
        .expect("the net has a season");
    app.world_mut().resource_mut::<Stepper>().request_fire();
    for _ in 0..8 {
        app.update();
    }
    assert_eq!(read(&mut app, |view| view.count(MIGRATING)), 1);
    assert_eq!(drawn(&mut app), core_mammals());
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 12);
    // The hidden robin takes no slot: the fox has Forest's first.
    let fox_at = {
        let mut query = app
            .world_mut()
            .query_filtered::<(&TokenView, &Transform), Without<FilteredOut>>();
        query
            .iter(app.world())
            .find(|(view, _)| view.place == FOREST)
            .map(|(_, at)| at.translation.truncate())
            .expect("the fox is drawn")
    };
    let first_slot = app
        .world()
        .resource::<LayoutRes>()
        .position_of_token(FOREST, 0)
        .expect("a slot")
        .to_bevy();
    assert!(
        fox_at.distance(first_slot) < 0.01,
        "{fox_at} vs {first_slot}"
    );
}

// ----- the projection ------------------------------------------------------------

/// The seed as a connection projected through `class` one of `classes` reads
/// it at `version`: only the matching tokens listed, each place with its
/// true `count` and its `matching` (protocol §13.4).
fn projected_state(version: u64, classes: &[&str]) -> Value {
    let mut state = wildlife_state(version, usize::MAX, plain);
    for habitat in HABITATS {
        let place = &mut state["marking"]["places"][habitat];
        let kept: Vec<Value> = place["tokens"]
            .as_array()
            .expect("tokens")
            .iter()
            .filter(|token| {
                classes
                    .iter()
                    .any(|class| token["keys"]["class"] == json!(class))
            })
            .cloned()
            .collect();
        place["matching"] = json!(kept.len());
        place["tokens"] = json!(kept);
    }
    state
}

/// Every request sent since the last call, as `(method, params)`.
fn sent(handle: &ScriptedHandle) -> Vec<(String, Value)> {
    take_requests(handle)
        .into_iter()
        .map(|(_, method, params)| (method, params))
        .collect()
}

/// The `get_state` among the requests just sent, answered with `state`.
#[track_caller]
fn answer_state(handle: &ScriptedHandle, requests: &[(String, String, Value)], state: Value) {
    let (id, _, _) = requests
        .iter()
        .rfind(|(_, method, _)| method == "get_state")
        .expect("a get_state was sent");
    respond(handle, id, state);
}

/// Projects the scripted seed through the Mammal toggle: returns the app
/// with the projected state in.
fn projected_mammals() -> (App, ScriptedHandle) {
    let (mut app, handle) = live();
    filter(&mut app).toggle("class", "Mammal".into());
    update(&mut app);
    take_requests(&handle);
    filter(&mut app).projected = true;
    update(&mut app);
    let requests = take_requests(&handle);
    answer_state(&handle, &requests, projected_state(0, &["Mammal"]));
    update(&mut app);
    assert!(remote(&app).is_projected());
    (app, handle)
}

#[test]
fn the_projection_sends_set_filter_on_toggle_and_on_every_change() {
    let (mut app, handle) = live();
    take_requests(&handle);
    // Off by default: the filter is the view's alone.
    filter(&mut app).toggle("class", "Mammal".into());
    update(&mut app);
    assert!(sent(&handle).is_empty(), "no projection asked");

    filter(&mut app).projected = true;
    update(&mut app);
    let requests = take_requests(&handle);
    let methods: Vec<(&str, &Value)> = requests
        .iter()
        .map(|(_, method, params)| (method.as_str(), params))
        .collect();
    assert_eq!(
        methods,
        [
            (
                "set_filter",
                &json!({"filter": {"function": "one_of", "key": "class", "values": ["Mammal"]}})
            ),
            ("get_state", &json!({})),
        ],
        "the effective filter, then the whole state again"
    );
    answer_state(&handle, &requests, projected_state(0, &["Mammal"]));
    update(&mut app);
    // Hidden tokens have no entities, and the counts are the truth.
    assert_eq!(token_entities(&mut app).len(), 4);
    assert_eq!(drawn(&mut app), mammals());
    assert_eq!(
        counts(&mut app, &ALL),
        [(1, 2), (0, 2), (1, 2), (0, 1), (2, 2), (0, 0)]
    );
    assert_eq!(hidden(&app).total(), 5);
    assert!(remote(&app).is_projected());

    // A change is sent again, with the state.
    filter(&mut app).toggle("class", "Bird".into());
    update(&mut app);
    let requests = take_requests(&handle);
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(
        (requests[0].1.as_str(), &requests[0].2),
        (
            "set_filter",
            &json!({"filter": {"function": "one_of", "key": "class",
                               "values": ["Mammal", "Bird"]}})
        )
    );
    assert_eq!(requests[1].1, "get_state");
    answer_state(&handle, &requests, projected_state(0, &["Mammal", "Bird"]));
    update(&mut app);
    assert_eq!(token_entities(&mut app).len(), 7);
    // The same filter again sends nothing.
    update(&mut app);
    assert!(sent(&handle).is_empty());

    // Off: `set_filter` without a filter, then the hidden tokens read back.
    filter(&mut app).projected = false;
    update(&mut app);
    let requests = take_requests(&handle);
    let methods: Vec<(&str, &Value)> = requests
        .iter()
        .map(|(_, method, params)| (method.as_str(), params))
        .collect();
    assert_eq!(
        methods,
        [("set_filter", &json!({})), ("get_state", &json!({}))]
    );
    answer_state(&handle, &requests, wildlife_state(0, usize::MAX, plain));
    update(&mut app);
    assert_eq!(token_entities(&mut app).len(), 9);
    assert!(!remote(&app).is_projected());
    assert_eq!(
        counts(&mut app, &ALL),
        [(2, 2), (2, 2), (1, 2), (0, 1), (2, 2), (0, 0)],
        "the view filters again: birds and mammals"
    );

    // Clearing the filter ends a projection; the switch stays on.
    filter(&mut app).projected = true;
    update(&mut app);
    let requests = take_requests(&handle);
    answer_state(&handle, &requests, projected_state(0, &["Mammal", "Bird"]));
    update(&mut app);
    filter(&mut app).clear();
    update(&mut app);
    let methods: Vec<String> = sent(&handle).into_iter().map(|(m, _)| m).collect();
    assert_eq!(methods, ["set_filter", "get_state"]);
    assert!(app.world().resource::<TokenFilter>().projected);
}

#[test]
fn a_refused_set_filter_ends_the_projection_only_when_it_was_the_latest() {
    let (mut app, handle) = live();
    filter(&mut app).toggle("class", "Mammal".into());
    filter(&mut app).projected = true;
    update(&mut app);
    let first = take_requests(&handle);
    // The filter changes before the far end has answered the first.
    filter(&mut app).toggle("class", "Bird".into());
    update(&mut app);
    let second = take_requests(&handle);
    assert_eq!(second[0].1, "set_filter");

    // The first refused: the second stands, and so does the projection.
    respond_error(&handle, &first[0].0, "invalid_params", "not that one");
    update(&mut app);
    assert!(remote(&app).is_projected());
    assert_eq!(remote(&app).notice(), None);

    // The second refused: the net is not projected, its counts are the
    // view filter's, and the status line says why.
    respond_error(
        &handle,
        &second[0].0,
        "invalid_params",
        "no parameter named season",
    );
    answer_state(&handle, &second, wildlife_state(0, usize::MAX, plain));
    update(&mut app);
    assert!(!remote(&app).is_projected());
    assert_eq!(
        remote(&app).notice(),
        Some("projection refused: no parameter named season")
    );
    assert!(
        remote(&app)
            .log()
            .any(|line| line == "projection refused: no parameter named season")
    );
    assert_eq!(
        token_entities(&mut app).len(),
        9,
        "every token, unprojected"
    );
    assert_eq!(
        counts(&mut app, &ALL),
        [(2, 2), (2, 2), (1, 2), (0, 1), (2, 2), (0, 0)],
        "the view filters: birds and mammals"
    );
    // The same filter is not sent again.
    update(&mut app);
    assert!(sent(&handle).is_empty());
}

#[test]
fn under_the_projection_hidden_moves_the_count_and_a_crossing_counts_again() {
    let (mut app, handle) = projected_mammals();
    // A hidden arrival: the count moves, the version too, nothing is asked.
    notify(
        &handle,
        "hidden",
        json!({"kind": "added", "place": "Forest", "marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(read(&mut app, |view| view.version()), 1);
    assert_eq!(counts(&mut app, &[FOREST]), [(1, 3)]);
    assert_eq!(
        read(&mut app, |view| view.projected_matching(FOREST)),
        Some(1)
    );
    assert!(sent(&handle).is_empty());

    // The fox stops matching, a `removed` no firing explains: it is still
    // in the forest, so the counts are read again.
    notify(
        &handle,
        "removed",
        json!({"place": "Forest", "id": "1", "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    let requests = take_requests(&handle);
    assert_eq!(requests.len(), 1, "{requests:?}");
    let (id, method, params) = &requests[0];
    assert_eq!(
        (method.as_str(), params),
        ("get_state", &json!({"token_limit": 0}))
    );
    assert_eq!(counts(&mut app, &[FOREST]), [(0, 2)], "drifted, for now");
    let mut counted = projected_state(2, &[]);
    counted["marking"]["places"]["Forest"]["count"] = json!(3);
    respond(&handle, id, counted);
    update(&mut app);
    assert_eq!(counts(&mut app, &[FOREST]), [(0, 3)], "the truth");
    assert_eq!(hidden(&app).total(), 3 + 2 + 2 + 1 + 2);

    // A firing that takes and places hidden tokens names none: its lists
    // fall short of its arcs, and the counts are read again.
    notify(
        &handle,
        "launched",
        json!({"firing": 1, "transition": "Migrate", "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [], "marking_stamp": 3,
               "running": true, "running_stamp": 1}),
    );
    notify(
        &handle,
        "landed",
        json!({"firing": 1, "transition": "Migrate", "produced": [], "duration_ms": 0.1,
               "marking_stamp": 4, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    let requests = take_requests(&handle);
    assert_eq!(requests.len(), 1, "one count read in the air: {requests:?}");
    let mut counted = projected_state(4, &[]);
    counted["marking"]["places"]["Forest"]["count"] = json!(3);
    respond(&handle, &requests[0].0, counted.clone());
    update(&mut app);
    // The doubt that came while the read was in the air reads again.
    let requests = take_requests(&handle);
    assert_eq!(requests.len(), 1, "{requests:?}");
    counted["marking"]["places"]["Forest"]["count"] = json!(2);
    counted["marking"]["places"]["Migrating"]["count"] = json!(1);
    respond(&handle, &requests[0].0, counted);
    update(&mut app);
    assert_eq!(counts(&mut app, &[FOREST, MIGRATING]), [(0, 2), (0, 1)]);
    assert!(sent(&handle).is_empty());
}

/// The projection on the runner's own lines: the Mammal tab projected,
/// only mammals mirrored, the counts true through a migration of the
/// hidden robin, and every token back when the projection ends.
#[test]
fn the_rust_runner_projects_wildlife_through_the_mammal_tab() {
    let mut app = headless(RemoteNet::connect(
        OwnerTransport::carrying(vec![NetEntry::new("wildlife", wildlife)]),
        Some("wildlife"),
        json!({}),
    ));
    for _ in 0..4 {
        update(&mut app);
    }
    {
        let mut filter = filter(&mut app);
        filter.set_tabs(Some("class".into()));
        filter.select_tab(Some("Mammal".into()));
        filter.projected = true;
    }
    for _ in 0..3 {
        update(&mut app);
    }
    assert!(remote(&app).is_projected());
    assert_eq!(marking(&mut app).len(), 8, "only the mammals are told of");
    assert_eq!(drawn(&mut app), core_mammals());
    assert_eq!(
        counts(&mut app, &ALL),
        [(2, 4), (1, 4), (2, 4), (0, 4), (3, 4), (0, 0)]
    );
    assert_eq!(hidden(&app).total(), 12);

    app.world_mut()
        .resource_mut::<RemoteNet>()
        .request("set_param", json!({"param": "season", "value": "Autumn"}))
        .expect("sent");
    update(&mut app);
    step(&mut app);
    for _ in 0..3 {
        update(&mut app);
    }
    assert_eq!(
        counts(&mut app, &ALL),
        [(2, 3), (1, 4), (2, 4), (0, 4), (3, 4), (0, 1)],
        "the hidden robin migrated, and the counts say so"
    );
    assert_eq!(hidden(&app).total(), 12);
    assert_eq!(marking(&mut app).len(), 8);

    filter(&mut app).projected = false;
    for _ in 0..3 {
        update(&mut app);
    }
    assert!(!remote(&app).is_projected());
    assert_eq!(marking(&mut app).len(), 20, "the hidden tokens are back");
    assert_eq!(
        drawn(&mut app),
        core_mammals(),
        "the view filters them again"
    );
}
