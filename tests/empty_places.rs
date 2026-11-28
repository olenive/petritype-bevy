//! Edges on empty places, headless (DESIGN §3.10): the drain and the
//! survey, which read every token of their place, zero or more, and never
//! hold their transition back.
//!
//! Each runs on its own conformance net of protocol §11 (since 2026-10-16,
//! when the shop's example was split in two): the survey on the `shop`,
//! through the script of transcript `07_empty_place_edges.json`
//! ([`the_shop_script`]), and the drain, beside a plain snapshot, on the
//! `traffic-light`, through the script of transcript `08_traffic_light.json`
//! ([`the_traffic_light_script`]), each checking the net's places after
//! every step through the view. Each net is run twice: on the Rust runner's
//! own state machine in process, injecting and stepping over the wire as
//! the transcript does, and as a net in process. The light's `Go` never
//! fires its drain on an empty queue, its guard holding it to green and
//! someone waiting; the light built with `Go` guarded on green alone shows
//! what that prevents, under both: the drain firing on an empty `Waiting`,
//! taking nothing, at every green. The nets are built here
//! with the builder, as the runners build them, rather than included by
//! path from the core's examples as `tests/keys.rs` includes `wildlife`:
//! the sibling checkout carries them as they are only from the split on.

mod common;

use common::*;
use petritype::{DrainEdge, PlaceRef, SnapshotEdge, SurveyEdge};
use petritype_bevy::{Executor, NetRes, StepPhase, Stepper};

/// A net of string places, and its places in declaration order.
struct Built {
    net: Net,
    places: Vec<PlaceRef<String>>,
}

/// The shop, as the runners carry it ([`SHOP_PLACES`]). Every place holds
/// strings and starts empty, every one serializable, and `Orders` and
/// `Promotions`, where orders and promotions come in, are its ports, the
/// only places of the closed shop that a `put` or the wire's `inject`
/// reaches. `Price Order` takes the front order and surveys `Promotions`,
/// writing the order to `Priced` and one discount per promotion to
/// `Discounts Applied`.
fn build_shop() -> Built {
    let mut b = NetBuilder::new();
    let places = SHOP_PLACES.map(|name| b.place::<String>(name));
    for place in places {
        b.serializable(place);
    }
    let [orders, promotions, priced, discounts_applied] = places;
    b.port(orders);
    b.port(promotions);
    b.transition(
        "Price Order",
        (TakeEdge(orders), SurveyEdge(promotions)),
        (priced, discounts_applied),
        |order: String, promotions: Vec<String>| {
            let applied: Vec<String> = promotions
                .iter()
                .map(|promotion| format!("{promotion} on {order}"))
                .collect();
            (order, applied)
        },
    );
    Built {
        net: b.build().expect("the shop builds"),
        places: places.to_vec(),
    }
}

/// The traffic light, as the runners carry it ([`TRAFFIC_LIGHT_PLACES`]),
/// as petritype-rs `petritype/examples/traffic_light/net.rs` builds it.
/// Every place holds strings, every one serializable, and `Waiting`, where
/// cars come in, is its port. The light is one
/// place, `Light`, holding one token whose value is the colour; it starts
/// `"red"`. `Go`, guarded on green and someone waiting, drains `Waiting`
/// and reads `Light` through a snapshot, writing the cars to `Passed`;
/// `Change`, unguarded, moves the colour on, red to green, green to amber
/// and amber to red. The guard reads the front token of `Light` and the
/// count of `Waiting`. Declared in that order: the first declared wins a
/// tie, as at green with cars waiting.
fn build_traffic_light() -> Built {
    build_light(true)
}

/// The traffic light with `Go` guarded on green alone when
/// `go_waits_for_a_car` is false: what the guard's other half prevents.
fn build_light(go_waits_for_a_car: bool) -> Built {
    let mut b = NetBuilder::new();
    let places = TRAFFIC_LIGHT_PLACES.map(|name| b.place::<String>(name));
    for place in places {
        b.serializable(place);
    }
    let [light, waiting, passed] = places;
    b.port(waiting);
    b.seed(light, ["red".to_owned()]);
    b.transition(
        "Go",
        (DrainEdge(waiting), SnapshotEdge(light)),
        (passed,),
        |cars: Vec<String>, _light: String| (cars,),
    )
    .guard(move |net| {
        colour(net, light) == Some("green") && (!go_waits_for_a_car || net.count(waiting.id()) > 0)
    });
    b.transition("Change", (TakeEdge(light),), (light,), |light: String| {
        (next_colour(&light).to_owned(),)
    });
    Built {
        net: b.build().expect("the traffic light builds"),
        places: places.to_vec(),
    }
}

/// The colour after `colour`: red to green, green to amber, amber to red.
fn next_colour(colour: &str) -> &'static str {
    match colour {
        "red" => "green",
        "green" => "amber",
        _ => "red",
    }
}

/// The light's colour as `Go`'s guard reads it: the front token of
/// `light`, or `None` while the place is empty.
fn colour(net: &Net, light: PlaceRef<String>) -> Option<&str> {
    let (token, _) = net.tokens(light.id()).next()?;
    net.token::<String>(light.id(), token).map(String::as_str)
}

/// The runner's entry for the shop, which takes no parameters.
fn shop(_: &Params) -> Result<Net, LoadError> {
    Ok(build_shop().net)
}

/// The runner's entry for the traffic light, which takes no parameters.
fn traffic_light(_: &Params) -> Result<Net, LoadError> {
    Ok(build_traffic_light().net)
}

/// The runner's entry for the light whose `Go` is guarded on green alone.
fn light_without_its_queue_guard(_: &Params) -> Result<Net, LoadError> {
    Ok(build_light(false).net)
}

/// One step, run until the stepper is ready again.
fn step(app: &mut App) {
    app.world_mut().resource_mut::<Stepper>().request_step();
    for _ in 0..8 {
        update(app);
    }
    assert_eq!(app.world().resource::<Stepper>().phase(), StepPhase::Ready);
}

/// A check that must hold in the frame: both sources here answer at once.
fn now(app: &mut App, what: &str, holds: &dyn Fn(&mut App) -> bool) {
    assert!(holds(app), "{what}");
}

/// An app live on the Rust runner's state machine, in process, carrying
/// `net` alone.
fn over_the_wire(entry: NetEntry, net: &str) -> App {
    let mut app = headless(RemoteNet::connect(
        OwnerTransport::carrying(vec![entry]),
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
fn inject_over_the_wire(places: &'static [&'static str]) -> impl FnMut(&mut App, PlaceId, &str) {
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

/// An app running `net` in process, inline.
fn in_process(net: Net) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins(MirrorPlugin)
        .insert_resource(Executor::Inline)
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

/// `inject` into a net in process: a `put` at the back of the place.
fn put_in_process(places: Vec<PlaceRef<String>>) -> impl FnMut(&mut App, PlaceId, &str) {
    move |app, place, value| {
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .put(places[place.index() as usize], value.to_string());
        update(app);
    }
}

#[test]
fn the_rust_runners_shop_surveys_over_the_wire() {
    let mut app = over_the_wire(NetEntry::new("shop", shop), "shop");
    the_shop_script(&mut app, inject_over_the_wire(&SHOP_PLACES), step, now);
}

#[test]
fn the_shop_in_process_surveys() {
    let Built { net, places } = build_shop();
    let mut app = in_process(net);
    the_shop_script(&mut app, put_in_process(places), step, now);
}

#[test]
fn the_rust_runners_traffic_light_drains_and_reads_over_the_wire() {
    let mut app = over_the_wire(
        NetEntry::new("traffic-light", traffic_light),
        "traffic-light",
    );
    the_traffic_light_script(
        &mut app,
        inject_over_the_wire(&TRAFFIC_LIGHT_PLACES),
        step,
        now,
    );
}

#[test]
fn the_traffic_light_in_process_drains_and_reads() {
    let Built { net, places } = build_traffic_light();
    let mut app = in_process(net);
    the_traffic_light_script(&mut app, put_in_process(places), step, now);
}

/// What `Go`'s guard on someone waiting prevents (protocol §11): with `Go`
/// guarded on green alone, the light turns green with nobody waiting and
/// `Go`, declared first and its drain never holding it back, is fireable
/// beside `Change`; it fires taking nothing, the light only read, and puts
/// nothing in `Passed`, and wins the next step too, so the light sticks on
/// green.
#[track_caller]
fn the_drain_fires_on_an_empty_queue_without_the_guard(app: &mut App) {
    let fireable = |app: &mut App, what: &str, expected: &[TransitionId]| {
        now(app, what, &|app| {
            read(app, |view| view.fireable()) == expected
        });
    };
    let at_green = || [vec!["green".to_owned()], vec![], vec![]];
    let launched = |app: &App| {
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

    fireable(app, "Change alone fireable at red", &[CHANGE]);
    step(app);
    assert_eq!(traffic_light_table(app), at_green(), "Change (to green)");
    fireable(
        app,
        "Go and Change fireable at green, nobody waiting",
        &[GO, CHANGE],
    );
    let light = tokens_in(app, LIGHT);
    for firing in 1..=2 {
        step(app);
        let mut fired = vec![CHANGE];
        fired.extend(std::iter::repeat_n(GO, firing));
        assert_eq!(launched(app), fired, "Go fired, not Change");
        assert!(last_consumed(app).is_empty(), "the drain took nothing");
        assert_eq!(
            traffic_light_table(app),
            at_green(),
            "the light stuck on green, nothing passed"
        );
        assert_eq!(tokens_in(app, LIGHT), light, "the light only read");
        fireable(app, "Go and Change fireable still", &[GO, CHANGE]);
    }
}

#[test]
fn the_rust_runners_light_without_the_guard_drains_an_empty_queue_over_the_wire() {
    let mut app = over_the_wire(
        NetEntry::new("traffic-light", light_without_its_queue_guard),
        "traffic-light",
    );
    the_drain_fires_on_an_empty_queue_without_the_guard(&mut app);
}

#[test]
fn the_light_without_the_guard_in_process_drains_an_empty_queue() {
    let Built { net, .. } = build_light(false);
    let mut app = in_process(net);
    the_drain_fires_on_an_empty_queue_without_the_guard(&mut app);
}
