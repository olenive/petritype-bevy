//! Edges on empty places, headless (DESIGN §3.10): the drain and the
//! survey, which read every token of their place, zero or more, and never
//! hold their transition back.
//!
//! Both tests run the protocol's conformance net `shop` (petritype-rs
//! `dev-docs/EDGES_ON_EMPTY_PLACES.md` §2) through the script of its §2,
//! checking its §6 table after every step through the view
//! ([`the_shop_script`]): one drives the Rust runner's own state machine
//! in process, injecting and stepping over the wire as transcript
//! `07_empty_place_edges.json` does, and the other runs the same net in
//! process. The net is built here with the builder, as the runners build
//! it, rather than included by path from the core's example as
//! `tests/keys.rs` includes `wildlife`: the sibling checkout carries the
//! shop only from slice 22 on.

mod common;

use common::*;
use petritype::{DrainEdge, PlaceRef, SurveyEdge};
use petritype_bevy::{Executor, NetRes, StepPhase, Stepper};

/// The shop as the runners carry it, and its places in declaration order
/// ([`SHOP_PLACES`]).
struct Shop {
    net: Net,
    places: [PlaceRef<String>; 6],
}

/// Every place holds strings and starts empty, every one serializable so
/// that the wire's `inject` reaches it. `Price Order` takes the front order
/// and surveys `Promotions`, writing the order to `Priced` and one discount
/// per promotion to `Discounts Applied`; `Close Day` takes the front of
/// `Day End` and drains `Promotions`, writing one `"{promotion} expired"`
/// per promotion to `Expired`.
fn build_shop() -> Shop {
    let mut b = NetBuilder::new();
    let places = SHOP_PLACES.map(|name| b.place::<String>(name));
    for place in places {
        b.serializable(place);
    }
    let [
        orders,
        promotions,
        day_end,
        priced,
        discounts_applied,
        expired,
    ] = places;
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
    b.transition(
        "Close Day",
        (TakeEdge(day_end), DrainEdge(promotions)),
        (expired,),
        |_close: String, promotions: Vec<String>| {
            let ended: Vec<String> = promotions
                .into_iter()
                .map(|promotion| format!("{promotion} expired"))
                .collect();
            (ended,)
        },
    );
    Shop {
        net: b.build().expect("the shop builds"),
        places,
    }
}

/// The runner's entry for the shop, which takes no parameters.
fn shop(_: &Params) -> Result<Net, LoadError> {
    Ok(build_shop().net)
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

#[test]
fn the_rust_runners_shop_drains_and_surveys_over_the_wire() {
    let mut app = headless(RemoteNet::connect(
        OwnerTransport::carrying(vec![NetEntry::new("shop", shop)]),
        Some("shop"),
        json!({}),
    ));
    for _ in 0..4 {
        update(&mut app);
    }
    assert_eq!(phase(&app), Phase::Live);
    the_shop_script(
        &mut app,
        |app, place, value| {
            app.world_mut()
                .resource_mut::<RemoteNet>()
                .request(
                    "inject",
                    json!({"place": SHOP_PLACES[place.index() as usize], "token": value}),
                )
                .expect("sent");
            update(app);
        },
        step,
        now,
    );
}

#[test]
fn the_shop_in_process_drains_and_surveys() {
    let Shop { net, places } = build_shop();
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
    the_shop_script(
        &mut app,
        move |app, place, value| {
            app.world_mut()
                .resource_mut::<NetRes>()
                .0
                .put(places[place.index() as usize], value.to_string());
            update(app);
        },
        step,
        now,
    );
}
