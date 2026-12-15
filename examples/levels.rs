//! A world of two levels, on screen, in process: each level a subnet place
//! built from one template, heroes entering through one port and leaving
//! through another.
//!
//! The net is the Rust example's own (`petritype/examples/levels/net.rs` in
//! the sibling checkout, the conformance net `levels`), the same as
//! Python's. Ada, Bram and Cato wait at the `Door`. `Level 1` and `Level 2`
//! are subnet places of the world, each holding a net of the template
//! `Level`: its ports `Lobby` and `Exit Hall`, and its own `Arena`, which
//! the world cannot reach. Inside, `Walk In` takes a hero into the arena,
//! `Fight` gives them the level's reward in experience (1, then 2), and
//! `Win` takes them on to the exit hall. The world's `Enter` takes a hero
//! into the lobby of level 1, `Climb` from its exit hall into the lobby of
//! level 2, and `Leave` from its exit hall to `Outside`. Under the default
//! stepping rule, inner first, a level moves its hero until it is at rest
//! before the world fires again, so every hero clears level 1 before the
//! first climbs.
//!
//! `cargo run --example levels --features serde` (the net's places are
//! serializable, which takes petritype's `serde` feature). It starts idle,
//! the three heroes at the door. Each level is drawn closed: a rounded box
//! titled with its name, the count of heroes inside under the title, and a
//! small circle for each port with the port's count beside it, where the
//! world's arrows end.
//!
//! - **Fire** (or `Right`) fires one transition somewhere in the world; a
//!   firing inside a level flashes its box. **Repeat Fire** (or `Space`)
//!   keeps going until every hero is outside, 27 firings.
//! - A click on a box selects the level, and the inspector shows its
//!   stepping rule, its ports and the count inside; a click on a port's
//!   circle selects the port, and the inspector lists its heroes.
//! - With a level selected, `Enter`, a double-click or **Descend** shows the
//!   level's own net on the canvas, its ports drawn dotted, and
//!   `Backspace` goes back up; **Window** opens it in a window of its own,
//!   and **Panel** (or `P`) shows it in the side panel beside the world. A
//!   hero the world puts into a lobby shows in the opened level at once.
//! - **Reset** (or `R`) builds the world again with `build_levels`.

// The net is the Rust example's own file, unchanged; this example reads
// only some of what it offers.
#[allow(dead_code)]
#[path = "../../petritype-rs/petritype/examples/levels/net.rs"]
mod net;

use bevy::prelude::*;
use petritype_bevy::{NetFactory, NetRes, PetritypePlugin};

fn main() -> Result<(), net::BoxedError> {
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "petritype - levels".to_string(),
                ..default()
            }),
            ..default()
        }))
        .add_plugins(PetritypePlugin)
        .insert_resource(NetRes(net::build_levels()?))
        // The same function again, for Reset: its error is the net's own,
        // not a `BuildError`, since the levels are built by a template.
        .insert_resource(NetFactory::new(net::build_levels))
        .run();
    Ok(())
}
