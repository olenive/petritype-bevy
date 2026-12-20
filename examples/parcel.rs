//! The parcel distribution centre, on screen.
//!
//! The net is petritype-rs's own,
//! `petritype/examples/parcel_distribution/net.rs` in the sibling checkout,
//! included here by path: the conformance net `parcel-distribution` of the
//! shared protocol (`../petritype/PROTOCOL.md` §11). `Receiving -> Sort ->
//! Sorting -> Stage -> Staging Area -> Dispatch Truck` (or `Dispatch Last
//! Truck`), seeded with seven parcels, where a truck loads the whole
//! platform at once when it holds two, the last truck whatever is left once
//! `Receiving` and `Sorting` are empty (its inhibitor arcs), and every
//! fourth parcel misses its first truck: parcel 4 is left behind alone and
//! goes on the last truck. The trucks' "wait for the next one" arcs curve
//! back up beside them.
//!
//! `cargo run --example parcel --features serde` (the net's places are
//! serializable, which takes petritype's `serde` feature). It starts idle,
//! so the seven seeded parcels can be seen sitting in Receiving. Then:
//!
//! - **Repeat Fire** (or `Space`) fires one transition at a time and waits
//!   for each to be animated: the parcels travel into the transition, its
//!   transition function runs, and the results travel out. Click again to
//!   stop after the current firing.
//! - **Step** (or `Right`) takes a single animated step while idle: one
//!   transition fires, its parcels travel in and out, and it stops. A click
//!   while that step is still animating is ignored.
//! - **Activate** runs the net as fast as its rules allow, launching
//!   everything enabled every frame, the way the concurrent driver does.
//! - **Reset** (or `R`) builds the net again from `build`, back to seven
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
//! pan. Both modes stop by themselves when nothing can launch and nothing
//! is in flight.

// The net is the Rust example's own file, unchanged; this example reads
// only some of what it offers.
#[allow(dead_code)]
#[path = "../../petritype-rs/petritype/examples/parcel_distribution/net.rs"]
mod net;

use bevy::prelude::*;
use petritype::{BuildError, Net};
use petritype_bevy::{NetFactory, NetRes, PetritypePlugin};

/// The parcel distribution net as the protocol seeds it: parcels 1 to 7 in
/// `Receiving`. Ties go to the first-declared transition, so every parcel is
/// sorted before any is staged; for flow order, each parcel through before
/// the next, its builder would be given `petritype::TieBreak::LastDeclared`
/// with `NetBuilder::tie_break`, fixed once the net is built.
fn build() -> Result<Net, BuildError> {
    Ok(net::build_parcel_distribution()?.net)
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
