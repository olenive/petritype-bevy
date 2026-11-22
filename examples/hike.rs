//! A hike, on screen, in process: one walker's energy, shared by two
//! concerns, each a group, closed into one box or open in a frame of its
//! own.
//!
//! The net is the one of `petritype/examples/hike.rs` in the sibling
//! checkout, built here again: that example keeps its net in functions of
//! its own beside its `main`, which a module included by path could not
//! reach. Walking and eating both read and change one place, the walker's
//! `Energy`: `Fund Walk` spends it on the next leg of the `Trail` while
//! there is enough for one, and `Eat` tops it up from the `Pack` once there
//! is not. A net whose parts all change one shared place cannot be split
//! into subnets, so it stays flat and is read by its parts instead: `Walk`
//! and `Eat` are groups, a named set of places and transitions set in the
//! net's definition that only drawings read, and `Energy` is in none.
//!
//! `cargo run --example hike`. It starts idle, four legs on the trail and
//! two meals in the pack, and each group closed: a box with a dashed
//! outline, the group's name and the count of the tokens in its places
//! (`Walk` 4, `Eat` 2), with `Energy` beside both and an arrow from it into
//! each box. Opened, each group is drawn in a frame with a dashed outline
//! and the group's name as its title; `Energy` sits outside both, and the
//! arrows from it into each frame are drawn fainter, since they cross a
//! frame.
//!
//! - A click on a box, or on a frame's title, selects the group; `O` or a
//!   double-click opens or closes it, `]` opens both and `[` closes both.
//! - **Step** (or `Right`) fires one transition; **Repeat Step** (or
//!   `Space`) walks the whole trail, eating whenever a leg costs more than
//!   is left. A closed box flashes when one of its transitions fires.
//! - A click on a place or a transition opens it in the inspector.
//! - **Reset** (or `R`) builds the hike again from `build`, every group
//!   closed again.

use bevy::prelude::*;
use petritype::{BuildError, MutateEdge, Net, NetBuilder, PlaceId, TakeEdge};
use petritype_bevy::{NetFactory, NetRes, PetritypePlugin};

/// The walker's energy: one token, in a place both concerns change.
#[derive(Debug, Clone, PartialEq)]
struct Energy(u32);

/// One leg of the trail, by its number.
#[derive(Debug, Clone, PartialEq)]
struct Leg(u32);

/// One meal in the pack.
#[derive(Debug, Clone, PartialEq)]
struct Meal(&'static str);

/// What one leg costs.
const LEG: u32 = 2;

/// What one meal gives.
const MEAL: u32 = 3;

/// The net. `Walk`: `Trail -Fund Walk-> Walk Paid -Walk Leg-> Walked`, the
/// funding paid out of `Energy`. `Eat`: `Pack -Eat-> Eaten`, paid into it.
/// `Energy`, which both change, is in no group. Crate-visible, so that
/// `tests/groups.rs` can include this file and draw the net headless.
pub(crate) fn build() -> Result<Net, BuildError> {
    let mut b = NetBuilder::new();
    // Building it again gives back exactly this starting state.
    b.resettable();
    let energy = b.place::<Energy>("Energy");
    b.seed(energy, [Energy(3)]);

    let walk = b.group("Walk");
    let trail = b.place::<Leg>("Trail");
    let paid = b.place::<Leg>("Walk Paid");
    let walked = b.place::<Leg>("Walked");
    for place in [trail, paid, walked] {
        b.in_group(walk, place);
    }
    b.seed(trail, (1..=4).map(Leg));
    b.transition(
        "Fund Walk",
        (TakeEdge(trail), MutateEdge(energy)),
        (paid,),
        |leg: Leg, energy: &mut Energy| {
            energy.0 -= LEG;
            (leg,)
        },
    )
    .guard(move |net| level(net, energy.id()) >= LEG)
    .group(walk);
    b.transition("Walk Leg", (TakeEdge(paid),), (walked,), |leg: Leg| (leg,))
        .group(walk);

    let eat = b.group("Eat");
    let pack = b.place::<Meal>("Pack");
    let eaten = b.place::<Meal>("Eaten");
    b.in_group(eat, pack);
    b.in_group(eat, eaten);
    b.seed(pack, [Meal("Apple"), Meal("Bread")]);
    b.transition(
        "Eat",
        (TakeEdge(pack), MutateEdge(energy)),
        (eaten,),
        |meal: Meal, energy: &mut Energy| {
            energy.0 += MEAL;
            (meal,)
        },
    )
    .guard(move |net| level(net, energy.id()) < LEG)
    .group(eat);
    b.build()
}

/// How much energy the walker has: the one token in `place`.
fn level(net: &Net, place: PlaceId) -> u32 {
    net.tokens(place)
        .find_map(|(_, value)| value.downcast_ref::<Energy>())
        .map_or(0, |energy| energy.0)
}

fn main() -> Result<(), BuildError> {
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "petritype - hike".to_string(),
                ..default()
            }),
            ..default()
        }))
        .add_plugins(PetritypePlugin)
        .insert_resource(NetRes(build()?))
        // The same function again, for Reset.
        .insert_resource(NetFactory::new(build))
        .run();
    Ok(())
}
