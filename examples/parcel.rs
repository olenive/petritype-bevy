//! The parcel distribution centre, on screen.
//!
//! The net is the one from `petritype/examples/parcel_distribution.rs`:
//! `Receiving -> Sort -> Sorting -> Stage -> Staging Area -> Dispatch Truck`,
//! seeded with eight parcels, where the truck loads the whole platform at
//! once and every fourth parcel misses its first truck. It is laid out as
//! one column, top to bottom, with the truck's "wait for the next one" edge
//! curving back up the right-hand side.
//!
//! `cargo run --example parcel`. It starts idle, so the eight seeded parcels
//! can be seen sitting in Receiving. Then:
//!
//! - **Repeat Step** (or `Space`) fires one transition at a time and waits
//!   for each to be animated: the parcels travel into the transition, its
//!   body runs, and the results travel out. Click again to stop after the
//!   current firing.
//! - **Step** (or `Right`) takes a single animated step while idle: one
//!   transition fires, its parcels travel in and out, and it stops. A click
//!   while that step is still animating is ignored.
//! - **Activate** runs the net as fast as its rules allow, launching
//!   everything fireable every frame, the way the concurrent driver does.
//! - **Reset** (or `R`) builds the net again from `build`, back to eight
//!   parcels in Receiving and every counter at zero. It is on because the
//!   net is declared `resettable` and a `NetFactory` is inserted.
//! - **Light** / **Dark** (or `T`) switches the theme; it starts dark.
//!
//! - **Fit** (or `F`) frames the whole net again after panning or zooming.
//! - **Inspector** (or `I`) shows or hides the panel on the right.
//!
//! Hover over a parcel to see it in full, or over a place or transition for
//! its name, count or state. Click one to open it in the inspector (`Escape`
//! clears the selection). Scroll or pinch to zoom about the pointer, drag to
//! pan. Both modes stop by themselves when nothing is fireable and nothing
//! is in flight.

use bevy::prelude::*;
use petritype::{BuildError, Net, NetBuilder, TakeAllEdge, TakeEdge};
use petritype_bevy::{NetFactory, NetRes, PetritypePlugin};

/// A parcel, and how many trucks have already gone without it.
#[derive(Debug, Clone, PartialEq)]
struct Parcel {
    id: u32,
    deferrals: u32,
}

/// `Receiving -> Sort -> Sorting -> Stage -> Staging Area -> Dispatch Truck`,
/// seeded with eight parcels.
fn build() -> Result<Net, BuildError> {
    let mut b = NetBuilder::new();
    // Building it again gives back exactly this starting state (no files,
    // no network, no randomness), so the Reset button may be offered.
    b.resettable();
    // Ties go to the first-declared transition: all parcels are sorted
    // before any is staged. For flow order (each parcel through before the
    // next), uncomment:
    // b.tie_break(petritype::TieBreak::LastDeclared);
    let receiving = b.place::<Parcel>("Receiving");
    let sorting = b.place::<Parcel>("Sorting");
    let staging = b.place::<Parcel>("Staging Area");
    let dispatched = b.place::<Parcel>("Dispatched");
    b.seed(receiving, (1..=8).map(|id| Parcel { id, deferrals: 0 }));

    b.transition("Sort", (TakeEdge(receiving),), (sorting,), |p: Parcel| (p,));
    b.transition("Stage", (TakeEdge(sorting),), (staging,), |p: Parcel| (p,));
    b.transition(
        "Dispatch Truck",
        (TakeAllEdge(staging),),
        // Slot 0 leaves on the truck, slot 1 waits for the next one.
        (dispatched, staging),
        |parcels: Vec<Parcel>| {
            let (mut gone, mut left) = (Vec::new(), Vec::new());
            for mut parcel in parcels {
                // Every fourth parcel misses its first truck: the Python
                // example rolled a die here, and a test cannot.
                if parcel.id % 4 == 0 && parcel.deferrals == 0 {
                    parcel.deferrals += 1;
                    left.push(parcel);
                } else {
                    gone.push(parcel);
                }
            }
            (gone, left)
        },
    )
    .guard(move |net: &Net| {
        // A truck waits for a load, unless nothing more is coming — which is
        // this net's answer to the Python original's five-second timer.
        net.count(staging.id()) >= 2
            || (net.count(receiving.id()) == 0 && net.count(sorting.id()) == 0)
    });

    b.build()
}

fn main() -> Result<(), BuildError> {
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "petritype - parcel sorter".to_string(),
                ..default()
            }),
            ..default()
        }))
        .add_plugins(PetritypePlugin)
        .insert_resource(NetRes(build()?))
        // The same function again, for Reset: a net cannot be cloned, so
        // going back to the start means building it afresh.
        .insert_resource(NetFactory::new(build))
        .run();
    Ok(())
}
