//! A small world of two levels, on screen, in process: each level a subnet
//! place built from one definition, heroes entering through one port and
//! leaving through another.
//!
//! The net is the one of `petritype/examples/levels.rs` in the sibling
//! checkout, the conformance net `levels`, built here again: that example
//! keeps its net in functions of its own beside its `main`, which a module
//! included by path could not reach. `Level 1` and `Level 2` are subnet
//! places of the world, each holding a net built by `level`: `Lobby -Fight->
//! Arena -Win-> Exit Hall`, whose `Lobby` and `Exit Hall` are its ports and
//! whose `Arena` the world cannot reach. Heroes at the `Door` `Enter` the
//! lobby of level 1, `Climb` from its exit hall into the lobby of level 2,
//! and `Leave` its exit hall for `Outside`. Under the default stepping rule,
//! inner first, a level moves its heroes until it is at rest before the
//! world fires again.
//!
//! `cargo run --example levels`. It starts idle, Ada and Bram at the door.
//! Each level is drawn closed: a rounded box titled with its name, the count
//! of heroes inside under the title, and a small circle for each port with
//! the port's count beside it, where the world's arrows end.
//!
//! - **Step** (or `Right`) fires one transition somewhere in the world; a
//!   firing inside a level flashes its box. **Repeat Step** (or `Space`)
//!   keeps going until every hero is outside.
//! - A click on a box selects the level, and the inspector shows its
//!   stepping rule, its ports and the count inside; a click on a port's
//!   circle selects the port, and the inspector lists its heroes.
//! - With a level selected, `Enter`, a double-click or **Descend** shows the
//!   level's own net on the canvas, its ports drawn with a second ring, and
//!   `Backspace` goes back up; **Window** opens it in a window of its own,
//!   and **Panel** (or `P`) shows it in the side panel beside the world. A
//!   hero the world puts into a lobby shows in the opened level at once.
//! - **Reset** (or `R`) builds the world again from `build`.

use bevy::prelude::*;
use petritype::{BuildError, Net, NetBuilder, TakeEdge};
use petritype_bevy::{NetFactory, NetRes, PetritypePlugin};

/// A hero, and how many levels it has cleared.
#[derive(Debug, Clone, PartialEq)]
struct Hero {
    name: String,
    cleared: u32,
}

/// A level: `Lobby -Fight-> Arena -Win-> Exit Hall`. The lobby and the exit
/// hall are its ports; the arena is its own.
fn level() -> Result<Net, BuildError> {
    let mut b = NetBuilder::new();
    let lobby = b.place::<Hero>("Lobby");
    let arena = b.place::<Hero>("Arena");
    let exit = b.place::<Hero>("Exit Hall");
    b.port(lobby);
    b.port(exit);
    b.transition("Fight", (TakeEdge(lobby),), (arena,), |hero: Hero| (hero,));
    b.transition("Win", (TakeEdge(arena),), (exit,), |mut hero: Hero| {
        hero.cleared += 1;
        (hero,)
    });
    b.build()
}

/// The world: heroes at the `Door` enter `Level 1` by its lobby, climb from
/// its exit hall into the lobby of `Level 2`, and leave its exit hall for
/// `Outside`. Both levels are built by `level`, so their ports have the
/// same names, told apart by their subnet places.
fn build() -> Result<Net, BuildError> {
    let mut b = NetBuilder::new();
    // Building it again gives back exactly this starting state.
    b.resettable();
    let door = b.place::<Hero>("Door");
    let outside = b.place::<Hero>("Outside");
    let level_1 = b.subnet_place("Level 1", level()?);
    let level_2 = b.subnet_place("Level 2", level()?);
    let lobby_1 = b.port_of::<Hero>(level_1, "Lobby");
    let exit_1 = b.port_of::<Hero>(level_1, "Exit Hall");
    let lobby_2 = b.port_of::<Hero>(level_2, "Lobby");
    let exit_2 = b.port_of::<Hero>(level_2, "Exit Hall");
    b.seed(
        door,
        ["Ada", "Bram"].map(|name| Hero {
            name: name.to_owned(),
            cleared: 0,
        }),
    );
    b.transition("Enter", (TakeEdge(door),), (lobby_1,), |hero: Hero| (hero,));
    b.transition("Climb", (TakeEdge(exit_1),), (lobby_2,), |hero: Hero| {
        (hero,)
    });
    b.transition("Leave", (TakeEdge(exit_2),), (outside,), |hero: Hero| {
        (hero,)
    });
    b.build()
}

fn main() -> Result<(), BuildError> {
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "petritype - levels".to_string(),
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
