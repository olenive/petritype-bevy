//! A firing that tries again, drawn (DESIGN §3.19), headless, on the
//! conformance net `workshop`, whose `Polish` has 2 tries and is switched
//! off when a firing of it fails: in process, and on the Rust runner's
//! state machine, both on a simulated clock standing still at 08:00. A try
//! that fails flashes its transition, sends its bowl back out to where it
//! stood, held and ringed as a reservation's token is, and draws the
//! transition reserved; its next try sends the bowl in again; a last try
//! that fails puts it back free and draws the transition switched off.

mod common;

use common::*;
use petritype::Clock;
use petritype_bevy::{Executor, Flash, HeldMark, LayoutRes, NetRes, Tween};

/// The Rust runner's example nets, the conformance net `workshop` among
/// them ([`nets::workshop_registry`]), included as the runner's own
/// transcript tests include them. It belongs to petritype-rs, so `cargo
/// fmt` here leaves it alone.
#[path = "../../petritype-rs/petritype-runner/examples/parcel_runner/nets.rs"]
#[allow(dead_code, unreachable_pub, unused_imports, clippy::all)]
#[rustfmt::skip]
mod nets;

/// Where `workshop`'s clock stands, as its transcript of failures loads
/// it: 08:00 UTC on 2026-12-14.
const EIGHT: &str = "2026-12-14T08:00:00.000Z";

const POLISH: TransitionId = TransitionId::new(5);

fn eight() -> SystemTime {
    // 2026-12-14T08:00:00Z.
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_797_235_200)
}

/// `workshop` in process, on a simulated clock standing still at 08:00,
/// with `pot` in `Rough`.
fn workshop_with(pot: &str) -> Net {
    let params: Params = serde_json::from_value(json!({})).expect("params");
    let mut net = nets::workshop::workshop(&params, &nets::executor::Steps::default())
        .expect("the workshop builds");
    net.set_clock(Clock::simulated(eight())).expect("a clock");
    let rough = net.place_ref::<String>("Rough").expect("Rough");
    net.put(rough, pot.to_string());
    net
}

/// An app drawing `net` in process.
fn local(net: Net) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins(MirrorPlugin)
        .insert_resource(NetRes(net))
        .insert_resource(Executor::Blocking)
        .insert_resource(Pace {
            step_tween: Duration::from_millis(200),
            activate_tween: Duration::from_millis(200),
        });
    app.update();
    app
}

/// The runner's state machine carrying `workshop`, which it loads on a
/// clock standing still at [`EIGHT`], whatever `load` asks.
struct Workshop(OwnerTransport);

impl Transport for Workshop {
    fn send(&mut self, line: &str) -> Result<(), TransportError> {
        let mut value: Value =
            serde_json::from_str(line).map_err(|error| TransportError(error.to_string()))?;
        if value["method"] == "load" {
            value["params"]["clock"] = json!({"kind": "simulated", "start": EIGHT});
        }
        self.0.send(&value.to_string())
    }

    fn receive(&mut self) -> Result<Vec<String>, TransportError> {
        self.0.receive()
    }
}

/// An app live on `workshop` on the Rust runner, `pot` in `Rough`.
fn live_with(pot: &str) -> App {
    // No test here runs `Ship`, so its steps are of no executor's.
    let steps = nets::executor::Steps::default();
    let transport = Workshop(OwnerTransport::carrying(nets::workshop_registry(&steps)));
    let mut app = headless(RemoteNet::connect(transport, Some("workshop"), json!({})));
    for _ in 0..4 {
        update(&mut app);
    }
    assert_eq!(phase(&app), Phase::Live);
    ask(&mut app, "inject", json!({"place": "Rough", "token": pot}));
    app
}

fn ask(app: &mut App, method: &str, params: Value) {
    app.world_mut()
        .resource_mut::<RemoteNet>()
        .request(method, params)
        .expect("sent");
    for _ in 0..3 {
        update(app);
    }
}

/// The place named `name`.
fn place_named(app: &mut App, name: &'static str) -> PlaceId {
    app.world_mut()
        .run_system_once(move |net: NetReader| {
            net.view()
                .places()
                .into_iter()
                .find(|place| place.name == name)
                .expect("the place")
                .id
        })
        .expect("the reader runs")
}

/// The one pot drawn in `place`: its disc, where it stands, its mark and
/// whether it is on its way in to a transition.
fn pot_in(app: &mut App, place: PlaceId) -> Option<(Vec2, Option<HeldMark>, bool)> {
    let token = *app
        .world_mut()
        .run_system_once(move |net: NetReader| net.view().drawn_tokens(place))
        .expect("the reader runs")
        .first()?;
    let mut query = app.world_mut().query_filtered::<(
        &TokenView,
        &Transform,
        Option<&HeldMark>,
        Option<&Departing>,
    ), Without<InPane>>();
    query
        .iter(app.world())
        .find(|(view, ..)| view.id == token)
        .map(|(_, at, mark, departing)| {
            (
                at.translation.truncate(),
                mark.cloned(),
                departing.is_some(),
            )
        })
}

/// Where the first token of `place` stands.
fn first_slot(app: &App, place: PlaceId) -> Vec2 {
    let at = app
        .world()
        .resource::<LayoutRes>()
        .position_of_token(place, 0)
        .expect("a slot");
    Vec2::new(at.x, at.y)
}

/// Updates until the canvas is still, no disc on its way and no flash on
/// Polish, saying whether Polish was drawn failed meanwhile.
fn settle(app: &mut App) -> bool {
    let mut flashed = false;
    for _ in 0..200 {
        update(app);
        flashed |= transition_state(app, POLISH) == TransitionState::Failed;
        let moving = app
            .world_mut()
            .query_filtered::<(), (With<Tween>, Without<InPane>)>()
            .iter(app.world())
            .count();
        let flashing = app
            .world_mut()
            .query_filtered::<(), With<Flash>>()
            .iter(app.world())
            .count();
        if moving == 0 && flashing == 0 && transition_state(app, POLISH) != TransitionState::Failed
        {
            return flashed;
        }
    }
    panic!("the canvas never settled");
}

/// What the canvas shows of a bowl between tries, the same in process and
/// on the runner: Polish flashed for the try that failed and is drawn
/// reserved, and the bowl stands in its slot in Rough, still, ringed as a
/// reservation's token by Polish alone.
#[track_caller]
fn assert_between_tries(app: &mut App, flashed: bool, source: &str) {
    let rough = place_named(app, "Rough");
    assert!(flashed, "{source}: the try's failure flashed Polish");
    assert_eq!(
        transition_state(app, POLISH),
        TransitionState::Reserved,
        "{source}"
    );
    let held = HeldMark {
        reserved: true,
        holders: 1,
        transitions: vec![POLISH],
    };
    assert_eq!(
        pot_in(app, rough),
        Some((first_slot(app, rough), Some(held), false)),
        "{source}: the bowl back where it stood, held"
    );
}

/// In process: a bowl's first coat fails, and the bowl comes back out of
/// Polish to Rough, held, Polish flashed and then drawn reserved; once the
/// clock reads 08:00:01 the viewer's catch-up launches its second try,
/// which sends it in and on to the shelf.
#[test]
fn in_process_a_failed_try_draws_its_bowl_held_where_it_stood_until_the_next_try() {
    let mut app = local(workshop_with("Bowl"));
    let (rough, shelf) = (
        place_named(&mut app, "Rough"),
        place_named(&mut app, "Shelf"),
    );
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .fire(POLISH)
        .expect("fires")
        .expect("named");
    let flashed = settle(&mut app);
    assert_between_tries(&mut app, flashed, "in process");

    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .advance()
        .expect("to 08:00:01");
    update(&mut app);
    assert!(
        pot_in(&mut app, rough).is_none(),
        "sent in by its second try"
    );
    settle(&mut app);
    assert!(pot_in(&mut app, shelf).is_some(), "on the shelf");
    assert_ne!(
        transition_state(&mut app, POLISH),
        TransitionState::Reserved
    );
}

/// On the Rust runner: the same, the bowl's second try launched by a step
/// once the clock is advanced.
#[test]
fn on_the_runner_a_failed_try_draws_its_bowl_held_where_it_stood_until_the_next_try() {
    let mut app = live_with("Bowl");
    let (rough, shelf) = (
        place_named(&mut app, "Rough"),
        place_named(&mut app, "Shelf"),
    );
    ask(&mut app, "fire", json!({"transition": "Polish"}));
    let flashed = settle(&mut app);
    assert_between_tries(&mut app, flashed, "on the runner");

    ask(&mut app, "advance", json!({}));
    ask(&mut app, "step", json!({}));
    settle(&mut app);
    assert!(pot_in(&mut app, rough).is_none(), "taken by its second try");
    assert!(pot_in(&mut app, shelf).is_some(), "on the shelf");
}

/// A cracked bowl fails both its tries: after the last, the bowl is back
/// in Rough, free, and Polish is drawn switched off, as one switched off
/// from outside is, in process and on the runner alike.
#[test]
fn a_last_try_that_fails_draws_the_bowl_free_and_polish_switched_off() {
    let mut local = local(workshop_with("Cracked bowl"));
    let mut remote = live_with("Cracked bowl");
    local
        .world_mut()
        .resource_mut::<NetRes>()
        .0
        .fire(POLISH)
        .expect("fires")
        .expect("named");
    ask(&mut remote, "fire", json!({"transition": "Polish"}));
    for app in [&mut local, &mut remote] {
        settle(app);
    }
    local
        .world_mut()
        .resource_mut::<NetRes>()
        .0
        .advance()
        .expect("to 08:00:01");
    ask(&mut remote, "advance", json!({}));
    ask(&mut remote, "step", json!({}));
    for (app, source) in [(&mut local, "in process"), (&mut remote, "on the runner")] {
        let flashed = settle(app);
        assert!(flashed, "{source}: the last try's failure flashed Polish");
        let rough = place_named(app, "Rough");
        assert_eq!(
            pot_in(app, rough),
            Some((first_slot(app, rough), None, false)),
            "{source}: the bowl back, free"
        );
        assert_eq!(
            transition_state(app, POLISH),
            TransitionState::SwitchedOff,
            "{source}"
        );
    }
}

/// The history of a net in process takes a firing between tries out of
/// flight, as the canvas draws it, by a correction of its record: the
/// activity record has no entry of a try, so the record's launch is
/// followed by `in flight Polish off` once the try failed, and by the
/// landing of the second try.
#[test]
fn the_history_takes_a_firing_between_tries_out_of_flight() {
    use petritype_activity::Entry;
    use petritype_bevy::{Histories, ThumbnailPlugin};

    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .init_resource::<Assets<Image>>()
        .add_plugins((MirrorPlugin, ThumbnailPlugin))
        .insert_resource(NetRes(workshop_with("Bowl")))
        .insert_resource(Executor::Blocking);
    app.update();
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .fire(POLISH)
        .expect("fires")
        .expect("named");
    settle(&mut app);
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .advance()
        .expect("to 08:00:01");
    settle(&mut app);
    let polish: Vec<String> = app
        .world()
        .resource::<Histories>()
        .log(None)
        .expect("the canvas's")
        .iter()
        .filter_map(|logged| match &logged.entry {
            Entry::Launched { transition, .. } if *transition == POLISH => {
                Some("launched".to_string())
            }
            Entry::InFlight { transition, on } if *transition == POLISH => {
                Some(format!("in flight {on}"))
            }
            Entry::Landed { transition, .. } if *transition == POLISH => Some("landed".to_string()),
            Entry::Failed { transition, .. } if *transition == POLISH => Some("failed".to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(polish, ["launched", "in flight false", "landed"]);
}
