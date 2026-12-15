//! A hike, on screen, in process: one hiker's energy, which three concerns
//! take and put back, each a group, closed into one box or open in a frame
//! of its own.
//!
//! The net is the Rust example's own (`petritype/examples/hike/net.rs` in
//! the sibling checkout), the same as Python's: `Walk`, `Eat` and `Rest`
//! each take the one `Energy` token through an arc whose filter says when
//! it may, and put a new one back with the new level; `Rest` waits, through
//! an inhibitor arc, for the `Pack` to be empty. A net whose concerns all
//! take and put one shared place cannot be split into subnets, so it stays
//! flat and is read by its parts instead: `Walk`, `Eat` and `Rest` are
//! groups, a named set of places and transitions set in the net's
//! definition that only drawings read, and `Energy` is in none.
//!
//! `cargo run --example hike`. It starts idle, four legs on the trail, one
//! snack in the pack and two benches along the way, each group closed: a
//! box with a dotted outline, the group's name and the count of the tokens
//! in its places (`Walk` 4, `Eat` 1, `Rest` 2), with `Energy` beside them
//! and arrows between it and each box. Opened, each group is drawn in a
//! frame with a dotted outline and the group's name as its title; `Energy`
//! sits outside them, and the arrows that cross a frame are drawn fainter.
//!
//! - A click on a box, or on a frame's title, selects the group; `O` or a
//!   double-click opens or closes it, `]` opens every group and `[` closes
//!   them.
//! - **Fire** (or `Right`) fires one transition; **Repeat Fire** (or
//!   `Space`) walks the whole trail, eating while there is a snack and
//!   resting once there is none, whenever a leg costs more than is left. A
//!   closed box flashes when one of its transitions fires.
//! - A click on a place or a transition opens it in the inspector.
//! - **Reset** (or `R`) builds the hike again from `build`, every group
//!   closed again.

// The net is the Rust example's own file, unchanged; this example reads
// only some of what it offers.
#[allow(dead_code)]
#[path = "../../petritype-rs/petritype/examples/hike/net.rs"]
mod net;

use bevy::prelude::*;
use petritype::{BuildError, Net};
use petritype_bevy::{NetFactory, NetRes, PetritypePlugin};

/// The hike at the start of the day. Crate-visible, so that
/// `tests/groups.rs` can include this file and draw the net headless.
pub(crate) fn build() -> Result<Net, BuildError> {
    net::build_hike()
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
