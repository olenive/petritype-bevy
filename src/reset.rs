//! Reset: put the net back to its starting state by building it again.
//!
//! A [`Net`] cannot be cloned — its bodies are boxed closures — and the
//! seed tokens a run consumed are gone, so the only honest way back to the
//! start is to build a fresh net with the same code that built the first
//! one. That code is a [`NetFactory`]. And because only the author knows
//! whether building again really is a reset — a body may write files, call
//! a service or draw random numbers — Reset also needs the net to have been
//! declared resettable with `NetBuilder::resettable`. Without both, Reset
//! does nothing and its button says why.
//!
//! A remote net needs neither: Reset sends the protocol's `reset`, and the
//! net process rebuilds from its own factory with the same parameters
//! (`remote::drive::reset`). It is on whenever the connection is live.

use bevy::prelude::*;
use petritype::{BuildError, Net};

use crate::mirror::NetRes;
use crate::reader::NetView;
use crate::run::{Generation, RunMode, Stepper};
use crate::view::ViewIndex;

/// How to build the net from scratch, for Reset.
///
/// Insert one beside [`NetRes`], for a net declared resettable, to enable
/// the Reset button and the `R` key:
///
/// ```no_run
/// # use bevy::prelude::*;
/// # use petritype::{BuildError, Net, NetBuilder};
/// # use petritype_bevy::{NetFactory, NetRes, PetritypePlugin};
/// fn build() -> Result<Net, BuildError> {
///     let mut b = NetBuilder::new();
///     b.resettable(); // the author's promise that a rebuild is a reset
///     b.build()
/// }
///
/// # fn main() -> Result<(), BuildError> {
/// App::new()
///     .add_plugins((DefaultPlugins, PetritypePlugin))
///     .insert_resource(NetRes(build()?))
///     .insert_resource(NetFactory::new(build))
///     .run();
/// # Ok(())
/// # }
/// ```
#[derive(Resource)]
pub struct NetFactory(
    /// Builds a fresh net. Called once per reset.
    pub Box<dyn Fn() -> Result<Net, BuildError> + Send + Sync>,
);

impl NetFactory {
    /// A factory from any function that builds the net.
    pub fn new(build: impl Fn() -> Result<Net, BuildError> + Send + Sync + 'static) -> Self {
        Self(Box::new(build))
    }
}

impl std::fmt::Debug for NetFactory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // A closure has nothing to show.
        f.debug_struct("NetFactory").finish_non_exhaustive()
    }
}

/// Ask for the net to be rebuilt from its [`NetFactory`]: what the Reset
/// button and the `R` key send. Ignored unless there is a factory and the
/// net is resettable.
///
/// For a [`RemoteNet`](crate::RemoteNet), sends `reset` to the net
/// process instead, and is ignored unless the connection is live.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ResetNet;

/// Why Reset is off right now, as the Reset button's tooltip says it, or
/// `None` if it is on. A remote net is resettable whenever its connection
/// is live, and needs no factory.
pub(crate) fn reset_blocker(has_factory: bool, net: &NetView) -> Option<&'static str> {
    if net.remote().is_some() {
        if net.is_resettable() {
            None
        } else {
            Some("Reset waits for the connection to the net process to be live.")
        }
    } else if !net.is_resettable() {
        Some(
            "Reset is off. A deterministic reset may not be possible for an arbitrary \
             process. Mark the net resettable in its definition (NetBuilder::resettable) \
             to enable it.",
        )
    } else if !has_factory {
        Some("Reset needs a NetFactory resource holding the function that builds the net.")
    } else {
        None
    }
}

/// Replaces the net with a fresh build and forces the view to be rebuilt.
///
/// Everything tied to the old net goes with it: the mode drops to idle, the
/// stepper drops any firing it held, and the [`Generation`] moves on so that
/// bodies still running for the old net are discarded when they finish.
/// Clearing the view's epoch makes `build_view`, which runs next,
/// despawn every view entity — tweens, departing tokens, highlights and
/// flashes included — and lay the new net out from scratch. The layout is a
/// pure function of the topology, so an identical net lands in identical
/// places.
///
/// If the factory fails, the old net stays exactly as it was. Nothing
/// happens at all unless there is a factory and the current net was
/// declared resettable.
pub(crate) fn reset_net(
    mut requests: MessageReader<ResetNet>,
    factory: Option<Res<NetFactory>>,
    mut net: ResMut<NetRes>,
    mut mode: ResMut<RunMode>,
    mut stepper: ResMut<Stepper>,
    mut generation: ResMut<Generation>,
    mut index: ResMut<ViewIndex>,
) {
    if requests.read().count() == 0 {
        return;
    }
    let Some(factory) = factory else {
        return;
    };
    if reset_blocker(true, &NetView::of_local(&net.0)).is_some() {
        return;
    }
    *mode = RunMode::Idle;
    let fresh = match (factory.0)() {
        Ok(fresh) => fresh,
        Err(error) => {
            warn!("reset failed, keeping the current net: {error}");
            return;
        }
    };
    stepper.reset();
    generation.bump();
    net.0 = fresh;
    index.epoch = None;
}
