//! How every system reads the net: [`NetReader`], the [`NetView`] it hands
//! out, and [`NetEvents`], the one write the mirror needs.
//!
//! The net a view shows is its *source*: a net in process, inserted as
//! [`NetRes`], or a net in another process reached through the shared
//! protocol, inserted as [`RemoteNet`]. Exactly one of them must be present.
//! Systems ask their questions of a [`NetView`] and never of the source
//! itself, so they do not care which one is present. Anything only a net in
//! process can answer (a typed token, its JSON) goes through
//! [`NetView::local`], and is shown only when that answers; what only a
//! remote net can say goes through [`NetView::remote`].

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use petritype::control::{Action, ControlKind, Node, Pressed, Value};
use petritype::style::{PlaceStyle, Rgb};
use petritype::{
    ArcInfo, ArcKey, ArcKind, Command, Comparison, Count, Counts, Does, Event, FailureKind, Filter,
    FiringId, GuardInfo, Holder, InputToken, KeyKind, KeyRefused, KeyValue, Keys, Launch, Net,
    NetError, NetId, NotEnabledReason, Operand, OutputCount, PlaceId, PlaceInfo, PlacedToken,
    PressError, PriorityInfo, Query, Reach, Removal, SelectionFailed, SelectionFault, Stepping,
    TokenId, TransitionId, TransitionInfo, TransitionStatus,
};
use petritype_layout::{LayoutPlace, LayoutTransition, PlaceKind};
use serde_json::json;

use crate::clock::LaunchTime;
use crate::local_views::LocalViews;
use crate::marked::Marked;
use crate::mirror::NetRes;
use crate::remote::{Followed, InnerViewId, Outcome, PathStep, RemoteNet, TokenValue, WireHolder};
use crate::run::{Executor, Launches, without_panic};
use crate::view::{InputArc, InputDoes};
use crate::waiting::{NetWaits, Outranker};

/// What a system that needs the net but finds no source says.
const NO_SOURCE: &str = "petritype-bevy has no net to show: insert a NetRes or a RemoteNet \
     resource before the app runs";

/// What a system that finds both sources says.
const BOTH_SOURCES: &str = "petritype-bevy has two nets to show: insert a NetRes or a RemoteNet \
     resource, not both";

/// Which net a set of ids belongs to.
///
/// Ids from one net mean nothing in another, so everything keyed by an id
/// (the view, the selection, the firing statistics, the enabled cache) is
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
    /// Whether its tokens may hold nets of their own (DESIGN §3.5).
    pub nested: bool,
    /// How deep stepping fires the nets it holds beside the net around
    /// them (inner first, take turns, outer first or passive), for a place
    /// that holds nets: a nested place, or a subnet place of a net in
    /// process. `None` for a place that holds none, and for a remote place
    /// whose rule this viewer cannot read.
    pub stepping: Option<Stepping>,
    /// The keys it derives from its tokens, in declaration order, each with
    /// its kind and whether a token may lack it; empty for a place that
    /// declares none (DESIGN §3.6).
    pub keys: Vec<KeySummary>,
    /// What kind of place it is, as the layout is told (DESIGN §3.12): an
    /// ordinary place, a subnet place, which holds a net of its own and no
    /// tokens, or the place this net has for a port of one of its subnet
    /// places, [`PlaceKind::Port`] naming that subnet place. A port's
    /// [`name`](PlaceSummary::name) is the port's own, unique only among
    /// its subnet place's ports.
    pub kind: PlaceKind,
    /// Whether this net's definition marks the place a port, for a net
    /// around it to reach it through a subnet place: the port seen from
    /// inside, which is drawn dotted ([`PlaceLine`](crate::PlaceLine)).
    pub port: bool,
    /// The name of the group the net's definition puts it in, or `None` for
    /// a place in no group (DESIGN §3.13). The place a net has for a port
    /// of one of its subnet places is in none: it is drawn in its subnet
    /// place's box, and goes where the box goes.
    pub group: Option<String>,
    /// The most tokens it may hold, as the net's definition declares it,
    /// or `None` for a place with no limit; a port's own, seen from either
    /// net.
    pub capacity: Option<u32>,
    /// The fewest tokens a token leaving it must leave behind, as the net's
    /// definition declares it: 0 unless declared.
    pub minimum: u32,
    /// For a place with a capacity, what it holds against it beside its
    /// tokens present; `None` for a place with no capacity.
    pub holding: Option<HoldingSummary>,
}

impl PlaceSummary {
    /// The place as the layout takes it: its id, its name, its kind and
    /// its group.
    pub fn layout_place(&self) -> LayoutPlace {
        let place = LayoutPlace::new(self.id, self.name.clone(), self.kind);
        match &self.group {
            Some(group) => place.in_group(group.clone()),
            None => place,
        }
    }

    /// Whether this is the place a net has for a port of one of its subnet
    /// places: its tokens are the subnet's, under the subnet's ids.
    pub fn is_window(&self) -> bool {
        matches!(self.kind, PlaceKind::Port(_))
    }
}

/// One key a place declares, as every source can describe it: a net in
/// process lists it in `PlaceInfo::keys`, a remote one in the topology's
/// `{name, kind, optional?}` (protocol §13.1).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct KeySummary {
    /// Its name, unique among the place's keys.
    pub name: String,
    /// What its values are: a string, a whole number, true or false, or a
    /// number with a fraction.
    pub kind: KeyKind,
    /// Whether a token may have no value for it; any other key always has
    /// one.
    pub optional: bool,
}

impl KeySummary {
    /// A key called `name` of `kind`, optional or not.
    pub fn new(name: impl Into<String>, kind: KeyKind, optional: bool) -> Self {
        KeySummary {
            name: name.into(),
            kind,
            optional,
        }
    }

    /// The key as a place's keys are listed: its name, then `(may be
    /// absent)` for one a token may lack.
    pub fn text(&self) -> String {
        if self.optional {
            format!("{} (may be absent)", self.name)
        } else {
            self.name.clone()
        }
    }
}

/// What a place with a capacity holds against it beside its tokens
/// present, as every source can describe it: the `out` and `coming` of
/// [`Net::holding`], or of a remote place's marking (protocol §5.3). The
/// place's count, `out` and `coming` together are what counts against its
/// capacity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub struct HoldingSummary {
    /// The tokens firings reserved or in flight took from the place, which
    /// keep their room until the firing lands or fails.
    pub out: u32,
    /// The room firings reserved or in flight hold in the place for the
    /// tokens they may produce there, beyond their tokens out of it.
    pub coming: u32,
}

impl HoldingSummary {
    /// `out` tokens out with firings, and room for `coming` reserved.
    pub fn new(out: u32, coming: u32) -> Self {
        HoldingSummary { out, coming }
    }
}

/// One entry of an input arc's reach, as every source can describe it
/// (protocol §5.1): a place of the nets the arc's tokens carry, by its name
/// there, what the transition function puts and removes there for each net
/// taken, and the input arc whose tokens it moves there. The core's
/// [`Reach`], resolved, or a remote arc's entry.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ReachSummary {
    /// The place, by its name in the nets the arc's tokens carry.
    pub place: String,
    /// How many tokens the transition function puts there, as the core's
    /// `Reach` resolves it; `None` for an entry that declares no number,
    /// which puts any number there where it states no removal and none
    /// where it states one.
    pub count: Option<OutputCount>,
    /// The input arc whose tokens the transition function moves there, or
    /// `None`.
    pub passes_on: Option<String>,
    /// How many tokens the transition function removes there; `None` for an
    /// entry that states no removal, which removes none.
    pub removes: Option<Removal>,
}

impl ReachSummary {
    /// An entry for `place`, with what the transition function puts there,
    /// the arc whose tokens it moves there and what it removes there.
    pub fn new(
        place: impl Into<String>,
        count: Option<OutputCount>,
        passes_on: Option<String>,
        removes: Option<Removal>,
    ) -> Self {
        ReachSummary {
            place: place.into(),
            count,
            passes_on,
            removes,
        }
    }

    /// The core's entry, as the library resolves it.
    pub fn of(reach: &Reach) -> Self {
        Self::new(
            reach.place.clone(),
            reach.count.clone(),
            reach.passes_on.clone(),
            reach.removes,
        )
    }
}

/// Which of a place's limits held a transition back, or held an arc of
/// every token to fewer tokens than its filter accepted, as every source
/// can describe it: the core's [`petritype::Limit`], or the wire's `limit`,
/// a word this version does not know kept as it came (protocol §5.2).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LimitSummary {
    /// The minimum of the place an arc takes from.
    Minimum,
    /// The room under a place's capacity.
    Room,
    /// A word this version does not know, as it came.
    Other(String),
}

impl LimitSummary {
    /// The core's limit.
    pub fn of(limit: petritype::Limit) -> Self {
        match limit {
            petritype::Limit::Minimum => LimitSummary::Minimum,
            petritype::Limit::Room => LimitSummary::Room,
            other => LimitSummary::Other(format!("{other:?}").to_lowercase()),
        }
    }

    /// The wire's word.
    pub fn from_wire(word: &str) -> Self {
        match word {
            "minimum" => LimitSummary::Minimum,
            "room" => LimitSummary::Room,
            other => LimitSummary::Other(other.to_string()),
        }
    }
}

/// The place a limit is told of, as every source can describe it (protocol
/// §5.2): one of the net's own, the place it has for a port of one of its
/// subnet places included, or one of a net a token carries, by that net's
/// nested id ([`InnerNet::nested_id`]) and the place's name there.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LimitPlace {
    /// A place of the net.
    Own(PlaceId),
    /// A place of a net a token carries.
    Carried {
        /// That net's nested id: the protocol's for a remote net, the
        /// inner `NetId` for a net in process.
        nested_id: String,
        /// The place's name in that net.
        name: String,
    },
}

impl LimitPlace {
    /// A place as the library names one: `place` of the net itself where
    /// `net` is `None`, and otherwise the place called `name` in the net
    /// `net`.
    fn of_local(place: PlaceId, net: Option<NetId>, name: &str) -> Self {
        match net {
            None => LimitPlace::Own(place),
            Some(net) => LimitPlace::Carried {
                nested_id: net.to_string(),
                name: name.to_string(),
            },
        }
    }
}

/// Why a transition that has the tokens for a firing is not enabled, when
/// a place's limit alone keeps it so, as every source can describe it: the
/// limit-held reasons of [`Net::why_held_back`], or a remote transition's
/// `held_back` (protocol §5.2). No numbers: the places and their holdings
/// hold them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct HeldBackSummary {
    /// Which limit.
    pub limit: LimitSummary,
    /// The transition's arc whose limit it is: the input arc for a
    /// minimum, the output arc for room, the input arc that reaches for
    /// room in a net its token carries.
    pub arc: String,
    /// The place whose limit it is.
    pub place: LimitPlace,
}

impl HeldBackSummary {
    /// Held back by `limit` at `place`, through the arc `arc`.
    pub fn new(limit: LimitSummary, arc: impl Into<String>, place: LimitPlace) -> Self {
        HeldBackSummary {
            limit,
            arc: arc.into(),
            place,
        }
    }

    /// The core's reason, where a place's limit is what it names; `None`
    /// for any other reason.
    pub(crate) fn of_reason(reason: &NotEnabledReason) -> Option<Self> {
        Some(match reason {
            NotEnabledReason::KeepsMinimum { arc, place, .. } => {
                Self::new(LimitSummary::Minimum, arc.clone(), LimitPlace::Own(*place))
            }
            NotEnabledReason::NoRoom { arc, place, .. } => {
                Self::new(LimitSummary::Room, arc.clone(), LimitPlace::Own(*place))
            }
            NotEnabledReason::NoRoomInCarriedNet { arc, net, name, .. } => Self::new(
                LimitSummary::Room,
                arc.clone(),
                LimitPlace::Carried {
                    nested_id: net.to_string(),
                    name: name.clone(),
                },
            ),
            _ => return None,
        })
    }
}

/// The room a firing reserved or in flight holds in one place for the
/// tokens it may produce there, beyond its tokens out of it, as every
/// source can describe it: the core's [`petritype::RoomReserved`], or an
/// entry of a remote firing's `room_reserved` (protocol §5.2).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct RoomReservedSummary {
    /// The place.
    pub place: LimitPlace,
    /// The room.
    pub room: u32,
}

impl RoomReservedSummary {
    /// `room` reserved at `place`.
    pub fn new(place: LimitPlace, room: u32) -> Self {
        RoomReservedSummary { place, room }
    }

    /// The core's entry.
    pub fn of(room: &petritype::RoomReserved) -> Self {
        Self::new(
            LimitPlace::of_local(room.place, room.net, &room.name),
            room.room,
        )
    }
}

/// An arc of every token that took fewer tokens than its filter accepted,
/// held to them by a place's limit, as every source can describe it: the
/// core's [`petritype::LeftBehind`], or an entry of a remote firing's
/// `left_behind` (protocol §5.2).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct LeftBehindSummary {
    /// The input arc.
    pub arc: String,
    /// How many tokens its filter accepted that it left in its place.
    pub left: u32,
    /// The place whose limit it was: the arc's own for a minimum, the
    /// place it feeds for room.
    pub place: LimitPlace,
    /// Which limit.
    pub limit: LimitSummary,
}

impl LeftBehindSummary {
    /// The arc `arc` left `left` tokens, by `limit` at `place`.
    pub fn new(arc: impl Into<String>, left: u32, place: LimitPlace, limit: LimitSummary) -> Self {
        LeftBehindSummary {
            arc: arc.into(),
            left,
            place,
            limit,
        }
    }

    /// The core's entry.
    pub fn of(left: &petritype::LeftBehind) -> Self {
        Self::new(
            left.arc.clone(),
            left.left,
            LimitPlace::of_local(left.place, left.net, &left.name),
            LimitSummary::of(left.limit),
        )
    }
}

/// What a firing reserved or in flight holds against places' limits, as
/// every source can describe it ([`NetView::firing_limits`]); both lists
/// are empty for most firings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FiringLimits {
    /// The room it reserved, in the order the source lists it (protocol
    /// §5.2).
    pub room_reserved: Vec<RoomReservedSummary>,
    /// What its arcs of every token left behind, in the order of its input
    /// arcs.
    pub left_behind: Vec<LeftBehindSummary>,
}

impl FiringLimits {
    /// The core's lists for one firing.
    pub(crate) fn of_local(
        room_reserved: &[petritype::RoomReserved],
        left_behind: &[petritype::LeftBehind],
    ) -> Self {
        FiringLimits {
            room_reserved: room_reserved.iter().map(RoomReservedSummary::of).collect(),
            left_behind: left_behind.iter().map(LeftBehindSummary::of).collect(),
        }
    }
}

/// What the subnet of one subnet place did, as the net around it sees it
/// (DESIGN §3.12): whether a transition fired in there, at whatever depth,
/// and the places this net has for its ports that the subnet's event took
/// a token from or put one into. What flashes the box and lights its ports,
/// and lights the thumbnail's cell. A net in process says it with
/// `Event::Subnet`, from which the view reads the same; a remote net with
/// the subnet's `nested` notifications, of which the mirror keeps this.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SubnetActivity {
    /// The subnet place.
    pub(crate) place: PlaceId,
    /// Whether a transition fired inside.
    pub(crate) fired: bool,
    /// The ports a token left, by the places this net has for them.
    pub(crate) taken: Vec<PlaceId>,
    /// The ports a token came into.
    pub(crate) put: Vec<PlaceId>,
}

/// One net a token holds, as every source can describe it (DESIGN §3.5).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct InnerNet {
    /// Its name within the token: `""` for a token that is itself a net.
    pub name: String,
    /// Its stable id, the same while the token moves: the protocol's
    /// nested id for a remote net, the inner `NetId` for a net in process.
    pub nested_id: String,
    /// Its path as the source last gave it, one step per level from the
    /// loaded net down (protocol §12.1), or `None` for a net in process,
    /// which has no paths.
    pub path: Option<Vec<PathStep>>,
    /// The template that built it, if the source knows one. For a net in
    /// process, only with this crate's `serde` feature.
    pub template: Option<String>,
    /// How many tokens it holds, over all its places.
    pub count: usize,
}

/// One control a net declares (DESIGN §3.11): a widget the legend draws,
/// the node it acts on, and what kind of thing a press does, as every
/// source can describe it. The kinds, actions and values are the core's
/// own ([`petritype::control`]): a net in process hands them over as they
/// are, and a remote net's strings are read as them, a control of a kind or
/// an action this viewer does not know dropped with a warning.
///
/// The viewer never executes a control: [`NetEvents::press`] asks the net
/// to, by name, with the value its widget gave.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ControlInfo {
    /// Unique within the net: what a press names.
    pub name: String,
    /// What the legend shows.
    pub label: String,
    /// The widget, and so the value a press carries.
    pub kind: ControlKind,
    /// The place or transition it acts on, if it names one the net has.
    pub node: Option<Node>,
    /// What kind of thing a press does, for the legend's lighting only.
    pub action: Option<Action>,
    /// The widget's value before anyone touches it, for the kinds that have
    /// one: a toggle's state, a slider's number, a select's option.
    pub initial: Option<Value>,
}

impl ControlInfo {
    /// A control of a net in process, as the net declares it.
    fn of(control: &petritype::control::Control) -> Self {
        Self {
            name: control.name().to_string(),
            label: control.label().to_string(),
            kind: control.kind().clone(),
            node: control.node(),
            action: control.action(),
            initial: control.initial().cloned(),
        }
    }

    /// The controls a net in process declares, in declaration order.
    pub(crate) fn of_net(net: &Net) -> Vec<Self> {
        net.controls().iter().map(Self::of).collect()
    }
}

/// What a press came to, by the protocol's answer (§6.6): the control
/// applied something, chose to do nothing, or the press was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PressStatus {
    /// The control applied something; its effects are in the log.
    Pressed,
    /// The control chose to do nothing, and the answer says why.
    Nothing,
    /// The press was answered with an error, by the protocol's code:
    /// `unknown_control`, `invalid_params`, or for a control
    /// that fires, launches or cancels, the code of the reason its
    /// transition could not (`not_enabled`, `outranked`, `not_reserved`,
    /// `waiting_for_thread` and the others of protocol §3), the same for a
    /// net in process: refused, nothing done. Under `key_failed` what the
    /// press did stands, and under `net_function_failed` and `internal` it
    /// may; the net's own lines tell it.
    Error(String),
}

/// The answer to one press of a control ([`NetEvents::press`]): which
/// control, how it went, and why, for `nothing` and for an error.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PressAnswer {
    /// The control pressed.
    pub control: String,
    /// How it went.
    pub status: PressStatus,
    /// Why nothing was done, or the error's message; for a press of a net
    /// in process answered `pressed`, why the net refused to wait for its
    /// firing under [`Executor::Blocking`], if it did.
    pub reason: Option<String>,
    /// The line the refusal's line shows in place of `reason`, composed from
    /// the error's fields: a net in process's refusal of why the control's
    /// transition cannot launch now
    /// ([`refusal_line`](crate::marked::refusal_line)), or from either source
    /// a key that failed ([`error_line`](crate::marked::error_line)).
    pub(crate) line: Option<Marked>,
    /// `reason` with every reason in it, for the viewer's log, where it
    /// counts some.
    pub(crate) full: Option<String>,
}

impl PressAnswer {
    /// The answer a net in process gave: [`Net::press`]'s result, with
    /// its errors named by the protocol's codes, so that both sources
    /// answer alike. A control that fired or launched is answered at its
    /// launch, and one that cancelled with the reservation failed; one
    /// whose transition could not do it is refused with the reason, in the
    /// library's words as the protocol runner sends them
    /// ([`press_refusal`](crate::said::press_refusal)), `net` the net
    /// pressed.
    pub(crate) fn of_local(net: &Net, control: &str, result: &Result<Pressed, PressError>) -> Self {
        let (status, reason) = match result {
            Ok(Pressed::Nothing(reason)) => (PressStatus::Nothing, Some(reason.clone())),
            Ok(_) => (PressStatus::Pressed, None),
            Err(error) => {
                let code = match error {
                    PressError::UnknownControl { .. } => "unknown_control",
                    PressError::WrongKind { .. } => "invalid_params",
                    PressError::Fire(error)
                    | PressError::Launch(error)
                    | PressError::Cancel(error)
                    | PressError::Switch(error) => net_code(error),
                    // A write refused as an `inject` of the token is: a
                    // token of another type does not decode, one a firing
                    // reads stays, and so does one whose net has a firing
                    // under way.
                    PressError::Write(NetError::TypeMismatch { .. }) => "invalid_token",
                    PressError::Write(NetError::BeingRead { .. }) => "tokens_being_read",
                    PressError::Write(NetError::InFlight { .. }) => "carrier_busy",
                    PressError::Write(error) => net_code(error),
                    // A parameter as `set_param` answers it.
                    PressError::SetParam(
                        NetError::NoSuchParam { .. } | NetError::ParamTypeMismatch { .. },
                    ) => "invalid_params",
                    PressError::SetParam(error) => net_code(error),
                    // The control's function refused in its own words.
                    _ => "internal",
                };
                let reason = crate::said::press_refusal(net, error);
                (PressStatus::Error(code.to_string()), Some(reason))
            }
        };
        let line = match result {
            Err(
                PressError::Fire(error)
                | PressError::Launch(error)
                | PressError::Cancel(error)
                | PressError::Switch(error),
            ) => crate::marked::refusal_line(net, net, error),
            _ => None,
        };
        let full = result
            .as_ref()
            .err()
            .and_then(|error| crate::said::press_refusal_in_full(net, error));
        Self {
            control: control.to_string(),
            status,
            reason,
            line,
            full,
        }
    }

    /// An answer the viewer gives itself, for a press it could not send.
    pub(crate) fn refused(control: &str, code: &str, reason: String) -> Self {
        Self {
            control: control.to_string(),
            status: PressStatus::Error(code.to_string()),
            reason: Some(reason),
            line: None,
            full: None,
        }
    }
}

/// A launch of a reservation the inspector asked for, answered with an
/// error ([`NetEvents::launch`]): refused by the net, as protocol §6.3
/// refuses `launch`, or by the viewer, which could not send it; or launched,
/// with something that failed after it
/// ([`may_stand`](crate::remote::wire::may_stand)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LaunchRefused {
    /// The protocol's code: `not_reserved`, one a `fire` is refused with,
    /// `unknown_net` for a net inside that is gone, or `internal`.
    pub(crate) code: String,
    /// Why, in the net's words.
    pub(crate) message: String,
    /// The line the refusal's line shows in place of `message`, composed from
    /// the error's fields: a net in process's refusal of why the transition
    /// cannot launch now ([`refusal_line`](crate::marked::refusal_line)), or
    /// from either source a key that failed
    /// ([`error_line`](crate::marked::error_line)).
    pub(crate) line: Option<Marked>,
    /// Where the net asked is, for one inside: its breadcrumb.
    pub(crate) within: Option<String>,
}

/// The protocol's code for a refusal of the net's (§3, §6.3, §6.6), as the
/// runners name it: a launch's, a move of the clock's, a write's and a
/// switch's; `internal` for an error that is no such refusal.
pub(crate) fn net_code(error: &NetError) -> &'static str {
    match error {
        NetError::NotReserved(_) => "not_reserved",
        NetError::LaunchValueNotFinite { .. } => "invalid_params",
        NetError::UnknownTransition { .. } => "unknown_transition",
        NetError::NoSuchPlace { .. } => "unknown_place",
        NetError::NoSuchToken { .. } => "unknown_token",
        NetError::NoSuchParam { .. } => "unsupported",
        NetError::EncapsulatedNet { .. } => "encapsulated_net",
        NetError::PlaceFull { .. } => "place_full",
        NetError::BelowMinimum { .. } => "below_minimum",
        // A token at rest, whose nets a change made: the change stands.
        NetError::KeyRefused { refused, .. } if refused.token.is_some() => "key_failed",
        NetError::KeyRefused { .. }
        | NetError::ReachWithoutMost { .. }
        | NetError::NetsShareName { .. } => "invalid_token",
        #[cfg(feature = "serde")]
        NetError::NoSuchPlaceName { .. } => "unknown_place",
        #[cfg(feature = "serde")]
        NetError::InvalidToken { .. } => "invalid_token",
        #[cfg(feature = "serde")]
        NetError::ParamNotSerializable { .. } => "invalid_params",
        NetError::FilterRefused(_) => "invalid_params",
        NetError::FunctionStillRunning(_) => "function_still_running",
        NetError::NetHeld(_) => "net_held",
        NetError::SubnetHeld { .. } => "held_by_firing",
        NetError::NotEnabled { .. } => "not_enabled",
        NetError::Outranked(_) => "outranked",
        NetError::TokensBeingRead { .. } => "tokens_being_read",
        NetError::CarrierBusy { .. } => "carrier_busy",
        NetError::WaitingForThread(_) => "waiting_for_thread",
        NetError::ThreadUnavailable(_) => "thread_unavailable",
        NetError::NoSpawner(_) => "no_spawner",
        NetError::WaitWouldBlock(_) => "wait_would_block",
        NetError::SelectionFailed(_) => "net_function_failed",
        NetError::NotDue(_) => "not_due",
        NetError::DueFirst(_) => "due_first",
        NetError::ClockNotSimulated => "clock_not_simulated",
        NetError::NothingDue
        | NetError::BeforeNow { .. }
        | NetError::PastLastInstant { .. }
        | NetError::InvalidClockRate { .. }
        | NetError::InvalidClockStart { .. } => "invalid_params",
        _ => "internal",
    }
}

/// A press's value as the protocol carries it (§6.6): absent for a button,
/// a boolean, a number (an integer when it is a whole one, which a runtime
/// that tells them apart reads as either), or a string.
pub(crate) fn value_json(value: &Value) -> Option<serde_json::Value> {
    match value {
        Value::Bool(flag) => Some(serde_json::Value::Bool(*flag)),
        Value::Number(number) => Some(
            if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
                json!(*number as i64)
            } else {
                json!(*number)
            },
        ),
        Value::Text(text) => Some(serde_json::Value::String(text.clone())),
        _ => None,
    }
}

/// What a firing reserved, in flight or between tries tells of time beside
/// its own instant, on the net's clock: when it was chosen, its reservation
/// or, for a transition that does not wait for its launch, its launch,
/// `None` where the source does not say; the due instant a firing of a
/// timed transition was chosen for; and its net-time deadline, `None` for a
/// firing whose cancel was asked, which never reaches it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct FiringTimes {
    pub(crate) chosen_at: Option<LaunchTime>,
    pub(crate) due_at: Option<LaunchTime>,
    pub(crate) deadline_at: Option<LaunchTime>,
}

/// A firing between tries (DESIGN §3.19): a try of its function failed and
/// the next is to come. It holds its tokens as a firing reserved does,
/// drawn where they stood.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BetweenTries {
    /// The firing's id.
    pub(crate) firing: FiringId,
    /// Its transition.
    pub(crate) transition: TransitionId,
    /// The tries made so far: 1 after the first failed.
    pub(crate) try_number: u32,
    /// When its next try is due, on the net's clock; `None` where its
    /// cancel was asked, since it launches none, or where the source wrote a
    /// time that does not read.
    pub(crate) next_try_at: Option<LaunchTime>,
}

/// How a firing that waits, its transition function not running, stands. In
/// this order the state of its transition is said by the first: one that
/// still waits before one whose cancel was asked, and of those alike one
/// reserved before one between tries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct FiringWaits {
    /// Whether its cancel was asked: it ends as cancelled, and is not
    /// launched, or tried, again.
    pub(crate) cancel_asked: bool,
    /// Whether it is between tries, rather than reserved.
    pub(crate) between_tries: bool,
}

impl BetweenTries {
    /// One of a net in process.
    fn of_local(each: &petritype::FiringBetweenTries) -> Self {
        BetweenTries {
            firing: each.firing,
            transition: each.transition,
            try_number: each.try_number,
            next_try_at: (!each.cancel_asked).then_some(each.next_try_at),
        }
    }
}

/// One transition, as every source can describe it.
///
/// `params` is `None` for a remote net, which says it only in its `detail`;
/// `detail` holds a remote runtime's free key and value rows, and is empty
/// for a net in process.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TransitionSummary {
    /// The transition.
    pub id: TransitionId,
    /// Its name, unique within the net.
    pub name: String,
    /// Whether its switch is on.
    pub switched_on: bool,
    /// Whether a firing of it is in flight, however many are.
    pub in_flight: bool,
    /// Its input places, in declaration order, its inhibitor arcs last,
    /// with what the arc on each declares.
    pub inputs: Vec<(PlaceId, InputArc)>,
    /// Its output places, in declaration order.
    pub outputs: Vec<PlaceId>,
    /// The types of the parameters it reads, if the source says.
    pub params: Option<Vec<String>>,
    /// Free key and value rows the source attaches, shown as they are.
    pub detail: Vec<(String, String)>,
    /// The name of the group the net's definition puts it in, or `None` for
    /// a transition in no group (DESIGN §3.13).
    pub group: Option<String>,
    /// Its guard, as declared; `None` for a transition without one.
    pub guard: Option<GuardSummary>,
    /// Its binding function, which says what a firing takes from each input
    /// arc it decides ([`ArcSummary::Input`]'s `chosen`); `None` for a
    /// transition without one.
    pub binding_function: Option<BindingSummary>,
    /// The name of its placement function, which says along which output
    /// arc each token its transition function returns goes, and in what
    /// order they land; `None` for a transition without one.
    pub placement_function: Option<String>,
    /// How its function runs: on a thread of its own, inline on the thread
    /// of the call that launches it, or async, as a task of the program's
    /// executor, using no thread; `None` when the source does not say.
    pub runs: Option<petritype::Runs>,
    /// Whether a firing chosen for it is reserved, its tokens taken, and
    /// waits for its launch.
    pub waits_for_launch: bool,
    /// The real time one of its firings may take, from its launch until its
    /// transition function returns; `None` when the source does not say, or
    /// says what no duration is.
    pub real_time_limit: Option<Duration>,
    /// Its auto-concurrency, the most of its firings that may be reserved,
    /// in flight or between tries at once; `None` when the source says what
    /// is not at least 1.
    pub auto_concurrency: Option<u32>,
    /// How many of its calls share one of a run's threads; `None` when the
    /// source says what is not at least 1.
    pub per_thread: Option<u32>,
    /// Its priority as declared, a number or a function; `None` when the
    /// source does not say.
    pub priority: Option<PrioritySummary>,
    /// Its enabling degree: how many more of its firings could start now,
    /// 0 when it is not enabled.
    pub enabling_degree: u32,
    /// Whether it is enabled with an enabling degree of 0, waiting for a
    /// free token: every token it fits is in use.
    pub waiting_for_free_token: bool,
    /// What it declares its guard, a filter, its priority or its binding
    /// function reads that the net does not hold, a clock for one; `None` for a transition that
    /// declares nothing.
    pub reads_external_state: Option<petritype::ExternalState>,
    /// Its timing, the library's own, which writes the words its box
    /// draws; `None` for a transition that is not timed.
    pub timing: Option<petritype::Timing>,
    /// Its net-time deadline, the library's own; `None` for one that
    /// declares none.
    pub net_time_deadline: Option<petritype::Timing>,
    /// How many times one of its firings' function may be started.
    pub tries: u32,
    /// Its wait between tries, the library's own, for a transition of more
    /// than 1 try; `None` otherwise.
    pub wait_between_tries: Option<petritype::Timing>,
    /// Whether a failure of one of its firings, a cancel excepted, switches
    /// it off.
    pub switched_off_when_failed: bool,
    /// Its batch firing, the library's own, which writes the words its box
    /// draws; `None` for a transition that does not fire in batches.
    pub batch: Option<petritype::Batch>,
    /// The place's limit that alone keeps it from being enabled, when it
    /// has the tokens for a firing; `None` otherwise.
    pub held_back: Option<HeldBackSummary>,
}

impl TransitionSummary {
    /// The transition as the layout takes it: its id, its name and its
    /// group.
    pub fn layout_transition(&self) -> LayoutTransition {
        let transition = LayoutTransition::new(self.id, self.name.clone());
        match &self.group {
            Some(group) => transition.in_group(group.clone()),
            None => transition,
        }
    }
}

/// A firing whose function the engine abandoned when the firing ran out of
/// time, and which has not returned (protocol §5, §6.3): until it returns,
/// the net launches nothing, nor does any net inside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct AbandonedFiring {
    /// The firing's id.
    pub firing: FiringId,
    /// Its transition.
    pub transition: TransitionId,
    /// For a remote net, the generation the firing belongs to when that is
    /// an earlier one than the net's: a `reset` or `load` came while its
    /// function ran. A net counts its firings from 1 again at a `load`, so
    /// this is what tells two firings with one id apart. `None` otherwise.
    pub generation: Option<u64>,
    /// Why its firing ended: [`FailureKind::TimedOut`] past its real-time
    /// limit, [`FailureKind::DeadlinePassed`] past its net-time deadline,
    /// or [`FailureKind::Cancelled`]; `None` where the source does not say.
    pub kind: Option<FailureKind>,
    /// When its firing was launched, by the wall clock; `None` where the
    /// source does not say.
    pub launched_at: Option<LaunchTime>,
}

impl AbandonedFiring {
    /// The firing `firing` of `transition`, of the net's own generation,
    /// with nothing said of why or when.
    pub fn new(firing: FiringId, transition: TransitionId) -> Self {
        Self {
            firing,
            transition,
            generation: None,
            kind: None,
            launched_at: None,
        }
    }

    /// What a net in process lists of a function it abandoned.
    pub(crate) fn of_local(each: &petritype::Abandoned) -> Self {
        Self {
            kind: Some(each.kind),
            launched_at: Some(each.launched_at),
            ..Self::new(each.firing, each.transition)
        }
    }
}

/// A net's thread limit (protocol §5, §6.3): how many threads the
/// transition functions of its firings may use at once, what the calls in
/// flight on threads use now, and whether the system refuses a thread. A
/// call uses `1 / per_thread` of a thread from its launch until it lands or
/// fails; an inline or async function uses none. All three are the tree's:
/// the outermost net's and every net's inside it alike.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ThreadLimit {
    /// The limit.
    pub limit: u64,
    /// What is in use: how many calls are in flight at each `per_thread`,
    /// in ascending `per_thread`, none at 0.
    pub in_use: Vec<(u32, u64)>,
    /// Whether the system refused a thread to a launch while a call counted,
    /// and no call's share has been given back since: until one is, every
    /// firable transition whose function runs on a thread waits for one,
    /// whatever is in use ([`Net::thread_refused`], or the wire's
    /// `threads.refused`).
    pub refused: bool,
}

impl ThreadLimit {
    /// The thread limit `limit`, with `in_use` in use, and no thread
    /// refused.
    pub fn new(limit: u64, in_use: Vec<(u32, u64)>) -> Self {
        Self {
            limit,
            in_use,
            refused: false,
        }
    }

    /// The same, with the system refusing a thread or not, as `refused`
    /// says.
    pub fn with_refused(self, refused: bool) -> Self {
        Self { refused, ..self }
    }

    /// How many threads are in use: each call counts `1 / per_thread`.
    pub fn threads_in_use(&self) -> f64 {
        self.in_use
            .iter()
            .map(|&(per_thread, calls)| calls as f64 / f64::from(per_thread.max(1)))
            .fold(0.0, |used, share| used + share)
    }

    /// The thread limit of a net in process: [`Net::threads`] and
    /// [`Net::threads_in_use`].
    pub(crate) fn of_net(net: &Net) -> Self {
        Self {
            limit: u64::try_from(net.threads().get()).unwrap_or(u64::MAX),
            in_use: net
                .threads_in_use()
                .into_iter()
                .map(|(per_thread, calls)| (per_thread.get(), calls))
                .collect(),
            refused: net.thread_refused(),
        }
    }
}

/// What moves whenever the enabled or the firable set of a net may have
/// ([`NetView::enabled_key`]), so that what is worked out from them is
/// worked out again.
pub(crate) type EnabledKey = (u64, u64, usize, bool);

/// An arc's filter, as every source can describe it (protocol §13.2): the
/// core's [`Filter`], with a designer's filter and a filter over all kept by
/// their names, which is all a remote net says of them. What the inspector
/// writes an arc's filter from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FilterSummary {
    /// The key compared with a fixed value or a net parameter: `equal`,
    /// `not_equal`, `less_than`, `at_most`, `greater_than` or `at_least`.
    Compare {
        /// The key's name.
        key: String,
        /// How.
        comparison: Comparison,
        /// With what.
        operand: Operand,
    },
    /// `one_of`: the key is one of these fixed values.
    OneOf {
        /// The key's name.
        key: String,
        /// The values.
        values: Vec<KeyValue>,
    },
    /// `all_of`: every one of these accepts.
    AllOf {
        /// The filters.
        filters: Vec<FilterSummary>,
    },
    /// `absent`: the token lacks the key.
    Absent {
        /// The key's name.
        key: String,
    },
    /// `present`: the token has the key.
    Present {
        /// The key's name.
        key: String,
    },
    /// A designer's filter of one token, by its name.
    Function {
        /// Its name.
        name: String,
    },
    /// A designer's filter over all the tokens of an arc whose count is
    /// all, by its name.
    OverAll {
        /// Its name.
        name: String,
    },
}

impl FilterSummary {
    /// The core's filter. A kind of filter this version does not know is
    /// kept by its function's name, as a designer's would be.
    pub fn of(filter: &Filter) -> Self {
        match filter {
            Filter::Compare {
                key,
                comparison,
                operand,
            } => FilterSummary::Compare {
                key: key.clone(),
                comparison: *comparison,
                operand: operand.clone(),
            },
            Filter::OneOf { key, values } => FilterSummary::OneOf {
                key: key.clone(),
                values: values.clone(),
            },
            Filter::AllOf { filters } => FilterSummary::AllOf {
                filters: filters.iter().map(FilterSummary::of).collect(),
            },
            Filter::Absent { key } => FilterSummary::Absent { key: key.clone() },
            Filter::Present { key } => FilterSummary::Present { key: key.clone() },
            Filter::OverAll(over_all) => FilterSummary::OverAll {
                name: over_all.name().to_string(),
            },
            other => FilterSummary::Function {
                name: other.name().to_string(),
            },
        }
    }
}

/// A transition's guard, as every source can describe it (protocol §13.5):
/// the core's [`GuardInfo`], with a designer's guard kept by its name,
/// which is all a remote net says of it. What the drawing and the inspector
/// write a guard from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum GuardSummary {
    /// `same_key`: the two arcs' tokens have one value for a key of each,
    /// the arcs in the order the designer wrote them.
    SameKey {
        /// The two arcs, each with a key of its place.
        arcs: [ArcKey; 2],
    },
    /// `all_of`: every one of these says yes.
    AllOf {
        /// The guards.
        guards: Vec<GuardSummary>,
    },
    /// A designer's guard, by its name.
    Function {
        /// Its name.
        name: String,
    },
}

impl GuardSummary {
    /// The core's guard. A kind of guard this version does not know is
    /// kept by its function's name, as a designer's would be.
    pub fn of(guard: &GuardInfo) -> Self {
        match guard {
            GuardInfo::SameKey { arcs } => GuardSummary::SameKey { arcs: arcs.clone() },
            GuardInfo::AllOf { guards } => GuardSummary::AllOf {
                guards: guards.iter().map(GuardSummary::of).collect(),
            },
            other => GuardSummary::Function {
                name: other.name().to_string(),
            },
        }
    }
}

/// A transition's binding function, as every source can describe it
/// (protocol §13.5): a standard one with its members as declared, and a
/// designer's by its name, which is all a remote net says of it. What the
/// drawing and the inspector write one from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BindingSummary {
    /// `as_much_as_fits`: the most that fits along one arc that takes all.
    AsMuchAsFits {
        /// The arc it decides.
        arc: String,
        /// Its least, where one is given.
        least: Option<petritype::BindingBound>,
        /// Its most, where one is given.
        most: Option<petritype::BindingBound>,
    },
    /// `declaration_order`: as much as fits along each arc it decides, in
    /// the order its transition declares them.
    DeclarationOrder {
        /// The arcs it names; none for every arc that takes all.
        arcs: Vec<String>,
    },
    /// `even_shares`: each arc it decides its least, then one token more in
    /// turn while one fits.
    EvenShares {
        /// The arcs it names; none for every arc that takes all.
        arcs: Vec<String>,
    },
    /// A designer's binding function, by its name.
    Function {
        /// Its name.
        name: String,
    },
}

impl BindingSummary {
    /// The core's binding function. A kind this version does not know is
    /// kept by its name, as a designer's would be.
    pub fn of(binding: &petritype::BindingFunction) -> Self {
        use petritype::BindingFunctionInfo;
        match binding.info() {
            BindingFunctionInfo::AsMuchAsFits { arc, least, most } => {
                BindingSummary::AsMuchAsFits {
                    arc: arc.to_owned(),
                    least: least.cloned(),
                    most: most.cloned(),
                }
            }
            BindingFunctionInfo::DeclarationOrder { arcs } => BindingSummary::DeclarationOrder {
                arcs: arcs.to_vec(),
            },
            BindingFunctionInfo::EvenShares { arcs } => BindingSummary::EvenShares {
                arcs: arcs.to_vec(),
            },
            _ => BindingSummary::Function {
                name: binding.name().to_owned(),
            },
        }
    }
}

/// A transition's priority as declared, as every source can describe it
/// (protocol §5.1): the core's [`PriorityInfo`], with a designer's
/// function kept by its name, which is all a remote net says of it. What
/// the drawing writes a transition's priority row from.
///
/// Two are equal when they are the same number, `NaN` equal to itself, or
/// functions of the same name, as the core's are.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum PrioritySummary {
    /// A number: 0 for a transition that declares none.
    Number(f64),
    /// A designer's priority function, by its name.
    Function {
        /// Its name.
        name: String,
    },
}

impl PartialEq for PrioritySummary {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (PrioritySummary::Number(a), PrioritySummary::Number(b)) => {
                a == b || (a.is_nan() && b.is_nan())
            }
            (PrioritySummary::Function { name: a }, PrioritySummary::Function { name: b }) => {
                a == b
            }
            _ => false,
        }
    }
}

impl Eq for PrioritySummary {}

impl PrioritySummary {
    /// The core's priority. A kind this version does not know is read as
    /// the default, 0.
    pub fn of(priority: &PriorityInfo) -> Self {
        match (priority.function(), priority.number()) {
            (Some(function), _) => PrioritySummary::Function {
                name: function.name().to_string(),
            },
            (None, number) => PrioritySummary::Number(number.unwrap_or(0.0)),
        }
    }
}

/// How a net breaks a tie among the transitions it could launch, which
/// share one priority, when it has no selector (protocol §5.1), as every
/// source can describe it: the core's [`petritype::TieBreak`], or the
/// topology's `tie_break`, a word this version does not know kept as it
/// came.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum TieBreakSummary {
    /// The transition declared first, the default.
    #[default]
    FirstDeclared,
    /// The transition declared last.
    LastDeclared,
    /// The first declared after the one the tie-break chose last.
    RoundRobin,
    /// A word this version does not know, as the topology wrote it.
    Other(String),
}

impl TieBreakSummary {
    /// The core's tie-break. A kind this version does not know is named
    /// by the core's own spelling of it.
    pub fn of(tie_break: petritype::TieBreak) -> Self {
        match tie_break {
            petritype::TieBreak::FirstDeclared => TieBreakSummary::FirstDeclared,
            petritype::TieBreak::LastDeclared => TieBreakSummary::LastDeclared,
            petritype::TieBreak::RoundRobin => TieBreakSummary::RoundRobin,
            other => TieBreakSummary::Other(format!("{other:?}")),
        }
    }

    /// The topology's `tie_break`, by its word.
    pub fn from_wire(word: &str) -> Self {
        match word {
            "first_declared" => TieBreakSummary::FirstDeclared,
            "last_declared" => TieBreakSummary::LastDeclared,
            "round_robin" => TieBreakSummary::RoundRobin,
            other => TieBreakSummary::Other(other.to_string()),
        }
    }

    /// In the drawings' words: `first declared`, `last declared`, `round
    /// robin`, or a word this version does not know as it came, its
    /// underscores as spaces.
    pub fn words(&self) -> String {
        match self {
            TieBreakSummary::FirstDeclared => "first declared".to_string(),
            TieBreakSummary::LastDeclared => "last declared".to_string(),
            TieBreakSummary::RoundRobin => "round robin".to_string(),
            TieBreakSummary::Other(word) => word.replace('_', " "),
        }
    }
}

/// One arc, as every source can describe it: the core's [`ArcInfo`], with
/// what an input arc does read as [`InputDoes`], which can also say a
/// `does` this version does not know, as a newer runner may send one
/// (protocol §5.1), its filter as a [`FilterSummary`], and its reach as
/// [`ReachSummary`] entries.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ArcSummary {
    /// place → transition.
    Input {
        /// The arc's name, unique among its transition's inputs.
        name: String,
        /// The place it reads.
        place: PlaceId,
        /// Its transition.
        transition: TransitionId,
        /// What it does with the place's tokens.
        does: InputDoes,
        /// How many tokens: a number, the literature's arc weight (for an
        /// inhibitor arc, the number that holds its transition back), or
        /// every token with a least.
        count: Count,
        /// Its filter, as declared; `None` for an arc without one.
        filter: Option<FilterSummary>,
        /// The places of its tokens' nets that its transition function
        /// changes, each with what the function puts and removes there, in
        /// their declared order; empty for an arc that names none.
        reaches: Vec<ReachSummary>,
        /// Whether it cancels the firings reserved in the nets of the
        /// tokens it takes, which it takes then rather than waiting for
        /// them: declared only on an arc that takes from a place of nets.
        cancels_reserved: bool,
        /// Whether its transition's binding function chooses the tokens it
        /// takes: only on an arc that takes.
        chosen: bool,
    },
    /// transition → place.
    Output {
        /// The arc's name, unique among its transition's outputs.
        name: String,
        /// Its transition.
        transition: TransitionId,
        /// The place it writes.
        place: PlaceId,
        /// How many tokens one firing produces along it:
        /// [`OutputCount::ONE`] for an arc that declares nothing.
        count: OutputCount,
        /// The input arc whose tokens it passes on, or `None` for an arc
        /// of new tokens.
        passes_on: Option<String>,
    },
}

impl ArcSummary {
    /// Every arc of a net in process, transition by transition in
    /// declaration order, each one's inputs and then its outputs, with
    /// those its transition's binding function decides told so.
    pub fn of_net(net: &Net) -> Vec<Self> {
        let decided: HashSet<(TransitionId, &str)> = net
            .transitions()
            .flat_map(|(transition, info)| {
                info.input_names
                    .iter()
                    .zip(info.chosen_by_binding_function)
                    .filter(|(_, chosen)| **chosen)
                    .map(move |(name, _)| (transition, name.as_str()))
            })
            .collect();
        net.arcs()
            .filter_map(ArcSummary::of)
            .map(|mut arc| {
                if let ArcSummary::Input {
                    name,
                    transition,
                    chosen,
                    ..
                } = &mut arc
                {
                    *chosen = decided.contains(&(*transition, name.as_str()));
                }
                arc
            })
            .collect()
    }

    /// The core's arc, or `None` for a direction this version does not
    /// know. The core's arc does not say whether its transition's binding
    /// function decides it, so none is told so
    /// ([`of_net`](ArcSummary::of_net) tells).
    pub fn of(arc: ArcInfo) -> Option<Self> {
        match arc {
            ArcInfo::Input {
                name,
                place,
                transition,
                kind,
                filter,
                reaches,
                cancels_reserved,
                ..
            } => Some(ArcSummary::Input {
                name,
                place,
                transition,
                does: InputDoes::of(kind.does),
                count: kind.count,
                filter: filter.as_ref().map(FilterSummary::of),
                reaches: reaches.iter().map(ReachSummary::of).collect(),
                cancels_reserved,
                chosen: false,
            }),
            ArcInfo::Output {
                name,
                transition,
                place,
                count,
                passes_on,
                ..
            } => Some(ArcSummary::Output {
                name,
                transition,
                place,
                count,
                passes_on,
            }),
            _ => None,
        }
    }

    /// What an input arc declares, as it is drawn; `None` for an output
    /// arc.
    pub fn input(&self) -> Option<InputArc> {
        match self {
            ArcSummary::Input {
                does,
                count,
                filter,
                chosen,
                ..
            } => Some(InputArc {
                does: *does,
                count: *count,
                filtered: filter.is_some(),
                chosen: *chosen,
            }),
            ArcSummary::Output { .. } => None,
        }
    }

    /// The arc's name.
    pub fn name(&self) -> &str {
        match self {
            ArcSummary::Input { name, .. } | ArcSummary::Output { name, .. } => name,
        }
    }

    /// The place at one end.
    pub fn place(&self) -> PlaceId {
        match self {
            ArcSummary::Input { place, .. } | ArcSummary::Output { place, .. } => *place,
        }
    }

    /// The transition at the other.
    pub fn transition(&self) -> TransitionId {
        match self {
            ArcSummary::Input { transition, .. } | ArcSummary::Output { transition, .. } => {
                *transition
            }
        }
    }

    /// The arc as the layout takes it, which reads its ends alone: an arc
    /// whose `does` this version does not know goes to it as a read, its
    /// filter and its reach's numbers are left out, and an output arc goes
    /// as one that carries one token and passes none on, which changes
    /// nothing there. Only an arc that takes goes with its reach, the only
    /// arc a reach is allowed on, so that a wire's reach on any other gives
    /// its place no cells (DESIGN §3.16).
    pub fn layout_arc(&self) -> ArcInfo {
        match self {
            ArcSummary::Input {
                name,
                place,
                transition,
                does,
                count,
                reaches,
                cancels_reserved,
                ..
            } => ArcInfo::Input {
                name: name.clone(),
                place: *place,
                transition: *transition,
                kind: ArcKind {
                    does: does.does().unwrap_or(Does::Read),
                    count: *count,
                },
                filter: None,
                reaches: match does {
                    InputDoes::Take => reaches
                        .iter()
                        .map(|reach| Reach::from(&reach.place))
                        .collect(),
                    _ => Vec::new(),
                },
                cancels_reserved: *cancels_reserved,
            },
            ArcSummary::Output {
                name,
                transition,
                place,
                ..
            } => ArcInfo::Output {
                name: name.clone(),
                transition: *transition,
                place: *place,
                count: OutputCount::ONE,
                passes_on: None,
            },
        }
    }
}

/// Where a [`NetView`] reads from.
#[derive(Debug, Clone, Copy)]
enum Source<'a> {
    /// A net in process.
    Local(&'a Net),
    /// A mirror: of a net in another process, one of the mirrors its
    /// connection keeps (the net the canvas shows, or an inner view's,
    /// DESIGN §3.5), with `remote` the connection; or of an inner net of a
    /// net in process, kept from the outer log, with no connection.
    Mirror {
        /// The connection, for a remote net.
        remote: Option<&'a RemoteNet>,
        /// The net in process an inner net is inside, whose clock it goes
        /// by.
        outer: Option<&'a Net>,
        net: &'a Followed,
        /// Which net its ids belong to: for a remote net, its generation
        /// and the whole states that net has been given; for an inner net
        /// in process, its own id and topology counter.
        epoch: Epoch,
        /// Whether Reset may rebuild the net: the connection is live, or
        /// the net in process holding this inner net is resettable.
        resettable: bool,
    },
}

/// A borrowed, read-only view of whichever source is present.
///
/// Every question a system asks of the net is a method here, answered once
/// per source. Get one from [`NetReader::view`] or [`NetEvents::view`].
#[derive(Debug, Clone, Copy)]
pub struct NetView<'a> {
    source: Source<'a>,
    /// For a net in process, its statuses kept for each change of it, which
    /// the view reads rather than asking the net again; `None` to ask it.
    kept: Option<&'a KeptStatuses>,
}

impl<'a> NetView<'a> {
    /// A view of a net in process, which asks the net for its statuses
    /// each time they are read.
    pub(crate) fn of_local(net: &'a Net) -> Self {
        Self {
            source: Source::Local(net),
            kept: None,
        }
    }

    /// A view of the net in process whose statuses `kept` keeps, as every
    /// system of the viewer reads it: the net is asked for them once for
    /// each change of it ([`KeptStatuses`]).
    pub(crate) fn of_local_kept(net: &'a Net, kept: &'a KeptStatuses) -> Self {
        Self {
            source: Source::Local(net),
            kept: Some(kept),
        }
    }

    /// A view of a net in another process: the net its canvas shows.
    pub(crate) fn of_remote(remote: &'a RemoteNet) -> Self {
        Self::of_inner(remote, remote.canvas(), remote.sync())
    }

    /// A view of a remote connection's loaded net, whatever its canvas
    /// shows.
    pub(crate) fn of_outer(remote: &'a RemoteNet) -> Self {
        Self::of_inner(remote, remote.outer(), remote.sync())
    }

    /// A view of one of a connection's mirrors, given whole `sync` times:
    /// the canvas's, or an inner view's.
    pub(crate) fn of_inner(remote: &'a RemoteNet, net: &'a Followed, sync: u64) -> Self {
        Self {
            source: Source::Mirror {
                remote: Some(remote),
                outer: None,
                net,
                epoch: Epoch::Remote {
                    generation: net.mirror.generation,
                    sync,
                },
                resettable: remote.is_live(),
            },
            kept: None,
        }
    }

    /// A view of the mirror of an inner net of `outer`, the net in
    /// process, its ids those of `epoch`: it goes by `outer`'s clock, and
    /// Reset follows whether `outer` is resettable (DESIGN §3.5). With no
    /// `outer`, the mirror alone, not resettable.
    pub(crate) fn of_mirror(net: &'a Followed, epoch: Epoch, outer: Option<&'a Net>) -> Self {
        Self {
            source: Source::Mirror {
                remote: None,
                outer,
                net,
                epoch,
                resettable: outer.is_some_and(Net::is_resettable),
            },
            kept: None,
        }
    }

    /// The statuses of a net in process, in declaration order: as kept
    /// since its last change ([`KeptStatuses`]), or asked of it now.
    fn statuses(&self, net: &Net) -> std::sync::Arc<[TransitionStatus]> {
        match self.kept {
            Some(kept) => kept.of(net),
            None => net.transition_statuses().into(),
        }
    }

    /// The status of `transition` of a net in process, as
    /// [`statuses`](NetView::statuses) tells it; `None` for one it does
    /// not have.
    fn status(&self, net: &Net, transition: TransitionId) -> Option<TransitionStatus> {
        match self.kept {
            Some(kept) => kept.of(net).get(transition.index() as usize).cloned(),
            None => net.transition_status(transition),
        }
    }

    /// The mirror a mirrored view reads.
    fn followed(&self) -> Option<&'a Followed> {
        match self.source {
            Source::Local(_) => None,
            Source::Mirror { net, .. } => Some(net),
        }
    }

    /// Which net the ids this view hands out belong to.
    pub fn epoch(&self) -> Epoch {
        match self.source {
            Source::Local(net) => Epoch::Local {
                net: net.id(),
                topology: net.topology_counter(),
            },
            Source::Mirror { epoch, .. } => epoch,
        }
    }

    /// A number that moves whenever the marking or a switch does: the
    /// net's `state_counter` for a net in process, the protocol's
    /// `marking_stamp` for a remote one.
    pub fn version(&self) -> u64 {
        match self.source {
            Source::Local(net) => net.state_counter(),
            Source::Mirror { net, .. } => net.mirror.marking_stamp,
        }
    }

    /// A key that moves whenever the enabled or the firable set may
    /// have: the version for a net in process, which recomputes the set
    /// from its guards, and the version together with the `enabled`
    /// notifications for a remote one, which is told the set; and with
    /// either, how many timed transitions the clock's reading has brought
    /// due ([`dues_passed`](NetView::dues_passed)), since one comes due
    /// with no event, and whether the system refuses a thread
    /// ([`thread_refused`](NetView::thread_refused)), which a net inside
    /// the loaded one is not told by its own lines.
    pub(crate) fn enabled_key(&self) -> EnabledKey {
        let passed = self.dues_passed(crate::clock::now());
        let refused = self.thread_refused();
        match self.source {
            Source::Local(net) => (net.state_counter(), 0, passed, refused),
            Source::Mirror { net, .. } => (
                net.mirror.marking_stamp,
                net.mirror.enabled_stamp,
                passed,
                refused,
            ),
        }
    }

    /// The clock the net goes by, its tree's (DESIGN §5): a net in process
    /// read now, [`Net::now`], [`Net::clock_rate`] and [`Net::next_due`];
    /// a remote net's as its connection holds it, a net inside going by
    /// the loaded net's; a net inside a net in process going by that net's,
    /// read now; a mirror alone as it was read. `None` before a remote
    /// net's state.
    pub(crate) fn clock(&self) -> Option<crate::clock::NetClock> {
        let now = crate::clock::now();
        match self.source {
            Source::Local(net) => Some(crate::clock::NetClock::of_net(net, now)),
            Source::Mirror {
                remote, outer, net, ..
            } => remote
                .and_then(RemoteNet::clock)
                .or_else(|| outer.map(|outer| crate::clock::NetClock::of_net(outer, now)))
                .or(net.mirror.clock),
        }
    }

    /// The reading of the net's clock at `now`, the viewer's own time
    /// ([`NetClock::reading`](crate::clock::NetClock::reading)): what every
    /// length of time since an instant of the net is counted on. Where no
    /// clock is known yet, the wall clock's.
    pub(crate) fn reading_at(&self, now: std::time::SystemTime) -> LaunchTime {
        match self.clock() {
            Some(clock) => clock.reading(now),
            None => {
                LaunchTime::UNIX_EPOCH
                    + now
                        .duration_since(std::time::SystemTime::UNIX_EPOCH)
                        .unwrap_or_default()
            }
        }
    }

    /// The reading of the net's clock now ([`reading_at`](NetView::reading_at)).
    pub(crate) fn reading(&self) -> LaunchTime {
        self.reading_at(crate::clock::now())
    }

    /// Since when a timed transition has been enabled, the start its due
    /// instant is worked out from: its status's `enabled_since`
    /// ([`Net::transition_status`]), or the remote net's `enabled_since`.
    /// `None` for one not enabled or not timed.
    pub(crate) fn enabled_since(&self, transition: TransitionId) -> Option<LaunchTime> {
        match self.source {
            Source::Local(net) => self
                .status(net, transition)
                .and_then(|status| status.enabled_since),
            Source::Mirror { net, .. } => net
                .mirror
                .transition(transition)
                .and_then(|t| t.enabled_since),
        }
    }

    /// When a timed transition that is enabled is due, from which it is
    /// firable, priority allowing: its status's `due`
    /// ([`Net::transition_status`]), or the remote net's `due`. `None` for
    /// one not enabled, not timed, or whose timing failed.
    pub(crate) fn due(&self, transition: TransitionId) -> Option<LaunchTime> {
        match self.source {
            Source::Local(net) => self.status(net, transition).and_then(|status| status.due),
            Source::Mirror { net, .. } => net.mirror.transition(transition).and_then(|t| t.due),
        }
    }

    /// Whether a timed transition's timing failed, which makes it not
    /// firable and holding nothing back, as a failed priority function
    /// does: its status's `timing_failed` ([`Net::transition_status`]), or
    /// the remote net's `timing_failed`.
    pub(crate) fn timing_failed(&self, transition: TransitionId) -> bool {
        match self.source {
            Source::Local(net) => self
                .status(net, transition)
                .is_some_and(|status| status.timing_failed),
            Source::Mirror { net, .. } => net
                .mirror
                .transition(transition)
                .is_some_and(|t| t.timing_failed),
        }
    }

    /// The timed transitions that are enabled and not yet due at `now`, the
    /// viewer's own time, each with its due instant, in declaration order:
    /// those that wait for the clock.
    pub(crate) fn waiting_for_clock(
        &self,
        now: std::time::SystemTime,
    ) -> Vec<(TransitionId, LaunchTime)> {
        let reading = self.reading_at(now);
        self.enabled()
            .into_iter()
            .filter_map(|transition| Some((transition, self.due(transition)?)))
            .filter(|(_, due)| *due > reading)
            .collect()
    }

    /// How many enabled timed transitions the clock's reading at `now`, the
    /// viewer's own time, has brought due: a number that moves when one
    /// comes due with no event, which the caches of what is firable are
    /// keyed by.
    pub(crate) fn dues_passed(&self, now: std::time::SystemTime) -> usize {
        let Some(clock) = self.clock() else {
            return 0;
        };
        let reading = clock.reading(now);
        let dues: Vec<LaunchTime> = match self.source {
            Source::Local(net) => self
                .statuses(net)
                .iter()
                .filter_map(|status| status.due)
                .collect(),
            Source::Mirror { net, .. } => net
                .mirror
                .transitions
                .iter()
                .filter_map(|t| t.due)
                .collect(),
        };
        dues.into_iter().filter(|due| *due <= reading).count()
    }

    /// The instants a firing reserved, in flight or between tries tells
    /// beside its own ([`FiringTimes`]), or the default for a firing the
    /// net does not have.
    pub(crate) fn firing_times(&self, firing: FiringId) -> FiringTimes {
        let waits_for_launch = |transition: TransitionId| {
            self.transition(transition)
                .is_some_and(|summary| summary.waits_for_launch)
        };
        match self.source {
            Source::Local(net) => {
                if let Some(reserved) = net
                    .firings_reserved()
                    .into_iter()
                    .find(|each| each.firing == firing)
                {
                    return FiringTimes {
                        chosen_at: Some(reserved.reserved_at),
                        due_at: reserved.due_at,
                        deadline_at: None,
                    };
                }
                let flight = net
                    .firings_in_flight()
                    .into_iter()
                    .find(|each| each.firing == firing)
                    .map(|flight| {
                        (
                            flight.transition,
                            flight.launched_at,
                            flight.due_at,
                            flight.deadline_at.filter(|_| !flight.cancel_asked),
                        )
                    });
                let between = || {
                    net.firings_between_tries()
                        .into_iter()
                        .find(|each| each.firing == firing)
                        .map(|each| {
                            (
                                each.transition,
                                each.launched_at,
                                each.due_at,
                                each.deadline_at.filter(|_| !each.cancel_asked),
                            )
                        })
                };
                flight
                    .or_else(between)
                    .map(
                        |(transition, launched_at, due_at, deadline_at)| FiringTimes {
                            chosen_at: (!waits_for_launch(transition)).then_some(launched_at),
                            due_at,
                            deadline_at,
                        },
                    )
                    .unwrap_or_default()
            }
            Source::Mirror { net, .. } => net
                .mirror
                .flights
                .get(&firing)
                .map(|flight| FiringTimes {
                    chosen_at: flight.reserved_at.or_else(|| {
                        flight
                            .launched_at
                            .filter(|_| !waits_for_launch(flight.transition))
                    }),
                    due_at: flight.due_at,
                    deadline_at: flight.deadline_at,
                })
                .unwrap_or_default(),
        }
    }

    /// What a firing reserved, in flight or between tries holds against
    /// places' limits ([`FiringLimits`]): the firing listings of a net in
    /// process, or what the remote firing's state entry or its `reserved` or
    /// `launched` told.
    /// Empty for a firing the net does not have.
    pub fn firing_limits(&self, firing: FiringId) -> FiringLimits {
        match self.source {
            Source::Local(net) => {
                if let Some(reserved) = net
                    .firings_reserved()
                    .into_iter()
                    .find(|each| each.firing == firing)
                {
                    return FiringLimits::of_local(&reserved.room_reserved, &reserved.left_behind);
                }
                if let Some(between) = net
                    .firings_between_tries()
                    .into_iter()
                    .find(|each| each.firing == firing)
                {
                    return FiringLimits::of_local(&between.room_reserved, &between.left_behind);
                }
                net.firings_in_flight()
                    .into_iter()
                    .find(|each| each.firing == firing)
                    .map(|flight| {
                        FiringLimits::of_local(&flight.room_reserved, &flight.left_behind)
                    })
                    .unwrap_or_default()
            }
            Source::Mirror { net, .. } => net
                .mirror
                .flights
                .get(&firing)
                .map(|flight| flight.limits.clone())
                .unwrap_or_default(),
        }
    }

    /// The number of the try of a firing in flight, or between tries of the
    /// last made: 1 for its first, and for a firing the net does not have
    /// or that is reserved.
    pub(crate) fn try_number(&self, firing: FiringId) -> u32 {
        match self.source {
            Source::Local(net) => net
                .firings_in_flight()
                .into_iter()
                .find(|each| each.firing == firing)
                .map(|each| each.try_number)
                .or_else(|| {
                    net.firings_between_tries()
                        .into_iter()
                        .find(|each| each.firing == firing)
                        .map(|each| each.try_number)
                })
                .unwrap_or(1),
            Source::Mirror { net, .. } => net
                .mirror
                .flights
                .get(&firing)
                .map_or(1, |flight| flight.try_number),
        }
    }

    /// How many times a batch firing reserved, in flight or between tries
    /// does its transition, as its first moment told it: the library's
    /// listings, or what the remote firing's state entry or its `reserved`
    /// or `launched` told. `None` for a firing of a transition that does
    /// not fire in batches, and for one the net does not have.
    pub(crate) fn times(&self, firing: FiringId) -> Option<u32> {
        match self.source {
            Source::Local(net) => net
                .firings_reserved()
                .into_iter()
                .find(|each| each.firing == firing)
                .map(|each| each.times)
                .or_else(|| {
                    net.firings_in_flight()
                        .into_iter()
                        .find(|each| each.firing == firing)
                        .map(|each| each.times)
                })
                .or_else(|| {
                    net.firings_between_tries()
                        .into_iter()
                        .find(|each| each.firing == firing)
                        .map(|each| each.times)
                })
                .flatten(),
            Source::Mirror { net, .. } => net.mirror.flights.get(&firing)?.times,
        }
    }

    /// The net's firings launched, landed and failed since it was loaded
    /// or reset, its own transitions' added up: [`Net::counts`], or the
    /// remote net's progress.
    pub fn counts(&self) -> Counts {
        match self.source {
            Source::Local(net) => net.counts(),
            Source::Mirror { net, .. } => net.mirror.progress.counts,
        }
    }

    /// One transition's firings launched, landed and failed:
    /// [`Net::transition_counts`], or the remote transition's. An unknown
    /// transition counts zero.
    pub fn transition_counts(&self, transition: TransitionId) -> Counts {
        match self.source {
            Source::Local(net) => net.transition_counts(transition),
            Source::Mirror { net, .. } => net
                .mirror
                .transition(transition)
                .map(|t| t.counts)
                .unwrap_or_default(),
        }
    }

    /// How many firings are in flight.
    pub fn in_flight_count(&self) -> usize {
        match self.source {
            Source::Local(net) => net.firings_in_flight().len(),
            Source::Mirror { net, .. } => net.mirror.in_flight_count(),
        }
    }

    /// The net's own firings whose functions the engine abandoned and which
    /// have not returned, in the order they were abandoned: [`Net::abandoned`], or
    /// the remote net's `abandoned`, as its last state gave it, less those
    /// told returned since. A firing told failed out of time is listed once
    /// a state says it is (the connection reads one after such a failure);
    /// a net in process lists it once it has noticed.
    pub fn abandoned(&self) -> Vec<AbandonedFiring> {
        match self.source {
            Source::Local(net) => net
                .abandoned()
                .iter()
                .map(AbandonedFiring::of_local)
                .collect(),
            Source::Mirror { net, .. } => net.mirror.abandoned.clone(),
        }
    }

    /// What the net waits for, where nothing in it, or in a net its deep
    /// step enters, can launch and it is not quiescent: for a net in
    /// process the library's answer ([`local_waiting`]); `None` for a
    /// mirror, whose source does not say it.
    pub(crate) fn waiting(&self) -> Option<NetWaits> {
        match self.source {
            Source::Local(net) => local_waiting(net)
                .as_ref()
                .map(|waiting| NetWaits::of_local(net, waiting)),
            Source::Mirror { .. } => None,
        }
    }

    /// Every place, in declaration order.
    pub fn places(&self) -> Vec<PlaceSummary> {
        match self.source {
            Source::Local(net) => net
                .places()
                .map(|(id, info)| place_summary(net, id, info))
                .collect(),
            Source::Mirror { net, .. } => net.mirror.place_summaries(),
        }
    }

    /// One place, or `None` if the net has no such place.
    pub fn place(&self, id: PlaceId) -> Option<PlaceSummary> {
        match self.source {
            Source::Local(net) => net
                .places()
                .find(|(p, _)| *p == id)
                .map(|(id, info)| place_summary(net, id, info)),
            Source::Mirror { net, .. } => net.mirror.place_summary(id),
        }
    }

    /// Every transition, in declaration order.
    pub fn transitions(&self) -> Vec<TransitionSummary> {
        match self.source {
            Source::Local(net) => {
                let statuses = self.statuses(net);
                net.transitions()
                    .zip(statuses.iter())
                    .map(|((id, info), status)| transition_summary(id, info, status))
                    .collect()
            }
            Source::Mirror { net, .. } => net.mirror.transition_summaries(),
        }
    }

    /// One transition, or `None` if the net has no such transition.
    pub fn transition(&self, id: TransitionId) -> Option<TransitionSummary> {
        match self.source {
            Source::Local(net) => {
                let (id, info) = net.transitions().find(|(t, _)| *t == id)?;
                let status = self.status(net, id)?;
                Some(transition_summary(id, info, &status))
            }
            Source::Mirror { net, .. } => net.mirror.transition_summary(id),
        }
    }

    /// The names of the net's groups, in the order its definition declares
    /// them (DESIGN §3.13): what the drawings frame its places and
    /// transitions under. Empty for a net that declares none. A subnet, or
    /// a net a token holds, has groups of its own, which its own view
    /// reads.
    pub fn groups(&self) -> Vec<String> {
        match self.source {
            Source::Local(net) => net.groups().map(str::to_string).collect(),
            Source::Mirror { net, .. } => net.mirror.groups.clone(),
        }
    }

    /// Every arc: for a net in process, transition by transition in
    /// declaration order, each one's inputs and then its outputs; for a
    /// remote net, in the order the state listed them.
    pub fn arcs(&self) -> Vec<ArcSummary> {
        match self.source {
            Source::Local(net) => ArcSummary::of_net(net),
            Source::Mirror { net, .. } => net.mirror.arcs.clone(),
        }
    }

    /// How many tokens `place` holds.
    pub fn count(&self, place: PlaceId) -> usize {
        match self.source {
            Source::Local(net) => net.count(place),
            Source::Mirror { net, .. } => net.mirror.place(place).map_or(0, |p| p.count),
        }
    }

    /// How many tokens the group called `group` holds (DESIGN §3.13): every
    /// token in its places, a subnet place's being those its ports hold, as
    /// its closed box counts them. Zero for a name that is no group of the
    /// net.
    pub fn group_count(&self, group: &str) -> usize {
        crate::groups::group_count(self, group)
    }

    /// The tokens in `place`, oldest first. For a remote net, the ones the
    /// mirror knows: a place holding more than the state listed knows only
    /// its oldest, and [`count`](NetView::count) says how many there are.
    pub fn tokens(&self, place: PlaceId) -> Vec<TokenId> {
        match self.source {
            Source::Local(net) => net.tokens(place).map(|(token, _)| token).collect(),
            Source::Mirror { net, .. } => net.mirror.tokens_of(place),
        }
    }

    /// The tokens drawn in `place`, oldest first: its
    /// [`tokens`](NetView::tokens), and those a firing reserved or between
    /// tries took from it, which stay drawn where they stood until the
    /// launch. Where that was the library does not say: in process such a
    /// token is drawn among the place's tokens by its id, the order of
    /// arrival for tokens that arrived new; for a remote net in the slot
    /// the mirror kept for it, or at the front for one a state listed
    /// reserved or between tries.
    pub fn drawn_tokens(&self, place: PlaceId) -> Vec<TokenId> {
        match self.source {
            Source::Local(net) => {
                let mut drawn = self.tokens(place);
                for (_, took) in local_waiting_takes(net) {
                    for PlacedToken {
                        place: from,
                        id: token,
                        ..
                    } in took
                    {
                        if from == place {
                            let at = drawn.iter().position(|t| *t > token);
                            drawn.insert(at.unwrap_or(drawn.len()), token);
                        }
                    }
                }
                drawn
            }
            Source::Mirror { net, .. } => net.mirror.drawn_tokens(place),
        }
    }

    /// What the count beside `place` says of the tokens a firing holds
    /// there ([`HeldInPlace`]): those a firing reserved or between tries
    /// took from it, drawn there and held by it, and those in it that a
    /// firing holds, which [`token_holders`](NetView::token_holders) names.
    pub(crate) fn held_in(&self, place: PlaceId) -> HeldInPlace {
        let reserved = self
            .waiting_takes()
            .iter()
            .flat_map(|(_, took)| took)
            .filter(|took| took.place == place)
            .count();
        let held = match self.source {
            Source::Local(net) => net
                .tokens(place)
                .filter(|(token, _)| !net.token_held_by(place, *token).is_empty())
                .count(),
            Source::Mirror { net, .. } => net.mirror.held_count(place),
        };
        HeldInPlace {
            reserved,
            held: reserved + held,
        }
    }

    /// For a net in process, what moves whenever anything it holds does,
    /// a net inside it included: its [`epoch`](NetView::epoch) and its
    /// `state_counter`. `None` for a mirror, whose readings are at hand.
    pub(crate) fn in_process_key(&self) -> Option<(Epoch, u64)> {
        match self.source {
            Source::Local(net) => Some((self.epoch(), net.state_counter())),
            Source::Mirror { .. } => None,
        }
    }

    /// What each firing reserved or between tries took, each token with
    /// the input arc that took it, by its id, oldest first: the tokens
    /// drawn in their places until its launch or its next
    /// try's ([`Net::firings_reserved`] and [`Net::firings_between_tries`],
    /// or as the mirror keeps them).
    pub(crate) fn waiting_takes(&self) -> Vec<(FiringId, Vec<PlacedToken>)> {
        match self.source {
            Source::Local(net) => local_waiting_takes(net),
            Source::Mirror { net, .. } => net.mirror.waiting_takes(),
        }
    }

    /// What each firing in flight took, by its id, oldest first: the
    /// tokens a try that fails sends back to be drawn where they stood
    /// ([`Net::firings_in_flight`], or as the mirror keeps them).
    pub(crate) fn in_flight_takes(&self) -> Vec<(FiringId, Vec<PlacedToken>)> {
        match self.source {
            Source::Local(net) => net
                .firings_in_flight()
                .into_iter()
                .map(|firing| (firing.firing, crate::mirror::taken_by_arc(&firing.tokens)))
                .collect(),
            Source::Mirror { net, .. } => net.mirror.in_flight_takes(),
        }
    }

    /// Every firing between tries, in the order of their ids, the order of
    /// their first launches: [`Net::firings_between_tries`], or for a
    /// mirror what its state's `between_tries` and the `try_failed`
    /// notifications since told, less those launched again or ended.
    pub(crate) fn firings_between_tries(&self) -> Vec<BetweenTries> {
        match self.source {
            Source::Local(net) => net
                .firings_between_tries()
                .iter()
                .map(BetweenTries::of_local)
                .collect(),
            Source::Mirror { net, .. } => net.mirror.firings_between_tries(),
        }
    }

    /// How the firing of `transition` stands that its state is said by, of
    /// those reserved or between tries ([`FiringWaits`]); `None` for a
    /// transition with none.
    pub(crate) fn firing_waits(&self, transition: TransitionId) -> Option<FiringWaits> {
        let waiting = match self.source {
            Source::Local(net) => {
                let of = |t, cancel_asked, between_tries| {
                    (t == transition).then_some(FiringWaits {
                        cancel_asked,
                        between_tries,
                    })
                };
                let reserved = net.firings_reserved().into_iter();
                let between = net.firings_between_tries().into_iter();
                reserved
                    .filter_map(|each| of(each.transition, each.cancel_asked, false))
                    .chain(between.filter_map(|each| of(each.transition, each.cancel_asked, true)))
                    .collect()
            }
            Source::Mirror { net, .. } => net.mirror.firings_waiting(transition),
        };
        waiting.into_iter().min()
    }

    /// How many firings are between tries.
    pub(crate) fn between_tries_count(&self) -> usize {
        match self.source {
            Source::Local(net) => net.firings_between_tries().len(),
            Source::Mirror { net, .. } => net.mirror.between_tries_count(),
        }
    }

    /// Whether a firing of `transition` is between tries.
    pub(crate) fn is_between_tries(&self, transition: TransitionId) -> bool {
        self.firings_between_tries()
            .iter()
            .any(|each| each.transition == transition)
    }

    /// Every firing reserved, by its id, with its transition and when it
    /// was reserved, in the order reserved: [`Net::firings_reserved`], or
    /// for a mirror what its state's `reserved` and the `reserved`
    /// notifications since told, less those launched or ended.
    pub fn firings_reserved(&self) -> Vec<(FiringId, TransitionId, Option<LaunchTime>)> {
        match self.source {
            Source::Local(net) => net
                .firings_reserved()
                .into_iter()
                .map(|each| (each.firing, each.transition, Some(each.reserved_at)))
                .collect(),
            Source::Mirror { net, .. } => net.mirror.firings_reserved(),
        }
    }

    /// How many firings are reserved and wait for their launch.
    pub fn reserved_count(&self) -> usize {
        match self.source {
            Source::Local(net) => net.firings_reserved().len(),
            Source::Mirror { net, .. } => net.mirror.reserved_count(),
        }
    }

    /// Whether a firing of `transition` is reserved and waits for its
    /// launch.
    pub fn is_reserved(&self, transition: TransitionId) -> bool {
        self.firings_reserved()
            .iter()
            .any(|(_, t, _)| *t == transition)
    }

    /// A token rendered for display, or `None` if it is not in `place`
    /// and no firing reserved took it from there.
    pub fn label(&self, place: PlaceId, token: TokenId) -> Option<String> {
        match self.source {
            Source::Local(net) => net
                .label(place, token)
                .or_else(|| local_reserved(net, place, token).map(|taken| taken.label())),
            Source::Mirror { net, .. } => net.mirror.label(place, token),
        }
    }

    /// The fill a token's runtime gave it: for a remote net its `fill`
    /// (protocol §5.3), when it is `#rrggbb`; for a net in process the
    /// fill of the style its place is declared with (`Net::style`,
    /// DESIGN §3.7). `None` for a token without one, one whose fill
    /// cannot be read, and one that is not in `place`, which keeps the
    /// theme's colour.
    pub fn fill(&self, place: PlaceId, token: TokenId) -> Option<Color> {
        match self.source {
            Source::Local(net) => net
                .style(place, token)
                .or_else(|| local_reserved(net, place, token).and_then(|taken| taken.style()))
                .and_then(|style| style.fill)
                .map(rgb_colour),
            Source::Mirror { net, .. } => net.mirror.fill(place, token).and_then(parse_colour),
        }
    }

    /// How a place is drawn, as the net declares it (protocol §5.1,
    /// `places[].style`): a rule the viewer evaluates, the one so far
    /// filling the place with the fill of the one token it holds. `None`
    /// for a place drawn as any other, or one the net does not have.
    pub fn place_style(&self, place: PlaceId) -> Option<PlaceStyle> {
        match self.source {
            Source::Local(net) => net
                .places()
                .find(|(id, _)| *id == place)
                .and_then(|(_, info)| info.style),
            Source::Mirror { net, .. } => net.mirror.place(place).and_then(|record| record.style),
        }
    }

    /// The controls the net declares, in declaration order (DESIGN
    /// §3.11): what the legend draws. Empty for a net that declares none.
    pub fn controls(&self) -> Vec<ControlInfo> {
        match self.source {
            Source::Local(net) => ControlInfo::of_net(net),
            Source::Mirror { net, .. } => net.mirror.controls.clone(),
        }
    }

    /// How many of `place`'s tokens the connection's filter lets through,
    /// while the net shown is projected through one (`set_filter`, DESIGN
    /// §3.6): read from the last state or count and kept since by the
    /// tokens that came and went. `None` when the net is not projected.
    pub fn projected_matching(&self, place: PlaceId) -> Option<usize> {
        match self.source {
            Source::Local(_) => None,
            Source::Mirror { net, .. } => net.projected_matching(place),
        }
    }

    /// How many of `place`'s tokens the view can know about: all of them
    /// for a net in process, the listed prefix for a remote net (DESIGN
    /// §4.3). Tokens past it have no entities, and nothing is known of their
    /// keys.
    pub(crate) fn known(&self, place: PlaceId) -> usize {
        match self.source {
            Source::Local(net) => net.count(place),
            Source::Mirror { net, .. } => net.mirror.known(place),
        }
    }

    /// A token's keys, or `None` if it is not in `place`, or its place
    /// declares none (DESIGN §3.6). A net in process derives them now
    /// (`Net::keys`); a remote one answers with the keys the last entry that
    /// listed the token carried.
    pub fn keys(&self, place: PlaceId, token: TokenId) -> Option<Keys> {
        match self.source {
            Source::Local(net) => net.keys(place, token),
            Source::Mirror { net, .. } => net.mirror.keys(place, token).cloned(),
        }
    }

    /// The values `key` takes over the net's tokens, in order of first
    /// appearance (place order, then token order): what a filter bar makes
    /// its toggles and tabs of. Empty for a key no place declares.
    ///
    /// A net in process answers from its index (`Net::distinct_values`). A
    /// remote net answers with the last `distinct` its process answered in
    /// this generation ([`RemoteNet::fetch_distinct`]), then any value of
    /// the tokens the mirror knows that it lacks; before an answer, with the
    /// known tokens' values alone, which are all of them unless a place holds
    /// more tokens than the mirror knows.
    pub fn distinct(&self, key: &str) -> Vec<KeyValue> {
        match self.source {
            Source::Local(net) => net.distinct_values(key, None),
            Source::Mirror { net, .. } => {
                let mut values: Vec<KeyValue> =
                    net.distinct_answer(key).unwrap_or_default().to_vec();
                for value in net.mirror.distinct(key) {
                    if !values.contains(&value) {
                        values.push(value);
                    }
                }
                values
            }
        }
    }

    /// Whether `key` is a number with a fraction, which is compared by
    /// order only, so that no filter asks it for a value (protocol §13.2):
    /// whether some place declares it with that kind ([`KeyKind::Float`],
    /// `"real"` on the wire), before any token has a value.
    pub fn is_fraction_key(&self, key: &str) -> bool {
        match self.source {
            Source::Local(net) => net.places().any(|(_, info)| {
                info.keys
                    .iter()
                    .any(|info| info.name == key && info.kind == KeyKind::Float)
            }),
            Source::Mirror { net, .. } => net.mirror.is_fraction_key(key),
        }
    }

    /// Whether `query` keeps a token: it is in a place the query covers
    /// ([`places`](Query::places), [`prefix`](Query::prefix)), and its
    /// filter, if it has one, accepts the token's keys as protocol §13.2
    /// says. A place that does not declare a key the filter names keeps
    /// nothing, as in a query. The viewer asks with the keys alone, from
    /// either source, so a comparison with a net parameter and a
    /// designer's filter keep nothing: it knows no parameter's value and no
    /// function. A token that is not in `place` is asked as one without
    /// keys would be.
    pub fn matches(&self, query: &Query, place: PlaceId, token: TokenId) -> bool {
        if query
            .places
            .as_ref()
            .is_some_and(|places| !places.contains(&place))
        {
            return false;
        }
        if query.prefix.is_none() && query.filter.is_none() {
            return true;
        }
        let Some(info) = self.place(place) else {
            return false;
        };
        if let Some(prefix) = &query.prefix
            && !info.name.starts_with(prefix.as_str())
        {
            return false;
        }
        query.filter.as_ref().is_none_or(|filter| {
            crate::filter::accepts(
                filter,
                &info.keys,
                &self.keys(place, token).unwrap_or_default(),
            )
        })
    }

    /// The nets a token holds, in the token's own order, or `None` for a
    /// token that holds none, or is not in `place` (DESIGN §3.5). A remote
    /// token that arrived by a notification has none until the read its
    /// arrival asks for is answered.
    pub fn inner_nets(&self, place: PlaceId, token: TokenId) -> Option<Vec<InnerNet>> {
        let nets: Vec<InnerNet> = match self.source {
            Source::Local(net) => net
                .nested(place, token)?
                .into_iter()
                .map(|(name, inner)| InnerNet {
                    name: name.to_string(),
                    nested_id: inner.id().to_string(),
                    path: None,
                    template: local_template(inner),
                    count: tokens_in(inner),
                })
                .collect(),
            Source::Mirror { net, remote, .. } => net
                .mirror
                .inner_nets(place, token)?
                .iter()
                .map(|net| InnerNet {
                    name: net.name.clone(),
                    nested_id: net.nested_id.clone(),
                    // A net in process has no paths.
                    path: remote.map(|_| net.path.clone()),
                    template: net.template.clone(),
                    count: net.count,
                })
                .collect(),
        };
        (!nets.is_empty()).then_some(nets)
    }

    /// How many tokens the nets a token holds hold between them: what its
    /// badge shows while it is hovered or selected, and its tooltip and
    /// the inspector say. `None` for a token that holds no nets, or is not
    /// in `place`.
    pub fn inner_count(&self, place: PlaceId, token: TokenId) -> Option<usize> {
        match self.source {
            Source::Local(net) => {
                let nets = net.nested(place, token)?;
                (!nets.is_empty()).then(|| nets.iter().map(|(_, inner)| tokens_in(inner)).sum())
            }
            Source::Mirror { net, .. } => net.mirror.inner_count(place, token),
        }
    }

    /// The subnet a subnet place holds (DESIGN §3.12), as the fields a
    /// token's net has: its name is the subnet place's, its nested id the
    /// subnet's `NetId` for a net in process and the protocol's nested id
    /// for a remote one, and `count` the tokens in its places, its ports
    /// included and the subnets inside it left to their own counts. `None`
    /// for a place that holds no subnet, or one the source cannot describe.
    pub fn subnet(&self, place: PlaceId) -> Option<InnerNet> {
        match self.source {
            Source::Local(net) => {
                let subnet = net.subnet(place)?;
                let name = net
                    .places()
                    .find(|(id, _)| *id == place)
                    .map(|(_, info)| info.name.to_string())
                    .unwrap_or_default();
                Some(InnerNet {
                    name,
                    nested_id: subnet.id().to_string(),
                    path: None,
                    template: local_template(subnet),
                    count: tokens_in(subnet),
                })
            }
            Source::Mirror { net, remote, .. } => {
                let record = net.mirror.place(place)?;
                let subnet = record.subnet.as_ref()?;
                Some(InnerNet {
                    name: record.name.clone(),
                    nested_id: subnet.nested_id.clone(),
                    // A net in process has no paths.
                    path: remote.map(|_| subnet.path.clone()),
                    template: subnet.template.clone(),
                    count: subnet.count,
                })
            }
        }
    }

    /// What the subnets of a remote net's subnet places did in this frame
    /// (DESIGN §3.12), read and never drained, since the canvas, a pane and
    /// the thumbnail may all draw one net. Empty for a net in process,
    /// whose subnets' events come in its log as `Event::Subnet`.
    pub(crate) fn subnet_activity(&self) -> &'a [SubnetActivity] {
        match self.source {
            Source::Local(_) => &[],
            Source::Mirror { net, .. } => &net.mirror.subnet_activity,
        }
    }

    /// The places this net has for the ports of the subnet place
    /// `subnet`, in the subnet's declaration order; empty for any other
    /// place.
    pub fn ports(&self, subnet: PlaceId) -> Vec<PlaceId> {
        self.places()
            .into_iter()
            .filter(|place| place.kind == PlaceKind::Port(subnet))
            .map(|place| place.id)
            .collect()
    }

    /// The place this net has for the port that is the place `inner` of
    /// the subnet of `subnet`: what an event the subnet told, in its own
    /// ids, is about out here. `None` for a place of the subnet that is not
    /// a port, and for a source that cannot say.
    pub(crate) fn window_of(&self, subnet: PlaceId, inner: PlaceId) -> Option<PlaceId> {
        match self.source {
            Source::Local(net) => {
                let name = net
                    .subnet(subnet)?
                    .places()
                    .find(|(id, _)| *id == inner)?
                    .1
                    .name;
                net.places()
                    .find(|(_, info)| info.port_of == Some(subnet) && info.name == name)
                    .map(|(id, _)| id)
            }
            Source::Mirror { net, .. } => net.mirror.window_of(subnet, inner),
        }
    }

    /// Whether the transition's switch is on.
    pub fn is_switched_on(&self, transition: TransitionId) -> bool {
        match self.source {
            Source::Local(net) => net.is_switched_on(transition),
            Source::Mirror { net, .. } => net
                .mirror
                .transition(transition)
                .is_some_and(|t| t.switched_on),
        }
    }

    /// Whether a firing of the transition is in flight, however many are.
    pub fn is_in_flight(&self, transition: TransitionId) -> bool {
        match self.source {
            Source::Local(net) => net.is_in_flight(transition),
            Source::Mirror { net, .. } => net
                .mirror
                .transition(transition)
                .is_some_and(|t| t.in_flight),
        }
    }

    /// Every firing in flight, by its id, with its transition and when it
    /// was launched, in the order they were launched:
    /// [`Net::firings_in_flight`], or for a mirror what its state's
    /// `in_flight` and the `launched` notifications since told.
    pub(crate) fn firings_in_flight(&self) -> Vec<(FiringId, TransitionId, Option<LaunchTime>)> {
        match self.source {
            Source::Local(net) => net
                .firings_in_flight()
                .into_iter()
                .map(|each| (each.firing, each.transition, Some(each.launched_at)))
                .collect(),
            Source::Mirror { net, .. } => net.mirror.firings_in_flight(),
        }
    }

    /// The firings that hold the token `token` of `place`, oldest first,
    /// each with its transition and, when it is a firing of another net
    /// (the other side of a port), that net: [`Net::token_held_by`], or as
    /// a mirror keeps them. Empty for a token free.
    ///
    /// A token a firing reserved or between tries took is drawn in its
    /// place until the launch, and is held by that firing: it is named too.
    /// Each holder says whether its firing is reserved or between tries, as
    /// the library or the wire tells it, a firing of another net's too.
    pub(crate) fn token_holders(&self, place: PlaceId, token: TokenId) -> Vec<HolderSummary> {
        match self.source {
            Source::Local(net) => {
                let holders = local_holders(net, net.token_held_by(place, token));
                let own = Some(net.id().to_string());
                let mut summaries: Vec<HolderSummary> = holders
                    .iter()
                    .map(|holder| HolderSummary::of(holder, |id| local_net_words(net, &own, id)))
                    .collect();
                let took =
                    |tokens: &[InputToken]| crate::mirror::taken(tokens).contains(&(place, token));
                let reservation = net
                    .firings_reserved()
                    .into_iter()
                    .find(|each| took(&each.tokens))
                    .map(|each| (each.firing, each.transition, false));
                let between = || {
                    net.firings_between_tries()
                        .into_iter()
                        .find(|each| took(&each.tokens))
                        .map(|each| (each.firing, each.transition, true))
                };
                if let Some((firing, transition, between_tries)) = reservation.or_else(between) {
                    summaries.push(HolderSummary {
                        firing,
                        transition: net
                            .transitions()
                            .find(|(t, _)| *t == transition)
                            .map(|(_, info)| info.name.to_string())
                            .unwrap_or_default(),
                        net: None,
                        reserved: !between_tries,
                        between_tries,
                    });
                }
                summaries
            }
            Source::Mirror { net, .. } => {
                let mirror = &net.mirror;
                let mut summaries: Vec<HolderSummary> = mirror
                    .holders_of(place, token)
                    .iter()
                    .map(|holder| HolderSummary::of(holder, |id| mirror.holder_net_words(id)))
                    .collect();
                if let Some((firing, transition, between_tries)) =
                    mirror.reservation_of(place, token)
                {
                    summaries.push(HolderSummary {
                        firing,
                        transition: mirror
                            .transition(transition)
                            .map(|record| record.name.clone())
                            .unwrap_or_default(),
                        net: None,
                        reserved: !between_tries,
                        between_tries,
                    });
                }
                summaries
            }
        }
    }

    /// The firings that hold this net, for a net inside another that a
    /// firing holds through the token that carries it, directly or deeper:
    /// as its mirror keeps them, and, for a remote view, after those of the
    /// views above it, the net nearest the loaded net first (protocol
    /// §12.3). Empty for a net no firing holds, and for a net in process,
    /// which no firing holds.
    pub(crate) fn held_by(&self) -> Vec<HolderSummary> {
        match self.source {
            Source::Local(_) => Vec::new(),
            Source::Mirror { remote, net, .. } => {
                let around = remote.map_or_else(Vec::new, |remote| remote.held_around(net));
                around
                    .iter()
                    .chain(&net.mirror.held_by)
                    .map(|holder| HolderSummary::of(holder, |id| net.mirror.holder_net_words(id)))
                    .collect()
            }
        }
    }

    /// Whether the transition is enabled with an enabling degree of 0,
    /// waiting for a free token: every token it fits is in use (its
    /// status's `waiting_for_free_token`, [`Net::transition_status`]).
    pub fn is_waiting_for_free_token(&self, transition: TransitionId) -> bool {
        match self.source {
            Source::Local(net) => self
                .status(net, transition)
                .is_some_and(|status| status.waiting_for_free_token),
            Source::Mirror { net, .. } => net
                .mirror
                .transition(transition)
                .is_some_and(|t| t.waiting_for_free_token),
        }
    }

    /// Whether the transition waits for a thread: firable, its tokens
    /// free, and its transition function does not fit the thread limit, or
    /// runs on a thread while the system refuses one
    /// ([`Net::is_waiting_for_thread`], which says both; or the remote
    /// net's `waiting_for_thread`, and the loaded net's `threads.refused`).
    pub fn is_waiting_for_thread(&self, transition: TransitionId) -> bool {
        self.is_waiting_for_thread_at(transition, crate::clock::now())
    }

    /// Whether the transition waits for a thread at `now`, the viewer's own
    /// time ([`is_waiting_for_thread`](NetView::is_waiting_for_thread)). A
    /// remote net's entry says what its net told last, which in a net
    /// inside the loaded one is not told again when the refusal alone
    /// changes (protocol §5.2), so while the system refuses a thread every
    /// transition firable at `now` whose function runs on a thread, its
    /// tokens free, waits for one here, whatever its entry says.
    pub(crate) fn is_waiting_for_thread_at(
        &self,
        transition: TransitionId,
        now: std::time::SystemTime,
    ) -> bool {
        match self.source {
            Source::Local(net) => net.is_waiting_for_thread(transition),
            Source::Mirror { net, .. } => net.mirror.transition(transition).is_some_and(|t| {
                t.waiting_for_thread
                    || (t.runs == Some(petritype::Runs::Thread)
                        && !t.waiting_for_free_token
                        && self.thread_refused()
                        && mirror_firable(net, transition, self.reading_at(now)))
            }),
        }
    }

    /// The thread limit, the threads in use and whether the system refuses
    /// a thread, which are the tree's: a net in process's
    /// ([`ThreadLimit::of_net`]), and a net inside one that of the net it
    /// is inside, read now; a remote net's as the loaded net's last state
    /// and `enabled` said, for a net inside it too, whose own state alone
    /// tells them; `None` before a state has said.
    pub fn thread_limit(&self) -> Option<ThreadLimit> {
        match self.source {
            Source::Local(net) => Some(ThreadLimit::of_net(net)),
            Source::Mirror {
                remote, outer, net, ..
            } => remote
                .and_then(|remote| remote.outer().mirror.threads.clone())
                .or_else(|| outer.map(ThreadLimit::of_net))
                .or_else(|| net.mirror.threads.clone()),
        }
    }

    /// Whether the system refuses a thread in the net's tree, so that every
    /// firable transition whose function runs on a thread waits for one
    /// ([`ThreadLimit::refused`]).
    pub fn thread_refused(&self) -> bool {
        self.thread_limit().is_some_and(|threads| threads.refused)
    }

    /// The transition's priority as declared, a number or a function, or
    /// `None` when the source does not say or the net has no such
    /// transition.
    pub fn declared_priority(&self, transition: TransitionId) -> Option<PrioritySummary> {
        match self.source {
            Source::Local(net) => net
                .transitions()
                .find(|(t, _)| *t == transition)
                .map(|(_, info)| PrioritySummary::of(info.priority)),
            Source::Mirror { net, .. } => net
                .mirror
                .transition(transition)
                .and_then(|t| t.declared_priority.clone()),
        }
    }

    /// The enabled transitions, in declaration order: those whose arcs,
    /// guard and switch would let them fire, whatever their priority. A net
    /// in process tells it as a reader does ([`Net::transition_statuses`]),
    /// a transition whose guard or a filter fails not enabled, the failure
    /// going no further; a remote net as its state and its `enabled`
    /// notifications said.
    pub fn enabled(&self) -> Vec<TransitionId> {
        match self.source {
            Source::Local(net) => ids_where(&self.statuses(net), |status| status.enabled),
            Source::Mirror { net, .. } => net.mirror.enabled(),
        }
    }

    /// The firable transitions, in declaration order: enabled, and held
    /// back by no transition of higher priority in the net that is firable
    /// or has a firing in flight. A step, a named fire or a press launches
    /// only a firable transition. A net in process tells it as a reader does
    /// ([`Net::transition_statuses`]), a transition whose priority function
    /// fails not firable and holding nothing back; a remote net as its state
    /// and its `enabled` notifications said.
    pub fn firable(&self) -> Vec<TransitionId> {
        self.firable_at(crate::clock::now())
    }

    /// The firable transitions at `now`, the viewer's own time
    /// ([`firable`](NetView::firable)). A net in process reads its own
    /// clock. A remote net's are as it told them, and a timed transition
    /// its clock's reading has brought due since, with no event to say so:
    /// enabled, due by then, and neither outranked nor failed.
    pub(crate) fn firable_at(&self, now: std::time::SystemTime) -> Vec<TransitionId> {
        match self.source {
            Source::Local(net) => ids_where(&self.statuses(net), |status| status.firable),
            Source::Mirror { net, .. } => {
                let reading = self.reading_at(now);
                self.enabled()
                    .into_iter()
                    .filter(|&transition| mirror_firable(net, transition, reading))
                    .collect()
            }
        }
    }

    /// How the net breaks a tie among the transitions it could launch when
    /// it has no selector, fixed when it was built: [`Net::tie_break`], or
    /// the topology's `tie_break`.
    pub fn tie_break(&self) -> TieBreakSummary {
        match self.source {
            Source::Local(net) => TieBreakSummary::of(net.tie_break()),
            Source::Mirror { net, .. } => net.mirror.tie_break.clone(),
        }
    }

    /// The name of the net's selector, which chooses in the tie-break's
    /// place, or `None` for a net without one: [`Net::selector_name`], or
    /// the topology's `selector`.
    pub fn selector_name(&self) -> Option<String> {
        match self.source {
            Source::Local(net) => net.selector_name().map(str::to_string),
            Source::Mirror { net, .. } => net.mirror.selector.clone(),
        }
    }

    /// The priority of the transition's binding right now, or `None` if
    /// it has no binding, its guard or a filter failed, the source does not
    /// know it or the net has no such transition. A net in process gives a
    /// `NaN` or an infinity as it is ([`local_priority`]); a runner leaves a
    /// priority that is not a finite number out of its state (protocol
    /// §5.2), so a remote net's is `None` for both.
    pub fn priority_of(&self, transition: TransitionId) -> Option<f64> {
        match self.source {
            Source::Local(net) => self
                .status(net, transition)
                .and_then(|status| local_priority(net, transition, &status)),
            Source::Mirror { net, .. } => {
                net.mirror.transition(transition).and_then(|t| t.priority)
            }
        }
    }

    /// Whether the transition's priority function failed when the net
    /// asked it of the binding a launch would take (it panicked, or
    /// answered what is not a finite number), which makes it not firable,
    /// holding nothing back and outranked by nothing: its status's
    /// `priority_failed` ([`Net::transition_status`]), or the remote net's
    /// `priority_failed`.
    pub(crate) fn priority_failed(&self, transition: TransitionId) -> bool {
        match self.source {
            Source::Local(net) => self
                .status(net, transition)
                .is_some_and(|status| status.priority_failed),
            Source::Mirror { net, .. } => net
                .mirror
                .transition(transition)
                .is_some_and(|t| t.priority_failed),
        }
    }

    /// The transitions whose guard or one of their filters failed as their
    /// enabling was worked out, which tells them not enabled, not firable
    /// and holding nothing back, in declaration order: for a net in process
    /// each status's `enabling_failed`, from one reading of them all
    /// ([`Net::transition_statuses`]); for a remote net, its
    /// `enabling_failed`.
    pub(crate) fn enabling_failures(&self) -> Vec<TransitionId> {
        let ids = |failed: Vec<bool>| -> Vec<TransitionId> {
            failed
                .into_iter()
                .enumerate()
                .filter(|(_, failed)| *failed)
                .filter_map(|(index, _)| u32::try_from(index).ok().map(TransitionId::new))
                .collect()
        };
        match self.source {
            Source::Local(net) => ids(self
                .statuses(net)
                .iter()
                .map(|status| status.enabling_failed)
                .collect()),
            Source::Mirror { net, .. } => ids(net
                .mirror
                .transitions
                .iter()
                .map(|t| t.enabling_failed)
                .collect()),
        }
    }

    /// What holds back an enabled transition by priority, as the library
    /// names it (its status's `outranked_by`, [`Net::transition_status`],
    /// or the remote net's `outranked_by`): `None` for one nothing
    /// outranks.
    pub(crate) fn outranked_by(&self, transition: TransitionId) -> Option<Outranker> {
        match self.source {
            Source::Local(net) => self
                .status(net, transition)
                .and_then(|status| local_outranker(net, &status)),
            Source::Mirror { net, .. } => net
                .mirror
                .transition(transition)
                .and_then(|t| t.outranked_by.clone()),
        }
    }

    /// Whether Reset may rebuild the net: for a net in process, whether it
    /// was declared resettable; for a remote net, whether the connection is
    /// live, because the net process rebuilds from its own factory.
    pub fn is_resettable(&self) -> bool {
        match self.source {
            Source::Local(net) => net.is_resettable(),
            Source::Mirror { resettable, .. } => resettable,
        }
    }

    /// Whether the net is **encapsulated**, as every net is unless it declares
    /// itself exposed: from outside it (the program, a runner's requests, a
    /// transition function of a net around it) tokens are put, taken,
    /// removed or replaced only at its ports, and a net that marks none
    /// takes nothing from outside (petritype DESIGN §6.9, protocol §5.1 and
    /// §12.7; DESIGN §3.17 here). A net in process answers with
    /// [`Net::is_encapsulated`]; a remote net, a token's net and a subnet
    /// as their own topology says, encapsulated without `exposed`.
    pub fn is_encapsulated(&self) -> bool {
        match self.source {
            Source::Local(net) => net.is_encapsulated(),
            Source::Mirror { net, .. } => net.mirror.encapsulated,
        }
    }

    /// Whether the net's definition declares it exposed, so that anyone
    /// outside it may write to any of its places: [`Net::is_exposed`] in
    /// process, the topology's `exposed` over a connection. The opposite of
    /// [`is_encapsulated`](NetView::is_encapsulated).
    pub fn is_exposed(&self) -> bool {
        match self.source {
            Source::Local(net) => net.is_exposed(),
            Source::Mirror { net, .. } => net.mirror.exposed,
        }
    }

    /// The net itself, if it is in process. Anything only such a net can
    /// answer (`token::<T>`, `json`) goes through here.
    pub fn local(&self) -> Option<&'a Net> {
        match self.source {
            Source::Local(net) => Some(net),
            Source::Mirror { .. } => None,
        }
    }

    /// The remote net, if the source is one. What only a remote net can
    /// say (its runtime, its phase, the last heartbeat) goes through here.
    /// For a view of an inner view's net it is the connection, whose
    /// methods about "the net shown" are about the canvas's.
    pub fn remote(&self) -> Option<&'a RemoteNet> {
        match self.source {
            Source::Local(_) => None,
            Source::Mirror { remote, .. } => remote,
        }
    }

    /// A remote token's full value, once `get_token` has answered for it
    /// in this generation of the net viewed; `None` for a net in process.
    pub fn token_value(&self, token: TokenId) -> Option<&'a TokenValue> {
        self.followed()?.token_value(token)
    }

    /// Whether `get_token` failed for this remote token in this generation.
    pub(crate) fn token_unfetchable(&self, token: TokenId) -> bool {
        self.followed()
            .is_some_and(|net| net.token_unfetchable(token))
    }
}

/// A style's fill as a colour to draw with.
pub(crate) fn rgb_colour(Rgb(red, green, blue): Rgb) -> Color {
    Color::srgb_u8(red, green, blue)
}

/// A CSS hex colour, `#rrggbb` (protocol §5.3), as a colour to draw with;
/// `None` for anything else, which is ignored.
pub(crate) fn parse_colour(text: &str) -> Option<Color> {
    let hex = text.strip_prefix('#')?;
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
    Some(Color::srgb_u8(byte(0)?, byte(2)?, byte(4)?))
}

/// A view of whichever source is present: for a net in process, of the
/// inner net the canvas descended into, if it did (DESIGN §3.5).
///
/// # Panics
///
/// If neither or both are.
fn pick<'a>(
    local: Option<&'a NetRes>,
    remote: Option<&'a RemoteNet>,
    views: Option<&'a LocalViews>,
) -> NetView<'a> {
    match (local, remote) {
        (Some(local), None) => match views {
            Some(views) => views
                .canvas_net_view(&local.0)
                .unwrap_or_else(|| views.outer_view(&local.0)),
            None => NetView::of_local(&local.0),
        },
        (None, Some(remote)) => NetView::of_remote(remote),
        (None, None) => panic!("{NO_SOURCE}"),
        (Some(_), Some(_)) => panic!("{BOTH_SOURCES}"),
    }
}

/// Checks at startup that exactly one source is present, so that a missing
/// or doubled resource is reported plainly before anything else runs.
pub(crate) fn check_source(local: Option<Res<NetRes>>, remote: Option<Res<RemoteNet>>) {
    match (local.is_some(), remote.is_some()) {
        (false, false) => panic!("{NO_SOURCE}"),
        (true, true) => panic!("{BOTH_SOURCES}"),
        _ => {}
    }
}

/// Asks the net in process to keep its record of events, which the mirror
/// drains every frame, if it does not: a net that nothing observes builds
/// no event ([`Net::record_events`]). At startup and at the start of every
/// frame, so that a net an app swaps into [`NetRes`] is shown moving too.
pub(crate) fn keep_record(mut local: ResMut<NetRes>) {
    if !local.0.records_events() {
        local.0.record_events(true);
    }
}

/// A place as a [`PlaceSummary`].
fn place_summary(net: &Net, id: PlaceId, info: PlaceInfo<'_>) -> PlaceSummary {
    PlaceSummary {
        id,
        name: info.name.to_string(),
        type_name: info.type_name.to_string(),
        count: info.count,
        serializable: info.serializable,
        nested: info.nested,
        stepping: info.stepping,
        keys: key_summaries(info.keys),
        kind: kind_of(&info),
        port: info.port,
        group: info.group.map(str::to_string),
        capacity: info.capacity,
        minimum: info.minimum,
        holding: local_holding(net, id, info.capacity),
    }
}

/// What a place of a net in process holds against its capacity beside its
/// tokens present, or `None` for a place with no capacity, which the
/// protocol tells nothing of either.
pub(crate) fn local_holding(
    net: &Net,
    id: PlaceId,
    capacity: Option<u32>,
) -> Option<HoldingSummary> {
    capacity?;
    let holding = net.holding(id);
    Some(HoldingSummary::new(holding.out, holding.coming))
}

/// Why a transition of a net in process is held back by a place's limit
/// alone, as its status says (`held_back`), or `None` where it is enabled
/// or something else holds it back.
pub(crate) fn local_held_back(status: &TransitionStatus) -> Option<HeldBackSummary> {
    status
        .held_back
        .as_ref()
        .and_then(HeldBackSummary::of_reason)
}

/// The keys a net in process says a place declares, as [`KeySummary`]s.
pub(crate) fn key_summaries(keys: &[petritype::KeyInfo]) -> Vec<KeySummary> {
    keys.iter()
        .map(|key| KeySummary::new(key.name, key.kind, key.optional))
        .collect()
}

/// What kind of place a net in process says a place is.
pub(crate) fn kind_of(info: &PlaceInfo<'_>) -> PlaceKind {
    match (info.subnet, info.port_of) {
        (true, _) => PlaceKind::Subnet,
        (false, Some(subnet)) => PlaceKind::Port(subnet),
        (false, None) => PlaceKind::Ordinary,
    }
}

/// The place of its subnet that the port `window` of a net in process is,
/// in the subnet's own ids: the subnet's place of the port's name, names
/// being unique within the subnet.
pub(crate) fn port_in(net: &Net, window: PlaceId) -> Option<PlaceId> {
    let (_, info) = net.places().find(|(id, _)| *id == window)?;
    net.subnet(info.port_of?)?.place_named(info.name)
}

/// How many tokens a net in process holds, over all its places: its ports
/// included, the places it has for the ports of its own subnet places left
/// out, since those tokens are their subnets' and counted there (protocol
/// §12.7).
pub(crate) fn tokens_in(net: &Net) -> usize {
    net.places()
        .filter(|(_, info)| info.port_of.is_none())
        .map(|(_, info)| info.count)
        .sum()
}

/// The priority of a transition of a net in process, asked of its binding:
/// `None` for one with no binding, and for one whose guard or a filter
/// failed as its `status` was worked out, which has none to ask of. A
/// priority function that answers `NaN` or an infinity is an error to the
/// core, since a priority is a finite number, and a step that meets it
/// fails; the viewer shows that priority as the number it is, for the
/// inspector to say so.
pub(crate) fn local_priority(
    net: &Net,
    transition: TransitionId,
    status: &TransitionStatus,
) -> Option<f64> {
    if status.enabling_failed {
        return None;
    }
    match net.priority_of(transition) {
        Ok(priority) => priority,
        Err(SelectionFailed {
            why: SelectionFault::NanPriority { .. },
            ..
        }) => Some(f64::NAN),
        Err(SelectionFailed {
            why: SelectionFault::InfinitePriority { .. },
            ..
        }) => Some(f64::INFINITY),
        Err(failed) => {
            warn!("the priority of a transition could not be read: {failed}");
            None
        }
    }
}

/// What the count beside a place says of the tokens a firing holds there
/// (DESIGN §3.19), which the library and the wire do not count as the
/// drawing shows them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct HeldInPlace {
    /// The tokens a firing reserved took from the place, drawn there until
    /// the launch: the place's count leaves them out.
    pub(crate) reserved: usize,
    /// The tokens drawn there that a firing holds, those among them.
    pub(crate) held: usize,
}

/// What the count beside each place says of its held tokens
/// ([`NetView::held_in`]), kept for a net in process until it changes,
/// since asking it of every token every frame would cost; a mirror's are
/// at hand, and asked afresh.
#[derive(Debug, Default)]
pub(crate) struct HeldTally {
    key: Option<(Epoch, u64)>,
    places: HashMap<PlaceId, HeldInPlace>,
}

impl HeldTally {
    /// The held tokens of `place` of `net`.
    pub(crate) fn of(&mut self, net: &NetView, place: PlaceId) -> HeldInPlace {
        let Some(key) = net.in_process_key() else {
            return net.held_in(place);
        };
        if self.key != Some(key) {
            self.places.clear();
            self.key = Some(key);
        }
        *self
            .places
            .entry(place)
            .or_insert_with(|| net.held_in(place))
    }
}

/// A firing that holds a token or a net, as the inspector and the tooltip
/// say it: `firing 7 of Sort`, with ` in the subnet Kiln` after it for a
/// firing of another net.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HolderSummary {
    /// The firing's id, in its own net.
    pub(crate) firing: FiringId,
    /// Its transition's name.
    pub(crate) transition: String,
    /// The net it is a firing of, in words, when that is another net than
    /// the one asked.
    pub(crate) net: Option<String>,
    /// Whether the firing is reserved and waits for its launch, rather
    /// than in flight, as its holder says.
    pub(crate) reserved: bool,
    /// Whether the firing is between tries, rather than in flight, as its
    /// holder says.
    pub(crate) between_tries: bool,
}

impl HolderSummary {
    /// `holder` as the viewer says it, `net` naming a net by its nested id
    /// (`None` the outer one), or giving `None` for the net asked.
    fn of(holder: &WireHolder, net: impl Fn(Option<&str>) -> Option<String>) -> Self {
        HolderSummary {
            firing: FiringId::new(holder.firing),
            transition: holder.transition.clone(),
            net: net(holder.nested_id.as_deref()),
            reserved: holder.reserved,
            between_tries: holder.between_tries,
        }
    }

    /// Several holders, the first named and the rest counted:
    /// `firing 7 of Sort (and 1 more)`.
    pub(crate) fn words(holders: &[HolderSummary]) -> Option<String> {
        let first = holders.first()?;
        let mut words = first.to_string();
        if holders.len() > 1 {
            words.push_str(&format!(" (and {} more)", holders.len() - 1));
        }
        Some(words)
    }
}

impl std::fmt::Display for HolderSummary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "firing {} of {}", self.firing.get(), self.transition)?;
        if let Some(net) = &self.net {
            write!(f, " in {net}")?;
        }
        Ok(())
    }
}

/// The net whose nested id is `id` in words, seen from the net in process
/// `net` (`own` its id): `None` for that net itself, and the subnet of a
/// subnet place by its place's name.
fn local_net_words(net: &Net, own: &Option<String>, id: Option<&str>) -> Option<String> {
    if id == own.as_deref() {
        return None;
    }
    let subnet = net.places().find_map(|(place, info)| {
        let subnet = net.subnet(place)?;
        (Some(subnet.id().to_string().as_str()) == id).then(|| info.name.to_string())
    });
    Some(match (subnet, id) {
        (Some(place), _) => format!("the subnet {place}"),
        (None, Some(id)) => format!("net {id}"),
        (None, None) => "the outer net".to_string(),
    })
}

/// What holds back a transition of a net in process by priority, as the
/// library names it in its status (`outranked_by`), with the outranking
/// transition's name.
pub(crate) fn local_outranker(net: &Net, status: &TransitionStatus) -> Option<Outranker> {
    let by = status.outranked_by.as_ref()?;
    Some(Outranker {
        name: net
            .transitions()
            .find(|(t, _)| *t == by.transition)
            .map(|(_, info)| info.name.to_string())?,
        priority: by.priority,
        firing: by.firing,
    })
}

/// The firings a net in process names holding a token or a net
/// ([`Net::token_held_by`], [`Net::net_held_by`]), as the wire names them:
/// each with its transition's name, in the net it is a firing of, and that
/// net's id as its nested id.
pub(crate) fn local_holders(net: &Net, holders: Vec<Holder>) -> Vec<WireHolder> {
    holders
        .into_iter()
        .map(|holder| WireHolder {
            firing: holder.firing.get(),
            transition: net_within(net, holder.net)
                .and_then(|inner| {
                    inner
                        .transitions()
                        .find(|(t, _)| *t == holder.transition)
                        .map(|(_, info)| info.name.to_string())
                })
                .unwrap_or_default(),
            nested_id: Some(holder.net.to_string()),
            reserved: holder.reserved,
            between_tries: holder.between_tries,
            cancel_asked: holder.cancel_asked,
        })
        .collect()
}

/// What each firing reserved or between tries in `net` took, by its id,
/// oldest first.
fn local_waiting_takes(net: &Net) -> Vec<(FiringId, Vec<PlacedToken>)> {
    let reserved = net
        .firings_reserved()
        .into_iter()
        .map(|firing| (firing.firing, crate::mirror::taken_by_arc(&firing.tokens)));
    let between = net
        .firings_between_tries()
        .into_iter()
        .map(|firing| (firing.firing, crate::mirror::taken_by_arc(&firing.tokens)));
    let mut takes: Vec<(FiringId, Vec<PlacedToken>)> = reserved.chain(between).collect();
    takes.sort_by_key(|(firing, _)| firing.get());
    takes
}

/// A token a firing reserved or between tries in `net` took from `place`,
/// as the net keeps it until the launch; `None` for any other.
fn local_reserved(net: &Net, place: PlaceId, token: TokenId) -> Option<petritype::TakenToken<'_>> {
    let reserved = local_waiting_takes(net)
        .into_iter()
        .any(|(_, took)| took.iter().any(|t| t.place == place && t.id == token));
    reserved.then(|| net.taken_token(place, token)).flatten()
}

/// The net `id`: `net` itself, or a net inside it, at any depth.
fn net_within(net: &Net, id: NetId) -> Option<&Net> {
    if net.id() == id {
        return Some(net);
    }
    net.places().find_map(|(place, _)| {
        let subnet = net.subnet(place).and_then(|subnet| net_within(subnet, id));
        subnet.or_else(|| {
            net.tokens(place).find_map(|(token, _)| {
                net.nested(place, token)?
                    .into_iter()
                    .find_map(|(_, inner)| net_within(inner, id))
            })
        })
    })
}

/// Whether a transition of a mirror, enabled, is firable at the clock's
/// `reading`: as it was told, or a timed one the reading has brought due
/// since, with no event to say so, neither outranked nor failed.
fn mirror_firable(net: &Followed, transition: TransitionId, reading: LaunchTime) -> bool {
    net.mirror.transition(transition).is_some_and(|t| {
        t.firable
            || (t.due.is_some_and(|due| due <= reading)
                && t.outranked_by.is_none()
                && !t.priority_failed
                && !t.timing_failed)
    })
}

/// Presses the control `control` of `net`, a net in process, with `value`
/// ([`Net::press`]): what it came to, or the answer to a press in which the
/// net's own code panicked, which the library lets go on: caught, and
/// answered as the Rust runner answers it. The control is asked, then its
/// command applied, each caught apart, so that a panic of the control's own
/// function is told from one its fire, launch or cancel meets, a guard's
/// say. A key that failed as what the press landed changed a net its token
/// carries is answered `key_failed`, what the press did standing. Both are
/// boxed, being larger than a result should be.
fn press_local(
    net: &mut Net,
    control: &str,
    value: Value,
) -> Result<Result<Pressed, Box<PressError>>, Box<PressAnswer>> {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let panicked = |payload: &(dyn std::any::Any + Send)| {
        let said = crate::said::press_panicked(control, payload);
        Box::new(PressAnswer::refused(control, "internal", said))
    };
    let command = match catch_unwind(AssertUnwindSafe(|| {
        net.press_asked(control, value).map_err(Box::new)
    })) {
        Ok(Ok(command)) => command,
        Ok(Err(refused)) => return Ok(Err(refused)),
        Err(payload) => return Err(panicked(payload.as_ref())),
    };
    let launches = matches!(
        command,
        Some(Command::Fire { .. } | Command::Launch { .. } | Command::Cancel { .. })
    );
    let applied = catch_unwind(AssertUnwindSafe(|| {
        net.press_applied(control, command, Launch::default())
            .map_err(Box::new)
    }));
    applied.map_err(|payload| match payload.downcast::<KeyRefused>() {
        Ok(refused) => {
            let error = NetError::KeyRefused {
                refused,
                also: Box::default(),
            };
            let said = crate::said::refusal(net, net, &error);
            Box::new(PressAnswer {
                line: crate::marked::refusal_line(net, net, &error),
                ..PressAnswer::refused(control, net_code(&error), said)
            })
        }
        Err(payload) if launches => {
            let act = crate::said::press_act(control);
            let said = crate::said::panicked(&act, payload.as_ref());
            Box::new(PressAnswer::refused(control, "net_function_failed", said))
        }
        Err(payload) => panicked(payload.as_ref()),
    })
}

/// What a net in process waits for, the library's answer
/// ([`Net::waiting`]), or `None` where a guard or a filter the answer asks
/// fails: the failure goes no further, as the Rust runner reads it, and the
/// transition's status says it ([`NetView::enabling_failures`]).
pub(crate) fn local_waiting(net: &Net) -> Option<petritype::Waiting> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| net.waiting()))
        .ok()
        .flatten()
}

/// The enabled transitions of a net in process, in declaration order, as a
/// reader tells them ([`Net::transition_statuses`]): a transition whose
/// guard or a filter fails is not enabled, and the failure goes no further,
/// where [`Net::enabled`] would let it go on.
pub(crate) fn local_enabled(net: &Net) -> Vec<TransitionId> {
    ids_where(&net.transition_statuses(), |status| status.enabled)
}

/// The transitions whose status `holds`, in declaration order.
fn ids_where(
    statuses: &[TransitionStatus],
    holds: impl Fn(&TransitionStatus) -> bool,
) -> Vec<TransitionId> {
    statuses
        .iter()
        .enumerate()
        .filter(|(_, status)| holds(status))
        .filter_map(|(index, _)| u32::try_from(index).ok().map(TransitionId::new))
        .collect()
}

/// The statuses of the net in process, kept for each change of it, so that
/// every system that reads them, in a frame and in the frames while the net
/// stands, shares one asking of the net ([`Net::transition_statuses`]).
/// Each asking is a piece of work of the library's, in which a guard or a
/// filter that failed before is asked again, its panic printed again, and
/// a transition that reads external state is asked again. A change is a
/// move of the net's version ([`Net::state_counter`]), which moves with
/// every change of the net and of every net inside it; another net in its
/// place; or its clock's reading coming to the next instant something is
/// due at, as the statuses or [`Net::next_due`] tell it, a timed
/// transition coming due or a transition that reads external state to be
/// asked again. Kept beside the net, in [`LocalViews`], and read by every
/// view of it the viewer's systems take ([`NetView::of_local_kept`]).
#[derive(Debug, Default)]
pub(crate) struct KeptStatuses(std::sync::Mutex<Option<Kept>>);

/// Statuses kept, and the change they stand until.
#[derive(Debug)]
struct Kept {
    /// The net they are of.
    net: petritype::NetId,
    /// Its version when they were read.
    version: u64,
    /// The first instant after the reading they were read at that
    /// something is due at; `None` where nothing is due later.
    until: Option<LaunchTime>,
    statuses: std::sync::Arc<[TransitionStatus]>,
}

impl KeptStatuses {
    /// The statuses of `net`, as kept since its last change, or read now.
    fn of(&self, net: &Net) -> std::sync::Arc<[TransitionStatus]> {
        let mut kept = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let reading = net.now();
        if let Some(kept) = kept.as_ref().filter(|kept| {
            kept.net == net.id()
                && kept.version == net.state_counter()
                && kept.until.is_none_or(|until| reading < until)
        }) {
            return std::sync::Arc::clone(&kept.statuses);
        }
        let statuses: std::sync::Arc<[TransitionStatus]> = net.transition_statuses().into();
        let until = statuses
            .iter()
            .filter_map(|status| status.due)
            .chain(net.next_due())
            .filter(|due| *due > reading)
            .min();
        *kept = Some(Kept {
            net: net.id(),
            version: net.state_counter(),
            until,
            statuses: std::sync::Arc::clone(&statuses),
        });
        statuses
    }
}

/// The template that built a net in process, which the core keeps only
/// with its `serde` feature.
#[cfg(feature = "serde")]
pub(crate) fn local_template(net: &Net) -> Option<String> {
    net.template().map(str::to_string)
}

/// Without the `serde` feature the core keeps no templates.
#[cfg(not(feature = "serde"))]
pub(crate) fn local_template(_net: &Net) -> Option<String> {
    None
}

/// A transition of a net in process as a [`TransitionSummary`], from its
/// definition and its status, which says its enabling degree, whether it
/// waits for a free token and what a place's limit holds it back by.
fn transition_summary(
    id: TransitionId,
    info: TransitionInfo<'_>,
    status: &TransitionStatus,
) -> TransitionSummary {
    let enabling_degree = status.enabling_degree;
    TransitionSummary {
        id,
        name: info.name.to_string(),
        switched_on: info.switched_on,
        in_flight: info.in_flight,
        inputs: info
            .inputs
            .iter()
            .zip(info.filters)
            .zip(info.chosen_by_binding_function)
            .map(|((&(place, kind), filter), &chosen)| {
                let arc = InputArc::of(kind, filter.is_some());
                (place, InputArc { chosen, ..arc })
            })
            .collect(),
        outputs: info.outputs.to_vec(),
        params: Some(info.params.iter().map(|p| p.to_string()).collect()),
        detail: Vec::new(),
        group: info.group.map(str::to_string),
        guard: info.guard.map(GuardSummary::of),
        binding_function: info.binding_function.map(BindingSummary::of),
        placement_function: info.placement_function.map(str::to_string),
        runs: Some(info.runs),
        waits_for_launch: info.waits_for_launch,
        real_time_limit: Some(info.real_time_limit),
        auto_concurrency: Some(info.auto_concurrency),
        per_thread: Some(info.per_thread),
        priority: Some(PrioritySummary::of(info.priority)),
        enabling_degree,
        waiting_for_free_token: enabling_degree == 0 && status.waiting_for_free_token,
        reads_external_state: info.reads_external_state.cloned(),
        timing: info.timing.cloned(),
        net_time_deadline: info.net_time_deadline.cloned(),
        tries: info.tries,
        wait_between_tries: info.wait_between_tries.cloned(),
        switched_off_when_failed: info.switched_off_when_failed,
        batch: info.batch,
        held_back: local_held_back(status),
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
    remote: Option<Res<'w, RemoteNet>>,
    views: Option<Res<'w, LocalViews>>,
}

impl NetReader<'_> {
    /// A view of the source.
    ///
    /// # Panics
    ///
    /// If there is no source, or two: neither or both of [`NetRes`] and
    /// [`RemoteNet`] have been inserted.
    pub fn view(&self) -> NetView<'_> {
        pick(
            self.local.as_deref(),
            self.remote.as_deref(),
            self.views.as_deref(),
        )
    }

    /// A view of the outer net, whatever the canvas shows: the loaded net,
    /// or the net in process, never an inner net the canvas descended
    /// into. What the legend reads, since controls are the outer net's
    /// (DESIGN §3.11).
    ///
    /// # Panics
    ///
    /// If there is no source, or two.
    pub fn outer(&self) -> NetView<'_> {
        pick_outer(
            self.local.as_deref(),
            self.remote.as_deref(),
            self.views.as_deref(),
        )
    }

    /// Whether the canvas shows the outer net, so that the outer net's ids
    /// are the canvas's: not descended into an inner net.
    pub(crate) fn shows_outer(&self) -> bool {
        shows_outer(self.remote.as_deref(), self.views.as_deref())
    }
}

/// A view of the outer net of whichever source is present, a net in
/// process's read through the statuses `views` keeps of it.
///
/// # Panics
///
/// If neither or both are.
fn pick_outer<'a>(
    local: Option<&'a NetRes>,
    remote: Option<&'a RemoteNet>,
    views: Option<&'a LocalViews>,
) -> NetView<'a> {
    match (local, remote) {
        (Some(local), None) => match views {
            Some(views) => views.outer_view(&local.0),
            None => NetView::of_local(&local.0),
        },
        (None, Some(remote)) => NetView::of_outer(remote),
        (None, None) => panic!("{NO_SOURCE}"),
        (Some(_), Some(_)) => panic!("{BOTH_SOURCES}"),
    }
}

/// Whether the canvas shows the outer net: a remote connection's canvas
/// reads no inner view, a net in process's has descended into none.
fn shows_outer(remote: Option<&RemoteNet>, views: Option<&LocalViews>) -> bool {
    match remote {
        Some(remote) => remote.canvas_net().is_none(),
        None => views.is_none_or(|views| views.canvas_view().is_none()),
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
    remote: Option<ResMut<'w, RemoteNet>>,
    views: Option<ResMut<'w, LocalViews>>,
    /// Where a press of a net in process leaves the firing it launched.
    launches: Option<ResMut<'w, Launches>>,
    /// Whether a press of a net in process waits for its firing.
    executor: Option<Res<'w, Executor>>,
}

impl NetEvents<'_> {
    /// Every event the source has logged since the last drain, oldest
    /// first: the net's own log for a net in process, the events the
    /// mirror translated from notifications for a remote one. For a net in
    /// process whose canvas shows an inner net, that net's events, from the
    /// `Nested` ones of the log (DESIGN §3.5); every event of the log is
    /// routed to the inner views open, whatever the canvas shows.
    ///
    /// # Panics
    ///
    /// If there is no source, or two.
    pub fn drain(&mut self) -> Vec<Event> {
        match (self.local.as_mut(), self.remote.as_mut()) {
            (Some(local), None) => {
                let events = crate::said::drain(&mut local.0);
                match self.views.as_mut() {
                    Some(views) => views.route(&local.0, &events).unwrap_or(events),
                    None => events,
                }
            }
            (None, Some(remote)) => remote.drain_events(),
            (None, None) => panic!("{NO_SOURCE}"),
            (Some(_), Some(_)) => panic!("{BOTH_SOURCES}"),
        }
    }

    /// A view of the source.
    ///
    /// # Panics
    ///
    /// If there is no source, or two.
    pub fn view(&self) -> NetView<'_> {
        pick(
            self.local.as_deref(),
            self.remote.as_deref(),
            self.views.as_deref(),
        )
    }

    /// A view of the outer net, whatever the canvas shows, as
    /// [`NetReader::outer`] gives it.
    ///
    /// # Panics
    ///
    /// If there is no source, or two.
    pub fn outer(&self) -> NetView<'_> {
        pick_outer(
            self.local.as_deref(),
            self.remote.as_deref(),
            self.views.as_deref(),
        )
    }

    /// Presses the outer net's control named `control` with `value`, the
    /// value its widget gave (DESIGN §3.11): the net runs it, and its
    /// effects come back as events, as a step's do.
    ///
    /// For a net in process this is [`Net::press`], answered at once: the
    /// answer is `Some`, and the events are in the log for the next drain.
    /// A control that fires, or launches its transition's oldest
    /// reservation, is answered at its launch, its transition function
    /// running as a step's does (under [`Executor::Blocking`] the press
    /// waits for it and lands it, and an answer `pressed` with a reason
    /// says why the net refused that wait), and should the firing fail, the
    /// refusal's line says so with the control's label once the net has landed
    /// it. A fire control whose firing was reserved waits for nothing: the
    /// firing waits for its launch, and what launches it keeps it. A press
    /// in which the net's own code panics is answered in the words the Rust
    /// runner answers it with, the net left as the library leaves it:
    /// `internal` for the control's function, `net_function_failed` for what
    /// a fire, a launch or a cancel it asks for meets, a guard say
    /// ([`press_local`]).
    /// For a remote net it sends `press {control, value?}` (no `value` for
    /// [`Value::None`], a button's) and returns `None`: the answer comes
    /// with a later pump, and [`press_answers`](NetEvents::press_answers)
    /// hands it over. A press the connection cannot send is answered at
    /// once, as an error.
    ///
    /// # Panics
    ///
    /// If there is no source, or two.
    pub fn press(&mut self, control: &str, value: Value) -> Option<PressAnswer> {
        match (self.local.as_mut(), self.remote.as_mut()) {
            (Some(local), None) => {
                let pressed = match press_local(&mut local.0, control, value) {
                    Ok(pressed) => pressed.map_err(|error| *error),
                    Err(answer) => return Some(*answer),
                };
                let mut answer = PressAnswer::of_local(&local.0, control, &pressed);
                if let Ok(Pressed::Fired(firing) | Pressed::Launched(firing)) = &pressed
                    && !firing.is_reserved()
                {
                    // A wait refused, for an async function that only this
                    // thread could run, leaves the firing to land at a
                    // later frame's catch-up, and the answer says why.
                    if self.executor.as_deref() == Some(&Executor::Blocking) {
                        let waited = without_panic(|| local.0.wait(std::slice::from_ref(firing)));
                        let reason = match waited {
                            Ok(Ok(_)) => None,
                            Ok(Err(error)) => {
                                Some(crate::said::refusal(&local.0, &local.0, &error))
                            }
                            Err(payload) => Some(crate::said::landing_panicked(payload.as_ref())),
                        };
                        if let Some(reason) = reason {
                            info!("{reason}");
                            answer.reason = Some(reason);
                        }
                    }
                    if let Some(launches) = self.launches.as_mut() {
                        launches.pressed(control, firing.clone());
                    }
                }
                Some(answer)
            }
            (None, Some(remote)) => {
                let mut params = json!({ "control": control });
                if let Some(value) = value_json(&value) {
                    params["value"] = value;
                }
                match remote.request("press", params) {
                    Ok(_) => None,
                    Err(error) => Some(PressAnswer::refused(control, "internal", error.0)),
                }
            }
            (None, None) => panic!("{NO_SOURCE}"),
            (Some(_), Some(_)) => panic!("{BOTH_SOURCES}"),
        }
    }

    /// The answers to remote presses that have come since the last call,
    /// oldest first; always empty for a net in process, whose presses are
    /// answered at once.
    pub fn press_answers(&mut self) -> Vec<PressAnswer> {
        let Some(remote) = self.remote.as_mut() else {
            return Vec::new();
        };
        remote
            .take_outcomes(|outcome| matches!(outcome, Outcome::Press { .. }))
            .into_iter()
            .filter_map(|outcome| match outcome {
                Outcome::Press {
                    control,
                    status,
                    reason,
                    line,
                    full,
                } => Some(PressAnswer {
                    control,
                    status,
                    reason,
                    line,
                    full,
                }),
                _ => None,
            })
            .collect()
    }

    /// Launches the oldest reservation of `transition`, handing it no
    /// value: in the loaded net, or the net in process, for `within`
    /// `None`; else in the net that inner view shows. Controls are the
    /// loaded net's; this is the inspector's launch, which reaches a net
    /// inside as the program does (DESIGN §3.5).
    ///
    /// For a net in process this is [`Net::launch_with`] on the net, or on
    /// the net inside reached through `nested_scope` and `subnet_scope`
    /// level by level, answered at once: launched under
    /// [`Executor::Blocking`] it lands within the call, and a firing of the
    /// net's own is kept so that its failure is seen ([`Launches`]). For a
    /// remote net it sends `launch {transition}`, with the view's nested id
    /// for a net inside ([`RemoteNet::launch`]); a refusal comes with a
    /// later pump, and [`launch_refusals`](NetEvents::launch_refusals) hands
    /// it over. `Some` is a refusal at once: the net's, with the protocol's
    /// code and the net's words as a runner sends them
    /// ([`refusal`](crate::said::refusal)), or the viewer's, for a launch it
    /// could not send.
    ///
    /// # Panics
    ///
    /// If there is no source, or two.
    pub(crate) fn launch(
        &mut self,
        within: Option<InnerViewId>,
        transition: TransitionId,
    ) -> Option<LaunchRefused> {
        let asked = within.and_then(|view| match (&self.local, &self.remote) {
            (Some(local), _) => self.views.as_deref()?.breadcrumb(&local.0, view),
            (None, Some(remote)) => remote.inner_breadcrumb(view),
            (None, None) => None,
        });
        let refused = |code: &str, message: String| LaunchRefused {
            code: code.to_string(),
            message,
            line: None,
            within: asked.clone(),
        };
        match (self.local.as_mut(), self.remote.as_mut()) {
            (Some(local), None) => {
                let launch = self
                    .executor
                    .as_deref()
                    .copied()
                    .unwrap_or_default()
                    .launch();
                let mut launch_in =
                    |net: &mut Net| net.launch_with(transition, Value::None, launch);
                let launched = match within {
                    None => without_panic(|| launch_in(&mut local.0)),
                    Some(view) => {
                        let views = self.views.as_deref().filter(|views| !views.is_kept(view));
                        let path = views
                            .and_then(|views| views.net_id(view))
                            .and_then(|id| crate::local_views::path_to(&local.0, id));
                        // Not in a place, yet read: a firing holds its token.
                        let held = path.is_none()
                            && views.is_some_and(|views| views.resolve(&local.0, view).is_some());
                        let reached = path.map(|path| {
                            without_panic(|| {
                                crate::local_views::reach(&mut local.0, &path, &mut launch_in)
                            })
                        });
                        match reached {
                            Some(Ok(Ok(Some(launched)))) => Ok(launched),
                            Some(Ok(Err(error))) => Ok(Err(error)),
                            Some(Err(payload)) => Err(payload),
                            None if held => {
                                return Some(refused(
                                    "held_by_firing",
                                    "a launch in this net is refused: a firing holds it; the \
                                     launch can be made once that firing has ended"
                                        .to_string(),
                                ));
                            }
                            None | Some(Ok(Ok(None))) => {
                                return Some(refused(
                                    "unknown_net",
                                    "the net this view shows is no longer in the net".to_string(),
                                ));
                            }
                        }
                    }
                };
                let launched = match launched {
                    Ok(launched) => launched,
                    // The net's own code panicked, a parameter's copy say.
                    Err(payload) => {
                        return Some(refused(
                            "net_function_failed",
                            crate::said::panicked("a launch", payload.as_ref()),
                        ));
                    }
                };
                match launched {
                    Ok(firing) => {
                        if within.is_none()
                            && let Some(launches) = self.launches.as_mut()
                        {
                            launches.launched(firing);
                        }
                        None
                    }
                    Err(error) => {
                        // The net asked: the view's, which the launch
                        // reached, or the net in process.
                        let asked = within
                            .zip(self.views.as_deref())
                            .and_then(|(view, views)| views.resolve(&local.0, view))
                            .unwrap_or(&local.0);
                        Some(LaunchRefused {
                            line: crate::marked::refusal_line(&local.0, asked, &error),
                            ..refused(
                                net_code(&error),
                                crate::said::refusal(&local.0, asked, &error),
                            )
                        })
                    }
                }
            }
            (None, Some(remote)) => remote
                .launch(within, transition)
                .err()
                .map(|error| refused("internal", error.0)),
            (None, None) => panic!("{NO_SOURCE}"),
            (Some(_), Some(_)) => panic!("{BOTH_SOURCES}"),
        }
    }

    /// The refusals of the remote launches of reservations asked since the
    /// last call ([`launch`](NetEvents::launch)), oldest first; always
    /// empty for a net in process, which refuses at once.
    pub(crate) fn launch_refusals(&mut self) -> Vec<LaunchRefused> {
        let Some(remote) = self.remote.as_mut() else {
            return Vec::new();
        };
        remote
            .take_outcomes(|outcome| matches!(outcome, Outcome::ReservedLaunchError { .. }))
            .into_iter()
            .filter_map(|outcome| match outcome {
                Outcome::ReservedLaunchError { error, within, .. } => Some(LaunchRefused {
                    line: crate::marked::error_line(&error),
                    code: error.code,
                    message: error.message,
                    within: within.and_then(|view| remote.inner_breadcrumb(view)),
                }),
                _ => None,
            })
            .collect()
    }

    /// The tokens whose counts changed with no event of their own since the
    /// last call: a remote token whose inner net moved, or whose nets a read
    /// brought. A net in process says so with `Event::Nested`, so none.
    pub(crate) fn drain_touched(&mut self) -> Vec<TokenId> {
        match self.remote.as_mut() {
            Some(remote) => remote.drain_touched(),
            None => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A transition of a net in process is read with its auto-concurrency,
    /// its enabling degree, which counts what launches would start up to
    /// what auto-concurrency still allows, and whether it waits for a free
    /// token: enabled at degree 0 while the token it would take is read by
    /// a firing in flight. Both move with the firings, and the summaries one
    /// at a time and all together agree.
    #[test]
    fn a_transition_in_process_is_read_with_its_auto_concurrency_degree_and_waiting() {
        use petritype::{Lent, NetBuilder, ReadArc, TakeArc};

        // Each look waits at the gate, so that both stay in flight.
        let gate = crate::gate::Gate::default();
        let looking = gate.clone();
        let mut b = NetBuilder::new();
        let light = b.place::<u32>("Light");
        let looks = b.place::<u32>("Looks");
        let changes = b.place::<u32>("Changes");
        b.seed(light, [1]);
        b.seed(looks, [1, 2, 3]);
        b.seed(changes, [1]);
        let look = b
            .transition(
                "Look",
                (
                    TakeArc::new(looks).named("look"),
                    ReadArc::new(light).named("light"),
                ),
                (),
                move |_: Lent<u32>, _: &u32| looking.wait(),
            )
            .auto_concurrency(2)
            .id();
        let change = b
            .transition(
                "Change",
                (
                    TakeArc::new(changes).named("change"),
                    TakeArc::new(light).named("light"),
                ),
                (),
                |_: Lent<u32>, _: Lent<u32>| {},
            )
            .id();
        let mut net = b.build().expect("the net builds");
        let read = |net: &Net, id| {
            let view = NetView::of_local(net);
            let one = view.transition(id).expect("a transition");
            let all = view.transitions();
            assert_eq!(all.iter().find(|t| t.id == id), Some(&one));
            (
                one.auto_concurrency,
                one.enabling_degree,
                one.waiting_for_free_token,
            )
        };
        assert_eq!(read(&net, look), (Some(2), 2, false), "two of three looks");
        assert_eq!(read(&net, change), (Some(1), 1, false));

        let first = net.fire(look).expect("Look launches").expect("named");
        assert_eq!(read(&net, look), (Some(2), 1, false), "room for one more");
        assert_eq!(
            read(&net, change),
            (Some(1), 0, true),
            "the light is being read"
        );
        let second = net.fire(look).expect("Look launches again").expect("named");
        assert_eq!(
            read(&net, look),
            (Some(2), 0, false),
            "no room: not enabled"
        );
        gate.open();
        let outcomes = net.wait(&[first, second]).expect("both of this net");
        assert!(outcomes.iter().all(petritype::Waited::landed), "both land");
        assert_eq!(read(&net, look), (Some(2), 1, false), "one look left");
        assert_eq!(read(&net, change), (Some(1), 1, false), "the light is free");
    }

    /// The inspector's launch of a reservation of an async function, under
    /// [`Executor::Blocking`] with an executor that runs its tasks on the
    /// calling thread, as a browser's does, is refused before it launches,
    /// `wait_would_block`, in the library's words; the reservation stands.
    #[test]
    fn a_launch_whose_wait_would_block_is_refused_with_the_protocols_code() {
        use bevy::ecs::system::RunSystemOnce;
        use petritype::{Loan, NetBuilder, TakeArc};
        let mut b = NetBuilder::new();
        let crates = b.place::<u32>("Crates");
        b.seed(crates, [1]);
        let ship = b
            .transition_async(
                "Ship",
                (TakeArc::new(crates).named("crate"),),
                (),
                |_: Loan<u32>| async {},
            )
            .waits_for_launch()
            .id();
        let mut net = b.build().expect("the net builds");
        let queue = crate::gate::TaskQueue::default();
        net.set_spawner(queue.spawner()).expect("the outermost net");
        net.fire(ship).expect("reserves").expect("named");
        let mut world = World::new();
        world.insert_resource(NetRes(net));
        world.insert_resource(Executor::Blocking);
        world.init_resource::<Launches>();

        let refused = world
            .run_system_once(move |mut net: NetEvents| net.launch(None, ship))
            .expect("the system runs")
            .expect("refused");
        assert_eq!(refused.code, "wait_would_block");
        assert!(
            refused.message.starts_with("a wait for ")
                && refused
                    .message
                    .contains("of transition \"Ship\" would block"),
            "{}",
            refused.message
        );
        let net = &world.resource::<NetRes>().0;
        assert_eq!(
            (net.firings_reserved().len(), net.counts().launched),
            (1, 0),
            "the reservation stands"
        );
        assert_eq!(queue.run(), 0, "nothing was spawned");
    }

    /// A press of a launch control launches its transition's oldest
    /// reservation and is answered as a fire control's press is, at the
    /// launch, which under [`Executor::Blocking`] lands within the call;
    /// with nothing reserved it is refused `not_reserved`, in the
    /// library's words. A fire control on a transition that waits for its
    /// launch reserves, answered `pressed`. A launch value that is not a
    /// finite number is `invalid_params`.
    #[test]
    fn a_press_that_launches_is_answered_as_one_that_fires() {
        use bevy::ecs::system::RunSystemOnce;
        use petritype::control::Control;
        use petritype::{Lent, NetBuilder, TakeArc};
        for (executor, landed) in [(Executor::Threads, 0), (Executor::Blocking, 1)] {
            let mut b = NetBuilder::new();
            let rack = b.place::<u32>("Rack");
            let shelf = b.place::<u32>("Shelf");
            b.seed(rack, [1]);
            let dry = b
                .transition(
                    "Dry",
                    (TakeArc::new(rack).named("pot"),),
                    (shelf.named("pot").passing_on("pot"),),
                    |pot: Lent<u32>| (pot.pass_on(),),
                )
                .waits_for_launch()
                .id();
            b.control(Control::fire("reserve", "Reserve", dry));
            b.control(Control::launch("dry", "Dry", dry));
            let mut world = World::new();
            world.insert_resource(NetRes(b.build().expect("the net builds")));
            world.insert_resource(executor);
            world.init_resource::<Launches>();
            let press = |world: &mut World, control: &'static str| {
                world
                    .run_system_once(move |mut net: NetEvents| net.press(control, Value::None))
                    .expect("the system runs")
                    .expect("answered at once")
            };
            let counts = |world: &World| {
                let net = &world.resource::<NetRes>().0;
                (
                    net.firings_reserved().len(),
                    net.counts().launched,
                    net.counts().landed,
                )
            };

            let answer = press(&mut world, "dry");
            assert_eq!(
                answer.status,
                PressStatus::Error("not_reserved".into()),
                "{executor:?}"
            );
            let reason = answer.reason.expect("a reason");
            assert!(
                reason.contains("transition \"Dry\"") && reason.contains("has no firing reserved"),
                "{reason}"
            );
            assert_eq!(
                press(&mut world, "reserve").status,
                PressStatus::Pressed,
                "{executor:?}"
            );
            assert_eq!(counts(&world), (1, 0, 0), "{executor:?}: reserved");
            assert_eq!(
                press(&mut world, "dry").status,
                PressStatus::Pressed,
                "{executor:?}"
            );
            assert_eq!(counts(&world), (0, 1, landed), "{executor:?}: launched");
        }

        let mut b = NetBuilder::new();
        let rack = b.place::<u32>("Rack");
        b.seed(rack, [1]);
        let dry = b
            .transition(
                "Dry",
                (TakeArc::new(rack).named("pot"),),
                (),
                |_: Lent<u32>| {},
            )
            .waits_for_launch()
            .id();
        let mut net = b.build().expect("the net builds");
        net.fire(dry).expect("reserves").expect("named");
        let error = net
            .launch(dry, Value::Number(f64::NAN))
            .expect_err("not a finite number");
        assert_eq!(net_code(&error), "invalid_params", "{error}");
    }

    /// A change into a subnet that a firing of the net around holds at its
    /// ports, and a token whose nets share a name, take the codes both
    /// runners give them: `held_by_firing` and `invalid_token`.
    #[test]
    fn a_held_subnet_and_nets_that_share_a_name_take_the_runners_codes() {
        let held = NetError::SubnetHeld {
            place: "Hold".to_owned(),
            transition: TransitionId::new(0),
            name: "Settle".to_owned(),
            firing: FiringId::new(1),
            reserved: true,
            between_tries: false,
            also: Box::default(),
        };
        assert_eq!(net_code(&held), "held_by_firing", "{held}");
        let twins = NetError::NetsShareName {
            place: "Pairs".to_owned(),
            name: "twin".to_owned(),
            also: Box::default(),
        };
        assert_eq!(net_code(&twins), "invalid_token", "{twins}");
    }

    /// A press of a cancel control fails its transition's oldest
    /// reservation as cancelled, its token back, and is answered
    /// `pressed`, switched on or off; with nothing reserved it is refused
    /// `not_reserved`, in the library's words. A launch control's press
    /// while the transition is switched off is refused `not_enabled`, the
    /// reservation standing.
    #[test]
    fn a_press_that_cancels_is_answered_and_refused_as_one_that_launches() {
        use bevy::ecs::system::RunSystemOnce;
        use petritype::control::Control;
        use petritype::{Lent, NetBuilder, TakeArc};
        let mut b = NetBuilder::new();
        let rack = b.place::<u32>("Rack");
        b.seed(rack, [1, 2]);
        let dry = b
            .transition(
                "Dry",
                (TakeArc::new(rack).named("pot"),),
                (),
                |_: Lent<u32>| {},
            )
            .waits_for_launch()
            .auto_concurrency(2)
            .id();
        b.control(Control::launch("dry", "Dry", dry));
        b.control(Control::cancel("drop", "Drop", dry));
        let mut net = b.build().expect("the net builds");
        let oldest = net.fire(dry).expect("reserves").expect("named").id();
        net.fire(dry).expect("reserves").expect("named");
        net.switch_off(dry).expect("switched off");
        let mut world = World::new();
        world.insert_resource(NetRes(net));
        world.insert_resource(Executor::Blocking);
        world.init_resource::<Launches>();
        let press = |world: &mut World, control: &'static str| {
            world
                .run_system_once(move |mut net: NetEvents| net.press(control, Value::None))
                .expect("the system runs")
                .expect("answered at once")
        };
        let reserved = |world: &World| world.resource::<NetRes>().0.firings_reserved().len();

        let answer = press(&mut world, "dry");
        assert_eq!(answer.status, PressStatus::Error("not_enabled".into()));
        assert_eq!(
            answer.reason.as_deref(),
            Some(
                format!(
                    "transition \"Dry\" is not enabled: switched off; its firing {oldest} stays \
                     reserved"
                )
                .as_str()
            )
        );
        assert_eq!(reserved(&world), 2, "the reservation stands");

        for left in [1, 0] {
            let answer = press(&mut world, "drop");
            assert_eq!((answer.status, answer.reason), (PressStatus::Pressed, None));
            assert_eq!(reserved(&world), left);
        }
        let net = &world.resource::<NetRes>().0;
        assert_eq!(net.counts().failed, 2, "failed as cancelled");
        assert_eq!(net.count(rack.id()), 2, "the pots back");

        let answer = press(&mut world, "drop");
        assert_eq!(answer.status, PressStatus::Error("not_reserved".into()));
        let reason = answer.reason.expect("a reason");
        assert!(
            reason.starts_with("transition \"Dry\"") && reason.contains("has no firing reserved"),
            "{reason}"
        );
    }

    /// A press of a control that fires is answered at its launch, the
    /// firing kept for the viewer to see it end; under
    /// [`Executor::Blocking`] the press waits for the firing and lands it
    /// within the call, as a step's launch does. A transition that is not
    /// enabled is answered `nothing`, as the protocol runner answers it.
    #[test]
    fn a_press_that_fires_is_answered_at_launch_and_waits_under_blocking() {
        use bevy::ecs::system::RunSystemOnce;
        use petritype::control::Control;
        use petritype::{Lent, NetBuilder, TakeArc};
        for (executor, landed) in [(Executor::Threads, 0), (Executor::Blocking, 1)] {
            let mut b = NetBuilder::new();
            let rack = b.place::<u32>("Rack");
            let shelf = b.place::<u32>("Shelf");
            b.seed(rack, [1]);
            let dry = b
                .transition(
                    "Dry",
                    (TakeArc::new(rack).named("pot"),),
                    (shelf.named("pot").passing_on("pot"),),
                    |pot: Lent<u32>| (pot.pass_on(),),
                )
                .id();
            b.control(Control::fire("dry", "Dry", dry));
            let mut world = World::new();
            world.insert_resource(NetRes(b.build().expect("the net builds")));
            world.insert_resource(executor);
            world.init_resource::<Launches>();
            let press = |world: &mut World| {
                world
                    .run_system_once(|mut net: NetEvents| net.press("dry", Value::None))
                    .expect("the system runs")
                    .expect("answered at once")
            };

            let answer = press(&mut world);
            assert_eq!(answer.status, PressStatus::Pressed, "{executor:?}");
            let net = &world.resource::<NetRes>().0;
            assert_eq!(net.counts().launched, 1, "{executor:?}");
            assert_eq!(net.counts().landed, landed, "{executor:?}");

            // Refused with the reason, as a runner refuses it, no longer
            // answered `nothing`.
            let answer = press(&mut world);
            assert_eq!(
                answer.status,
                PressStatus::Error("not_enabled".into()),
                "{executor:?}"
            );
            let reason = answer.reason.expect("a reason");
            assert!(
                reason.starts_with("transition \"Dry\" is not enabled: "),
                "named by its name alone: {reason}"
            );
        }
    }

    /// A press refused while a function the engine abandoned has not
    /// returned is answered with the protocol's code, as a remote net answers it, and
    /// the reader lists the firing as abandoned until the function returns.
    /// The limit passes by the clock; the function returns when the test
    /// opens the gate it waits at.
    #[test]
    fn a_press_refused_while_a_function_runs_is_answered_with_the_protocols_code() {
        use petritype::control::Control;
        use petritype::{Lent, NetBuilder, TakeArc};
        use std::sync::mpsc;

        let gate = crate::gate::Gate::default();
        let held = gate.clone();
        let mut b = NetBuilder::new();
        let rack = b.place::<u32>("Rack");
        let shelf = b.place::<u32>("Shelf");
        b.seed(rack, [1]);
        let dry = b
            .transition(
                "Dry",
                (TakeArc::new(rack).named("pot"),),
                (shelf.named("pot").passing_on("pot"),),
                move |pot: Lent<u32>| {
                    held.wait();
                    (pot.pass_on(),)
                },
            )
            .real_time_limit(Duration::from_millis(10))
            .id();
        b.control(Control::fire("dry", "Dry", dry));
        let mut net = b.build().expect("the net builds");
        let (returned, home) = mpsc::channel();
        net.wake_on_return(move || {
            let _ = returned.send(());
        });
        let fired = net
            .fire_with(dry, petritype::Launch::WAIT)
            .expect("Dry launches")
            .expect("named");
        assert!(
            fired
                .outcome()
                .and_then(petritype::Outcome::failure)
                .is_some(),
            "out of time"
        );
        let abandoned = NetView::of_local(&net).abandoned();
        assert_eq!(
            abandoned
                .iter()
                .map(|each| (
                    each.firing,
                    each.transition,
                    each.kind,
                    each.launched_at.is_some()
                ))
                .collect::<Vec<_>>(),
            [(FiringId::new(1), dry, Some(FailureKind::TimedOut), true)]
        );

        let pressed = net.press("dry", Value::None);
        let answer = PressAnswer::of_local(&net, "dry", &pressed);
        assert_eq!(
            answer.status,
            PressStatus::Error("function_still_running".into())
        );
        assert!(answer.reason.is_some_and(|reason| reason.contains(
            "\"Dry\" has not returned, and neither its net, the nets around it nor the nets \
             inside them launch anything until it returns: it was abandoned when its firing ran \
             out of time"
        )));

        // Let through, it returns, and its return wakes the test: the net
        // notices it at its next call.
        gate.open();
        home.recv_timeout(Duration::from_secs(20))
            .expect("the function returns");
        net.catch_up().expect("nothing is due");
        assert!(
            NetView::of_local(&net).abandoned().is_empty(),
            "it returned"
        );
    }

    /// A net in process tells its firable transitions as a reader does:
    /// enabled and held back by nothing of higher priority, firable or in
    /// flight, while enabled says nothing of priority; a transition whose
    /// priority function fails is not firable and holds nothing back. Each
    /// transition's summary carries its priority as declared, and a mirror
    /// of the net reads the same. A press of an outranked transition is
    /// answered with the protocol's code, `outranked`, in the library's
    /// words.
    #[test]
    fn a_net_in_process_tells_what_is_firable_and_refuses_an_outranked_press() {
        use petritype::control::Control;
        use petritype::{Lent, NetBuilder, Priority, TakeArc};
        let mut b = NetBuilder::new();
        let jobs = b.place::<u32>("Jobs");
        let alarms = b.place::<()>("Alarms");
        let done = b.place::<u32>("Done");
        b.seed(jobs, [1]);
        b.seed(alarms, [()]);
        let work = b
            .transition(
                "Work",
                (TakeArc::new(jobs).named("job"),),
                (done.named("done").passing_on("job"),),
                |job: Lent<u32>| (job.pass_on(),),
            )
            .id();
        let sound = b
            .transition(
                "Sound",
                (TakeArc::new(alarms).named("alarm"),),
                (),
                |_: Lent<()>| {},
            )
            .priority(Priority::function("urgency", ("alarm",), |_: &()| 5.0))
            .id();
        b.control(Control::fire("work", "Work", work));
        let mut net = b.build().expect("the net builds");
        let view = NetView::of_local(&net);
        assert_eq!(view.enabled(), [work, sound]);
        assert_eq!(view.firable(), [sound], "Work outranked");
        let declared = |id| view.transition(id).expect("a transition").priority;
        assert_eq!(declared(work), Some(PrioritySummary::Number(0.0)));
        assert_eq!(
            declared(sound),
            Some(PrioritySummary::Function {
                name: "urgency".into()
            })
        );
        let mirror = crate::remote::Mirror::from_local(&net, "");
        assert_eq!(mirror.firable(), [sound], "the mirror reads the same");
        assert_eq!(
            mirror
                .transition_summary(sound)
                .expect("a transition")
                .priority,
            declared(sound)
        );

        let pressed = net.press("work", Value::None);
        let answer = PressAnswer::of_local(&net, "work", &pressed);
        assert_eq!(answer.status, PressStatus::Error("outranked".into()));
        assert!(
            answer.reason.as_deref().is_some_and(
                |reason| reason.contains("\"Work\"") && reason.contains("is outranked")
            ),
            "{:?}",
            answer.reason
        );

        // In flight until a call of the net lands it, its function returned
        // or not.
        let firing = net.fire(sound).expect("Sound launches").expect("named");
        assert_eq!(
            NetView::of_local(&net).firable(),
            Vec::<TransitionId>::new(),
            "Sound in flight holds Work back"
        );
        let landed = net.wait(&[firing]).expect("of this net");
        assert!(landed[0].landed(), "Sound lands");
        assert_eq!(NetView::of_local(&net).firable(), [work]);

        // A priority function that answers `NaN` fails: its transition is
        // told not firable, and holds back nothing, not even a transition
        // of priority -1.
        let mut b = NetBuilder::new();
        let jobs = b.place::<u32>("Jobs");
        let done = b.place::<u32>("Done");
        b.seed(jobs, [1]);
        let odd = b
            .transition(
                "Odd",
                (TakeArc::new(jobs).named("job"),),
                (done.named("done").passing_on("job"),),
                |job: Lent<u32>| (job.pass_on(),),
            )
            .priority(Priority::function("odd", ("job",), |_: &u32| f64::NAN))
            .id();
        let low = b
            .transition(
                "Low",
                (TakeArc::new(jobs).named("job"),),
                (done.named("done").passing_on("job"),),
                |job: Lent<u32>| (job.pass_on(),),
            )
            .priority(-1.0)
            .id();
        let net = b.build().expect("the net builds");
        let view = NetView::of_local(&net);
        assert_eq!(view.enabled(), [odd, low]);
        assert_eq!(view.firable(), [low]);
    }

    #[test]
    fn a_colour_is_read_as_rrggbb_and_anything_else_is_ignored() {
        assert_eq!(
            parse_colour("#d94f4f"),
            Some(Color::srgb_u8(0xd9, 0x4f, 0x4f))
        );
        assert_eq!(parse_colour("#00FF7f"), Some(Color::srgb_u8(0, 0xff, 0x7f)));
        for unreadable in [
            "d94f4f", "#d94f4", "#d94f4f0", "#+f0000", "#gg0000", "red", "", "#",
        ] {
            assert_eq!(parse_colour(unreadable), None, "{unreadable:?}");
        }
    }

    mod colour_prop_tests {
        use proptest::prelude::*;

        use super::*;

        fn near_miss_colour() -> impl Strategy<Value = String> {
            let ch = prop::sample::select(vec![
                '#', '0', '1', '9', 'a', 'f', 'A', 'F', 'g', 'G', '+', '-', ' ', '\n', 'é',
            ]);
            prop::collection::vec(ch, 0..=10).prop_map(|chars| chars.into_iter().collect())
        }

        proptest! {
            #![proptest_config(crate::prop::config(256))]

            #[test]
            fn parse_colour_round_trips_lowercase_uppercase_and_mixed_case(
                r in any::<u8>(),
                g in any::<u8>(),
                b in any::<u8>(),
                upper_mask in 0u8..64,
            ) {
                let expected = Color::srgb_u8(r, g, b);
                let lower = format!("#{r:02x}{g:02x}{b:02x}");
                let upper = format!("#{r:02X}{g:02X}{b:02X}");
                let mut mixed = String::with_capacity(7);
                mixed.push('#');
                for (i, ch) in lower[1..].chars().enumerate() {
                    if (upper_mask >> i) & 1 == 1 {
                        mixed.push(ch.to_ascii_uppercase());
                    } else {
                        mixed.push(ch);
                    }
                }

                for text in [&lower, &upper, &mixed] {
                    let parsed = parse_colour(text);
                    prop_assert_eq!(parsed, Some(expected));
                    let rgba = parsed.expect("valid hex").to_srgba().to_u8_array();
                    prop_assert_eq!(rgba, [r, g, b, 255]);
                }
                prop_assert_eq!(rgb_colour(Rgb(r, g, b)), expected);
                prop_assert_eq!(parse_colour(&lower[1..]), None);
            }

            #[test]
            fn parse_colour_never_panics_and_accepts_only_hash_rrggbb(
                arbitrary in any::<String>(),
                near_miss in near_miss_colour(),
            ) {
                for candidate in [&arbitrary, &near_miss] {
                    let parsed = parse_colour(candidate);
                    let valid = candidate.len() == 7
                        && candidate.starts_with('#')
                        && candidate[1..].chars().all(|c| c.is_ascii_hexdigit());
                    prop_assert_eq!(parsed.is_some(), valid);
                    if let Some(colour) = parsed {
                        let [r, g, b, a] = colour.to_srgba().to_u8_array();
                        prop_assert_eq!(a, 255);
                        prop_assert_eq!(
                            format!("#{r:02x}{g:02x}{b:02x}"),
                            candidate.to_ascii_lowercase()
                        );
                    }
                }
            }
        }
    }

    /// A net in process says whether it is encapsulated and whether it declares
    /// itself exposed through the core's own answers (DESIGN §3.17), and so
    /// does the mirror of a net in process an inner view draws from: a post
    /// is encapsulated unless it is declared exposed, whether it marks its
    /// inbox a port or not.
    #[test]
    fn a_net_in_process_says_whether_it_is_encapsulated_or_declared_exposed() {
        use petritype::NetBuilder;

        let post = |port: bool, exposed: bool| {
            let mut b = NetBuilder::new();
            let inbox = b.place::<String>("Inbox");
            b.place::<String>("Ledger");
            if port {
                b.port(inbox);
            }
            if exposed {
                b.exposed();
            }
            b.build().expect("a post")
        };
        for (port, exposed, encapsulated) in [
            (true, false, true),
            (true, true, false),
            (false, false, true),
            (false, true, false),
        ] {
            let net = post(port, exposed);
            let view = NetView::of_local(&net);
            assert_eq!(
                (view.is_encapsulated(), view.is_exposed()),
                (encapsulated, exposed),
                "port {port}, exposed {exposed}"
            );
            let mut followed = Followed::default();
            followed.mirror = crate::remote::Mirror::from_local(&net, "");
            let mirrored = NetView::of_mirror(&followed, view.epoch(), None);
            assert_eq!(
                (mirrored.is_encapsulated(), mirrored.is_exposed()),
                (encapsulated, exposed),
                "mirrored: port {port}, exposed {exposed}"
            );
        }
    }

    /// A transition's guard reads as declared from a net in process and
    /// from the mirror of one an inner view draws from: `same_key` with its
    /// arcs in the order written, `all_of` with an inner one, a designer's
    /// guard by its name; a transition without one has none.
    #[test]
    fn a_transitions_guard_reads_as_declared_from_a_net_in_process() {
        use petritype::{Guard, Lent, NetBuilder, ReadArc, TakeArc};

        let mut b = NetBuilder::new();
        let parcels = b.place::<(u32, i64)>("Parcels");
        let vans = b.place::<(u32, i64)>("Vans");
        let loaded = b.place::<u32>("Loaded");
        b.key(parcels, "zone", |parcel: &(u32, i64)| parcel.1);
        b.key(vans, "zone", |van: &(u32, i64)| van.1);
        b.transition(
            "Load",
            (
                TakeArc::new(parcels).named("parcel"),
                ReadArc::new(vans).named("van"),
            ),
            (loaded.named("loaded"),),
            |parcel: Lent<(u32, i64)>, _: &(u32, i64)| (parcel.0,),
        )
        .guard(Guard::all_of([
            Guard::same_key(("van", "zone"), ("parcel", "zone")),
            Guard::all_of([Guard::function(
                "fits",
                ("parcel", "van"),
                |_: &(u32, i64), _: &(u32, i64)| true,
            )]),
        ]));
        b.transition(
            "Unload",
            (TakeArc::new(loaded).named("loaded"),),
            (),
            |_: Lent<u32>| {},
        );
        let net = b.build().expect("the net builds");
        let side = |arc: &str| ArcKey {
            arc: arc.into(),
            key: "zone".into(),
        };
        let declared = vec![
            Some(GuardSummary::AllOf {
                guards: vec![
                    GuardSummary::SameKey {
                        arcs: [side("van"), side("parcel")],
                    },
                    GuardSummary::AllOf {
                        guards: vec![GuardSummary::Function {
                            name: "fits".into(),
                        }],
                    },
                ],
            }),
            None,
        ];
        let guards = |view: NetView| -> Vec<Option<GuardSummary>> {
            view.transitions()
                .into_iter()
                .map(|transition| transition.guard)
                .collect()
        };
        let view = NetView::of_local(&net);
        assert_eq!(guards(view), declared, "in process");
        let mut followed = Followed::default();
        followed.mirror = crate::remote::Mirror::from_local(&net, "");
        let mirrored = NetView::of_mirror(&followed, view.epoch(), None);
        assert_eq!(guards(mirrored), declared, "mirrored");
    }

    /// A transition's placement function reads by its name from a net in
    /// process and from the mirror of one an inner view draws from; a
    /// transition without one has none.
    #[test]
    fn a_transitions_placement_function_reads_by_its_name_from_a_net_in_process() {
        use petritype::{Lent, NetBuilder, Placement, PlacementFunction, TakeArc};

        let mut b = NetBuilder::new();
        let inbox = b.place::<u32>("Inbox");
        let out = b.place::<u32>("Out");
        let to_out = out.named("out").at_most(1);
        let handle = to_out.arc_ref();
        b.transition(
            "Split",
            (TakeArc::new(inbox).named("inbox"),),
            (to_out,),
            (|n: Lent<u32>| *n)
                .placement_function("route", move |n: u32| Placement::new().along(&handle, n)),
        );
        b.transition(
            "Drain",
            (TakeArc::new(out).named("out"),),
            (),
            |_: Lent<u32>| {},
        );
        let net = b.build().expect("the net builds");
        let declared = [
            ("Split".to_string(), Some("route".to_string())),
            ("Drain".to_string(), None),
        ];
        let placements = |view: NetView| -> Vec<(String, Option<String>)> {
            view.transitions()
                .into_iter()
                .map(|transition| (transition.name, transition.placement_function))
                .collect()
        };
        let view = NetView::of_local(&net);
        assert_eq!(placements(view), declared, "in process");
        let mut followed = Followed::default();
        followed.mirror = crate::remote::Mirror::from_local(&net, "");
        let mirrored = NetView::of_mirror(&followed, view.epoch(), None);
        assert_eq!(placements(mirrored), declared, "mirrored");
    }

    /// A net in process tells its places' capacity, minimum and holding
    /// ([`Net::holding`]), its output arcs' numbers and the arcs they pass
    /// on, why a place's limit alone holds a transition back
    /// ([`Net::why_held_back`]), and a firing's room reserved and what it
    /// left behind (its listing), as the library reads them; a mirror read
    /// whole from it ([`Mirror::from_local`](crate::remote::Mirror::from_local))
    /// tells the same. `Stock` takes every parcel from `Inbox` into `Shelf`,
    /// which has room for two, and leaves three; `Shelve` is then held back
    /// by `Shelf`'s room, and `Spend` by `Float`'s minimum.
    #[test]
    fn a_net_in_process_tells_its_limits_as_the_library_reads_them() {
        use petritype::{AtMost, Lent, NetBuilder, ResetArc, TakeArc};
        let mut b = NetBuilder::new();
        let inbox = b.place::<u32>("Inbox");
        let shelf = b.place::<u32>("Shelf");
        let count = b.place::<u32>("Count");
        let float = b.place::<u32>("Float");
        b.capacity(inbox, 10);
        b.capacity(shelf, 3);
        b.minimum(float, 2);
        b.seed(inbox, [1, 2, 3, 4, 5]);
        b.seed(shelf, [9]);
        b.seed(float, [1, 2]);
        let stock = b
            .transition(
                "Stock",
                (ResetArc::new(inbox).named("all"),),
                (
                    shelf.named("out").passing_on("all").at_least(0),
                    count.named("count").at_most(1),
                ),
                |all: Vec<Lent<u32>>| {
                    let n = all.len() as u32;
                    (
                        all.into_iter().map(Lent::pass_on).collect::<Vec<_>>(),
                        Some(n),
                    )
                },
            )
            .waits_for_launch()
            .id();
        b.transition(
            "Shelve",
            (TakeArc::new(inbox).named("item"),),
            (shelf.named("put").passing_on("item"),),
            |item: Lent<u32>| (item.pass_on(),),
        );
        b.transition(
            "Spend",
            (TakeArc::new(float).named("coin"),),
            (),
            |_: Lent<u32>| {},
        );
        let mut net = b.build().expect("the net builds");
        let reserved = net.fire(stock).expect("Stock fires").expect("reserved");
        let firing = reserved.id();
        let (shelf, float) = (shelf.id(), float.id());

        let check = |view: NetView, source: &str| {
            let limits: Vec<(Option<u32>, u32, Option<HoldingSummary>)> = view
                .places()
                .into_iter()
                .map(|place| (place.capacity, place.minimum, place.holding))
                .collect();
            assert_eq!(
                limits,
                [
                    (Some(10), 0, Some(HoldingSummary::new(2, 0))),
                    (Some(3), 0, Some(HoldingSummary::new(0, 2))),
                    (None, 0, None),
                    (None, 2, None),
                ],
                "{source}: two parcels out of Inbox, room for two coming in Shelf"
            );
            let held_back: Vec<Option<HeldBackSummary>> = view
                .transitions()
                .into_iter()
                .map(|transition| transition.held_back)
                .collect();
            assert_eq!(
                held_back,
                [
                    None,
                    Some(HeldBackSummary::new(
                        LimitSummary::Room,
                        "put",
                        LimitPlace::Own(shelf)
                    )),
                    Some(HeldBackSummary::new(
                        LimitSummary::Minimum,
                        "coin",
                        LimitPlace::Own(float)
                    )),
                ],
                "{source}"
            );
            let outputs: Vec<(String, OutputCount, Option<String>)> = view
                .arcs()
                .into_iter()
                .filter_map(|arc| match arc {
                    ArcSummary::Output {
                        name,
                        count,
                        passes_on,
                        ..
                    } => Some((name, count, passes_on)),
                    ArcSummary::Input { .. } => None,
                })
                .collect();
            assert_eq!(
                outputs,
                [
                    (
                        "out".to_string(),
                        OutputCount::Range {
                            at_least: 0,
                            at_most: AtMost::AsManyAs("all".into())
                        },
                        Some("all".to_string())
                    ),
                    (
                        "count".to_string(),
                        OutputCount::Range {
                            at_least: 0,
                            at_most: AtMost::Number(1)
                        },
                        None
                    ),
                    (
                        "put".to_string(),
                        OutputCount::AsManyAs("item".into()),
                        Some("item".to_string())
                    ),
                ],
                "{source}"
            );
            assert_eq!(
                view.firing_limits(firing),
                FiringLimits {
                    room_reserved: vec![RoomReservedSummary::new(LimitPlace::Own(shelf), 2)],
                    left_behind: vec![LeftBehindSummary::new(
                        "all",
                        3,
                        LimitPlace::Own(shelf),
                        LimitSummary::Room
                    )],
                },
                "{source}"
            );
            assert_eq!(
                view.firing_limits(FiringId::new(99)),
                FiringLimits::default(),
                "{source}: a firing the net does not have"
            );
        };
        check(NetView::of_local(&net), "in process");
        let mut followed = Followed::default();
        followed.mirror = crate::remote::Mirror::from_local(&net, "");
        check(
            NetView::of_mirror(&followed, NetView::of_local(&net).epoch(), None),
            "mirrored",
        );
    }

    /// A press of an inject control whose place is full is answered
    /// `place_full`, as a runner answers it, in the library's words.
    #[test]
    fn an_inject_a_limit_refuses_is_answered_with_the_protocols_code() {
        use petritype::NetBuilder;
        use petritype::control::Control;
        let mut b = NetBuilder::new();
        let shelf = b.place::<u32>("Shelf");
        b.capacity(shelf, 1);
        b.seed(shelf, [9]);
        b.control(Control::inject("add", "Add", shelf, |_, _| 1));
        let mut net = b.build().expect("the net builds");
        let pressed = net.press("add", Value::None);
        let answer = PressAnswer::of_local(&net, "add", &pressed);
        assert_eq!(answer.status, PressStatus::Error("place_full".into()));
        assert!(
            answer
                .reason
                .as_deref()
                .is_some_and(|why| why.contains("Shelf")),
            "{answer:?}"
        );
    }

    /// A control's command refused is answered by the refusal's own code,
    /// as a runner answers it (protocol §6.6): a write as an `inject` is, a
    /// switch as `switch_on` is, a parameter as `set_param` is, a launch
    /// or a cancel as `launch` and `cancel` are; and a control that gives no
    /// command answers `nothing`, saying so.
    #[test]
    fn a_controls_command_refused_is_answered_by_the_refusals_own_code() {
        use std::any::Any;
        use std::sync::{Arc, Barrier};

        use petritype::control::Control;
        use petritype::{Command, Lent, NetBuilder, PlaceRef, ReadArc, TakeArc};

        let (started, gate) = (Arc::new(Barrier::new(2)), Arc::new(Barrier::new(2)));
        let (starts, held) = (Arc::clone(&started), Arc::clone(&gate));
        let mut elsewhere = NetBuilder::new();
        let foreign = elsewhere.place::<u32>("Shelf");
        let other = {
            let p = elsewhere.place::<u32>("P");
            elsewhere.transition("A", (TakeArc::new(p).named("p"),), (), |_: Lent<u32>| ());
            elsewhere
                .transition("B", (TakeArc::new(p).named("p"),), (), |_: Lent<u32>| ())
                .id()
        };
        let mut b = NetBuilder::new();
        let shelf = b.place::<u32>("Shelf");
        let full = b.place::<u32>("Full");
        let held_back = b.place::<u32>("Held Back");
        b.seed(shelf, [1]);
        b.seed(full, [2]);
        b.seed(held_back, [3]);
        b.capacity(full, 1);
        b.minimum(held_back, 1);
        b.param("speed", 1_u32);
        let look = b
            .transition(
                "Look",
                (ReadArc::new(shelf).named("shelf"),),
                (),
                move |_: &u32| {
                    starts.wait();
                    held.wait();
                },
            )
            .waits_for_launch()
            .id();
        let first = |net: &petritype::Net, place: PlaceRef<u32>| {
            net.tokens(place.id()).next().expect("a token").0
        };
        let cases: Vec<(Control, &str)> = vec![
            (
                Control::button("foreign", "", move |_, _| {
                    Ok(Some(Command::put(foreign, 1)))
                }),
                "unknown_place",
            ),
            (
                Control::button("mistyped", "", move |_, _| {
                    let tokens: Vec<Box<dyn Any + Send + Sync>> = vec![Box::new("one")];
                    Ok(Some(Command::Extend {
                        place: shelf.id(),
                        tokens,
                        net: None,
                    }))
                }),
                "invalid_token",
            ),
            (
                Control::button("overfull", "", move |_, _| Ok(Some(Command::put(full, 9)))),
                "place_full",
            ),
            (
                Control::button("below", "", move |_, net| {
                    Ok(Some(Command::remove(held_back, first(net, held_back))))
                }),
                "below_minimum",
            ),
            (
                Control::button("gone", "", move |_, net| {
                    Ok(Some(Command::remove(full, first(net, shelf))))
                }),
                "unknown_token",
            ),
            (
                Control::button("switch", "", move |_, _| {
                    Ok(Some(Command::switch_off(other)))
                }),
                "unknown_transition",
            ),
            (
                Control::button("no_param", "", |_, _| {
                    Ok(Some(Command::set_param("slow", 1_u32)))
                }),
                "invalid_params",
            ),
            (
                Control::button("param_type", "", |_, _| {
                    Ok(Some(Command::set_param("speed", 1_i64)))
                }),
                "invalid_params",
            ),
            (
                Control::button("words", "", |_, _| Err("not today".to_string())),
                "internal",
            ),
            (
                Control::button("read", "", move |_, net| {
                    Ok(Some(Command::remove(shelf, first(net, shelf))))
                }),
                "tokens_being_read",
            ),
            (
                Control::button("cancel", "", move |_, _| Ok(Some(Command::cancel(look)))),
                // Launched at "read", so reserved no longer.
                "not_reserved",
            ),
        ];
        for (control, _) in &cases {
            b.control(control.clone());
        }
        b.control(Control::button("idle", "", |_, _| Ok(None)));
        let mut net = b.build().expect("the net builds");
        let pressed = net.press("idle", Value::None);
        let answer = PressAnswer::of_local(&net, "idle", &pressed);
        assert_eq!(
            (answer.status, answer.reason.as_deref()),
            (PressStatus::Nothing, Some("idle has nothing to do"))
        );
        // `Look` reads the shelf's token, reserved then launched, until the
        // test lets it go.
        let reading = net.fire(look).expect("Look fires").expect("named");
        for (control, code) in &cases {
            if control.name() == "read" {
                net.launch(reading.id(), Value::None)
                    .expect("Look launches");
                started.wait();
            }
            let name = control.name();
            let pressed = net.press(name, Value::None);
            let answer = PressAnswer::of_local(&net, name, &pressed);
            assert_eq!(answer.status, PressStatus::Error((*code).into()), "{name}");
            assert!(answer.reason.is_some(), "{answer:?}");
        }
        gate.wait();
        assert!(net.wait(&[reading]).expect("Look lands")[0].landed());
        let counts: Vec<usize> = [shelf, full, held_back]
            .iter()
            .map(|place| net.count(place.id()))
            .collect();
        assert_eq!(counts, [1, 1, 1], "nothing changed");
    }

    /// A control's command that would send away a token whose net has a
    /// firing reserved, a removal, a replacement or a set of its place's
    /// tokens, is answered `carrier_busy`, as a runner answers it, in the
    /// library's words, the token's net named as the wire names it: the
    /// token stays.
    #[test]
    fn a_controls_command_that_would_send_a_busy_carrier_away_is_answered_carrier_busy() {
        use petritype::control::Control;
        use petritype::{Command, Lent, Net, NetBuilder, TakeArc};

        let mut b = NetBuilder::new();
        let inbox = b.place::<u32>("In");
        b.seed(inbox, [1]);
        let work = b
            .transition(
                "Work",
                (TakeArc::new(inbox).named("job"),),
                (),
                |_: Lent<u32>| (),
            )
            .waits_for_launch()
            .id();
        let worker = b.build().expect("the worker builds");
        let mut b = NetBuilder::new();
        let dock = b.place_nested::<Net>("Dock");
        b.seed(dock, [worker]);
        let first = move |net: &Net| net.tokens(dock.id()).next().expect("the worker").0;
        let cases = [
            Control::button("remove", "", move |_, net| {
                Ok(Some(Command::remove(dock, first(net))))
            }),
            Control::button("replace", "", move |_, net| {
                let other = NetBuilder::new().build().map_err(|e| e.to_string())?;
                Ok(Some(Command::replace(dock, first(net), other)))
            }),
            Control::button("set", "", move |_, _| {
                Ok(Some(Command::set_tokens(dock, Vec::<Net>::new())))
            }),
        ];
        for control in &cases {
            b.control(control.clone());
        }
        let mut net = b.build().expect("the dock builds");
        let token = first(&net);
        let worker = net.nested(dock.id(), token).expect("the worker's net")[0]
            .1
            .id();
        net.nested_scope(dock.id(), token, |nets| {
            nets[0].1.fire(work).expect("Work reserves").expect("named")
        })
        .expect("the worker's net");
        for control in &cases {
            let name = control.name();
            let pressed = net.press(name, Value::None);
            let answer = PressAnswer::of_local(&net, name, &pressed);
            assert_eq!(
                answer.status,
                PressStatus::Error("carrier_busy".into()),
                "{name}"
            );
            assert_eq!(
                answer.reason,
                Some(format!(
                    "transition \"Work\" is reserved in the net with nested_id {worker}, which \
                     token 0 at place \"Dock\" carries"
                )),
                "{name}"
            );
        }
        assert_eq!(
            net.tokens(dock.id()).next().map(|(id, _)| id),
            Some(token),
            "the worker stays"
        );
    }

    /// Every refusal the library can give, each variant of `NetError` and
    /// of `PressError`, answered in process as the Rust runner answers it.
    #[cfg(feature = "serde")]
    mod every_refusal {
        use std::num::NonZeroUsize;
        use std::sync::{Arc, Barrier};

        use petritype::{
            Clock, EncapsulatedRefusal, FilterRefusal, Launch, Lent, NetBuilder, Priority,
            SystemTime, TakeArc, Timing,
        };

        use super::*;

        /// The library's errors as the viewer builds against them. Both
        /// enums are `#[non_exhaustive]`, so no match outside the library
        /// can be exhaustive: their variants are read from where they are
        /// declared instead.
        const LIBRARY_ERRORS: &str = include_str!("../../petritype-rs/petritype/src/error.rs");

        /// Variants by name, each with a word: a code, or why.
        type Codes = &'static [(&'static str, &'static str)];

        /// A press's command refused, by the net's error.
        type Command = fn(NetError) -> PressError;

        /// Every variant of `NetError`, in the library's order, with the
        /// code the Rust runner answers a refusal of the net with
        /// (`petritype-runner`'s `code_of`): `internal` for one that is no
        /// refusal the protocol names.
        const RUNNER_CODES: Codes = &[
            ("NoSuchPlace", "unknown_place"),
            ("UnknownTransition", "unknown_transition"),
            ("NotEnabled", "not_enabled"),
            ("NoSuchToken", "unknown_token"),
            ("RemovedAlready", "internal"),
            ("TypeMismatch", "internal"),
            ("ForeignFiring", "internal"),
            ("NotInFlight", "internal"),
            ("NoSuchParam", "unsupported"),
            ("ParamTypeMismatch", "internal"),
            ("ParamNotSerializable", "invalid_params"),
            ("NoClonePlace", "internal"),
            ("NotNested", "internal"),
            ("NotSubnet", "internal"),
            ("CannotSaveSubnet", "internal"),
            ("InvalidToken", "invalid_token"),
            ("CannotLoadSubnet", "internal"),
            ("MalformedSave", "internal"),
            ("NoSuchPlaceName", "unknown_place"),
            ("NoSteppingRule", "internal"),
            ("IncompleteSave", "internal"),
            ("BuiltOtherwise", "internal"),
            ("SubnetNotSaved", "internal"),
            ("NotSerializable", "internal"),
            ("CannotSerialize", "internal"),
            ("NoTemplate", "internal"),
            ("InFlight", "internal"),
            ("NotDuplicable", "internal"),
            ("CannotDuplicate", "internal"),
            ("RebuildFailed", "internal"),
            ("EncapsulatedNet", "encapsulated_net"),
            ("PlaceFull", "place_full"),
            ("TooFewTokens", "internal"),
            ("BelowMinimum", "below_minimum"),
            ("ReachWithoutMost", "invalid_token"),
            ("NetsShareName", "invalid_token"),
            ("BeyondReach", "internal"),
            ("RemovalBeyondReach", "internal"),
            ("BeingRead", "internal"),
            ("TokensBeingRead", "tokens_being_read"),
            ("CarrierBusy", "carrier_busy"),
            ("Outranked", "outranked"),
            ("NotDue", "not_due"),
            ("SubnetHeld", "held_by_firing"),
            ("NetHeld", "net_held"),
            ("WaitingForThread", "waiting_for_thread"),
            ("FiringFailed", "internal"),
            ("SelectionFailed", "net_function_failed"),
            ("KeyRefused", "invalid_token"),
            ("FilterRefused", "invalid_params"),
            ("FunctionStillRunning", "function_still_running"),
            ("ThreadUnavailable", "thread_unavailable"),
            ("NoSpawner", "no_spawner"),
            ("WaitWouldBlock", "wait_would_block"),
            ("FiringAbandoned", "internal"),
            ("NotReserved", "not_reserved"),
            ("LaunchValueNotFinite", "invalid_params"),
            ("ClockNotSimulated", "clock_not_simulated"),
            ("NotOutermost", "internal"),
            ("DueFirst", "due_first"),
            ("BeforeNow", "invalid_params"),
            ("NothingDue", "invalid_params"),
            ("InvalidClockRate", "invalid_params"),
            ("InvalidClockStart", "invalid_params"),
            ("PastLastInstant", "invalid_params"),
        ];

        /// The variants the library builds alone and no test here meets,
        /// each with why.
        const NOT_BUILT: Codes = &[(
            "ThreadUnavailable",
            "met only where no thread can be had: a system that refuses one, or a browser",
        )];

        /// Where a press's write of tokens is answered otherwise, as an
        /// `inject` is.
        const WRITE_CODES: Codes = &[
            ("TypeMismatch", "invalid_token"),
            ("BeingRead", "tokens_being_read"),
            ("InFlight", "carrier_busy"),
        ];

        /// Where a press's parameter is answered otherwise, as `set_param`
        /// is.
        const SET_PARAM_CODES: Codes = &[
            ("NoSuchParam", "invalid_params"),
            ("ParamTypeMismatch", "invalid_params"),
        ];

        /// The variants the library declares for the enum `name`, in order:
        /// each line of its body indented once that starts with a name.
        fn declared(name: &str) -> Vec<String> {
            let (_, body) = LIBRARY_ERRORS
                .split_once(&format!("pub enum {name} {{\n"))
                .unwrap_or_else(|| panic!("the library declares {name}"));
            let (body, _) = body.split_once("\n}\n").expect("the enum ends");
            body.lines()
                .filter_map(|line| {
                    let rest = line.strip_prefix("    ")?;
                    let variant: String = rest
                        .chars()
                        .take_while(char::is_ascii_alphanumeric)
                        .collect();
                    let after = &rest[variant.len()..];
                    (variant.starts_with(|c: char| c.is_ascii_uppercase())
                        && (after.starts_with(" {") || after.starts_with('(') || after == ","))
                        .then_some(variant)
                })
                .collect()
        }

        /// The variant of an error, by its name.
        fn variant(error: &NetError) -> String {
            format!("{error:?}")
                .chars()
                .take_while(char::is_ascii_alphanumeric)
                .collect()
        }

        /// The runner's code for a refusal of the net of the variant `name`.
        fn runner_code(name: &str) -> &'static str {
            RUNNER_CODES
                .iter()
                .find(|(listed, _)| *listed == name)
                .map(|(_, code)| *code)
                .unwrap_or_else(|| panic!("{name} is listed"))
        }

        /// One refusal of every variant of `NetError` but those
        /// [`NOT_BUILT`]: built where the library lets a program build it,
        /// met on a small net where it does not.
        fn every_net_error() -> Vec<NetError> {
            let (place, transition, token) =
                (PlaceId::new(0), TransitionId::new(0), TokenId::new(1));
            let name = || "Shelf".to_string();
            let net = NetBuilder::new().build().expect("an empty net builds").id();
            let epoch = SystemTime::UNIX_EPOCH;
            let mut every = vec![
                NetError::NoSuchPlace { place },
                NetError::UnknownTransition { transition },
                NetError::NotEnabled {
                    transition,
                    name: name(),
                    reason: Box::new(NotEnabledReason::NoBinding),
                },
                NetError::NoSuchToken {
                    place,
                    name: name(),
                    token,
                    also: Box::default(),
                },
                NetError::RemovedAlready {
                    place,
                    name: name(),
                    token,
                    also: Box::default(),
                },
                NetError::TypeMismatch {
                    place,
                    name: name(),
                    expected: "u32",
                    found: "&str",
                    also: Box::default(),
                },
                NetError::ForeignFiring {
                    transition,
                    from: net,
                },
                NetError::NotInFlight {
                    transition,
                    name: name(),
                },
                NetError::NoSuchParam { name: name() },
                NetError::ParamTypeMismatch {
                    name: name(),
                    expected: "u32",
                    found: "i64",
                },
                NetError::NoClonePlace {
                    place,
                    name: name(),
                },
                NetError::NotNested {
                    place,
                    name: name(),
                },
                NetError::NotSubnet {
                    place,
                    name: name(),
                },
                NetError::CannotSaveSubnet {
                    place,
                    name: name(),
                    source: "no".into(),
                    also: Box::default(),
                },
                NetError::ParamNotSerializable {
                    net: name(),
                    name: name(),
                    why: "no".into(),
                    source: None,
                    also: Box::default(),
                },
                NetError::InvalidToken {
                    place,
                    name: name(),
                    expected: "u32",
                    source: serde_json::from_str::<u32>("no").expect_err("not a number"),
                    also: Box::default(),
                },
                NetError::CannotLoadSubnet {
                    place,
                    name: name(),
                    source: "no".into(),
                    also: Box::default(),
                },
                NetError::MalformedSave {
                    what: name(),
                    why: "no".into(),
                    also: Box::default(),
                },
                NetError::NoSuchPlaceName {
                    name: name(),
                    also: Box::default(),
                },
                NetError::NoSteppingRule {
                    name: name(),
                    also: Box::default(),
                },
                NetError::IncompleteSave {
                    part: "params",
                    missing: vec![name()],
                    also: Box::default(),
                },
                NetError::BuiltOtherwise {
                    params: vec![name()],
                    also: Box::default(),
                },
                NetError::SubnetNotSaved {
                    place,
                    name: name(),
                    also: Box::default(),
                },
                NetError::NotSerializable {
                    place,
                    name: name(),
                    also: Box::default(),
                },
                NetError::CannotSerialize {
                    place,
                    name: name(),
                    token,
                    source: serde_json::from_str::<u32>("no").expect_err("not a number"),
                    also: Box::default(),
                },
                NetError::NoTemplate,
                NetError::InFlight {
                    transition,
                    name: name(),
                    path: Vec::new(),
                    reserved: true,
                    names: None,
                    firing: FiringId::new(1),
                    between_tries: false,
                    also: Box::default(),
                },
                NetError::NotDuplicable { type_name: "Crate" },
                NetError::CannotDuplicate {
                    place,
                    name: name(),
                    token,
                    source: Box::new(NetError::NoTemplate),
                },
                NetError::RebuildFailed {
                    template: name(),
                    source: "no".into(),
                },
                NetError::EncapsulatedNet {
                    net: name(),
                    place: None,
                    act: "inject",
                    why: EncapsulatedRefusal::NotAPort,
                    also: Box::default(),
                },
                NetError::PlaceFull {
                    place,
                    name: name(),
                    capacity: 1,
                    held: 1,
                    present: 1,
                    adding: 1,
                    also: Box::default(),
                },
                NetError::TooFewTokens {
                    place,
                    name: name(),
                    holds: 0,
                    count: 1,
                    also: Box::default(),
                },
                NetError::BelowMinimum {
                    place,
                    name: name(),
                    minimum: 1,
                    present: 1,
                    left: 0,
                    landing: None,
                    also: Box::default(),
                },
                NetError::ReachWithoutMost {
                    arriving: None,
                    transition: name(),
                    arc: name(),
                    reached: name(),
                    capacity: 1,
                    also: Box::default(),
                },
                NetError::NetsShareName {
                    place: name(),
                    name: name(),
                    also: Box::default(),
                },
                NetError::BeyondReach {
                    net: name(),
                    place: name(),
                    transition: name(),
                    arc: name(),
                    most: 1,
                    put: 2,
                    also: Box::default(),
                },
                NetError::RemovalBeyondReach {
                    net: name(),
                    place: name(),
                    transition: name(),
                    arc: name(),
                    most: 1,
                    removed: 1,
                    also: Box::default(),
                },
                NetError::BeingRead {
                    place,
                    name: name().into(),
                    token,
                    act: "remove",
                    reader: None,
                    path: Box::default(),
                    names: None,
                    firing: None,
                    abandoned: None,
                    also: Box::default(),
                },
                NetError::TokensBeingRead {
                    transition,
                    name: name(),
                    takes: true,
                    reader: None,
                    firing: None,
                    abandoned: None,
                    path: Vec::new(),
                    names: None,
                },
                NetError::SubnetHeld {
                    place: name(),
                    transition,
                    name: name(),
                    reserved: true,
                    firing: FiringId::new(1),
                    between_tries: false,
                    also: Box::default(),
                },
                NetError::FilterRefused(Box::new(FilterRefusal::KeyNotDeclared {
                    place: name(),
                    key: name(),
                })),
                NetError::FiringAbandoned {
                    firing: FiringId::new(1),
                    transition,
                    name: name().into(),
                    kind: FailureKind::TimedOut,
                    act: "put a token into",
                    place,
                    place_name: name().into(),
                    net,
                    net_name: name().into(),
                },
                NetError::LaunchValueNotFinite { value: f64::NAN },
                NetError::ClockNotSimulated,
                NetError::NotOutermost { net },
                NetError::BeforeNow {
                    to: epoch,
                    now: epoch,
                },
                NetError::NothingDue,
                NetError::InvalidClockRate { rate: -1.0 },
                NetError::InvalidClockStart { start: epoch },
                NetError::PastLastInstant { to: epoch },
            ];
            every.extend(met_on_nets());
            every
        }

        /// The refusals only the library builds, each met on a small net:
        /// `NotReserved`, `Outranked`, `KeyRefused`, `SelectionFailed`,
        /// `FiringFailed`, `FunctionStillRunning`, `NotDue`, `DueFirst`,
        /// `WaitingForThread`, `CarrierBusy`, `NetHeld`, `NoSpawner` and
        /// `WaitWouldBlock`.
        fn met_on_nets() -> Vec<NetError> {
            let mut met = Vec::new();

            // Dry waits for its launch, and Sort outranks it on the same
            // rack; a weight is its key, and the net takes tokens from
            // outside.
            let mut b = NetBuilder::new();
            b.exposed();
            let rack = b.place::<u32>("Rack");
            let weights = b.place::<f64>("Weights");
            b.key(weights, "weight", |weight: &f64| *weight);
            b.seed(rack, [1]);
            let take = || (TakeArc::new(rack).named("pot"),);
            let dry = b
                .transition("Dry", take(), (), |_: Lent<u32>| ())
                .waits_for_launch()
                .id();
            b.transition("Sort", take(), (), |_: Lent<u32>| ())
                .priority(5.0);
            let mut net = b.build().expect("the rack builds");
            met.push(net.launch(dry, Value::None).expect_err("nothing reserved"));
            met.push(net.fire(dry).expect_err("Sort outranks Dry"));
            met.push(net.try_put(weights, f64::NAN).expect_err("no key"));

            // Odd's priority is no number.
            let mut b = NetBuilder::new();
            let jars = b.place::<u32>("Jars");
            b.seed(jars, [1]);
            let odd = b
                .transition(
                    "Odd",
                    (TakeArc::new(jars).named("jar"),),
                    (),
                    |_: Lent<u32>| (),
                )
                .priority(Priority::function("odd", ("jar",), |_: &u32| f64::NAN))
                .id();
            let net = b.build().expect("the jars build");
            met.push(NetError::from(net.priority_of(odd).expect_err("no number")));

            // Jam's function fails; Dawdle's outlives its time limit, and
            // goes on running until it is let through its gate.
            let gate = crate::gate::Gate::default();
            let held = gate.clone();
            let mut b = NetBuilder::new();
            let jams = b.place::<u32>("Jams");
            let pots = b.place::<u32>("Pots");
            b.seed(jams, [1]);
            b.seed(pots, [1]);
            let jam = b
                .transition(
                    "Jam",
                    (TakeArc::new(jams).named("jam"),),
                    (),
                    |_: Lent<u32>| -> Result<(), std::fmt::Error> { Err(std::fmt::Error) },
                )
                .id();
            let dawdle = b
                .transition(
                    "Dawdle",
                    (TakeArc::new(pots).named("pot"),),
                    (),
                    move |_: Lent<u32>| held.wait(),
                )
                .real_time_limit(Duration::from_millis(5))
                .id();
            let mut net = b.build().expect("the jams build");
            let failed = |net: &mut Net, transition| {
                let fired = net
                    .fire_with(transition, Launch::WAIT)
                    .expect("launches")
                    .expect("named");
                fired
                    .outcome()
                    .and_then(petritype::Outcome::failure)
                    .cloned()
                    .expect("fails")
            };
            met.push(NetError::FiringFailed(failed(&mut net, jam)));
            failed(&mut net, dawdle);
            met.push(
                net.fire(dawdle)
                    .expect_err("Dawdle's function has not returned"),
            );
            gate.open();

            // Rise is due 300 seconds after it is enabled, on a clock that
            // stands still.
            let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
            let mut b = NetBuilder::new();
            b.clock(Clock::simulated(start));
            let dough = b.place::<u32>("Dough");
            b.seed(dough, [1]);
            let rise = b
                .transition(
                    "Rise",
                    (TakeArc::new(dough).named("dough"),),
                    (),
                    |_: Lent<u32>| (),
                )
                .timing(Timing::after(Duration::from_secs(300)))
                .id();
            let mut net = b.build().expect("the dough builds");
            met.push(net.fire(rise).expect_err("Rise is not due"));
            met.push(
                net.advance_to(start + Duration::from_secs(301))
                    .expect_err("Rise is due first"),
            );

            // A desk's net works, its function held until the end: File
            // finds the one thread it may have in use, Ship waits for the
            // desk's token, and once a step of the net around has found it
            // waiting, the desk's net is held still.
            let gate = Arc::new(Barrier::new(2));
            let held = Arc::clone(&gate);
            let mut inner = NetBuilder::new();
            let todo = inner.place::<u32>("Todo");
            let spare = inner.place::<u32>("Spare");
            inner.seed(todo, [1]);
            inner.seed(spare, [2, 3]);
            let work = inner
                .transition(
                    "Work",
                    (TakeArc::new(todo).named("job"),),
                    (),
                    move |_: Lent<u32>| {
                        held.wait();
                    },
                )
                .id();
            let rest = inner
                .transition(
                    "Rest",
                    (TakeArc::new(spare).named("job"),),
                    (),
                    |_: Lent<u32>| (),
                )
                .inline()
                .id();
            let file = inner
                .transition(
                    "File",
                    (TakeArc::new(spare).named("job"),),
                    (),
                    |_: Lent<u32>| (),
                )
                .id();
            let mut b = NetBuilder::new();
            let desk = b.place_nested::<Net>("Desk");
            b.stepping(desk, Stepping::Passive);
            let pots = b.place::<u32>("Pots");
            b.seed(desk, [inner.build().expect("the desk's net builds")]);
            b.seed(pots, [1]);
            let ship = b
                .transition(
                    "Ship",
                    (TakeArc::new(desk).named("desk"),),
                    (),
                    |_: Lent<Net>| (),
                )
                .id();
            b.transition(
                "Paint",
                (TakeArc::new(pots).named("pot"),),
                (),
                |_: Lent<u32>| (),
            )
            .inline();
            let mut net = b.build().expect("the yard builds");
            let token = net.tokens(desk.id()).next().expect("the desk's net").0;
            let inside = |net: &mut Net, transition: TransitionId, threads| {
                let launch = Launch {
                    threads,
                    wait: false,
                };
                net.nested_scope(desk.id(), token, |nets| {
                    nets[0].1.fire_with(transition, launch)
                })
                .expect("the desk's net")
            };
            let _working = inside(&mut net, work, None)
                .expect("Work launches")
                .expect("named");
            met.push(
                inside(&mut net, file, Some(NonZeroUsize::MIN))
                    .expect_err("Work has the one thread"),
            );
            met.push(net.fire(ship).expect_err("Ship waits for Work to land"));
            net.step().expect("Paint fires");
            met.push(inside(&mut net, rest, None).expect_err("held still"));
            gate.wait();

            // Pack's function is async: no executor takes it, then one that
            // runs its tasks on the calling thread only, which a wait would
            // block.
            let mut b = NetBuilder::new();
            let boxes = b.place::<u32>("Boxes");
            b.seed(boxes, [1]);
            let pack = b
                .transition_async(
                    "Pack",
                    (TakeArc::new(boxes).named("box"),),
                    (),
                    |_: petritype::Loan<u32>| async {},
                )
                .id();
            let mut net = b.build().expect("the boxes build");
            met.push(net.fire(pack).expect_err("no spawner"));
            net.set_spawner(petritype::Spawner::on_calling_thread(|_| Ok(())))
                .expect("the outermost net");
            met.push(
                net.fire_with(pack, Launch::WAIT)
                    .expect_err("the wait would block"),
            );
            met
        }

        /// Every variant of `NetError` the library declares is listed with
        /// the runner's code, in its order, so that one added there fails
        /// here until its code is written down; and a refusal of each is
        /// answered with it: as a refusal of the net (`net_code`), and as a
        /// press's under each command, a write's and a parameter's where
        /// they differ. Each variant of `PressError` is answered as the
        /// runner answers it too.
        #[test]
        fn every_refusal_is_answered_with_the_runners_code() {
            let listed: Vec<&str> = RUNNER_CODES.iter().map(|(name, _)| *name).collect();
            assert_eq!(declared("NetError"), listed, "the library's NetError");
            let mut built: Vec<String> = every_net_error()
                .iter()
                .map(|error| {
                    let name = variant(error);
                    assert_eq!(net_code(error), runner_code(&name), "{name}: {error}");
                    name
                })
                .collect();
            built.extend(NOT_BUILT.iter().map(|(name, _)| name.to_string()));
            built.sort();
            let mut all: Vec<String> = listed.iter().map(ToString::to_string).collect();
            all.sort();
            assert_eq!(
                built, all,
                "one refusal of every variant but those not built"
            );

            assert_eq!(
                declared("PressError"),
                [
                    "UnknownControl",
                    "WrongKind",
                    "Refused",
                    "Fire",
                    "Launch",
                    "Cancel",
                    "Write",
                    "Switch",
                    "SetParam"
                ],
                "the library's PressError"
            );
            let asked = NetBuilder::new().build().expect("a net");
            let answered =
                |error: PressError| match PressAnswer::of_local(&asked, "c", &Err(error)).status {
                    PressStatus::Error(code) => code,
                    other => panic!("refused, not {other:?}"),
                };
            let commands: [(&str, Command, Codes); 6] = [
                ("Fire", PressError::Fire, &[]),
                ("Launch", PressError::Launch, &[]),
                ("Cancel", PressError::Cancel, &[]),
                ("Switch", PressError::Switch, &[]),
                ("Write", PressError::Write, WRITE_CODES),
                ("SetParam", PressError::SetParam, SET_PARAM_CODES),
            ];
            for (command, wrap, otherwise) in commands {
                for error in every_net_error() {
                    let name = variant(&error);
                    let code = otherwise
                        .iter()
                        .find(|(listed, _)| *listed == name)
                        .map_or_else(|| runner_code(&name), |(_, code)| *code);
                    assert_eq!(answered(wrap(error)), code, "{command}({name})");
                }
            }
            let own = [
                (
                    PressError::UnknownControl { name: "c".into() },
                    "unknown_control",
                ),
                (
                    PressError::WrongKind {
                        control: "c".into(),
                        reason: "a number".into(),
                    },
                    "invalid_params",
                ),
                (PressError::Refused("not today".into()), "internal"),
            ];
            for (error, code) in own {
                let said = error.to_string();
                assert_eq!(answered(error), code, "{said}");
            }
        }
    }
}
