//! Arcs on empty places, headless (DESIGN §3.10): the reset arc and the
//! survey, which take or read every token of their place, zero or more, and
//! never hold their transition back.
//!
//! Each runs on its own conformance net of protocol §11, as petritype-rs
//! defines it and its runner carries it ([`nets`]): the survey on the
//! `shop`, through the script of transcript `07_shop.json`
//! ([`the_shop_script`]), and the reset arc, beside a read, on the
//! `traffic-light`, through the script of transcript `08_traffic_light.json`
//! ([`the_traffic_light_script`]), each checking the net's places after
//! every step through the view. Each net is run twice: on the Rust runner's
//! own state machine in process, injecting and stepping over the wire as
//! the transcript does, and as a net in process. The light's `Go` never
//! fires its reset arc on an empty queue, its guard holding it to green and
//! someone waiting; the light with `Go` guarded on green alone, built here
//! from the library's pieces, shows what that prevents, under both: the
//! reset arc firing on an empty `Waiting`, taking nothing, at every green.

mod common;

use common::*;
use petritype::{Guard, PlaceRef, ReadArc, ResetArc};
use petritype_bevy::{Executor, NetRes, Stepper};

/// The Rust runner's example nets, the shop and the traffic light among
/// them ([`nets::shop_registry`], [`nets::traffic_light_registry`]),
/// included as the runner's own transcript tests include them. They belong
/// to petritype-rs, so `cargo fmt` here leaves them alone.
#[path = "../../petritype-rs/petritype-runner/examples/parcel_runner/nets.rs"]
#[allow(dead_code, unreachable_pub, unused_imports, clippy::all)]
#[rustfmt::skip]
mod nets;

use nets::shop_net::{Order, Promotion};
use nets::traffic_light_net::{self, Colour};

/// The traffic light with `Go` guarded by `green` alone: what the other
/// half of its guard, someone waiting, prevents. The rest is the library's
/// light: its places in their order, its port, its seed and its transition
/// functions.
fn light_without_its_queue_guard_net() -> Net {
    let mut b = NetBuilder::new();
    let light = b.place::<Colour>("Light");
    let waiting = b.place::<String>("Waiting");
    let passed = b.place::<String>("Passed");
    b.serializable(light);
    b.serializable(waiting);
    b.serializable(passed);
    b.port(waiting);
    b.seed(light, [Colour::Red]);
    b.transition(
        "Go",
        (
            ResetArc::new(waiting).named("cars"),
            ReadArc::new(light).named("light"),
        ),
        (passed.named("passed").passing_on("cars"),),
        traffic_light_net::go,
    )
    .guard(Guard::function("green", ("light",), |light: &Colour| {
        *light == Colour::Green
    }));
    b.transition(
        "Change",
        (TakeArc::new(light).named("light"),),
        (light.named("light"),),
        traffic_light_net::change,
    );
    b.build().expect("the light builds")
}

/// The runner's entry for the light whose `Go` is guarded on green alone.
fn light_without_its_queue_guard(_: &Params) -> Result<Net, LoadError> {
    Ok(light_without_its_queue_guard_net())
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

/// A check that must hold in the frame: both sources here answer at once.
fn now(app: &mut App, what: &str, holds: &dyn Fn(&mut App) -> bool) {
    assert!(holds(app), "{what}");
}

/// An app live on the Rust runner's state machine, in process, carrying
/// `entries` and loading `net`.
fn over_the_wire(entries: Vec<NetEntry>, net: &str) -> App {
    let mut app = headless(RemoteNet::connect(
        OwnerTransport::carrying(entries),
        Some(net),
        json!({}),
    ));
    for _ in 0..4 {
        update(&mut app);
    }
    assert_eq!(phase(&app), Phase::Live);
    app
}

/// `inject` over the wire, the place named from `places`.
fn inject_over_the_wire(places: &'static [&'static str]) -> impl FnMut(&mut App, PlaceId, Value) {
    move |app, place, value| {
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .request(
                "inject",
                json!({"place": places[place.index() as usize], "token": value}),
            )
            .expect("sent");
        update(app);
    }
}

/// An app running `net` in process, each frame waiting for its transition
/// functions.
fn in_process(net: Net) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins(MirrorPlugin)
        .insert_resource(Executor::Blocking)
        .insert_resource(Pace {
            step_tween: Duration::ZERO,
            activate_tween: Duration::ZERO,
        })
        .insert_resource(NetRes(net))
        .init_resource::<Seen>()
        .add_systems(Update, record.after(MirrorSystems::Mirror));
    update(&mut app);
    app
}

/// `inject` into the shop in process: an order or a promotion read from its
/// JSON, put at the back of its place.
fn put_in_the_shop(
    orders: PlaceRef<Order>,
    promotions: PlaceRef<Promotion>,
) -> impl FnMut(&mut App, PlaceId, Value) {
    move |app, place, value| {
        let mut net = app.world_mut().resource_mut::<NetRes>();
        if place == orders.id() {
            net.0
                .put(orders, serde_json::from_value(value).expect("an order"));
        } else {
            assert_eq!(place, promotions.id(), "a port of the shop");
            net.0.put(
                promotions,
                serde_json::from_value(value).expect("a promotion"),
            );
        }
        update(app);
    }
}

/// `inject` into the traffic light in process: a car read from its JSON,
/// put at the back of `Waiting`.
fn put_in_the_light(waiting: PlaceRef<String>) -> impl FnMut(&mut App, PlaceId, Value) {
    move |app, place, value| {
        assert_eq!(place, waiting.id(), "the light's port");
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .put(waiting, serde_json::from_value(value).expect("a car"));
        update(app);
    }
}

#[test]
fn the_rust_runners_shop_surveys_over_the_wire() {
    let mut app = over_the_wire(nets::shop_registry(), "shop");
    the_shop_script(&mut app, inject_over_the_wire(&SHOP_PLACES), step, now);
}

#[test]
fn the_shop_in_process_surveys() {
    let shop = nets::shop_net::build_shop().expect("the shop builds");
    let put = put_in_the_shop(shop.orders, shop.promotions);
    let mut app = in_process(shop.net);
    the_shop_script(&mut app, put, step, now);
}

#[test]
fn the_rust_runners_traffic_light_drains_and_reads_over_the_wire() {
    let mut app = over_the_wire(nets::traffic_light_registry(), "traffic-light");
    the_traffic_light_script(
        &mut app,
        inject_over_the_wire(&TRAFFIC_LIGHT_PLACES),
        step,
        now,
    );
}

#[test]
fn the_traffic_light_in_process_drains_and_reads() {
    let light = traffic_light_net::build_traffic_light().expect("the traffic light builds");
    let put = put_in_the_light(light.waiting);
    let mut app = in_process(light.net);
    the_traffic_light_script(&mut app, put, step, now);
}

/// What `Go`'s guard on someone waiting prevents (protocol §11): with `Go`
/// guarded on green alone, the light turns green with nobody waiting and
/// `Go`, declared first and its reset arc never holding it back, is enabled
/// beside `Change`; it fires taking nothing, the light only read, and puts
/// nothing in `Passed`, and wins the next step too, so the light sticks on
/// green.
#[track_caller]
fn the_drain_fires_on_an_empty_queue_without_the_guard(app: &mut App) {
    let enabled = |app: &mut App, what: &str, expected: &[TransitionId]| {
        now(app, what, &|app| {
            read(app, |view| view.enabled()) == expected
        });
    };
    let at_green = || [vec!["green".to_owned()], vec![], vec![]];
    // Each firing, launched: `Go`, which reads, too, in process and under
    // either runner, since no transition function runs inside a launch.
    let fired = |app: &App| {
        app.world()
            .resource::<Seen>()
            .0
            .iter()
            .filter_map(|event| match event {
                Event::Launched { transition, .. } => Some(*transition),
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    enabled(app, "Change alone enabled at red", &[CHANGE]);
    step(app);
    assert_eq!(traffic_light_table(app), at_green(), "Change (to green)");
    enabled(
        app,
        "Go and Change enabled at green, nobody waiting",
        &[GO, CHANGE],
    );
    let light = tokens_in(app, LIGHT);
    for firing in 1..=2 {
        step(app);
        let mut expected = vec![CHANGE];
        expected.extend(std::iter::repeat_n(GO, firing));
        assert_eq!(fired(app), expected, "Go fired, not Change");
        assert!(last_taken(app).is_empty(), "the reset arc took nothing");
        assert_eq!(
            traffic_light_table(app),
            at_green(),
            "the light stuck on green, nothing passed"
        );
        assert_eq!(tokens_in(app, LIGHT), light, "the light only read");
        enabled(app, "Go and Change enabled still", &[GO, CHANGE]);
    }
}

#[test]
fn the_rust_runners_light_without_the_guard_drains_an_empty_queue_over_the_wire() {
    let mut app = over_the_wire(
        vec![NetEntry::new(
            "traffic-light",
            light_without_its_queue_guard,
        )],
        "traffic-light",
    );
    the_drain_fires_on_an_empty_queue_without_the_guard(&mut app);
}

#[test]
fn the_light_without_the_guard_in_process_drains_an_empty_queue() {
    let mut app = in_process(light_without_its_queue_guard_net());
    the_drain_fires_on_an_empty_queue_without_the_guard(&mut app);
}
