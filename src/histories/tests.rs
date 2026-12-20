//! The histories of a net in process and of the nets inside it: every inner
//! net recorded from its first event whether shown or not, on one sequence,
//! and the history's moment kept as the canvas goes in and out.

use std::time::Duration;

use bevy::ecs::system::RunSystemOnce;
use bevy::time::TimeUpdateStrategy;
use petritype::{BuildError, Lent, NetBuilder, NetError, PassOn, Reach, TakeArc};

use super::*;
use crate::inner_nets::InnerNetsMut;
use crate::mirror::{MirrorPlugin, NetRes};
use crate::reset::{NetFactory, ResetNet};
use crate::run::{Executor, FiringPhase, Pace, Stepper};
use crate::thumbnail::{History, HistoryMode, ThumbnailPlugin};

/// How much time one update takes, as far as the app is concerned.
const FRAME: Duration = Duration::from_millis(16);

/// The conformance net `transit` as petritype-rs defines it (protocol §11).
#[cfg(feature = "serde")]
#[path = "../../../petritype-rs/petritype/examples/transit/net.rs"]
#[allow(dead_code, unreachable_pub)]
#[rustfmt::skip]
mod transit_net;

const DEPOT: PlaceId = PlaceId::new(0);
const ROAD: PlaceId = PlaceId::new(1);
const DOOR: PlaceId = PlaceId::new(0);
const SEATS: PlaceId = PlaceId::new(1);

/// A cabin: `aboard` passengers at its `Door`, whom `Sit` seats one a step.
/// The door is its port, where a passenger comes in from outside.
fn cabin(aboard: u32) -> Net {
    let mut b = NetBuilder::new();
    let door = b.place::<String>("Door");
    let seats = b.place::<String>("Seats");
    b.port(door);
    b.seed(door, (1..=aboard).map(|n| format!("passenger {n}")));
    b.transition(
        "Sit",
        (TakeArc::new(door).named("p"),),
        (seats.named("seats"),),
        |p: Lent<String>| (format!("{p}, seated"),),
    );
    b.build().expect("the cabin builds")
}

/// A city, resettable: two buses at `Depot`, the first with two passengers
/// at its door, the second with none, and `Depart`, which takes a bus to
/// `Road` once the cabins are at rest (inner first, the default). It
/// declares itself exposed, so that the program takes a bus away and puts a
/// passenger on a cabin's door from outside.
fn city() -> Result<Net, BuildError> {
    let mut b = NetBuilder::new();
    b.resettable();
    b.exposed();
    let depot = b.place_nested::<Net>("Depot");
    let road = b.place_nested::<Net>("Road");
    b.seed(depot, [cabin(2), cabin(0)]);
    b.transition(
        "Depart",
        (TakeArc::new(depot).named("bus"),),
        (road.named("road").passing_on("bus"),),
        |bus: Lent<Net>| (bus.pass_on(),),
    );
    b.build()
}

/// The conformance net `levels` as seeded: Ada, Bram and Cato at the
/// `Door`, whom `Enter` takes into the lobby of `Level 1`.
fn levels() -> Net {
    crate::levels_net::build_levels().expect("the levels build")
}
/// `Level 1` of `levels`, and its lobby in its own ids.
const LEVEL: PlaceId = PlaceId::new(1);
const LOBBY: PlaceId = PlaceId::new(0);

/// The mirror and the thumbnail on `net` in process, each frame waiting
/// for its transition functions, moves instant, a step of the history changing the
/// discs at once.
fn app_on(net: Net) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins((MirrorPlugin, ThumbnailPlugin))
        .insert_resource(NetRes(net))
        .insert_resource(NetFactory::new(city))
        .insert_resource(Executor::Blocking)
        .insert_resource(Pace {
            step_tween: Duration::ZERO,
            activate_tween: Duration::ZERO,
        });
    app.world_mut().resource_mut::<RecordSettings>().motion = false;
    app.update();
    app
}

/// One step, played out: a firing of the net or of a net inside it.
fn step(app: &mut App) {
    app.world_mut().resource_mut::<Stepper>().request_fire();
    for _ in 0..8 {
        app.update();
    }
    assert_eq!(
        app.world().resource::<Stepper>().phase(),
        FiringPhase::Ready,
        "the step is over"
    );
}

fn histories(app: &App) -> &Histories {
    app.world().resource::<Histories>()
}

fn history(app: &mut App) -> Mut<'_, History> {
    app.world_mut().resource_mut::<History>()
}

/// The buses of a place of the city, each with its cabin's net id.
fn buses(app: &App, place: PlaceId) -> Vec<(TokenId, String)> {
    let net = &app.world().resource::<NetRes>().0;
    net.tokens(place)
        .map(|(token, _)| (token, nets_of(net, place, token)[0].clone()))
        .collect()
}

/// The canvas one level down: into the first net of `token` in `place`, or
/// into the subnet of `place`.
fn descend(app: &mut App, place: PlaceId, token: Option<TokenId>) {
    let went = app
        .world_mut()
        .run_system_once(move |mut inner: InnerNetsMut| {
            let mut inner = inner.get().expect("a source");
            match token {
                Some(token) => inner.descend(place, token, 0),
                None => inner.descend_subnet(place),
            }
        })
        .expect("the system runs");
    assert!(went, "descended");
    app.update();
}

/// The canvas one level back up.
fn ascend(app: &mut App) {
    let went = app
        .world_mut()
        .run_system_once(|mut inner: InnerNetsMut| inner.get().expect("a source").ascend())
        .expect("the system runs");
    assert!(went, "ascended");
    app.update();
}

/// The history on by event, as it stands.
fn by_event(app: &mut App) {
    if app.world().resource::<History>().mode() != HistoryMode::Events {
        history(app).toggle_mode();
    }
    if !app.world().resource::<History>().is_on() {
        history(app).toggle();
    }
    app.update();
}

/// The count of `place` in the history's fold.
fn folded(app: &mut App, place: PlaceId) -> usize {
    history(app)
        .fold()
        .and_then(|fold| fold.place(place))
        .map_or(0, |p| p.count)
}

#[test]
fn a_net_never_shown_has_a_history_from_its_first_event_and_an_idle_one_none() {
    let mut app = app_on(city().expect("the city builds"));
    let [(_, first), (_, idle)] = <[_; 2]>::try_from(buses(&app, DEPOT)).expect("two buses");
    assert_eq!(histories(&app).len(), 1, "the city's alone, nothing fired");
    step(&mut app);
    // The first cabin sat a passenger, unseen: its history begins on the
    // state before it, two at the door, and holds the firing's launch and
    // landing.
    let log = histories(&app)
        .log(Some(&first))
        .expect("the first cabin's");
    assert_eq!(log.len(), 2);
    assert_eq!(
        log.base().count(DOOR),
        2,
        "worked back to before the firing"
    );
    assert_eq!(log.base().count(SEATS), 0);
    assert!(matches!(
        (log.get(0).map(|l| &l.entry), log.get(1).map(|l| &l.entry)),
        (
            Some(Entry::Launched { firing: a, .. }),
            Some(Entry::Landed { firing: b, .. })
        ) if a == b
    ));
    assert!(
        histories(&app).get(Some(&idle)).is_none(),
        "an idle cabin has no history"
    );
    // Its tokens are named at the start, with their labels.
    let at_start = log.base_tokens().tokens(DOOR).to_vec();
    assert_eq!(at_start.len(), 2);
    assert_eq!(
        log.base_tokens()
            .look(at_start[1])
            .map(|look| look.label.as_str()),
        Some("\"passenger 2\""),
        "the one still at the door is named as it was"
    );
}

#[test]
fn every_entry_of_every_net_is_on_one_sequence_an_inner_one_at_its_wrappers_position() {
    let mut app = app_on(city().expect("the city builds"));
    let [(_, first), _] = <[_; 2]>::try_from(buses(&app, DEPOT)).expect("two buses");
    for _ in 0..3 {
        step(&mut app);
    }
    let city_log = histories(&app).log(None).expect("the city's");
    let cabin_log = histories(&app).log(Some(&first)).expect("the cabin's");
    let city_seqs: Vec<u64> = city_log.iter().map(|logged| logged.seq).collect();
    let cabin_seqs: Vec<u64> = cabin_log.iter().map(|logged| logged.seq).collect();
    assert_eq!(
        cabin_seqs.len(),
        4,
        "two passengers seated, each launched and landed"
    );
    assert!(!city_seqs.is_empty(), "the bus departed");
    // The cabin's firings came before the city's own, on the one sequence,
    // and no position is used twice by the two.
    assert!(cabin_seqs.iter().all(|seq| seq < &city_seqs[0]));
    let mut all: Vec<u64> = city_seqs.iter().chain(&cabin_seqs).copied().collect();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), city_seqs.len() + cabin_seqs.len());
    assert!(histories(&app).next_position() > *all.last().expect("positions"));
}

#[test]
fn a_subnet_never_shown_takes_a_port_arrival_told_by_the_net_around_it() {
    let mut app = app_on(levels());
    let level_id = {
        let net = &app.world().resource::<NetRes>().0;
        net.subnet(LEVEL).expect("the level").id().get().to_string()
    };
    step(&mut app);
    // `Enter` put Ada into the lobby, which the world told: the level's
    // history begins with it, in its own ids, on an empty lobby.
    let log = histories(&app)
        .log(Some(&level_id))
        .expect("the level's history");
    assert_eq!(log.base().count(LOBBY), 0);
    assert!(
        matches!(log.get(0).map(|l| &l.entry), Some(Entry::Added { place, .. }) if *place == LOBBY),
        "{:?}",
        log.get(0)
    );
    assert_eq!(
        histories(&app)
            .get(Some(&level_id))
            .map(|h| h.standing().count(LOBBY)),
        Some(1)
    );
    // Its own firing next, inner first.
    step(&mut app);
    let log = histories(&app).log(Some(&level_id)).expect("the level's");
    assert!(
        log.iter()
            .any(|logged| matches!(logged.entry, Entry::Landed { .. }))
    );
    // Its launch took Ada from the lobby, a port and so the world's place
    // too: the world's log has it at the same position.
    let launched = log
        .iter()
        .find(|logged| matches!(logged.entry, Entry::Launched { .. }))
        .map(|logged| logged.seq)
        .expect("the level's launch");
    let world = histories(&app).log(None).expect("the world's");
    assert!(
        world
            .iter()
            .any(|logged| logged.seq == launched && matches!(logged.entry, Entry::Removed { .. })),
        "{:?}",
        world.iter().collect::<Vec<_>>()
    );
}

#[test]
fn a_bus_passed_on_keeps_its_id_its_link_and_its_nets_history() {
    let mut app = app_on(city().expect("the city builds"));
    let [(at_depot, first), _] = <[_; 2]>::try_from(buses(&app, DEPOT)).expect("two buses");
    assert_eq!(
        histories(&app)
            .get(None)
            .map(|h| h.carried(at_depot).to_vec()),
        Some(vec![first.clone()]),
        "the bus at the depot holds its cabin"
    );
    for _ in 0..3 {
        step(&mut app);
    }
    // The bus departed, passed on: the same token on the road, the same
    // cabin.
    let on_road = buses(&app, ROAD);
    assert_eq!(on_road.len(), 1);
    let (moved, cabin) = &on_road[0];
    assert_eq!(cabin, &first);
    assert_eq!(*moved, at_depot, "under the id it had at the depot");
    let city = histories(&app).get(None).expect("the city's");
    assert_eq!(
        city.carried(at_depot),
        std::slice::from_ref(&first),
        "the token's link"
    );
    // The cabin's history is the one it had, under its own id: two
    // firings, each launched and landed.
    assert_eq!(
        histories(&app).log(Some(&first)).map(EventLog::len),
        Some(4)
    );
}

#[test]
fn a_reset_drops_every_history() {
    let mut app = app_on(city().expect("the city builds"));
    for _ in 0..2 {
        step(&mut app);
    }
    assert_eq!(histories(&app).len(), 2);
    app.world_mut().write_message(ResetNet);
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(histories(&app).len(), 1, "the new city's alone");
    assert!(histories(&app).log(None).is_some_and(EventLog::is_empty));
}

#[test]
fn going_into_a_net_with_the_history_on_shows_it_at_the_same_moment_and_up_comes_back_there() {
    let mut app = app_on(city().expect("the city builds"));
    let [(_, first), _] = <[_; 2]>::try_from(buses(&app, DEPOT)).expect("two buses");
    for _ in 0..3 {
        step(&mut app);
    }
    // The city's history at its first entry, the bus's launch, after both
    // passengers sat.
    by_event(&mut app);
    let (oldest, _) = app.world().resource::<History>().range().expect("a range");
    history(&mut app).seek(oldest);
    app.update();
    let moment = app
        .world()
        .resource::<History>()
        .moment()
        .expect("a moment");
    let cabin_seqs: Vec<u64> = histories(&app)
        .log(Some(&first))
        .expect("the cabin's")
        .iter()
        .map(|logged| logged.seq)
        .collect();
    assert!(cabin_seqs.iter().all(|seq| *seq < moment));

    // Back to the city's base, just before its first entry: the moment is
    // just before it.
    history(&mut app).step_back();
    app.update();
    assert!(app.world().resource::<History>().at_base());
    let moment = moment - 1;
    assert_eq!(app.world().resource::<History>().moment(), Some(moment));
    // The bus is on the road now: into its cabin, live, the history on.
    let road_bus = buses(&app, ROAD)[0].0;
    descend(&mut app, ROAD, Some(road_bus));
    app.update();
    // Inside, at the same moment: after both its firings, two seated.
    assert_eq!(app.world().resource::<History>().moment(), Some(moment));
    assert_eq!(folded(&mut app, SEATS), 2);
    assert_eq!(folded(&mut app, DOOR), 0);
    // A step back inside moves the moment to the cabin's own last entry
    // before it, the second passenger's launch: one seated, one in flight.
    history(&mut app).step_back();
    app.update();
    assert_eq!(
        app.world().resource::<History>().moment(),
        Some(cabin_seqs[2])
    );
    assert_eq!(folded(&mut app, SEATS), 1);
    assert_eq!(folded(&mut app, DOOR), 0);
    // And back again, over the first passenger's landing and launch, to
    // its base, before its first firing.
    for _ in 0..3 {
        history(&mut app).step_back();
        app.update();
    }
    assert!(app.world().resource::<History>().at_base());
    assert_eq!(folded(&mut app, DOOR), 2);
    assert_eq!(
        app.world().resource::<History>().time_text(),
        "before net event 0"
    );
    history(&mut app).step_forward();
    app.update();
    assert_eq!(
        app.world().resource::<History>().moment(),
        Some(cabin_seqs[0])
    );
    // Up: the city at the moment now shown, before its own first entry.
    ascend(&mut app);
    app.update();
    let history_now = app.world().resource::<History>();
    assert_eq!(history_now.moment(), Some(cabin_seqs[0]));
    assert!(history_now.at_base(), "the city had done nothing yet");
    assert_eq!(folded(&mut app, DEPOT), 2, "both buses at the depot then");
}

const BLUE: petritype::style::Rgb = petritype::style::Rgb(20, 40, 200);
const GREEN: petritype::style::Rgb = petritype::style::Rgb(20, 160, 60);

/// A queue of `ann` and `bob` at a `Door`, whom `Sit` seats with a new
/// label, each drawn blue while waiting and green once seated, by the
/// style of their places.
fn seating() -> Net {
    let mut b = NetBuilder::new();
    let door = b.place::<String>("Door");
    let seats = b.place::<String>("Seats");
    let fill = |name: &String| {
        petritype::style::Style::default().with_fill(if name.ends_with("seated") {
            GREEN
        } else {
            BLUE
        })
    };
    b.style(door, fill);
    b.style(seats, fill);
    b.seed(door, ["ann".to_string(), "bob".to_string()]);
    b.transition(
        "Sit",
        (TakeArc::new(door).named("p"),),
        (seats.named("seats"),),
        |p: Lent<String>| (format!("{p}, seated"),),
    );
    b.build().expect("the queue builds")
}

/// Each history disc of `place` with the token it stands for, by slot.
fn discs_in(app: &mut App, place: PlaceId) -> Vec<Option<crate::HistoryToken>> {
    let mut query = app
        .world_mut()
        .query::<(&crate::HistoryDisc, Option<&crate::HistoryToken>)>();
    let mut found: Vec<(usize, Option<crate::HistoryToken>)> = query
        .iter(app.world())
        .filter(|(disc, _)| disc.place == place)
        .map(|(disc, named)| (disc.slot, named.cloned()))
        .collect();
    found.sort_by_key(|(slot, _)| *slot);
    found.into_iter().map(|(_, named)| named).collect()
}

fn labels(discs: &[Option<crate::HistoryToken>]) -> Vec<Option<String>> {
    discs
        .iter()
        .map(|named| named.as_ref().and_then(|named| named.label.clone()))
        .collect()
}

#[test]
fn a_disc_stands_for_its_token_with_the_label_and_the_fill_it_had() {
    let mut app = app_on(seating());
    step(&mut app);
    step(&mut app);
    by_event(&mut app);
    // At the newest: both seated, green, with the labels they have now.
    assert_eq!(
        labels(&discs_in(&mut app, SEATS)),
        [
            Some("\"ann, seated\"".to_string()),
            Some("\"bob, seated\"".to_string())
        ]
    );
    // Back to the base: both waiting, with the labels and the fill they
    // had then, the seats empty.
    history(&mut app).jump_oldest();
    history(&mut app).step_back();
    app.update();
    assert!(app.world().resource::<History>().at_base());
    let waiting = discs_in(&mut app, DOOR);
    assert_eq!(
        labels(&waiting),
        [Some("\"ann\"".to_string()), Some("\"bob\"".to_string())]
    );
    let blue = Color::srgb_u8(BLUE.0, BLUE.1, BLUE.2);
    assert!(
        waiting
            .iter()
            .all(|named| named.as_ref().and_then(|named| named.fill) == Some(blue)),
        "blue while waiting: {waiting:?}"
    );
    assert!(discs_in(&mut app, SEATS).is_empty());
    // Two steps on, the launch and the landing of `Sit`: ann seated,
    // green, and bob still waiting, blue.
    history(&mut app).step_forward();
    app.update();
    assert!(discs_in(&mut app, SEATS).is_empty(), "ann in flight");
    history(&mut app).step_forward();
    app.update();
    let seated = discs_in(&mut app, SEATS);
    assert_eq!(labels(&seated), [Some("\"ann, seated\"".to_string())]);
    assert_eq!(
        seated[0].as_ref().and_then(|named| named.fill),
        Some(Color::srgb_u8(GREEN.0, GREEN.1, GREEN.2))
    );
    assert_eq!(
        labels(&discs_in(&mut app, DOOR)),
        [Some("\"bob\"".to_string())]
    );
    // Each disc that names a token is drawn in its fill.
    let mut filled = app
        .world_mut()
        .query_filtered::<&crate::TokenFill, With<crate::HistoryDisc>>();
    assert_eq!(filled.iter(app.world()).count(), 2);
}

/// A net of one long-named token in `Desk`, which the program replaces
/// with a short name.
fn renaming() -> Net {
    let mut b = NetBuilder::new();
    // The net's own labels uncut to 1000 characters, so that the history's
    // cap is the one that cuts.
    b.label_limit(1000);
    let desk = b.place::<String>("Desk");
    // A port, where the program may write.
    b.port(desk);
    b.seed(desk, ["x".repeat(300)]);
    b.build().expect("the desk builds")
}

#[test]
fn a_label_longer_than_the_cap_is_cut_and_a_replace_stores_the_new_label_once() {
    let mut app = app_on(renaming());
    let log = histories(&app).log(None).expect("the desk's");
    let desk = PlaceId::new(0);
    let token = log.base_tokens().tokens(desk)[0];
    let kept = &log.base_tokens().look(token).expect("its look").label;
    assert_eq!(kept.chars().count(), 203, "200 characters and the cut");
    assert!(kept.ends_with("..."));
    {
        let net = &mut app.world_mut().resource_mut::<NetRes>().0;
        let place = net.place_ref::<String>("Desk").expect("the desk");
        net.replace(place, token, "short".to_string())
            .expect("the program replaces the name");
    }
    for _ in 0..4 {
        app.update();
    }
    let log = histories(&app).log(None).expect("the desk's");
    let changed: Vec<&petritype_activity::Logged> = log
        .iter()
        .filter(|logged| matches!(logged.entry, Entry::Mutated { .. }))
        .collect();
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].looks.len(), 1, "the new label, stored once");
    assert_eq!(changed[0].looks[0].1.label, "\"short\"");
    // Every other entry carries no look of the desk's token.
    assert!(
        log.iter()
            .filter(|logged| !matches!(logged.entry, Entry::Mutated { .. }))
            .all(|logged| logged.looks.iter().all(|(t, _)| *t != token))
    );
}

/// Where a history disc of `place` in `slot` is drawn.
fn disc_at(app: &mut App, place: PlaceId, slot: usize) -> Vec2 {
    let mut query = app.world_mut().query::<(&crate::HistoryDisc, &Transform)>();
    query
        .iter(app.world())
        .find(|(disc, _)| disc.place == place && disc.slot == slot)
        .map(|(_, at)| at.translation.truncate())
        .expect("the disc is drawn")
}

/// Two clicks at `world`, a frame apart: a double-click.
fn double_click(app: &mut App, world: Vec2) {
    for _ in 0..2 {
        app.world_mut().write_message(crate::CanvasClick { world });
        app.update();
    }
    app.update();
}

#[test]
fn a_double_click_on_a_disc_opens_its_net_at_the_moment_across_a_drain_and_refill() {
    let mut app = app_on(city().expect("the city builds"));
    let [(at_depot, first), _] = <[_; 2]>::try_from(buses(&app, DEPOT)).expect("two buses");
    for _ in 0..3 {
        step(&mut app);
    }
    let cabin_seqs: Vec<u64> = histories(&app)
        .log(Some(&first))
        .expect("the cabin's")
        .iter()
        .map(|logged| logged.seq)
        .collect();
    // The city at its base, before the bus departed: both at the depot, the
    // first wearing the ring for the cabin it held, which lives on the road
    // now under another token.
    by_event(&mut app);
    history(&mut app).jump_oldest();
    history(&mut app).step_back();
    app.update();
    assert!(app.world().resource::<History>().at_base());
    // The city, declared exposed, has both its places dashed in the history's
    // drawing as live.
    assert_eq!(
        canvas_lines(&mut app),
        [
            (DEPOT, crate::PlaceLine::Dashed),
            (ROAD, crate::PlaceLine::Dashed)
        ]
    );
    let depot = discs_in(&mut app, DEPOT);
    let bus = depot[0].as_ref().expect("the bus is named");
    assert_eq!(bus.token, at_depot);
    assert_eq!(bus.nets, std::slice::from_ref(&first));
    assert!(
        buses(&app, DEPOT)
            .iter()
            .all(|(token, _)| *token != at_depot)
    );
    // A double-click opens its cabin, at the same moment.
    let moment = app.world().resource::<History>().moment();
    let at = disc_at(&mut app, DEPOT, 0);
    double_click(&mut app, at);
    let canvas = app
        .world()
        .resource::<crate::Activities>()
        .canvas_name()
        .expect("a canvas");
    assert_eq!(canvas.as_deref(), Some(first.as_str()), "inside the cabin");
    assert_eq!(app.world().resource::<History>().moment(), moment);
    assert_eq!(folded(&mut app, SEATS), 2, "both seated by then");
    // The run controls work on the city meanwhile, as ever while the
    // history is on: a step departs the second bus, and the canvas stays
    // on the cabin as it stood, at its moment.
    let city_entries = histories(&app).log(None).map_or(0, EventLog::len);
    step(&mut app);
    assert!(
        histories(&app).log(None).map_or(0, EventLog::len) > city_entries,
        "its launch and landing logged"
    );
    assert_eq!(buses(&app, ROAD).len(), 2, "both on the road now");
    assert_eq!(
        app.world().resource::<crate::Activities>().canvas_name(),
        Some(Some(first.clone()))
    );
    assert!(canvas_is_kept(&mut app));
    assert_eq!(app.world().resource::<History>().moment(), moment);
    assert_eq!(folded(&mut app, SEATS), 2);
    // Back over its entries inside, the last first, to before its first
    // firing, then Up: the city at that moment, the bus still at the
    // depot.
    history(&mut app).step_back();
    app.update();
    assert_eq!(
        app.world().resource::<History>().moment(),
        Some(cabin_seqs[2])
    );
    for _ in 0..3 {
        history(&mut app).step_back();
        app.update();
    }
    let before = cabin_seqs[0].saturating_sub(1);
    assert_eq!(app.world().resource::<History>().moment(), Some(before));
    ascend(&mut app);
    app.update();
    assert_eq!(folded(&mut app, DEPOT), 2);
    assert_eq!(app.world().resource::<History>().moment(), Some(before));
}

#[test]
fn a_gone_net_the_history_kept_nothing_of_says_so_and_does_not_open() {
    let mut app = app_on(city().expect("the city builds"));
    step(&mut app);
    // The idle bus, taken out from outside: its cabin, which never did
    // anything, is gone, and the history kept nothing of it.
    let (idle, idle_cabin) = buses(&app, DEPOT)[1].clone();
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .remove(DEPOT, idle)
        .expect("removed");
    app.update();
    // Before the removal, the city's first entry: both buses then.
    by_event(&mut app);
    history(&mut app).jump_oldest();
    history(&mut app).step_back();
    app.update();
    let depot = discs_in(&mut app, DEPOT);
    assert_eq!(depot.len(), 2, "both buses then");
    let gone = depot[1].clone().expect("the idle bus is named");
    assert_eq!(gone.token, idle);
    assert!(!gone.nets.is_empty(), "it held its cabin then");
    assert!(histories(&app).shape(&idle_cabin).is_none());
    assert_eq!(where_line_of(&mut app, &gone), Some(NOTHING_KEPT));
    let at = disc_at(&mut app, DEPOT, 1);
    double_click(&mut app, at);
    assert_eq!(
        app.world().resource::<crate::Activities>().canvas_name(),
        Some(None),
        "still the city"
    );
    assert_eq!(notice(&mut app).as_deref(), Some(NOTHING_KEPT));
}

/// What the status line's notice says now.
fn notice(app: &mut App) -> Option<String> {
    app.world_mut()
        .run_system_once(|inner: InnerNets| {
            inner
                .get()
                .and_then(|inner| inner.notice().map(str::to_string))
        })
        .expect("the system runs")
}

/// What a history disc's tooltip says of where its token's net is now.
fn where_line_of(app: &mut App, named: &crate::HistoryToken) -> Option<&'static str> {
    let named = named.clone();
    app.world_mut()
        .run_system_once(move |inner: InnerNets, histories: Res<Histories>| {
            crate::controls::where_line(inner.get()?, &histories, &named)
        })
        .expect("the system runs")
}

/// The key of the net the canvas shows in the histories.
fn canvas(app: &App) -> Option<NetName> {
    app.world().resource::<crate::Activities>().canvas_name()
}

/// How the canvas outlines each place it draws, by id.
fn canvas_lines(app: &mut App) -> Vec<(PlaceId, crate::PlaceLine)> {
    let mut query = app
        .world_mut()
        .query_filtered::<(&crate::PlaceView, &crate::PlaceLine), Without<crate::InPane>>();
    let mut lines: Vec<(PlaceId, crate::PlaceLine)> = query
        .iter(app.world())
        .map(|(view, line)| (view.id, *line))
        .collect();
    lines.sort_by_key(|(place, _)| place.index());
    lines
}

/// Whether the canvas shows its net from the history.
fn canvas_is_kept(app: &mut App) -> bool {
    app.world_mut()
        .run_system_once(|inner: InnerNets| inner.get().is_some_and(Inners::canvas_is_kept))
        .expect("the system runs")
}

/// How many levels the canvas went down through.
fn depth(app: &mut App) -> usize {
    app.world_mut()
        .run_system_once(|inner: InnerNets| inner.get().map_or(0, |i| i.shown_levels().len()))
        .expect("the system runs")
}

/// The highlight the drawing gives `place` for the history's entry shown.
fn highlight(app: &mut App, place: PlaceId) -> Option<crate::view::PlaceState> {
    app.world_mut()
        .run_system_once(move |source: crate::thumbnail::DrawingSource| source.highlight(place))
        .expect("the system runs")
}

/// What the caption adds for the net the canvas shows from the history,
/// `net`, before its first event or at its last.
fn edge(app: &mut App, net: &str) -> Option<&'static str> {
    let net = net.to_string();
    app.world_mut()
        .run_system_once(move |history: Res<History>, inner: InnerNets| {
            crate::history_view::kept_edge(&history, inner.get()?, &net)
        })
        .expect("the system runs")
}

/// The positions of a net's entries.
fn seqs(app: &App, net: &str) -> Vec<u64> {
    histories(app)
        .log(Some(net))
        .expect("a history")
        .iter()
        .map(|logged| logged.seq)
        .collect()
}

/// The moment the history shows.
fn moment(app: &App) -> Option<u64> {
    app.world().resource::<History>().moment()
}

/// The net in process's state counter: what any write to it moves.
fn net_state(app: &App) -> u64 {
    app.world().resource::<NetRes>().0.state_counter()
}

/// A scrapyard: one bus, two passengers at its cabin's door, at `Depot`;
/// `Depart` takes it to `Road` once its cabin is at rest, and `Scrap` takes
/// it from the road and puts nothing back, its cabin's net gone with it.
fn scrapyard() -> Result<Net, BuildError> {
    let mut b = NetBuilder::new();
    let depot = b.place_nested::<Net>("Depot");
    let road = b.place_nested::<Net>("Road");
    b.seed(depot, [cabin(2)]);
    b.transition(
        "Depart",
        (TakeArc::new(depot).named("bus"),),
        (road.named("road").passing_on("bus"),),
        |bus: Lent<Net>| (bus.pass_on(),),
    );
    b.transition(
        "Scrap",
        (TakeArc::new(road).named("bus"),),
        (),
        |_: Lent<Net>| {},
    );
    b.build()
}

#[test]
fn a_consumed_net_opens_from_the_history_as_it_stood_and_up_comes_back_at_its_end() {
    let mut app = app_on(scrapyard().expect("the yard builds"));
    let [(at_depot, cabin)] = <[_; 1]>::try_from(buses(&app, DEPOT)).expect("one bus");
    // Two passengers seated, the bus departed, then scrapped.
    for _ in 0..4 {
        step(&mut app);
    }
    assert!(buses(&app, DEPOT).is_empty() && buses(&app, ROAD).is_empty());
    let cabin_seqs = seqs(&app, &cabin);
    assert_eq!(
        cabin_seqs.len(),
        4,
        "two passengers seated, each launched and landed"
    );
    assert!(histories(&app).shape(&cabin).is_some(), "its shape kept");
    let state = net_state(&app);

    // The yard before the bus departed: the bus at the depot, ringed for its
    // cabin, which is gone and opens as it stood.
    by_event(&mut app);
    history(&mut app).jump_oldest();
    history(&mut app).step_back();
    app.update();
    let bus = discs_in(&mut app, DEPOT)[0]
        .clone()
        .expect("the bus is named");
    assert_eq!(bus.token, at_depot);
    assert_eq!(bus.nets, std::slice::from_ref(&cabin));
    assert_eq!(
        where_line_of(&mut app, &bus),
        Some(crate::controls::NET_GONE)
    );
    let then = moment(&app);
    let at = disc_at(&mut app, DEPOT, 0);
    double_click(&mut app, at);
    assert_eq!(canvas(&app), Some(Some(cabin.clone())), "inside the cabin");
    assert!(canvas_is_kept(&mut app), "drawn from what the history kept");
    assert_eq!(moment(&app), then, "at the same moment");
    // As it stood then: both seated, with the labels they had, the entry
    // shown, the second sitting's landing, lighting the place it put into
    // as a live landing does; its last event, after which the cabin ended.
    assert_eq!(folded(&mut app, SEATS), 2);
    assert_eq!(folded(&mut app, DOOR), 0);
    assert_eq!(
        labels(&discs_in(&mut app, SEATS)),
        [
            Some("\"passenger 1, seated\"".to_string()),
            Some("\"passenger 2, seated\"".to_string())
        ]
    );
    assert_eq!(
        highlight(&mut app, SEATS),
        Some(crate::view::PlaceState::OutputSelected)
    );
    assert_eq!(highlight(&mut app, DOOR), None, "taken from at the launch");
    assert_eq!(
        edge(&mut app, &cabin),
        Some(crate::history_view::KEPT_ENDED)
    );

    // Back to its first sitting's landing, then its base, before it.
    for _ in 0..2 {
        history(&mut app).step_back();
        app.update();
    }
    assert_eq!(moment(&app), Some(cabin_seqs[1]));
    assert_eq!((folded(&mut app, DOOR), folded(&mut app, SEATS)), (1, 1));
    assert_eq!(
        labels(&discs_in(&mut app, DOOR)),
        [Some("\"passenger 2\"".to_string())]
    );
    assert_eq!(edge(&mut app, &cabin), None);
    for _ in 0..2 {
        history(&mut app).step_back();
        app.update();
    }
    assert!(app.world().resource::<History>().at_base());
    assert_eq!(folded(&mut app, DOOR), 2);
    assert_eq!(
        edge(&mut app, &cabin),
        Some(crate::history_view::KEPT_BEFORE_FIRST)
    );
    // On to its end and past it: its last state, the moment held there.
    for _ in 0..6 {
        history(&mut app).step_forward();
        app.update();
    }
    assert_eq!(moment(&app), Some(cabin_seqs[3]));
    assert_eq!(folded(&mut app, SEATS), 2);
    assert_eq!(
        edge(&mut app, &cabin),
        Some(crate::history_view::KEPT_ENDED)
    );
    // Whatever needs the live net says why not: a window or the side panel
    // on a token of it.
    let token = discs_in(&mut app, SEATS)[0].clone().expect("named").token;
    let why = app
        .world_mut()
        .run_system_once(move |inner: InnerNets| {
            inner
                .get()
                .and_then(|inner| inner.descend_blocker(SEATS, token, 0))
        })
        .expect("the system runs");
    assert_eq!(why.as_deref(), Some(crate::local_views::FROM_HISTORY));
    // The drawing set to stay live while the history is on: a net shown
    // from the history is still the history's to draw, framed as ever.
    app.world_mut().resource_mut::<RecordSettings>().drawing = false;
    app.update();
    let drawn = app
        .world_mut()
        .run_system_once(|source: crate::thumbnail::DrawingSource| {
            (source.follows_history(), source.canvas_is_kept())
        })
        .expect("the system runs");
    assert_eq!(drawn, (true, true));
    assert_eq!(discs_in(&mut app, SEATS).len(), 2);
    app.world_mut().resource_mut::<RecordSettings>().drawing = true;
    app.update();
    // Nothing was written to the yard meanwhile.
    assert_eq!(net_state(&app), state);

    // Up: the yard at that moment, the bus still at the depot.
    ascend(&mut app);
    app.update();
    assert_eq!(canvas(&app), Some(None));
    assert!(!canvas_is_kept(&mut app));
    assert_eq!(moment(&app), Some(cabin_seqs[3]));
    assert!(app.world().resource::<History>().at_base());
    assert_eq!(folded(&mut app, DEPOT), 1);
}

#[test]
fn by_time_a_net_shown_from_the_history_is_shown_by_its_log_and_steps_along_it() {
    let mut app = app_on(scrapyard().expect("the yard builds"));
    let [(_, cabin)] = <[_; 1]>::try_from(buses(&app, DEPOT)).expect("one bus");
    for _ in 0..4 {
        step(&mut app);
    }
    let cabin_seqs = seqs(&app, &cabin);
    by_event(&mut app);
    history(&mut app).jump_oldest();
    history(&mut app).step_back();
    app.update();
    let then = moment(&app);
    let at = disc_at(&mut app, DEPOT, 0);
    double_click(&mut app, at);
    assert!(canvas_is_kept(&mut app));
    // By time: no bins of its own, shown by its log at the moment.
    history(&mut app).toggle_mode();
    app.update();
    let shown = app.world().resource::<History>();
    assert!(shown.by_log(), "{}", shown.time_text());
    assert_eq!(shown.time_text(), "by its log, net event 3");
    assert_eq!(shown.moment(), then, "the moment held");
    assert_eq!(folded(&mut app, SEATS), 2);
    // A step moves along its log, by its log still: back over the second
    // landing, one seated, then on to its base.
    history(&mut app).step_back();
    app.update();
    assert_eq!(moment(&app), Some(cabin_seqs[2]));
    assert!(app.world().resource::<History>().by_log());
    assert_eq!(folded(&mut app, SEATS), 1);
    for _ in 0..3 {
        history(&mut app).step_back();
        app.update();
    }
    assert_eq!(folded(&mut app, DOOR), 2, "its base");
    assert_eq!(
        edge(&mut app, &cabin),
        Some(crate::history_view::KEPT_BEFORE_FIRST)
    );
    history(&mut app).step_forward();
    app.update();
    assert_eq!(moment(&app), Some(cabin_seqs[0]));
    // Back by event, at the entry it showed.
    history(&mut app).toggle_mode();
    app.update();
    let shown = app.world().resource::<History>();
    assert_eq!(shown.mode(), HistoryMode::Events);
    assert_eq!(shown.position(), Some(0));
    assert_eq!(shown.moment(), Some(cabin_seqs[0]));
}

/// A garage: a `Bay` of nets, its port, with no transition of its own.
fn garage() -> Net {
    let mut b = NetBuilder::new();
    let bay = b.place_nested::<Net>("Bay");
    b.port(bay);
    b.build().expect("the garage builds")
}

/// A yard of one bus, two passengers at its cabin's door, at `Depot`, and
/// one garage at `Garages`: `Park` takes the bus, once its cabin is at rest,
/// and the garage, reaching its `Bay`, moves the bus in there, where its
/// cabin lives on in the garage's net, and passes the garage back.
fn parking() -> Result<Net, BuildError> {
    let mut b = NetBuilder::new();
    let depot = b.place_nested::<Net>("Depot");
    let garages = b.place_nested::<Net>("Garages");
    b.seed(depot, [cabin(2)]);
    b.seed(garages, [garage()]);
    b.transition(
        "Park",
        (
            TakeArc::new(depot).named("bus"),
            TakeArc::new(garages)
                .reaching([Reach::new("Bay").passing_on("bus")])
                .named("garage"),
        ),
        (garages.named("garage").passing_on("garage"),),
        |bus: Lent<Net>, garage: Lent<Net>| -> Result<(PassOn<Net>,), NetError> {
            let bay = garage.place_ref::<Net>("Bay").expect("the bay");
            garage.net().put_lent(bay, bus)?;
            Ok((garage.pass_on(),))
        },
    );
    b.build()
}

#[test]
fn a_net_that_moved_into_another_opens_as_it_stood_and_shows_live_where_it_is_when_the_history_goes_off()
 {
    let mut app = app_on(parking().expect("the yard builds"));
    let [(_, cabin)] = <[_; 1]>::try_from(buses(&app, DEPOT)).expect("one bus");
    // Two seated, then parked in the garage.
    for _ in 0..3 {
        step(&mut app);
    }
    assert!(buses(&app, DEPOT).is_empty(), "parked");
    let cabin_seqs = seqs(&app, &cabin);
    let state = net_state(&app);

    // The yard before it parked: the bus at the depot; its cabin lives in
    // the garage now, and opens as it stood.
    by_event(&mut app);
    history(&mut app).jump_oldest();
    history(&mut app).step_back();
    app.update();
    let bus = discs_in(&mut app, DEPOT)[0]
        .clone()
        .expect("the bus is named");
    assert_eq!(
        where_line_of(&mut app, &bus),
        Some(crate::controls::NET_ELSEWHERE)
    );
    let at = disc_at(&mut app, DEPOT, 0);
    double_click(&mut app, at);
    assert_eq!(canvas(&app), Some(Some(cabin.clone())));
    assert!(canvas_is_kept(&mut app));
    // Drawn from its kept shape as any view of it is: its door, a port,
    // dotted, and its seats solid, the cabin declaring nothing.
    assert_eq!(
        canvas_lines(&mut app),
        [
            (DOOR, crate::PlaceLine::Dotted),
            (SEATS, crate::PlaceLine::Solid)
        ]
    );
    assert_eq!(folded(&mut app, SEATS), 2);
    assert_eq!(edge(&mut app, &cabin), None, "it lives on");
    // A step back inside, over the second landing, and Up at that moment.
    history(&mut app).step_back();
    app.update();
    assert_eq!(moment(&app), Some(cabin_seqs[2]));
    ascend(&mut app);
    app.update();
    assert_eq!(canvas(&app), Some(None));
    assert_eq!(moment(&app), Some(cabin_seqs[2]));
    assert_eq!(folded(&mut app, DEPOT), 1);

    // In again, and the history off: the cabin shown live, in the garage's
    // bay, where it is now.
    let at = disc_at(&mut app, DEPOT, 0);
    double_click(&mut app, at);
    assert!(canvas_is_kept(&mut app));
    history(&mut app).toggle();
    app.update();
    app.update();
    assert_eq!(canvas(&app), Some(Some(cabin.clone())));
    assert!(!canvas_is_kept(&mut app), "live");
    assert_eq!(depth(&mut app), 2, "through the garage");
    let crumb = app
        .world_mut()
        .run_system_once(|inner: InnerNets| {
            let inner = inner.get()?;
            inner.breadcrumb(inner.shown()?)
        })
        .expect("the system runs")
        .expect("a breadcrumb");
    assert!(
        crumb.starts_with("Garages/") && crumb.contains(" > Bay/"),
        "{crumb}"
    );
    assert_eq!(notice(&mut app), None, "nothing to say: it lives");
    assert_eq!(net_state(&app), state, "nothing written");
}

/// A hold: `Hatch`, its port, and `Settle` from it to `Bay`.
fn hold() -> Net {
    let mut b = NetBuilder::new();
    let hatch = b.place::<String>("Hatch");
    let bay = b.place::<String>("Bay");
    b.port(hatch);
    b.transition(
        "Settle",
        (TakeArc::new(hatch).named("crate"),),
        (bay.named("crate").passing_on("crate"),),
        |cargo: Lent<String>| (cargo.pass_on(),),
    );
    b.build().expect("the hold builds")
}

/// A ship: a crate on its `Deck`, and its `Hold`, a subnet place; `Stow`
/// puts the crate through the hold's `Hatch`.
fn ship() -> Net {
    let mut b = NetBuilder::new();
    let deck = b.place::<String>("Deck");
    let hold_place = b.subnet_place("Hold", hold());
    let hatch = b.port_of::<String>(hold_place, "Hatch");
    b.seed(deck, ["crate".to_string()]);
    b.transition(
        "Stow",
        (TakeArc::new(deck).named("crate"),),
        (hatch.named("crate").passing_on("crate"),),
        |cargo: Lent<String>| (cargo.pass_on(),),
    );
    b.build().expect("the ship builds")
}

/// A harbour: one ship at `Quay`, which `Sail` takes to `Sea` once it is at
/// rest, and `Scrap` takes from the sea, putting nothing back: the ship's
/// net and its hold's are gone.
fn harbour() -> Result<Net, BuildError> {
    let mut b = NetBuilder::new();
    let quay = b.place_nested::<Net>("Quay");
    let sea = b.place_nested::<Net>("Sea");
    b.seed(quay, [ship()]);
    b.transition(
        "Sail",
        (TakeArc::new(quay).named("ship"),),
        (sea.named("ship").passing_on("ship"),),
        |ship: Lent<Net>| (ship.pass_on(),),
    );
    b.transition(
        "Scrap",
        (TakeArc::new(sea).named("ship"),),
        (),
        |_: Lent<Net>| {},
    );
    b.build()
}

const QUAY: PlaceId = PlaceId::new(0);
const DECK: PlaceId = PlaceId::new(0);
const HOLD: PlaceId = PlaceId::new(1);
const HATCH: PlaceId = PlaceId::new(0);
const BAY: PlaceId = PlaceId::new(1);

#[test]
fn two_levels_down_a_gone_ships_hold_opens_at_the_moment_and_the_history_off_goes_up_to_a_net_that_lives()
 {
    let mut app = app_on(harbour().expect("the harbour builds"));
    let [(_, ship_id)] = <[_; 1]>::try_from(buses(&app, QUAY)).expect("one ship");
    let hold_id = {
        let net = &app.world().resource::<NetRes>().0;
        let token = net.tokens(QUAY).next().expect("the ship").0;
        let ship = net.nested(QUAY, token).expect("its net")[0].1;
        ship.subnet(HOLD).expect("its hold").id().get().to_string()
    };
    // Stowed, settled, sailed and scrapped.
    for _ in 0..4 {
        step(&mut app);
    }
    let hold_seqs = seqs(&app, &hold_id);
    assert_eq!(
        hold_seqs.len(),
        3,
        "the crate came through the hatch, then settled, launched and landed"
    );

    // The harbour before the ship sailed; into the ship, then its hold.
    by_event(&mut app);
    history(&mut app).jump_oldest();
    history(&mut app).step_back();
    app.update();
    let at = disc_at(&mut app, QUAY, 0);
    double_click(&mut app, at);
    assert_eq!(canvas(&app), Some(Some(ship_id.clone())));
    assert!(canvas_is_kept(&mut app));
    assert_eq!(folded(&mut app, DECK), 0, "stowed by then");
    // A window on its hold says why not: nothing in it is live.
    let why = app
        .world_mut()
        .run_system_once(|inner: InnerNets| {
            inner.get().and_then(|inner| inner.subnet_blocker(HOLD))
        })
        .expect("the system runs");
    assert_eq!(why.as_deref(), Some(crate::local_views::FROM_HISTORY));
    let at = {
        let layout = app.world().resource::<crate::LayoutRes>();
        layout
            .position_of_place(HOLD)
            .map(crate::ToBevy::to_bevy)
            .expect("the hold's box")
    };
    double_click(&mut app, at);
    assert_eq!(canvas(&app), Some(Some(hold_id.clone())), "inside the hold");
    assert!(canvas_is_kept(&mut app));
    assert_eq!(depth(&mut app), 2);
    assert_eq!((folded(&mut app, HATCH), folded(&mut app, BAY)), (0, 1));
    // Back inside over the settling's landing and launch: the crate at the
    // hatch, as the ship stowed it.
    for _ in 0..2 {
        history(&mut app).step_back();
        app.update();
    }
    assert_eq!(moment(&app), Some(hold_seqs[0]));
    assert_eq!((folded(&mut app, HATCH), folded(&mut app, BAY)), (1, 0));
    // Up twice at that moment: the ship had just stowed it, and the
    // harbour had done nothing yet.
    ascend(&mut app);
    app.update();
    assert_eq!(canvas(&app), Some(Some(ship_id.clone())));
    assert_eq!(moment(&app), Some(hold_seqs[0]));
    assert_eq!(folded(&mut app, DECK), 0);
    ascend(&mut app);
    app.update();
    assert_eq!(canvas(&app), Some(None));
    assert_eq!(moment(&app), Some(hold_seqs[0]));
    assert_eq!(folded(&mut app, QUAY), 1);

    // Down both again, and the history off: neither lives, and the canvas
    // goes up to the harbour, saying so.
    let at = disc_at(&mut app, QUAY, 0);
    double_click(&mut app, at);
    let at = {
        let layout = app.world().resource::<crate::LayoutRes>();
        layout
            .position_of_place(HOLD)
            .map(crate::ToBevy::to_bevy)
            .expect("the hold's box")
    };
    double_click(&mut app, at);
    assert_eq!(canvas(&app), Some(Some(hold_id)));
    history(&mut app).toggle();
    app.update();
    app.update();
    assert_eq!(canvas(&app), Some(None), "up to the harbour");
    assert_eq!(depth(&mut app), 0);
    assert_eq!(notice(&mut app).as_deref(), Some(UP_TO_LIVE));
}

/// The ship's place for its hold's `Hatch`.
const SHIP_HATCH: PlaceId = PlaceId::new(2);

/// A port is a place of both nets: the hold's own `Settle` taking the crate
/// from its hatch is an entry of the ship's too, never shown, at the
/// launch's position, so that the ship's count follows with nothing
/// corrected; and the ship's `Stow` putting it there is the hold's.
#[test]
fn a_subnets_own_firing_at_its_port_is_the_net_arounds_entry_at_the_same_position() {
    let mut app = app_on(harbour().expect("the harbour builds"));
    let [(_, ship_id)] = <[_; 1]>::try_from(buses(&app, QUAY)).expect("one ship");
    let hold_id = {
        let net = &app.world().resource::<NetRes>().0;
        let token = net.tokens(QUAY).next().expect("the ship").0;
        let ship = net.nested(QUAY, token).expect("its net")[0].1;
        ship.subnet(HOLD).expect("its hold").id().get().to_string()
    };
    // Stowed, then settled.
    for _ in 0..2 {
        step(&mut app);
    }
    let entries = |net: &str| -> Vec<(u64, Entry)> {
        histories(&app)
            .log(Some(net))
            .expect("a log")
            .iter()
            .map(|logged| (logged.seq, logged.entry.clone()))
            .collect()
    };
    let (ship, hold) = (entries(&ship_id), entries(&hold_id));
    let stowed = ship
        .iter()
        .find(|(_, entry)| matches!(entry, Entry::Landed { .. }))
        .map(|(seq, _)| *seq)
        .expect("Stow landed");
    let settled = hold
        .iter()
        .find(|(_, entry)| matches!(entry, Entry::Launched { .. }))
        .map(|(seq, _)| *seq)
        .expect("Settle launched");
    assert!(
        matches!(hold[0], (seq, Entry::Added { place: HATCH, .. }) if seq == stowed),
        "{hold:?}"
    );
    assert!(
        ship.iter().any(|(seq, entry)| *seq == settled
            && matches!(
                entry,
                Entry::Removed {
                    place: SHIP_HATCH,
                    ..
                }
            )),
        "{ship:?}"
    );
    assert!(
        !ship
            .iter()
            .any(|(_, entry)| matches!(entry, Entry::Count { .. })),
        "{ship:?}"
    );
    let counts = |seq: u64| histories(&app).count_at(&ship_id, seq);
    assert_eq!(
        (counts(stowed), counts(settled)),
        (Some(1), Some(0)),
        "the crate in the hatch, then out of it"
    );
}

#[test]
fn a_discs_tooltip_gives_the_label_it_had_and_its_nets_count_at_the_moment() {
    let mut app = app_on(city().expect("the city builds"));
    for _ in 0..3 {
        step(&mut app);
    }
    // The city at its base, before the bus departed, both passengers
    // seated by then: the cabin held two.
    by_event(&mut app);
    history(&mut app).jump_oldest();
    history(&mut app).step_back();
    app.update();
    let moment = app.world().resource::<History>().moment();
    let depot = discs_in(&mut app, DEPOT);
    let (bus, idle) = (
        depot[0].clone().expect("the bus is named"),
        depot[1].clone().expect("the idle bus is named"),
    );
    let (bus_count, idle_count) = app
        .world_mut()
        .run_system_once(move |net: crate::NetReader, histories: Res<Histories>| {
            let view = net.view();
            let moment = moment.expect("a moment");
            (
                crate::controls::held_at(&histories, &view, DEPOT, &bus, moment),
                crate::controls::held_at(&histories, &view, DEPOT, &idle, moment),
            )
        })
        .expect("the system runs");
    assert_eq!(bus_count, Some(2), "by the cabin's history");
    assert_eq!(idle_count, Some(0), "an idle cabin holds what it holds now");
    let named = discs_in(&mut app, DEPOT)[0].clone().expect("named");
    let tip = crate::controls::history_token_tip(&named, bus_count, None);
    assert!(tip.ends_with("2 tokens inside"), "{tip}");
    assert!(tip.starts_with("Net"), "the bus's label first: {tip}");
}

#[test]
fn a_double_click_on_a_subnets_box_opens_it_at_the_moment() {
    let mut app = app_on(levels());
    let level_id = {
        let net = &app.world().resource::<NetRes>().0;
        net.subnet(LEVEL).expect("the level").id().get().to_string()
    };
    // Enter, then Walk In and Fight inside, inner first.
    for _ in 0..3 {
        step(&mut app);
    }
    let level_seqs: Vec<u64> = histories(&app)
        .log(Some(&level_id))
        .expect("the level's")
        .iter()
        .map(|logged| logged.seq)
        .collect();
    // The world at its second entry, the first hero landing in the lobby,
    // `Enter` being staged: the level then held one, there.
    by_event(&mut app);
    history(&mut app).jump_oldest();
    history(&mut app).step_forward();
    app.update();
    let moment = app
        .world()
        .resource::<History>()
        .moment()
        .expect("a moment");
    assert!(level_seqs.iter().any(|seq| *seq <= moment));
    let at = {
        let layout = app.world().resource::<crate::LayoutRes>();
        layout
            .position_of_place(LEVEL)
            .map(crate::ToBevy::to_bevy)
            .expect("the level's box")
    };
    double_click(&mut app, at);
    assert_eq!(
        app.world()
            .resource::<crate::Activities>()
            .canvas_name()
            .flatten()
            .as_deref(),
        Some(level_id.as_str()),
        "inside the level"
    );
    assert_eq!(app.world().resource::<History>().moment(), Some(moment));
    assert_eq!(folded(&mut app, LOBBY), 1, "the hero in the lobby then");
    assert_eq!(
        folded(&mut app, PlaceId::new(1)),
        0,
        "none in the arena yet"
    );
}

/// A tower: a world whose `Level 1` holds a `Floor` of its own; the
/// world's `Enter` takes a hero to the level's `Hall` port, and the
/// level's `Go Up` from the hall to the floor's `Stairs` port.
fn tower() -> Net {
    let mut floor = NetBuilder::new();
    let stairs = floor.place::<u32>("Stairs");
    floor.port(stairs);
    let floor = floor.build().expect("a floor");
    let mut level = NetBuilder::new();
    let hall = level.place::<u32>("Hall");
    level.port(hall);
    let up = level.subnet_place("Floor", floor);
    let stairs = level.port_of::<u32>(up, "Stairs");
    level.transition(
        "Go Up",
        (TakeArc::new(hall).named("n"),),
        (stairs.named("stairs").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    );
    let level = level.build().expect("a level");
    let mut b = NetBuilder::new();
    let door = b.place::<u32>("Door");
    let level_1 = b.subnet_place("Level 1", level);
    let hall = b.port_of::<u32>(level_1, "Hall");
    b.seed(door, [7, 8]);
    b.transition(
        "Enter",
        (TakeArc::new(door).named("n"),),
        (hall.named("hall").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    );
    b.build().expect("a tower")
}

#[test]
fn two_levels_deep_a_subnet_inside_a_subnet_is_recorded_unseen_and_opens_at_the_moment() {
    let mut app = app_on(tower());
    let (level_place, floor_place) = (PlaceId::new(1), PlaceId::new(1));
    let (level_id, floor_id) = {
        let net = &app.world().resource::<NetRes>().0;
        let level = net.subnet(level_place).expect("the level");
        let floor = level.subnet(floor_place).expect("the floor");
        (level.id().get().to_string(), floor.id().get().to_string())
    };
    // Enter, Go Up inside, Enter again.
    for _ in 0..3 {
        step(&mut app);
    }
    // The floor, never shown, took the hero told by the level, two levels
    // down, as its own arrival at its stairs.
    let floor_log = histories(&app).log(Some(&floor_id)).expect("the floor's");
    let stairs = PlaceId::new(0);
    assert!(matches!(
        floor_log.get(0).map(|l| &l.entry),
        Some(Entry::Added { place, .. }) if *place == stairs
    ));
    let up_at = floor_log.get(0).expect("the arrival").seq;
    // The world at the newest, then into the level and the floor: the hero
    // on the stairs; stepped back inside the floor to its base, and up two
    // levels at that moment, the second hero not yet come in.
    by_event(&mut app);
    descend(&mut app, level_place, None);
    descend(&mut app, floor_place, None);
    app.update();
    assert_eq!(
        app.world()
            .resource::<crate::Activities>()
            .canvas_name()
            .flatten()
            .as_deref(),
        Some(floor_id.as_str())
    );
    assert_eq!(folded(&mut app, stairs), 1);
    history(&mut app).step_back();
    app.update();
    assert!(app.world().resource::<History>().at_base());
    assert_eq!(folded(&mut app, stairs), 0);
    history(&mut app).step_forward();
    app.update();
    assert_eq!(app.world().resource::<History>().moment(), Some(up_at));
    ascend(&mut app);
    ascend(&mut app);
    app.update();
    assert_eq!(app.world().resource::<History>().moment(), Some(up_at));
    let door = PlaceId::new(0);
    assert_eq!(folded(&mut app, door), 1, "one hero still at the door then");
    let _ = level_id;
}

/// A depot of three buses, the first with two at its door and the others
/// with one each, whose cabins seat them inner first, the first's before
/// the others'. It declares itself exposed, so that the program puts a
/// passenger on a cabin's door from outside.
fn depot() -> Result<Net, BuildError> {
    let mut b = NetBuilder::new();
    b.exposed();
    let depot = b.place_nested::<Net>("Depot");
    b.seed(depot, [cabin(2), cabin(1), cabin(1)]);
    b.build()
}

#[test]
fn the_budget_takes_the_history_whose_last_event_is_oldest_first_and_never_the_canvass() {
    let mut app = app_on(depot().expect("the depot builds"));
    let ids: Vec<String> = buses(&app, DEPOT).into_iter().map(|(_, id)| id).collect();
    // The first cabin seats its two, then the second and the third theirs.
    for _ in 0..4 {
        step(&mut app);
    }
    let lasts: Vec<u64> = ids
        .iter()
        .map(|id| histories(&app).get(Some(id)).expect("a history").last())
        .collect();
    assert!(lasts[0] < lasts[1] && lasts[1] < lasts[2], "{lasts:?}");
    assert_eq!(histories(&app).len(), 4, "the depot's and three cabins'");
    // One byte short: the first cabin's goes, its last event the oldest.
    let total = histories(&app).bytes();
    app.world_mut().resource_mut::<RecordSettings>().budget = total - 1;
    app.update();
    assert!(
        histories(&app).get(Some(&ids[0])).is_none(),
        "the oldest went"
    );
    assert!(histories(&app).get(Some(&ids[1])).is_some());
    assert!(histories(&app).get(Some(&ids[2])).is_some());
    assert!(histories(&app).bytes() < total);
    // Nothing at all: every cabin's goes, and the canvas's net's stays,
    // its last event older than theirs.
    app.world_mut().resource_mut::<RecordSettings>().budget = 0;
    app.update();
    assert_eq!(histories(&app).len(), 1);
    assert!(histories(&app).get(None).is_some(), "the canvas's net's");
    // Room again: a passenger put on the first cabin from outside is its
    // next event, which begins a fresh history on the state worked back
    // from it, two seated already.
    app.world_mut().resource_mut::<RecordSettings>().budget = 100_000_000;
    let bus = buses(&app, DEPOT)[0].0;
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .nested_scope(DEPOT, bus, |nets| {
            let door = nets[0].1.place_ref::<String>("Door").expect("the door");
            nets[0].1.put(door, "late".to_string());
        })
        .expect("a nested place");
    for _ in 0..2 {
        app.update();
    }
    let fresh = histories(&app).log(Some(&ids[0])).expect("a fresh history");
    assert_eq!(fresh.len(), 1);
    assert_eq!(fresh.base().count(SEATS), 2);
    assert_eq!(fresh.base().count(DOOR), 0);
    assert_eq!(
        crate::activity_window::histories_use(
            histories(&app),
            app.world().resource::<RecordSettings>()
        ),
        format!(
            "histories: {:.1} MB of 100 MB, 2 nets",
            histories(&app).bytes() as f64 / 1_000_000.0
        )
    );
}

#[test]
fn by_time_a_net_never_shown_is_shown_by_its_log_at_the_moment() {
    let mut app = app_on(city().expect("the city builds"));
    for _ in 0..3 {
        step(&mut app);
    }
    // A late passenger put on the departed bus from outside, after.
    let (bus, cabin_id) = buses(&app, ROAD)[0].clone();
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .nested_scope(ROAD, bus, |nets| {
            let door = nets[0].1.place_ref::<String>("Door").expect("the door");
            nets[0].1.put(door, "late".to_string());
        })
        .expect("a nested place");
    for _ in 0..12 {
        app.update();
    }
    // By time, at the bin that holds the bus's departure: both seated
    // then, the late one still to come.
    if app.world().resource::<History>().mode() != HistoryMode::Bins {
        history(&mut app).toggle_mode();
    }
    history(&mut app).toggle();
    app.update();
    let (first, _) = app.world().resource::<History>().range().expect("bins");
    let departed = app
        .world()
        .resource::<History>()
        .record()
        .expect("a record")
        .bins
        .iter()
        .position(|bin| bin.log.is_some())
        .expect("a bin that marks the departure");
    history(&mut app).seek(first + departed as u64);
    app.update();
    let moment = app
        .world()
        .resource::<History>()
        .moment()
        .expect("a moment");
    // Into the cabin, never shown, with no bins of its own from then.
    descend(&mut app, ROAD, Some(bus));
    app.update();
    let shown = app.world().resource::<History>();
    assert!(shown.by_log(), "by its log: {}", shown.time_text());
    assert_eq!(shown.moment(), Some(moment));
    assert!(shown.time_text().starts_with("by its log"));
    assert_eq!(folded(&mut app, SEATS), 2);
    assert_eq!(folded(&mut app, DOOR), 0, "the late one not yet there");
    // Live, it is.
    let live = app
        .world()
        .resource::<NetRes>()
        .0
        .nested(ROAD, bus)
        .expect("the bus")[0]
        .1
        .count(DOOR);
    assert_eq!(live, 1);
    // Its glow is the log's fold: the seats lit by the last sitting.
    let lit = history(&mut app)
        .fold()
        .and_then(|fold| fold.place(SEATS))
        .map_or(0.0, |p| p.pulse);
    assert!(lit > 0.0);
    let _ = cabin_id;
}

// ----- step 3: the panes and the inner windows at the moment -----------------------

/// A stop of two passengers and a bus whose cabin is empty: `Board` takes a
/// passenger from the stop and the bus, reaching its cabin's door, moves the
/// passenger in and passes the bus on where it stands, a firing of the
/// city, and the cabin seats each one as they come, inner first, so that
/// the city's entries and the cabin's alternate.
fn boarding() -> Net {
    let mut b = NetBuilder::new();
    let stop = b.place::<String>("Stop");
    let bus = b.place_nested::<Net>("Bus");
    b.seed(stop, ["ann".to_string(), "bob".to_string()]);
    b.seed(bus, [cabin(0)]);
    b.transition(
        "Board",
        (
            TakeArc::new(stop).named("passenger"),
            TakeArc::new(bus)
                .reaching([Reach::new("Door").passing_on("passenger")])
                .named("bus"),
        ),
        (bus.named("bus").passing_on("bus"),),
        |passenger: Lent<String>, bus: Lent<Net>| -> Result<(PassOn<Net>,), NetError> {
            let door = bus.place_ref::<String>("Door").expect("the door");
            bus.net().put_lent(door, passenger)?;
            Ok((bus.pass_on(),))
        },
    );
    b.build().expect("the stop builds")
}

const BUS: PlaceId = PlaceId::new(1);

/// The side panel unfolded on `selection` of the canvas, and its view.
fn panel_on(app: &mut App, selection: crate::selection::Selection) -> crate::InnerViewId {
    app.world_mut()
        .resource_mut::<crate::inner_views::SidePanel>()
        .open = true;
    *app.world_mut()
        .resource_mut::<crate::selection::Selection>() = selection;
    for _ in 0..3 {
        app.update();
    }
    app.world()
        .resource::<crate::inner_views::SidePanel>()
        .view()
        .expect("the panel shows a net")
}

/// The fold a view beside the canvas is drawn from, as counts of `places`.
fn pane_counts(app: &App, view: crate::InnerViewId, places: &[PlaceId]) -> Option<Vec<usize>> {
    let folds = app.world().resource::<crate::pane_history::PaneFolds>();
    let fold = folds.of_view(view)?;
    Some(
        places
            .iter()
            .map(|&place| fold.activity.place(place).map_or(0, |p| p.count))
            .collect(),
    )
}

/// The counts of `places` the history of `net` gives at the history's
/// moment: its base advanced by each entry up to the moment.
fn logged_at_the_moment(app: &App, net: &str, places: &[PlaceId]) -> Vec<usize> {
    let log = histories(app).log(Some(net)).expect("its log");
    let moment = moment(app).expect("a moment");
    let mut standing = log.base().clone();
    for logged in log.iter().take_while(|logged| logged.seq <= moment) {
        standing.advance(&logged.entry);
    }
    places.iter().map(|&place| standing.count(place)).collect()
}

/// The labels of the history discs a pane draws in `place`, by slot.
fn pane_labels(app: &mut App, pane: Entity, place: PlaceId) -> Vec<Option<String>> {
    let mut query = app.world_mut().query::<(
        &crate::HistoryDisc,
        Option<&crate::HistoryToken>,
        &crate::InPane,
    )>();
    let mut found: Vec<(usize, Option<String>)> = query
        .iter(app.world())
        .filter(|(disc, _, in_pane)| disc.place == place && in_pane.0 == pane)
        .map(|(disc, named, _)| (disc.slot, named.and_then(|named| named.label.clone())))
        .collect();
    found.sort_by_key(|(slot, _)| *slot);
    found.into_iter().map(|(_, label)| label).collect()
}

/// How many live tokens of a pane are drawn, not hidden for the history.
fn pane_live_tokens(app: &mut App, pane: Entity) -> usize {
    let mut query = app.world_mut().query_filtered::<&crate::InPane, (
        With<crate::TokenView>,
        Without<crate::history_view::HiddenForHistory>,
    )>();
    query
        .iter(app.world())
        .filter(|in_pane| in_pane.0 == pane)
        .count()
}

/// The side panel's status line.
fn panel_line(app: &mut App) -> String {
    app.world_mut()
        .run_system_once(
            |inner: InnerNets,
             panel: Res<crate::inner_views::SidePanel>,
             notes: Res<crate::OuterNotes>,
             folds: Res<crate::pane_history::PaneFolds>| {
                panel.line(inner.get(), &notes, Some(&folds))
            },
        )
        .expect("the system runs")
}

#[test]
fn a_pane_on_a_net_shows_it_at_the_moment_with_its_labels_and_a_step_moves_it_with_the_canvas() {
    let mut app = app_on(boarding());
    let bus_token = app
        .world()
        .resource::<NetRes>()
        .0
        .tokens(BUS)
        .next()
        .expect("the bus")
        .0;
    // Ann boards and sits, then Bob.
    for _ in 0..4 {
        step(&mut app);
    }
    let view = panel_on(
        &mut app,
        crate::selection::Selection::Token {
            place: BUS,
            token: bus_token,
        },
    );
    let cabin_id = app
        .world_mut()
        .run_system_once(move |inner: InnerNets| inner.get().and_then(|i| i.nested_id(view)))
        .expect("the system runs")
        .expect("its net");
    let pane = app
        .world()
        .resource::<crate::inner_views::SidePanel>()
        .pane()
        .expect("its pane");
    // Live, both seated, and no fold.
    assert_eq!(pane_counts(&app, view, &[DOOR, SEATS]), None);
    assert!(pane_live_tokens(&mut app, pane) > 0);

    // The city rewound to its first entry, Ann boarding: the cabin as it
    // stood then, from its own log, the live tokens hidden for discs.
    by_event(&mut app);
    history(&mut app).jump_oldest();
    app.update();
    app.update();
    let then = pane_counts(&app, view, &[DOOR, SEATS]).expect("a fold");
    assert_eq!(then, logged_at_the_moment(&app, &cabin_id, &[DOOR, SEATS]));
    assert_ne!(then, vec![0, 2], "not the live cabin");
    assert_eq!(
        pane_live_tokens(&mut app, pane),
        0,
        "the live tokens hidden"
    );
    assert_eq!(
        pane_labels(&mut app, pane, DOOR).len() + pane_labels(&mut app, pane, SEATS).len(),
        then.iter().sum::<usize>(),
        "a disc per token the fold counts"
    );
    assert!(
        panel_line(&mut app).contains("net event "),
        "{}",
        panel_line(&mut app)
    );
    // Each step of the city moves the pane with it, to what the cabin's log
    // says then; at the newest both are seated, with the labels they have.
    let (_, last) = app.world().resource::<History>().range().expect("a range");
    loop {
        let at = app
            .world()
            .resource::<History>()
            .position()
            .expect("a position");
        assert_eq!(
            pane_counts(&app, view, &[DOOR, SEATS]).expect("a fold"),
            logged_at_the_moment(&app, &cabin_id, &[DOOR, SEATS]),
            "at the city's entry {at}"
        );
        if at >= last {
            break;
        }
        history(&mut app).step_forward();
        app.update();
        app.update();
    }
    // At the newest, Bob boarding: Ann seated, with the label she had then,
    // where live both are seated, and Bob at the door: the transition
    // function's write into the cabin lands with the city's firing, logged
    // just before the firing's entry, as the wire tells it.
    assert_eq!(
        pane_labels(&mut app, pane, SEATS),
        [Some("\"ann, seated\"".to_string())]
    );
    assert_eq!(
        pane_labels(&mut app, pane, DOOR),
        [Some("\"bob\"".to_string())]
    );
    // The history off: the live pane again, no disc, no fold.
    history(&mut app).toggle();
    app.update();
    app.update();
    assert_eq!(pane_counts(&app, view, &[DOOR, SEATS]), None);
    assert!(pane_labels(&mut app, pane, SEATS).is_empty());
    assert!(pane_live_tokens(&mut app, pane) > 0);
    assert!(panel_line(&mut app).contains("fired:"), "live again");
}

/// Transit in process (protocol §11): at the city's entry of its first
/// `Board`, the history shows the passenger at the `Door` of the cabin they
/// boarded, since what the transition function wrote there is logged just
/// before the firing's entry; at the firing's launch the door was as it had
/// been.
#[cfg(feature = "serde")]
#[test]
fn at_the_entry_of_transits_board_the_cabin_shows_the_passenger() {
    let city = transit_net::build_city().expect("the city builds");
    let boards = city.board;
    let stations = city.stations;
    let mut app = app_on(city.net);
    let boarded = |app: &App| {
        histories(app)
            .log(None)
            .expect("the city's log")
            .iter()
            .find_map(|logged| match logged.entry {
                Entry::Landed { transition, .. } if boards.contains(&transition) => {
                    Some((transition, logged.seq))
                }
                _ => None,
            })
    };
    for _ in 0..12 {
        if boarded(&app).is_some() {
            break;
        }
        step(&mut app);
    }
    let (board, at) = boarded(&app).expect("a Board fired");
    let launched = histories(&app)
        .log(None)
        .expect("the city's log")
        .iter()
        .rev()
        .find(|logged| {
            logged.seq < at
                && matches!(logged.entry, Entry::Launched { transition, .. } if transition == board)
        })
        .map(|logged| logged.seq)
        .expect("its launch");
    let station = transit_net::Location::ALL[boards.iter().position(|&b| b == board).unwrap()];
    let place = stations.at(station).id();
    // The door of each vehicle at the station, at a position of the history.
    let doors_at = |app: &App, seq: u64| -> Vec<usize> {
        let net = &app.world().resource::<NetRes>().0;
        buses(app, place)
            .into_iter()
            .map(|(token, cabin)| {
                let inner = &net.nested(place, token).expect("a vehicle")[0].1;
                let door = inner.place_named("Door").expect("its door");
                let log = histories(app).log(Some(&cabin)).expect("the cabin's log");
                let mut standing = log.base().clone();
                for logged in log.iter().take_while(|logged| logged.seq <= seq) {
                    standing.advance(&logged.entry);
                }
                standing.count(door)
            })
            .collect()
    };
    let (before, then) = (doors_at(&app, launched), doors_at(&app, at));
    assert_eq!(
        then.iter().sum::<usize>(),
        before.iter().sum::<usize>() + 1,
        "one passenger more at a door: {before:?} then {then:?}"
    );
    // The history at that entry is at that moment.
    by_event(&mut app);
    history(&mut app).jump_oldest();
    app.update();
    while moment(&app).is_some_and(|moment| moment < at) {
        history(&mut app).step_forward();
        app.update();
    }
    assert_eq!(moment(&app), Some(at), "the history at Board's entry");
}

#[test]
fn with_the_drawing_set_live_a_pane_stays_live_and_two_panes_on_one_net_fold_once() {
    let mut app = app_on(boarding());
    let bus_token = app
        .world()
        .resource::<NetRes>()
        .0
        .tokens(BUS)
        .next()
        .expect("the bus")
        .0;
    for _ in 0..4 {
        step(&mut app);
    }
    let view = panel_on(
        &mut app,
        crate::selection::Selection::Token {
            place: BUS,
            token: bus_token,
        },
    );
    // A window on the same cabin beside the panel.
    app.world_mut().write_message(crate::OpenInnerWindow {
        place: BUS,
        token: bus_token,
    });
    app.update();
    app.update();
    let window = app
        .world()
        .resource::<crate::InnerWindows>()
        .iter()
        .next()
        .map(|window| (window.view, window.pane))
        .expect("a window");
    let pane = app
        .world()
        .resource::<crate::inner_views::SidePanel>()
        .pane()
        .expect("its pane");

    // The drawing set to stay live: the history on changes nothing in them.
    app.world_mut().resource_mut::<RecordSettings>().drawing = false;
    by_event(&mut app);
    history(&mut app).jump_oldest();
    app.update();
    app.update();
    assert_eq!(pane_counts(&app, view, &[DOOR, SEATS]), None);
    assert_eq!(pane_counts(&app, window.0, &[DOOR, SEATS]), None);
    assert!(pane_live_tokens(&mut app, pane) > 0);
    assert!(pane_live_tokens(&mut app, window.1) > 0);
    assert!(panel_line(&mut app).contains("fired:"), "live as ever");

    // Following again: both at the moment, one fold for the one net, made
    // once for each move of the history.
    app.world_mut().resource_mut::<RecordSettings>().drawing = true;
    app.update();
    app.update();
    assert_eq!(
        pane_counts(&app, view, &[DOOR, SEATS]),
        pane_counts(&app, window.0, &[DOOR, SEATS])
    );
    assert!(pane_counts(&app, view, &[DOOR, SEATS]).is_some());
    assert_eq!(pane_live_tokens(&mut app, window.1), 0);
    let made = app
        .world()
        .resource::<crate::pane_history::PaneFolds>()
        .made();
    history(&mut app).step_forward();
    app.update();
    app.update();
    assert_eq!(
        app.world()
            .resource::<crate::pane_history::PaneFolds>()
            .made(),
        made + 1,
        "two panes on one net, one fold"
    );
}

#[test]
fn a_pane_opens_from_a_net_shown_from_the_history_at_the_moment_and_says_when_it_is_gone() {
    let mut app = app_on(harbour().expect("the harbour builds"));
    let [(_, ship_id)] = <[_; 1]>::try_from(buses(&app, QUAY)).expect("one ship");
    for _ in 0..4 {
        step(&mut app);
    }
    let hold_id = histories(&app)
        .nets()
        .find_map(|(net, _)| net.filter(|net| *net != ship_id).map(str::to_string))
        .expect("the hold's history");
    // The harbour before the ship sailed; into the ship, from the history.
    by_event(&mut app);
    history(&mut app).jump_oldest();
    history(&mut app).step_back();
    app.update();
    let at = disc_at(&mut app, QUAY, 0);
    double_click(&mut app, at);
    assert_eq!(canvas(&app), Some(Some(ship_id.clone())));
    assert!(canvas_is_kept(&mut app));
    // The side panel on its hold, a net that is gone: as it stood then,
    // the crate settled in its bay, at the last of its log.
    let view = panel_on(&mut app, crate::selection::Selection::Place(HOLD));
    let kept = app
        .world_mut()
        .run_system_once(move |inner: InnerNets| inner.get().is_some_and(|i| i.is_kept(view)))
        .expect("the system runs");
    assert!(kept, "drawn from what the history kept");
    assert_eq!(pane_counts(&app, view, &[HATCH, BAY]), Some(vec![0, 1]));
    let line = panel_line(&mut app);
    assert!(
        line.ends_with(crate::history_view::KEPT_ENDED),
        "it is gone: {line}"
    );
    // A window on it too, by the Window button's ask.
    app.world_mut()
        .resource_mut::<crate::InnerWindows>()
        .ask_subnet(HOLD);
    app.update();
    app.update();
    let window = app
        .world()
        .resource::<crate::InnerWindows>()
        .iter()
        .next()
        .map(|window| window.view)
        .expect("a window");
    assert_eq!(pane_counts(&app, window, &[HATCH, BAY]), Some(vec![0, 1]));
    // A step back inside the ship moves them both to the moment the crate
    // went through the hatch.
    history(&mut app).step_back();
    app.update();
    app.update();
    assert_eq!(
        pane_counts(&app, view, &[HATCH, BAY]),
        Some(logged_at_the_moment(&app, &hold_id, &[HATCH, BAY]))
    );
    // The history off: neither lives; the panel says so, and the window,
    // whose net is gone, closes.
    history(&mut app).toggle();
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(canvas(&app), Some(None));
    assert_eq!(
        app.world()
            .resource::<crate::inner_views::SidePanel>()
            .view(),
        None
    );
    assert_eq!(panel_line(&mut app), crate::remote::GONE);
    assert!(app.world().resource::<crate::InnerWindows>().is_empty());
}

// ----- the inspector on a token the history does not name ----------------------------

#[test]
fn the_inspector_says_a_token_in_flight_is_in_flight_with_its_transition() {
    let mut app = app_on(seating());
    let door = |app: &App| -> Vec<TokenId> {
        let net = &app.world().resource::<NetRes>().0;
        net.tokens(DOOR).map(|(token, _)| token).collect()
    };
    let [ann, bob] = <[TokenId; 2]>::try_from(door(&app)).expect("two at the door");
    step(&mut app);
    step(&mut app);
    by_event(&mut app);
    let log = || histories(&app).log(None).expect("the queue's").clone();
    let launched_at = |app: &App| {
        histories(app)
            .log(None)
            .expect("the queue's")
            .iter()
            .find(|logged| matches!(logged.entry, Entry::Launched { .. }))
            .map(|logged| logged.seq)
            .expect("Sit launched")
    };
    let moment = launched_at(&app);
    let sit = TransitionId::new(0);
    let fate = |at: u64, token: TokenId| crate::inspector::token_fate(&log(), at, token);
    // At its launch Ann is in flight with Sit, which the inspector says
    // where it said the history did not name her.
    assert_eq!(
        fate(moment, ann),
        crate::inspector::TokenFate::InFlight(sit)
    );
    assert_eq!(
        crate::inspector::fate_text(fate(moment, ann), "Door", |_| "Sit".to_string()),
        "In flight at this moment, with Sit: taken from Door and not yet put down."
    );
    // After the landing she is not at the door: Sit took her, and her
    // seated token is someone the history names in the seats.
    let landed = log()
        .iter()
        .find(|logged| matches!(logged.entry, Entry::Landed { .. }))
        .map(|logged| logged.seq)
        .expect("Sit landed");
    assert_eq!(
        fate(landed, ann),
        crate::inspector::TokenFate::Taken(Some(sit))
    );
    let seated = log()
        .iter()
        .find_map(|logged| match &logged.entry {
            Entry::Landed { produced, .. } => produced.first().map(|token| token.id),
            _ => None,
        })
        .expect("her seated token");
    // Before the landing her seated token is not there yet.
    assert_eq!(fate(moment, seated), crate::inspector::TokenFate::NotYet);
    // Bob, still waiting, is named; a token the log never names stays
    // unnamed, and keeps the old words.
    assert_eq!(fate(moment, bob), crate::inspector::TokenFate::Unnamed);
    assert_eq!(
        crate::inspector::fate_text(crate::inspector::TokenFate::Unnamed, "Door", |_| {
            String::new()
        }),
        crate::inspector::NOT_NAMED
    );
}

// ----- the side panel goes down and comes back up ---------------------------------

/// Two clicks on `place`'s box in a pane, a frame apart: a double-click.
fn double_click_in_pane(app: &mut App, pane: Entity, place: PlaceId) {
    let at = app
        .world()
        .get::<crate::Pane>(pane)
        .and_then(|pane| pane.layout().position_of_place(place))
        .map(crate::ToBevy::to_bevy)
        .expect("the place is laid out in the pane");
    for _ in 0..2 {
        app.world_mut().write_message(crate::PaneClick { pane, at });
        app.update();
    }
    app.update();
}

fn side_panel(app: &App) -> &crate::inner_views::SidePanel {
    app.world().resource::<crate::inner_views::SidePanel>()
}

#[test]
fn the_side_panel_goes_down_and_back_up_never_above_its_root_and_a_new_selection_resets_it() {
    let mut app = app_on(tower());
    let (level_place, floor_place) = (PlaceId::new(1), PlaceId::new(1));
    // A hero in the level's hall.
    step(&mut app);
    let root = panel_on(&mut app, crate::selection::Selection::Place(level_place));
    let pane = side_panel(&app).pane().expect("its pane");
    assert!(side_panel(&app).at_root());
    // A double-click on the floor's box in the panel: down to the floor,
    // its path on the panel's line, the canvas where it was.
    double_click_in_pane(&mut app, pane, floor_place);
    let floor = side_panel(&app).view().expect("a view");
    assert_ne!(floor, root);
    assert_eq!(side_panel(&app).root(), Some(root));
    assert!(
        panel_line(&mut app).starts_with("Level 1 > Floor"),
        "{}",
        panel_line(&mut app)
    );
    assert_eq!(canvas(&app), Some(None));
    assert_eq!(depth(&mut app), 0);
    // Up, and up again at the root, which stays and says why.
    app.world_mut()
        .resource_mut::<crate::inner_views::SidePanel>()
        .request_up();
    app.update();
    assert_eq!(side_panel(&app).view(), Some(root));
    app.world_mut()
        .resource_mut::<crate::inner_views::SidePanel>()
        .request_up();
    app.update();
    assert_eq!(side_panel(&app).view(), Some(root));
    assert!(
        panel_line(&mut app).ends_with(crate::inner_views::AT_ROOT),
        "{}",
        panel_line(&mut app)
    );
    // Nothing to open: a place with no subnet, a token with no nets; each
    // says so, as the canvas does.
    let hero = app
        .world_mut()
        .run_system_once(move |inner: InnerNets| {
            inner
                .get()?
                .net_view(root)?
                .tokens(PlaceId::new(0))
                .first()
                .copied()
        })
        .expect("the system runs")
        .expect("the hero in the hall");
    app.world_mut()
        .resource_mut::<crate::inner_views::SidePanel>()
        .request_down(PlaceId::new(0), None);
    app.update();
    assert!(
        panel_line(&mut app).ends_with(crate::local_views::NO_SUBNET),
        "{}",
        panel_line(&mut app)
    );
    app.world_mut()
        .resource_mut::<crate::inner_views::SidePanel>()
        .request_down(PlaceId::new(0), Some(hero));
    app.update();
    assert!(
        panel_line(&mut app).ends_with("this token holds no nets"),
        "{}",
        panel_line(&mut app)
    );
    assert_eq!(side_panel(&app).view(), Some(root));
    // Down again, then a new selection on the canvas: the door, which holds
    // no net, then the level again, at its root.
    double_click_in_pane(&mut app, pane, floor_place);
    assert!(!side_panel(&app).at_root());
    *app.world_mut()
        .resource_mut::<crate::selection::Selection>() =
        crate::selection::Selection::Place(PlaceId::new(0));
    app.update();
    assert_eq!(side_panel(&app).view(), None);
    let again = panel_on(&mut app, crate::selection::Selection::Place(level_place));
    assert!(side_panel(&app).at_root(), "back at its root");
    assert_eq!(side_panel(&app).root(), Some(again));
    assert_eq!(canvas(&app), Some(None), "the canvas never moved");
}

#[test]
fn with_the_history_on_the_side_panel_goes_down_into_a_gone_ships_hold_at_the_moment() {
    let mut app = app_on(harbour().expect("the harbour builds"));
    let [(ship_token, ship_id)] = <[_; 1]>::try_from(buses(&app, QUAY)).expect("one ship");
    for _ in 0..4 {
        step(&mut app);
    }
    // The harbour before the ship sailed; the panel on the ship's disc,
    // opened from the history: the ship is gone.
    by_event(&mut app);
    history(&mut app).jump_oldest();
    history(&mut app).step_back();
    app.update();
    let then = moment(&app);
    let root = panel_on(
        &mut app,
        crate::selection::Selection::Token {
            place: QUAY,
            token: ship_token,
        },
    );
    let kept = |app: &mut App, view: crate::InnerViewId| {
        app.world_mut()
            .run_system_once(move |inner: InnerNets| inner.get().is_some_and(|i| i.is_kept(view)))
            .expect("the system runs")
    };
    assert!(kept(&mut app, root), "the ship from the history");
    let root_net = app
        .world_mut()
        .run_system_once(move |inner: InnerNets| inner.get().and_then(|i| i.nested_id(root)))
        .expect("the system runs");
    assert_eq!(root_net.as_deref(), Some(ship_id.as_str()));
    // Down to its hold by its box: from the history too, at the moment.
    let pane = side_panel(&app).pane().expect("its pane");
    double_click_in_pane(&mut app, pane, HOLD);
    let hold = side_panel(&app).view().expect("a view");
    assert_ne!(hold, root);
    assert!(kept(&mut app, hold));
    assert_eq!(pane_counts(&app, hold, &[HATCH, BAY]), Some(vec![0, 1]));
    assert!(
        panel_line(&mut app).contains("Hold"),
        "{}",
        panel_line(&mut app)
    );
    // Up to the ship, and no further; the canvas and the moment unmoved.
    app.world_mut()
        .resource_mut::<crate::inner_views::SidePanel>()
        .request_up();
    app.update();
    assert_eq!(side_panel(&app).view(), Some(root));
    app.world_mut()
        .resource_mut::<crate::inner_views::SidePanel>()
        .request_up();
    app.update();
    assert_eq!(side_panel(&app).view(), Some(root));
    assert_eq!(canvas(&app), Some(None));
    assert_eq!(moment(&app), then);
}

mod prop_tests {
    use std::collections::BTreeSet;

    use petritype::{Does, FailureKind, FiringId, InputToken, PlacedToken};
    use proptest::prelude::*;

    use super::*;

    const INNER_IDS: [&str; 4] = ["n0", "n1", "n2", "n3"];

    #[derive(Debug, Clone)]
    enum EventSpec {
        Added(u32, u64),
        Removed(u32, u64),
        Mutated(u32, u64),
        Launched(u64, u32, u32, u64),
        Landed(u64, u32, u32, u64),
        Failed(u64, u32, u32, u64),
    }

    impl EventSpec {
        fn into_event(self) -> Event {
            match self {
                EventSpec::Added(p, t) => Event::Added {
                    place: PlaceId::new(p),
                    token: TokenId::new(t),
                    firing: None,
                },
                EventSpec::Removed(p, t) => Event::Removed {
                    place: PlaceId::new(p),
                    token: TokenId::new(t),
                    firing: None,
                },
                EventSpec::Mutated(p, t) => Event::Mutated {
                    place: PlaceId::new(p),
                    token: TokenId::new(t),
                    firing: None,
                },
                EventSpec::Launched(f, tr, p, t) => Event::Launched {
                    firing: FiringId::new(f),
                    transition: TransitionId::new(tr),
                    launched_at: crate::clock::LaunchTime::UNIX_EPOCH,
                    due_at: None,
                    deadline_at: None,
                    tokens: Some(vec![InputToken {
                        arc: 0,
                        place: PlaceId::new(p),
                        id: TokenId::new(t),
                        does: Does::Take,
                    }]),
                    launch_value: petritype::control::Value::None,
                    room_reserved: Vec::new(),
                    left_behind: Vec::new(),
                    times: None,
                },
                EventSpec::Landed(f, tr, p, t) => Event::Landed {
                    firing: FiringId::new(f),
                    transition: TransitionId::new(tr),
                    produced: vec![PlacedToken {
                        arc: 0,
                        place: PlaceId::new(p),
                        id: TokenId::new(t),
                    }],
                    note: None,
                },
                EventSpec::Failed(f, tr, p, t) => Event::Failed {
                    firing: FiringId::new(f),
                    transition: TransitionId::new(tr),
                    kind: FailureKind::TransitionFunction,
                    error: "boom".to_string(),
                    put_back: vec![PlacedToken {
                        arc: 0,
                        place: PlaceId::new(p),
                        id: TokenId::new(t),
                    }],
                    abandoned: false,
                },
            }
        }
    }

    #[derive(Debug, Clone)]
    enum HistOp {
        Arrival {
            net_idx: Option<usize>,
            events: Vec<EventSpec>,
        },
        Read {
            inner_idx: usize,
            counts: [usize; 4],
            in_flight: [bool; 2],
            reflected: bool,
        },
        Reread {
            inner_idx: usize,
            counts: [usize; 4],
            in_flight: [bool; 2],
        },
        Carried {
            net_idx: Option<usize>,
            token: u64,
            carried: Vec<usize>,
        },
        Correct {
            net_idx: Option<usize>,
            counts: [usize; 4],
            in_flight: [bool; 2],
            places: Vec<u32>,
        },
        HoldTo {
            budget: usize,
            keep: Option<Option<usize>>,
        },
    }

    fn event_spec_strategy() -> impl Strategy<Value = EventSpec> {
        prop_oneof![
            (0u32..4, 1u64..8).prop_map(|(p, t)| EventSpec::Added(p, t)),
            (0u32..4, 1u64..8).prop_map(|(p, t)| EventSpec::Removed(p, t)),
            (0u32..4, 1u64..8).prop_map(|(p, t)| EventSpec::Mutated(p, t)),
            (1u64..6, 0u32..2, 0u32..4, 1u64..8)
                .prop_map(|(f, tr, p, t)| EventSpec::Launched(f, tr, p, t)),
            (1u64..6, 0u32..2, 0u32..4, 1u64..8)
                .prop_map(|(f, tr, p, t)| EventSpec::Landed(f, tr, p, t)),
            (1u64..6, 0u32..2, 0u32..4, 1u64..8)
                .prop_map(|(f, tr, p, t)| EventSpec::Failed(f, tr, p, t)),
        ]
    }

    fn net_idx_strategy() -> impl Strategy<Value = Option<usize>> {
        prop_oneof![Just(None), (0usize..4).prop_map(Some)]
    }

    fn counts_strategy() -> impl Strategy<Value = [usize; 4]> {
        prop::array::uniform4(0usize..5)
    }

    fn in_flight_strategy() -> impl Strategy<Value = [bool; 2]> {
        prop::array::uniform2(any::<bool>())
    }

    fn hist_op_strategy() -> impl Strategy<Value = HistOp> {
        let budget = prop_oneof![
            Just(0usize),
            1usize..4_000,
            4_000usize..20_000,
            Just(1_000_000usize),
        ];
        prop_oneof![
            3 => (net_idx_strategy(), prop::collection::vec(event_spec_strategy(), 1..=3))
                .prop_map(|(net_idx, events)| HistOp::Arrival { net_idx, events }),
            2 => (0usize..4, counts_strategy(), in_flight_strategy(), any::<bool>())
                .prop_map(|(inner_idx, counts, in_flight, reflected)| HistOp::Read {
                    inner_idx,
                    counts,
                    in_flight,
                    reflected,
                }),
            2 => (0usize..4, counts_strategy(), in_flight_strategy())
                .prop_map(|(inner_idx, counts, in_flight)| HistOp::Reread {
                    inner_idx,
                    counts,
                    in_flight,
                }),
            1 => (net_idx_strategy(), 1u64..6, prop::collection::vec(0usize..4, 0..=3))
                .prop_map(|(net_idx, token, carried)| HistOp::Carried {
                    net_idx,
                    token,
                    carried,
                }),
            2 => (
                net_idx_strategy(),
                counts_strategy(),
                in_flight_strategy(),
                prop::collection::vec(0u32..4, 0..=6),
            )
                .prop_map(|(net_idx, counts, in_flight, places)| HistOp::Correct {
                    net_idx,
                    counts,
                    in_flight,
                    places,
                }),
            2 => (budget, prop::option::of(net_idx_strategy()))
                .prop_map(|(budget, keep)| HistOp::HoldTo { budget, keep }),
        ]
    }

    fn net_name(idx: Option<usize>) -> NetName {
        idx.map(|i| INNER_IDS[i].to_string())
    }

    fn make_standing(counts: [usize; 4], in_flight: [bool; 2]) -> Standing {
        Standing::new(
            counts
                .into_iter()
                .enumerate()
                .map(|(p, c)| (PlaceId::new(p as u32), c)),
            in_flight
                .into_iter()
                .enumerate()
                .filter_map(|(t, on)| on.then_some(TransitionId::new(t as u32))),
        )
    }

    fn assert_global_invariants(histories: &Histories) -> Result<(), TestCaseError> {
        let mut expected_bytes = 0usize;
        for history in histories.nets.values() {
            expected_bytes += history.bytes();
            let log = history.log();
            let mut prev_seq = 0u64;
            let mut folded = log.base().clone();
            for logged in log.iter() {
                prop_assert!(logged.seq >= 1);
                prop_assert!(logged.seq <= histories.next);
                prop_assert!(logged.seq < histories.next_position());
                prop_assert!(logged.seq >= prev_seq);
                prev_seq = logged.seq;
                folded.advance(&logged.entry);
            }
            prop_assert_eq!(&folded, history.standing());
        }
        for shape in histories.shapes.values() {
            expected_bytes += shape.bytes();
        }
        prop_assert_eq!(histories.bytes(), expected_bytes);
        Ok(())
    }

    proptest! {
        #![proptest_config(crate::prop::config(128))]

        #[test]
        fn histories_remote_tape_correct_and_hold_to_preserve_invariants(
            ring_cap in 2usize..=16,
            ops in prop::collection::vec(hist_op_strategy(), 1..=35),
        ) {
            let settings = RecordSettings {
                events: ring_cap,
                ..RecordSettings::default()
            };
            let mut histories = Histories::default();
            histories.begin(
                None,
                Standing::default(),
                Roster::default(),
                (histories.next_position(), Duration::ZERO),
                &settings,
            );
            let mut pending_early: HashMap<String, Vec<NetChange>> = HashMap::new();
            let mut now = Duration::ZERO;

            for op in ops {
                now += Duration::from_millis(16);
                match op {
                    HistOp::Arrival { net_idx, events } => {
                        let net = net_name(net_idx);
                        let built: Vec<Event> =
                            events.into_iter().map(EventSpec::into_event).collect();
                        let change = NetChange {
                            net: net.clone(),
                            events: built,
                            looks: Vec::new(),
                        };
                        let mut early = Vec::new();
                        let mut changes = Vec::new();
                        if let Some(id) = net {
                            if histories.nets.contains_key(&Some(id.clone())) {
                                changes.push(change);
                            } else {
                                early.push(id.clone());
                                pending_early.entry(id).or_default().push(change);
                            }
                        } else {
                            changes.push(change);
                        }
                        let prev_next = histories.next;
                        histories.record_tape(&[Taped::Arrival { changes, early }], now, &settings);
                        prop_assert_eq!(histories.next, prev_next + 1);
                    }
                    HistOp::Read {
                        inner_idx,
                        counts,
                        in_flight,
                        reflected,
                    } => {
                        let id = INNER_IDS[inner_idx].to_string();
                        let early: Vec<(NetChange, bool)> = pending_early
                            .remove(&id)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|change| (change, reflected))
                            .collect();
                        let taped = Taped::Read {
                            nested_id: id.clone(),
                            standing: make_standing(counts, in_flight),
                            tokens: Vec::new(),
                            carried: Vec::new(),
                            early,
                            shape: Box::new(Mirror::default()),
                            name: id.clone(),
                        };
                        histories.record_tape(&[taped], now, &settings);
                        prop_assert!(histories.get(Some(&id)).is_some());
                        prop_assert!(histories.shape(&id).is_some());
                    }
                    HistOp::Reread {
                        inner_idx,
                        counts,
                        in_flight,
                    } => {
                        let id = INNER_IDS[inner_idx].to_string();
                        let standing = make_standing(counts, in_flight);
                        let before_end = histories
                            .log(Some(&id))
                            .map(|log| log.first() + log.len() as u64);
                        let before_standing =
                            histories.get(Some(&id)).map(|h| h.standing().clone());
                        histories.record_tape(
                            &[Taped::Reread {
                                nested_id: id.clone(),
                                standing: standing.clone(),
                            }],
                            now,
                            &settings,
                        );
                        if let (Some(prev_end), Some(prev_standing)) =
                            (before_end, before_standing)
                        {
                            let history = histories.get(Some(&id)).expect("still present");
                            let log = history.log();
                            let after_end = log.first() + log.len() as u64;
                            let changed_places = (0u32..4)
                                .filter(|&p| {
                                    let place = PlaceId::new(p);
                                    prev_standing.count(place) != standing.count(place)
                                })
                                .count() as u64;
                            let changed_flights = (0u32..2)
                                .filter(|&t| {
                                    let tr = TransitionId::new(t);
                                    prev_standing.is_in_flight(tr) != standing.is_in_flight(tr)
                                })
                                .count() as u64;
                            prop_assert_eq!(
                                after_end - prev_end,
                                changed_places + changed_flights
                            );
                            let mut emitted_counts: BTreeMap<PlaceId, usize> = BTreeMap::new();
                            for idx in prev_end.max(log.first())..after_end {
                                if let Some(logged) = log.get(idx)
                                    && let Entry::Count { place, .. } = logged.entry
                                {
                                    *emitted_counts.entry(place).or_default() += 1;
                                }
                            }
                            for (&place, &times) in &emitted_counts {
                                prop_assert!(times <= 1);
                                prop_assert_ne!(
                                    prev_standing.count(place),
                                    standing.count(place)
                                );
                            }
                            for p in 0u32..4 {
                                let place = PlaceId::new(p);
                                prop_assert_eq!(
                                    history.standing().count(place),
                                    standing.count(place)
                                );
                            }
                            for t in 0u32..2 {
                                let transition = TransitionId::new(t);
                                prop_assert_eq!(
                                    history.standing().is_in_flight(transition),
                                    standing.is_in_flight(transition)
                                );
                            }
                        }
                    }
                    HistOp::Carried {
                        net_idx,
                        token,
                        carried,
                    } => {
                        let net = net_name(net_idx);
                        let nets: Vec<String> =
                            carried.into_iter().map(|i| INNER_IDS[i].to_string()).collect();
                        histories.record_tape(
                            &[Taped::Carried {
                                net: net.clone(),
                                token: TokenId::new(token),
                                nets: nets.clone(),
                            }],
                            now,
                            &settings,
                        );
                        if let Some(history) = histories.get(net.as_deref()) {
                            let held = history.carried(TokenId::new(token));
                            for id in &nets {
                                prop_assert!(held.contains(id));
                            }
                            let unique: BTreeSet<&String> = held.iter().collect();
                            prop_assert_eq!(unique.len(), held.len());
                        }
                    }
                    HistOp::Correct {
                        net_idx,
                        counts,
                        in_flight,
                        places,
                    } => {
                        let net = net_name(net_idx);
                        let standing = make_standing(counts, in_flight);
                        let place_ids: Vec<PlaceId> =
                            places.into_iter().map(PlaceId::new).collect();
                        let before_end = histories
                            .log(net.as_deref())
                            .map(|log| log.first() + log.len() as u64);
                        histories.correct(&net, &standing, &place_ids, now);
                        if let Some(prev_end) = before_end {
                            let history = histories.get(net.as_deref()).expect("still present");
                            let log = history.log();
                            let after_end = log.first() + log.len() as u64;
                            let mut seen: BTreeSet<PlaceId> = BTreeSet::new();
                            for idx in prev_end.max(log.first())..after_end {
                                if let Some(logged) = log.get(idx)
                                    && let Entry::Count { place, .. } = logged.entry
                                {
                                    prop_assert!(seen.insert(place));
                                }
                            }
                            for &place in &place_ids {
                                prop_assert_eq!(
                                    history.standing().count(place),
                                    standing.count(place)
                                );
                            }
                        }
                    }
                    HistOp::HoldTo { budget, keep } => {
                        let keep_name: Option<NetName> = keep.map(net_name);
                        let had_keep = keep_name
                            .as_ref()
                            .is_some_and(|k| histories.nets.contains_key(k));
                        let before_keys: BTreeSet<NetName> =
                            histories.nets.keys().cloned().collect();
                        histories.hold_to(budget, keep_name.as_ref());
                        if let Some(k) = &keep_name
                            && had_keep
                        {
                            prop_assert!(histories.nets.contains_key(k));
                        }
                        for key in &before_keys {
                            if !histories.nets.contains_key(key)
                                && let Some(id) = key
                            {
                                prop_assert!(histories.shape(id).is_none());
                                pending_early.remove(id);
                            }
                        }
                        let has_evictable = histories
                            .nets
                            .keys()
                            .any(|name| Some(name) != keep_name.as_ref());
                        if has_evictable {
                            prop_assert!(histories.bytes() <= budget);
                        }
                    }
                }
                assert_global_invariants(&histories)?;
            }
        }

        #[test]
        fn hold_to_breaks_ties_deterministically_and_prunes_idle_child_subnet_shapes(
            lasts in prop::array::uniform4(1u64..=3),
            keep_count in 0usize..=4,
            reverse_insert in any::<bool>(),
        ) {
            let settings = RecordSettings::default();
            let build = |rev: bool| -> (Histories, Vec<(u64, String)>) {
                let mut h = Histories::default();
                let mut order: Vec<usize> = (0..4).collect();
                if rev {
                    order.reverse();
                }
                let mut pairs = Vec::new();
                for i in order {
                    let id = INNER_IDS[i].to_string();
                    let last = lasts[i];
                    h.shapes.insert(
                        id.clone(),
                        Shape {
                            mirror: Mirror::default(),
                            name: id.clone(),
                            epoch: None,
                        },
                    );
                    h.begin(
                        Some(id.clone()),
                        Standing::default(),
                        Roster::default(),
                        (last, Duration::ZERO),
                        &settings,
                    );
                    pairs.push((last, id));
                }
                (h, pairs)
            };

            let (mut a, mut pairs) = build(reverse_insert);
            let (mut b, _) = build(!reverse_insert);
            pairs.sort();
            let per_net = a.get(Some(INNER_IDS[0])).expect("present").bytes()
                + a.shape(INNER_IDS[0]).expect("shape").bytes();
            let budget = keep_count * per_net;

            a.hold_to(budget, None);
            b.hold_to(budget, None);

            let keys_a: BTreeSet<NetName> = a.nets.keys().cloned().collect();
            let keys_b: BTreeSet<NetName> = b.nets.keys().cloned().collect();
            prop_assert_eq!(&keys_a, &keys_b);
            prop_assert_eq!(&a.taken, &b.taken);

            let evicted = 4 - keep_count;
            let expected_evicted: Vec<String> = pairs[..evicted]
                .iter()
                .map(|(_, id)| id.clone())
                .collect();
            prop_assert_eq!(&a.taken, &expected_evicted);
            for id in &expected_evicted {
                prop_assert!(a.shape(id).is_none());
            }

            // Idle child-subnet shape owned by an inner net is pruned when its
            // owner is evicted, so `shapes` never leaks against `bytes()`.
            let ship_net = ship();
            let ship_id = ship_net.id().get();
            let hold_id = ship_net
                .subnet(HOLD)
                .expect("the ship's hold")
                .id()
                .get()
                .to_string();
            let mut with_subnet = Histories::default();
            with_subnet.begin(
                None,
                Standing::default(),
                Roster::default(),
                (1, Duration::ZERO),
                &settings,
            );
            with_subnet.keep_local_shape(&ship_net, ship_id, "ship");
            with_subnet.begin(
                Some(ship_id.to_string()),
                Standing::default(),
                Roster::default(),
                (2, Duration::ZERO),
                &settings,
            );
            prop_assert!(with_subnet.shape(&hold_id).is_some());
            prop_assert!(with_subnet.get(Some(&hold_id)).is_none());

            with_subnet.hold_to(0, Some(&None));
            prop_assert!(with_subnet.get(None).is_some());
            prop_assert!(with_subnet.get(Some(&ship_id.to_string())).is_none());
            prop_assert!(with_subnet.shape(&ship_id.to_string()).is_none());
            prop_assert!(with_subnet.shape(&hold_id).is_none());
            prop_assert!(with_subnet.shapes.is_empty());
        }
    }
}
