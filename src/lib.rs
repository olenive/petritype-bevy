//! A [Bevy](https://bevy.org) visualiser for [`petritype`] nets.
//!
//! A [`Net`](petritype::Net) goes in as a resource and comes out as entities:
//! one per place, transition, edge and token, laid out in ranks the way
//! Graphviz `dot` would. Systems launch firings when a [`RunMode`] asks for
//! them, run their bodies off the main thread, drain the event log and apply
//! the changes to those entities, and animate tokens travelling from place
//! to transition to place. The event log is what makes this cheap: a frame
//! costs O(changes), never O(state).
//!
//! ```no_run
//! use bevy::prelude::*;
//! use petritype::{NetBuilder, TakeEdge};
//! use petritype_bevy::{NetRes, PetritypePlugin};
//!
//! let mut b = NetBuilder::new();
//! let inbox = b.place::<u32>("Inbox");
//! let out = b.place::<u32>("Out");
//! b.seed(inbox, [1, 2, 3]);
//! b.transition("Double", (TakeEdge(inbox),), (out,), |n: u32| (n * 2,));
//! let net = b.build().expect("the net builds");
//!
//! App::new()
//!     .add_plugins((DefaultPlugins, PetritypePlugin))
//!     .insert_resource(NetRes(net))
//!     .run();
//! ```
//!
//! # Where things are
//!
//! - [`PetritypePlugin`] is the one to add. It is [`MirrorPlugin`] plus
//!   [`RenderPlugin`].
//! - [`MirrorPlugin`] is the half that needs no window: [`NetRes`], the
//!   [`Layout`], the run modes ([`RunMode`], [`Pace`], [`Executor`],
//!   [`Stepper`]), and the systems that keep [`ViewIndex`], [`PlaceView`],
//!   [`TransitionView`], [`TokenView`] and [`EdgeView`] equal to the net.
//!   It runs under `MinimalPlugins`, which is how it is tested.
//! - [`RenderPlugin`] is the half that draws: meshes, sprites, text, gizmo
//!   edges, a camera that frames the net, the control bar, the hover
//!   tooltip, and the keyboard. It includes [`ThemePlugin`].
//! - [`NetFactory`] rebuilds the net for Reset ([`ResetNet`]); a
//!   [`Generation`] keeps results of bodies from before a reset out of the
//!   new net.
//! - [`MirrorSystems`] names the mirror's four stages, for ordering your own
//!   systems against them.
//! - [`PetritypeEvent`] re-emits each drained [`petritype::Event`] as a Bevy
//!   message.
//!
//! # Not here yet
//!
//! Clicking, an inspector panel, panning and zooming. The view writes to the
//! net only through `launch` and `distribute`, and only when a [`RunMode`]
//! or [`Stepper::request_step`] asks it to.

#![warn(missing_docs, missing_debug_implementations, unreachable_pub)]
#![forbid(unsafe_code)]

mod controls;
mod layout;
mod mirror;
mod render;
mod reset;
mod run;
mod theme;
mod view;

use bevy::prelude::*;

pub use layout::{Direction, Layout, LayoutNode, Placement, TOKEN_CAPACITY};
pub use mirror::{MirrorPlugin, MirrorSystems, NetRes, PetritypeEvent};
pub use render::RenderPlugin;
pub use reset::{NetFactory, ResetNet};
pub use run::{Executor, Generation, Pace, RunMode, StepPhase, Stepper};
pub use theme::{Paint, Palette, Theme, ThemePlugin};
pub use view::{
    Departing, EdgeView, EdgeViewKind, FLASH_DURATION, Flash, PlaceFlash, PlaceState, PlaceView,
    TokenOverflow, TokenView, TransitionState, TransitionView, Tween, ViewIndex,
};

/// Mirror a net and draw it: [`MirrorPlugin`] and [`RenderPlugin`] together.
///
/// Add this after `DefaultPlugins`, and insert a [`NetRes`] before the app
/// runs.
#[derive(Debug, Default, Clone, Copy)]
pub struct PetritypePlugin;

impl Plugin for PetritypePlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((MirrorPlugin, RenderPlugin));
    }
}
