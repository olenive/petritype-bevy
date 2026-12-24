//! Reset: put the net back to its starting state by building it again.
//!
//! A [`Net`] cannot be cloned — its transition functions are boxed closures
//! — and the seed tokens a run consumed are gone, so the only honest way
//! back to the start is to build a fresh net with the same code that built
//! the first one. That code is a [`NetFactory`]. And because only the
//! author knows whether building again really is a reset — a transition
//! function may write files, call a service or draw random numbers — Reset
//! also needs the net to have been declared resettable with
//! `NetBuilder::resettable`. Without both, Reset does nothing and its
//! button says why.
//!
//! A remote net needs neither: Reset sends the protocol's `reset`, and the
//! net process rebuilds from its own factory with the same parameters
//! (`remote::drive::reset`). It is on whenever the connection is live.

use bevy::prelude::*;
use petritype::Net;

use crate::mirror::NetRes;
use crate::reader::NetView;
use crate::run::{Generation, Launches, RunMode, Stepper, without_panic};
use crate::view::ViewIndex;
use crate::viewer_log::ViewerLog;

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
///
/// The build may fail with any error that can be boxed: a
/// [`BuildError`](petritype::BuildError), or one of the author's own, such
/// as a template's. A reset whose build fails keeps the current net and
/// logs the error's message.
#[derive(Resource)]
pub struct NetFactory(
    /// Builds a fresh net. Called once per reset.
    pub Box<dyn Fn() -> Result<Net, BoxedError> + Send + Sync>,
);

/// An error of any kind that can cross a thread, as a [`NetFactory`]
/// holds its build's.
type BoxedError = Box<dyn std::error::Error + Send + Sync>;

impl NetFactory {
    /// A factory from any function that builds the net, whatever error it
    /// fails with.
    pub fn new<E: Into<BoxedError>>(
        build: impl Fn() -> Result<Net, E> + Send + Sync + 'static,
    ) -> Self {
        Self(Box::new(move || build().map_err(Into::into)))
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
/// stepper forgets the firings it followed, and the [`Generation`] moves
/// on, counting the firings the old net had in flight. The old net cancels
/// them, as a runner does at a reset ([`Net::cancel_in_flight`]): an async
/// function is stopped, and one on a thread runs on, its result going
/// nowhere. The new net keeps its record of events for the mirror
/// ([`Net::record_events`]), and two things go on in it, as at a runner's
/// reset: its firing ids follow the old net's
/// ([`Net::continue_firing_ids`]), and a function the old net abandoned
/// that has not returned keeps the new one from launching until it returns
/// ([`Net::continue_abandoned`]). The new net is given a spawner next
/// where its factory gave it none
/// ([`give_spawner`](crate::run::give_spawner)).
/// Clearing the view's epoch makes `build_view`, which runs next,
/// despawn every view entity — tweens, departing tokens, highlights and
/// flashes included — and lay the new net out from scratch. The layout is a
/// pure function of the topology, so an identical net lands in identical
/// places.
///
/// If the factory fails, the old net stays exactly as it was. Nothing
/// happens at all unless there is a factory and the current net was
/// declared resettable.
#[allow(clippy::too_many_arguments)]
pub(crate) fn reset_net(
    mut requests: MessageReader<ResetNet>,
    factory: Option<Res<NetFactory>>,
    mut net: ResMut<NetRes>,
    mut mode: ResMut<RunMode>,
    mut stepper: ResMut<Stepper>,
    (mut generation, mut launches): (ResMut<Generation>, ResMut<Launches>),
    mut index: ResMut<ViewIndex>,
    mut log: ResMut<ViewerLog>,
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
    let mut fresh = match (factory.0)() {
        Ok(fresh) => fresh,
        Err(error) => {
            let why = format!("reset failed, keeping the current net: {error}");
            warn!("{why}");
            log.warn(why);
            return;
        }
    };
    // A new net keeps no record until asked.
    fresh.record_events(true);
    // What the old net has in flight goes with it, whether its function has
    // returned or not.
    generation.discard(net.0.firings_in_flight().len());
    // Its async functions stop; what the old net logs here goes with it. A
    // key that fails as what had returned lands first, or a panic of the
    // net's own code, leaves the rest of the cancel done and does not stop
    // the viewer.
    let met = match without_panic(|| Ok(net.0.cancel_in_flight())) {
        Ok(Ok(_)) => None,
        Ok(Err(error)) => Some(crate::said::refusal(&net.0, &net.0, &error)),
        Err(payload) => Some(crate::said::landing_panicked(payload.as_ref())),
    };
    if let Some(met) = met {
        warn!("reset: {met}");
        log.warn(format!("reset: {met}"));
    }
    fresh.continue_firing_ids(&net.0);
    fresh.continue_abandoned(&net.0);
    stepper.reset();
    launches.clear();
    generation.bump();
    net.0 = fresh;
    index.epoch = None;
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    use bevy::ecs::system::RunSystemOnce;
    use bevy::log::{tracing, tracing_subscriber};
    use petritype::NetBuilder;

    use super::*;

    /// A build's own error, not a `BuildError`: what a net built from a
    /// template or a file may fail with.
    #[derive(Debug)]
    struct NoSuchTemplate;

    impl std::fmt::Display for NoSuchTemplate {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("no template named Level")
        }
    }

    impl std::error::Error for NoSuchTemplate {}

    /// What the log is sent to: every line, kept.
    #[derive(Clone, Default)]
    struct Logged(Arc<Mutex<Vec<u8>>>);

    impl Write for Logged {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("the log").extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_build_failing_with_an_error_of_its_own_keeps_the_net_and_logs_why() {
        let mut b = NetBuilder::new();
        b.resettable();
        let start = b.place::<u32>("Start");
        b.seed(start, [7]);
        let mut world = World::new();
        world.insert_resource(NetRes(b.build().expect("the net builds")));
        world.insert_resource(NetFactory::new(|| Err::<Net, _>(NoSuchTemplate)));
        world.insert_resource(RunMode::RepeatFire);
        world.init_resource::<Stepper>();
        world.init_resource::<Generation>();
        world.init_resource::<Launches>();
        world.init_resource::<ViewIndex>();
        world.init_resource::<ViewerLog>();
        world.init_resource::<Messages<ResetNet>>();
        world.write_message(ResetNet);

        let logged = Logged::default();
        let writer = logged.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            world.run_system_once(reset_net).expect("the system runs");
        });

        let log = String::from_utf8(logged.0.lock().expect("the log").clone()).expect("text");
        assert!(
            log.contains("reset failed, keeping the current net: no template named Level"),
            "{log}"
        );
        world.init_resource::<crate::viewer_log::LogSettings>();
        world
            .run_system_once(crate::viewer_log::keep_lines)
            .expect("the system runs");
        let kept = world.resource::<ViewerLog>().lines().next();
        assert_eq!(
            kept.map(|line| line.text()),
            Some("reset failed, keeping the current net: no template named Level"),
            "in the viewer's log too"
        );
        let net = &world.resource::<NetRes>().0;
        assert_eq!(net.count(net.place_named("Start").expect("Start")), 1);
        assert_eq!(world.resource::<Generation>().current(), 0);
        assert_eq!(*world.resource::<RunMode>(), RunMode::Idle);
    }
}
