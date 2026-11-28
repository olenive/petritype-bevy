//! Oxygen, on screen, in process: two take edges of one transition on one
//! place, each taking a radical of its own, drawn as two arrows.
//!
//! `cargo run --example oxygen`. `Bond` takes two radicals from `Radicals`
//! and makes a molecule in `Molecules`; `Ozone`, given the higher priority,
//! takes three and makes ozone. Each take edge is an arrow of its own,
//! curving to one side of the chord or the other, the middle of `Ozone`'s
//! three straight, and each radical a firing takes travels the arrow of
//! the edge that took it.
//!
//! - **Step** (or `Right`) fires what the net chooses: `Ozone` while three
//!   radicals are left, then `Bond`.
//! - **Activate** launches the net's choices until it chooses nothing.
//! - **Reset** (or `R`) puts the eight radicals back.

use bevy::prelude::*;
use petritype::{BuildError, Net, NetBuilder, TakeEdge};
use petritype_bevy::{NetFactory, NetRes, PetritypePlugin};

/// The net: eight radicals, `Bond` and `Ozone`.
fn build() -> Result<Net, BuildError> {
    let mut b = NetBuilder::new();
    b.resettable();
    let radicals = b.place::<String>("Radicals");
    let molecules = b.place::<String>("Molecules");
    b.seed(radicals, (1..=8).map(|n| format!("O{n}")));
    b.transition(
        "Bond",
        (TakeEdge(radicals), TakeEdge(radicals)),
        (molecules,),
        |a: String, b: String| (format!("O2 of {a} and {b}"),),
    );
    b.transition(
        "Ozone",
        (TakeEdge(radicals), TakeEdge(radicals), TakeEdge(radicals)),
        (molecules,),
        |a: String, b: String, c: String| (format!("O3 of {a}, {b} and {c}"),),
    )
    .priority(|_| 1.0);
    b.build()
}

fn main() -> Result<(), BuildError> {
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "petritype - oxygen".to_string(),
                ..default()
            }),
            ..default()
        }))
        .add_plugins(PetritypePlugin)
        .insert_resource(NetRes(build()?))
        .insert_resource(NetFactory::new(build))
        .run();
    Ok(())
}
