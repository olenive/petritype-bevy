//! Edges on empty places, headless (DESIGN §3.10): the drain and the
//! survey, which read every token of their place, zero or more, and never
//! hold their transition back.
//!
//! Each runs on its own conformance net of protocol §11 (since 2026-10-16,
//! when the shop's example was split in two): the survey on the `shop`,
//! through the script of transcript `07_empty_place_edges.json`
//! ([`the_shop_script`]), and the drain, beside a plain read, on the
//! `traffic-light`, through the script of transcript `08_traffic_light.json`
//! ([`the_traffic_light_script`]), each checking the net's places after
//! every step through the view. Each net is run twice: on the Rust runner's
//! own state machine in process, injecting and stepping over the wire as
//! the transcript does, and as a net in process. The nets are built here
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
/// strings and starts empty, every one serializable so that the wire's
/// `inject` reaches it. `Price Order` takes the front order and surveys
/// `Promotions`, writing the order to `Priced` and one discount per
/// promotion to `Discounts Applied`.
fn build_shop() -> Built {
    let mut b = NetBuilder::new();
    let places = SHOP_PLACES.map(|name| b.place::<String>(name));
    for place in places {
        b.serializable(place);
    }
    let [orders, promotions, priced, discounts_applied] = places;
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
/// Every place holds strings, every one serializable. The light is one
/// place, `Light`, holding one token whose value is the colour; it starts
/// `"red"`. `Turn Green`, guarded on red, takes the light and drains
/// `Waiting`, writing green back to `Light` and the cars to `Passed`;
/// `Pass on Green`, guarded on green, takes the front car and reads `Light`
/// through a snapshot, writing the car to `Passed`; `Change`, guarded on
/// anything but red, moves the colour on, green to amber and amber to red.
/// The guards read the front token of `Light`. Declared in that order: the
/// first declared wins a tie.
fn build_traffic_light() -> Built {
    let mut b = NetBuilder::new();
    let places = TRAFFIC_LIGHT_PLACES.map(|name| b.place::<String>(name));
    for place in places {
        b.serializable(place);
    }
    let [light, waiting, passed] = places;
    b.seed(light, ["red".to_owned()]);
    b.transition(
        "Turn Green",
        (TakeEdge(light), DrainEdge(waiting)),
        (light, passed),
        |light: String, cars: Vec<String>| (next_colour(&light).to_owned(), cars),
    )
    .guard(move |net| colour(net, light) == Some("red"));
    b.transition(
        "Pass on Green",
        (TakeEdge(waiting), SnapshotEdge(light)),
        (passed,),
        |car: String, _light: String| (car,),
    )
    .guard(move |net| colour(net, light) == Some("green"));
    b.transition("Change", (TakeEdge(light),), (light,), |light: String| {
        (next_colour(&light).to_owned(),)
    })
    .guard(move |net| colour(net, light).is_some_and(|colour| colour != "red"));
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

/// The light's colour as the guards read it: the front token of `light`,
/// or `None` while the place is empty.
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
