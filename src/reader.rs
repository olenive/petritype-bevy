//! How every system reads the net: [`NetReader`], the [`NetView`] it hands
//! out, and [`NetEvents`], the one write the mirror needs.
//!
//! The net a view shows is its *source*. Today the only source is a net in
//! process, inserted as [`NetRes`]; a net in another process, reached
//! through the shared protocol, is designed in `DESIGN.md` and comes next.
//! Systems ask their questions of a [`NetView`] and never of the source
//! itself, so they do not care which one is present. Anything only a net in
//! process can answer (a typed token, its JSON, the tie-break) goes through
//! [`NetView::local`], and is shown only when that answers.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use petritype::{
    EdgeInfo, EdgeKind, Event, Net, PlaceId, PlaceInfo, TokenId, TransitionId, TransitionInfo,
};

use crate::mirror::NetRes;

/// What a system that needs the net but finds no source says.
const NO_SOURCE: &str =
    "petritype-bevy has no net to show: insert a NetRes resource before the app runs";

/// Which net a set of ids belongs to.
///
/// Ids from one net mean nothing in another, so everything keyed by an id
/// (the view, the selection, the firing statistics, the fireable cache) is
/// thrown away when the epoch moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Epoch {
    /// A net in process: its id, and its topology counter.
    Local {
        /// The net's id, which a reset changes because it builds a new net.
        net: petritype::NetId,
        /// The net's `topology_counter`.
        topology: u64,
    },
    /// A net in another process: its protocol generation, and how many
    /// times the whole state has been fetched again within it.
    Remote {
        /// The generation the net process reports, which a reload moves on.
        generation: u64,
        /// How many whole-state refetches there have been in this
        /// generation.
        sync: u64,
    },
}

/// One place, as every source can describe it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PlaceSummary {
    /// The place.
    pub id: PlaceId,
    /// Its name, unique within the net.
    pub name: String,
    /// The type of the tokens it holds, as the source spells it.
    pub type_name: String,
    /// How many tokens it holds right now.
    pub count: usize,
    /// Whether its tokens have a JSON form.
    pub serializable: bool,
}

/// One transition, as every source can describe it.
///
/// `detachable` and `params` are `None` where the source does not know them
/// (a Python net); `detail` holds a remote runtime's free key and value
/// rows, and is empty for a net in process.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TransitionSummary {
    /// The transition.
    pub id: TransitionId,
    /// Its name, unique within the net.
    pub name: String,
    /// Whether its switch is on.
    pub enabled: bool,
    /// Whether its body is running.
    pub in_flight: bool,
    /// Whether it may run off the net, if the source says.
    pub detachable: Option<bool>,
    /// Its input places, in declaration order, with how it reads each one.
    pub inputs: Vec<(PlaceId, EdgeKind)>,
    /// Its output places, in declaration order.
    pub outputs: Vec<PlaceId>,
    /// The types of the parameters it reads, if the source says.
    pub params: Option<Vec<String>>,
    /// Free key and value rows the source attaches, shown as they are.
    pub detail: Vec<(String, String)>,
}

/// Where a [`NetView`] reads from.
#[derive(Debug, Clone, Copy)]
enum Source<'a> {
    /// A net in process.
    Local(&'a Net),
}

/// A borrowed, read-only view of whichever source is present.
///
/// Every question a system asks of the net is a method here, answered once
/// per source. Get one from [`NetReader::view`] or [`NetEvents::view`].
#[derive(Debug, Clone, Copy)]
pub struct NetView<'a> {
    source: Source<'a>,
}

impl<'a> NetView<'a> {
    /// A view of a net in process.
    pub(crate) fn of_local(net: &'a Net) -> Self {
        Self {
            source: Source::Local(net),
        }
    }

    /// Which net the ids this view hands out belong to.
    pub fn epoch(&self) -> Epoch {
        match self.source {
            Source::Local(net) => Epoch::Local {
                net: net.id(),
                topology: net.topology_counter(),
            },
        }
    }

    /// A number that moves whenever the marking or a switch does: the
    /// net's `state_counter` for a net in process.
    pub fn version(&self) -> u64 {
        match self.source {
            Source::Local(net) => net.state_counter(),
        }
    }

    /// How many firings have completed.
    pub fn fired_count(&self) -> u64 {
        match self.source {
            Source::Local(net) => net.fired_count(),
        }
    }

    /// How many transitions have a body running.
    pub fn in_flight_count(&self) -> usize {
        match self.source {
            Source::Local(net) => net.in_flight().len(),
        }
    }

    /// Every place, in declaration order.
    pub fn places(&self) -> Vec<PlaceSummary> {
        match self.source {
            Source::Local(net) => net
                .places()
                .map(|(id, info)| place_summary(id, info))
                .collect(),
        }
    }

    /// One place, or `None` if the net has no such place.
    pub fn place(&self, id: PlaceId) -> Option<PlaceSummary> {
        match self.source {
            Source::Local(net) => net
                .places()
                .find(|(p, _)| *p == id)
                .map(|(id, info)| place_summary(id, info)),
        }
    }

    /// Every transition, in declaration order.
    pub fn transitions(&self) -> Vec<TransitionSummary> {
        match self.source {
            Source::Local(net) => net
                .transitions()
                .map(|(id, info)| transition_summary(id, info))
                .collect(),
        }
    }

    /// One transition, or `None` if the net has no such transition.
    pub fn transition(&self, id: TransitionId) -> Option<TransitionSummary> {
        match self.source {
            Source::Local(net) => net
                .transitions()
                .find(|(t, _)| *t == id)
                .map(|(id, info)| transition_summary(id, info)),
        }
    }

    /// Every edge, transition by transition in declaration order, each
    /// one's inputs and then its outputs.
    pub fn edges(&self) -> Vec<EdgeInfo> {
        match self.source {
            Source::Local(net) => net.edges().collect(),
        }
    }

    /// How many tokens `place` holds.
    pub fn count(&self, place: PlaceId) -> usize {
        match self.source {
            Source::Local(net) => net.count(place),
        }
    }

    /// The tokens in `place`, oldest first.
    pub fn tokens(&self, place: PlaceId) -> Vec<TokenId> {
        match self.source {
            Source::Local(net) => net.tokens(place).map(|(token, _)| token).collect(),
        }
    }

    /// A token rendered for display, or `None` if it is not in `place`.
    pub fn label(&self, place: PlaceId, token: TokenId) -> Option<String> {
        match self.source {
            Source::Local(net) => net.label(place, token),
        }
    }

    /// Whether the transition's switch is on.
    pub fn is_enabled(&self, transition: TransitionId) -> bool {
        match self.source {
            Source::Local(net) => net.is_enabled(transition),
        }
    }

    /// Whether the transition's body is running.
    pub fn is_in_flight(&self, transition: TransitionId) -> bool {
        match self.source {
            Source::Local(net) => net.is_in_flight(transition),
        }
    }

    /// The transitions that could fire right now.
    pub fn fireable(&self) -> Vec<TransitionId> {
        match self.source {
            Source::Local(net) => net.fireable(),
        }
    }

    /// The transition's priority right now, or `None` if the source does
    /// not know it or the net has no such transition.
    pub fn priority_of(&self, transition: TransitionId) -> Option<f64> {
        match self.source {
            Source::Local(net) => net
                .transitions()
                .any(|(t, _)| t == transition)
                .then(|| net.priority_of(transition)),
        }
    }

    /// Whether Reset may rebuild the net: for a net in process, whether it
    /// was declared resettable.
    pub fn is_resettable(&self) -> bool {
        match self.source {
            Source::Local(net) => net.is_resettable(),
        }
    }

    /// The net itself, if it is in process. Anything only such a net can
    /// answer (`token::<T>`, `json`, `tie_break`) goes through here.
    pub fn local(&self) -> Option<&'a Net> {
        match self.source {
            Source::Local(net) => Some(net),
        }
    }
}

/// A place as a [`PlaceSummary`].
fn place_summary(id: PlaceId, info: PlaceInfo<'_>) -> PlaceSummary {
    PlaceSummary {
        id,
        name: info.name.to_string(),
        type_name: info.type_name.to_string(),
        count: info.count,
        serializable: info.serializable,
    }
}

/// A transition of a net in process as a [`TransitionSummary`].
fn transition_summary(id: TransitionId, info: TransitionInfo<'_>) -> TransitionSummary {
    TransitionSummary {
        id,
        name: info.name.to_string(),
        enabled: info.enabled,
        in_flight: info.in_flight,
        detachable: Some(info.detachable),
        inputs: info.inputs.to_vec(),
        outputs: info.outputs.to_vec(),
        params: Some(info.params.iter().map(|p| p.to_string()).collect()),
        detail: Vec::new(),
    }
}

/// The net, read-only, from whichever source is present: what every system
/// that only looks at the net takes.
///
/// It holds the source resources as options and does not write to any of
/// them, so any number of systems holding one can run side by side. The one
/// system that must also write, the mirror draining the event log, takes
/// [`NetEvents`] instead: a system cannot hold a resource both shared and
/// exclusively.
#[derive(SystemParam, Debug)]
pub struct NetReader<'w> {
    local: Option<Res<'w, NetRes>>,
}

impl NetReader<'_> {
    /// A view of the source.
    ///
    /// # Panics
    ///
    /// If there is no source: no [`NetRes`] has been inserted.
    pub fn view(&self) -> NetView<'_> {
        let net = self.local.as_ref().expect(NO_SOURCE);
        NetView::of_local(&net.0)
    }
}

/// The source's event log, for the mirror to drain, and a view of the
/// source beside it.
///
/// Draining is the one write the mirror makes, so this holds the source
/// resources exclusively; that is why it carries its own
/// [`view`](NetEvents::view) rather than sitting beside a [`NetReader`] in
/// the same system.
#[derive(SystemParam, Debug)]
pub struct NetEvents<'w> {
    local: Option<ResMut<'w, NetRes>>,
}

impl NetEvents<'_> {
    /// Every event the source has logged since the last drain, oldest
    /// first.
    ///
    /// # Panics
    ///
    /// If there is no source: no [`NetRes`] has been inserted.
    pub fn drain(&mut self) -> Vec<Event> {
        let net = self.local.as_mut().expect(NO_SOURCE);
        net.0.drain_events().collect()
    }

    /// A view of the source.
    ///
    /// # Panics
    ///
    /// If there is no source: no [`NetRes`] has been inserted.
    pub fn view(&self) -> NetView<'_> {
        let net = self.local.as_ref().expect(NO_SOURCE);
        NetView::of_local(&net.0)
    }
}
