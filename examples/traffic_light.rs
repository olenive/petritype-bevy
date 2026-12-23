//! The traffic light, on screen, in process: cars wait at a light that
//! cycles red, green and amber, and all go when it turns green.
//!
//! The net is petritype-rs's own, `petritype/examples/traffic_light/net.rs`
//! in the sibling checkout, included here by path: the conformance net
//! `traffic-light` of the shared protocol (`../petritype/PROTOCOL.md` §11).
//! `Light` holds one token, the light's colour, drawn in the colour of the
//! lamp it lights, and the place is filled with it; `Waiting` holds the
//! cars at the light, and `Passed` every car that has gone. `Go` takes
//! every car in `Waiting` to `Passed` while the light is green; `Change`
//! turns the light; and `Hold` keeps it as it is until it is launched, and
//! notes that in `Holds`. Laid out left to right.
//!
//! `cargo run --example traffic_light --features serde` (the net's places
//! are serializable, which takes petritype's `serde` feature). It starts
//! red with nobody waiting. The net declares four controls, which the
//! legend at the top-left draws:
//!
//! - **+ Car** (`1`): type a name in its box and press `Enter` or `send`;
//!   an empty box names the car `Car N`, one more than the cars waiting
//!   and gone together. Cars arrive only this way: there is no timer.
//! - **Change** (`2`): fires `Change`, which it can unless `Hold` holds the
//!   light: then `Change` waits for a free token.
//! - **Hold** (`3`): reserves `Hold`, which waits for its launch and holds
//!   the light meanwhile.
//! - **Release** (`4`): launches that firing of `Hold`, with the reason
//!   chosen, `ambulance`, `parade` or `roadworks`.
//!
//! **Fire** (or `Right`) fires what the net chooses, `Go` first at green
//! with cars waiting, `Change` otherwise; **Repeat Fire** keeps going, for
//! ever, unless `Hold` holds the light. **Reset** (or `R`) builds the net
//! again from the same function, back to red and empty: the net is
//! declared resettable and a `NetFactory` is inserted. `L` folds the
//! legend.

// The net is the Rust example's own file, unchanged; this example reads
// only some of what it offers.
#[allow(dead_code)]
#[path = "../../petritype-rs/petritype/examples/traffic_light/net.rs"]
mod net;

use bevy::prelude::*;
use petritype::{BuildError, Net};
use petritype_bevy::{Direction, Layout, LayoutRes, NetFactory, NetRes, PetritypePlugin};

/// The traffic light as the protocol seeds it: red, nobody waiting.
fn build() -> Result<Net, BuildError> {
    Ok(net::build_traffic_light()?.net)
}

fn main() -> Result<(), BuildError> {
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "petritype - traffic light".to_string(),
                ..default()
            }),
            ..default()
        }))
        .add_plugins(PetritypePlugin)
        .insert_resource(LayoutRes(
            Layout::default().with_direction(Direction::LeftRight),
        ))
        .insert_resource(NetRes(build()?))
        // The same function again, for Reset.
        .insert_resource(NetFactory::new(build))
        .run();
    Ok(())
}
