//! The bakery, on screen, in process, on a simulated clock: dough rests and
//! rises, a starter is stirred every half hour, the door opens daily, buns
//! proof until the bell, and every twelve hours it is asked again whether it
//! is dark at the window, which it never is.
//!
//! The net is petritype-rs's conformance net `bakery`
//! (`../petritype/PROTOCOL.md` §11), from the Rust runner's example nets in
//! the sibling checkout, included here by path. Its clock is simulated and
//! stands still at 06:00 UTC on 2026-12-12, so that nothing happens until
//! the clock is moved: `Stir` is due at 06:10, `Open` at 06:30 (07:30 at
//! +01:00) and `Rise` at 07:00, each drawn waiting with `due` and its
//! instant under its box, and the status line reads `clock 06:00 stands
//! still   next due 06:10`.
//!
//! `cargo run --example bakery --features serde`. **Advance** (or `A`)
//! moves the clock to the next instant something is due; **Fire** then
//! fires what came due. **Clock** drops down the clock's rate: **stand
//! still**, **slower**, the rate, which a click lets you type, and
//! **faster**; at a rate above 0 the clock moves by itself and the
//! transitions come due as it passes their instants. **Advance** on a clock
//! that stands still while something due has not fired is refused, and the
//! status line says why. The net is not declared resettable, so Reset is
//! dim: run the example again to start over.

// The nets are the Rust runner's example's own file, unchanged; this example
// builds only `bakery`.
#[path = "../../petritype-rs/petritype-runner/examples/parcel_runner/nets.rs"]
#[allow(dead_code, unreachable_pub, unused_imports, clippy::all)]
#[rustfmt::skip]
mod nets;

use std::time::{Duration, UNIX_EPOCH};

use bevy::prelude::*;
use petritype::{Clock, Net};
use petritype_bevy::{Direction, Layout, LayoutRes, NetRes, PetritypePlugin};

/// `bakery` with its parameters at their defaults, on a simulated clock
/// standing still at 06:00 UTC on 2026-12-12.
fn build() -> Result<Net, Box<dyn std::error::Error + Send + Sync>> {
    let mut net = nets::bakery::bakery(serde_json::from_value(serde_json::json!({}))?)
        .map_err(|error| error.to_string())?;
    let six = UNIX_EPOCH + Duration::from_secs(1_797_055_200);
    net.set_clock(Clock::simulated(six))?;
    Ok(net)
}

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "petritype - bakery".to_string(),
                ..default()
            }),
            ..default()
        }))
        .add_plugins(PetritypePlugin)
        .insert_resource(LayoutRes(
            Layout::default().with_direction(Direction::LeftRight),
        ))
        .insert_resource(NetRes(build()?))
        .run();
    Ok(())
}
