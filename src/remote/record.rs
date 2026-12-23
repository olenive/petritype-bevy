//! What the connection records for the history of every net, the loaded
//! one and each inner net, shown or not (DESIGN §3.14).
//!
//! Every inner net's notifications reach the connection, wrapped in a
//! `nested`, whether a view shows that net or not. The connection keeps,
//! for each inner net it has heard of, a [`Recorded`]: from its first
//! notification it asks for the net's state once with `get_state
//! {nested_id}`, keeps what comes for it meanwhile, and from the state's
//! topology reads every later notification of it into the core's events in
//! that net's own ids. A port is a place of two nets, and a change of it is
//! told once, by the net it was made through: one told by the net around a
//! subnet is read for the subnet too, and one told by the subnet for the
//! net around, as a view of each takes it. Nothing is sent for a net that
//! never says anything.
//!
//! What each line meant for each net goes on the frame's tape
//! ([`Taped`]), in the order the lines came, which the thumbnail's
//! histories read once a frame: one [`Arrival`](Taped::Arrival) per
//! notification that moved any net, so that the arrival is one position on
//! the session's one sequence; a [`Read`](Taped::Read) when an inner net's
//! state comes, with what came before it; a [`Reread`](Taped::Reread) when
//! one is read again after a gap; and the nets a token holds, as a read or
//! a `nested`'s path tells them ([`Carried`](Taped::Carried)).

use bevy::prelude::*;
use petritype::{Event, FiringId, PlaceId, PlacedToken, TokenId};
use petritype_activity::Standing;
use serde_json::{Value, json};

use super::busy::Owed;
use super::mirror::{self, Change, Mirror};
use super::wire::{self, Notification, PlaceName};
use super::{PathStep, Pending, RemoteNet, Scope};

/// A token's look as a line gave it: its id, its label, and its fill as
/// the wire spells it.
pub(crate) type WireLook = (TokenId, String, Option<String>);

/// The tokens a state lists in each place with their looks, and the nets
/// each token that holds some holds.
type Listed = (Vec<(PlaceId, Vec<WireLook>)>, Vec<(TokenId, Vec<String>)>);

/// A change of a port by the name the net taking it has for the port (its
/// own name in the subnet, its pair in the net around), the token's wire id
/// and what happened to it.
type PortChange = (PlaceName, Option<String>, Change);

/// What one net took from one notification, in its own ids.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct NetChange {
    /// The net: `None` for the loaded net, or an inner net's nested id.
    pub(crate) net: Option<String>,
    /// Its events, in its ids.
    pub(crate) events: Vec<Event>,
    /// How each token they put down or changed looked, as the line said.
    pub(crate) looks: Vec<WireLook>,
}

/// What the connection learnt in a frame for the history of each net, in
/// the order it learnt it.
#[derive(Debug, Clone)]
pub(crate) enum Taped {
    /// One notification that moved a net: one position on the session's
    /// sequence, what each net whose names are known took from it, and the
    /// inner nets whose state has not come yet that it moved, whose part is
    /// kept until their state comes.
    Arrival {
        changes: Vec<NetChange>,
        early: Vec<String>,
    },
    /// The state of an inner net the connection records, asked for at its
    /// first notification: its counts and flights, the tokens it listed in
    /// each place with their looks, the nets its tokens hold, and what each
    /// arrival that moved it before the state came meant for it, in order,
    /// with whether the state reflects it already.
    Read {
        nested_id: String,
        standing: Standing,
        tokens: Vec<(PlaceId, Vec<WireLook>)>,
        carried: Vec<(TokenId, Vec<String>)>,
        early: Vec<(NetChange, bool)>,
        /// Its shape, kept to draw it from when it is shown from the
        /// history ([`Mirror::kept_shape`]), and its name within its token
        /// or its subnet place's name.
        shape: Box<Mirror>,
        name: String,
    },
    /// An inner net read again after a gap in what was heard of it: its
    /// counts and flights now.
    Reread {
        nested_id: String,
        standing: Standing,
    },
    /// The nets a token of one net holds (`None` the loaded net), learnt
    /// from a read of the token or from where a `nested` says its net is.
    Carried {
        net: Option<String>,
        token: TokenId,
        nets: Vec<String>,
    },
}

/// An inner net the connection records, whether a view shows it or not.
#[derive(Debug, Default)]
pub(crate) struct Recorded {
    /// Its topology, from its state: what its notifications' names are
    /// read by. Its tokens are dropped once read.
    mirror: Option<Mirror>,
    /// The id of the `get_state` of it in the air.
    asking: Option<String>,
    /// Whether its state has been read since it was first heard of.
    begun: bool,
    /// What came for it before its state, oldest first.
    early: Vec<Early>,
    /// The version its record stands at.
    version: u64,
    /// Where it is, as its last notification said.
    path: Vec<PathStep>,
    /// The token of the net above that holds it, as its path last said.
    held_by: Option<(Option<String>, TokenId)>,
    /// A read of its state owed while the net is busy: refused, or asked
    /// again after a gap and waiting.
    pub(super) owed: Option<Owed>,
}

/// One thing that came for a recorded net before its state.
#[derive(Debug, Clone)]
enum Early {
    /// One of its own notifications, boxed: a notification is large beside
    /// the other variant.
    Own(Box<Notification>),
    /// Changes of its ports the net on their other side told, at the
    /// version given for it.
    Told {
        version: u64,
        changes: Vec<PortChange>,
    },
}

impl Early {
    fn version(&self) -> u64 {
        match self {
            Early::Own(notification) => notification.state_stamp().unwrap_or(0),
            Early::Told { version, .. } => *version,
        }
    }
}

/// A notification of a net in that net's ids, read by its topology alone,
/// and the looks of the tokens it put down or changed: `None` for one that
/// moves no token and tells of no firing, or names something the topology
/// does not have. A try failed or launched is told, as a net in process
/// logs it, and moves no token.
fn translate(mirror: &Mirror, notification: &Notification) -> Option<(Vec<Event>, Vec<WireLook>)> {
    let place = |place: &str, port: &Option<String>| {
        mirror
            .resolve_name(&PlaceName::of(place, port.as_deref()))
            .ok()
    };
    Some(match notification {
        Notification::Reserved {
            firing,
            transition,
            reserved_at,
            due_at,
            tokens,
            times,
            ..
        } => {
            let transition = mirror.transition_id(transition).ok()?;
            let tokens = mirror.resolve_tokens(transition, tokens).ok()?;
            let event = Event::Reserved {
                firing: FiringId::new(*firing),
                transition,
                reserved_at: crate::clock::parse(reserved_at)
                    .unwrap_or(crate::clock::LaunchTime::UNIX_EPOCH),
                due_at: due_at.as_deref().and_then(crate::clock::parse),
                tokens: tokens.into_iter().map(|(token, _)| token).collect(),
                room_reserved: Vec::new(),
                left_behind: Vec::new(),
                times: *times,
            };
            (vec![event], Vec::new())
        }
        Notification::Launched {
            firing,
            transition,
            launched_at,
            due_at,
            deadline_at,
            tokens,
            launch_value,
            times,
            ..
        } => {
            let transition = mirror.transition_id(transition).ok()?;
            let tokens = match tokens {
                Some(tokens) => Some(
                    mirror
                        .resolve_tokens(transition, tokens)
                        .ok()?
                        .into_iter()
                        .map(|(token, _)| token)
                        .collect(),
                ),
                None => None,
            };
            let event = Event::Launched {
                firing: FiringId::new(*firing),
                transition,
                launched_at: crate::clock::parse(launched_at)
                    .unwrap_or(crate::clock::LaunchTime::UNIX_EPOCH),
                due_at: due_at.as_deref().and_then(crate::clock::parse),
                deadline_at: deadline_at.as_deref().and_then(crate::clock::parse),
                tokens,
                launch_value: launch_value
                    .as_ref()
                    .map_or(petritype::control::Value::None, super::wire::launch_value),
                room_reserved: Vec::new(),
                left_behind: Vec::new(),
                times: *times,
            };
            (vec![event], Vec::new())
        }
        Notification::Landed {
            firing,
            transition,
            produced: made,
            note,
            ..
        } => {
            let transition = mirror.transition_id(transition).ok()?;
            let mut produced = Vec::new();
            let mut looks = Vec::new();
            for entry in made {
                let token = mirror::token_id(&entry.id).ok()?;
                produced.push(PlacedToken {
                    arc: mirror.arc_index(transition, &entry.arc, true).ok()?,
                    place: mirror.resolve_name(&entry.place).ok()?,
                    id: token,
                });
                looks.push((token, entry.label.clone(), entry.fill.clone()));
            }
            let event = Event::Landed {
                firing: FiringId::new(*firing),
                transition,
                produced,
                note: note.clone(),
            };
            (vec![event], looks)
        }
        Notification::Failed {
            firing,
            transition,
            kind,
            error,
            put_back,
            abandoned,
            ..
        } => {
            let transition = mirror.transition_id(transition).ok()?;
            let put_back = mirror.resolve_put_back(transition, put_back).ok()?;
            let event = Event::Failed {
                firing: FiringId::new(*firing),
                transition,
                kind: mirror::failure_kind(kind),
                error: error.clone(),
                put_back: put_back.into_iter().map(|(token, _)| token).collect(),
                abandoned: *abandoned,
            };
            (vec![event], Vec::new())
        }
        Notification::TryFailed {
            firing,
            transition,
            try_number,
            kind,
            error,
            next_try_at,
            abandoned,
            ..
        } => {
            let event = Event::TryFailed {
                firing: FiringId::new(*firing),
                transition: mirror.transition_id(transition).ok()?,
                try_number: *try_number,
                kind: mirror::failure_kind(kind),
                error: error.clone(),
                next_try_at: crate::clock::parse(next_try_at)
                    .unwrap_or(crate::clock::LaunchTime::UNIX_EPOCH),
                abandoned: *abandoned,
            };
            (vec![event], Vec::new())
        }
        Notification::TryLaunched {
            firing,
            transition,
            try_number,
            launched_at,
            ..
        } => {
            let event = Event::TryLaunched {
                firing: FiringId::new(*firing),
                transition: mirror.transition_id(transition).ok()?,
                try_number: *try_number,
                launched_at: crate::clock::parse(launched_at)
                    .unwrap_or(crate::clock::LaunchTime::UNIX_EPOCH),
            };
            (vec![event], Vec::new())
        }
        Notification::Added {
            place: at,
            port,
            id,
            label,
            fill,
            firing,
            ..
        } => {
            let token = mirror::token_id(id).ok()?;
            (
                vec![Event::Added {
                    place: place(at, port)?,
                    token,
                    firing: firing.map(FiringId::new),
                }],
                vec![(token, label.clone(), fill.clone())],
            )
        }
        Notification::Removed {
            place: at,
            port,
            id,
            firing,
            ..
        } => (
            vec![Event::Removed {
                place: place(at, port)?,
                token: mirror::token_id(id).ok()?,
                firing: firing.map(FiringId::new),
            }],
            Vec::new(),
        ),
        Notification::Mutated {
            place: at,
            port,
            id,
            label,
            fill,
            firing,
            ..
        } => {
            let token = mirror::token_id(id).ok()?;
            let looks = label
                .as_ref()
                .map(|label| (token, label.clone(), fill.clone()))
                .into_iter()
                .collect();
            (
                vec![Event::Mutated {
                    place: place(at, port)?,
                    token,
                    firing: firing.map(FiringId::new),
                }],
                looks,
            )
        }
        _ => return None,
    })
}

/// Changes of ports told by the net on their other side, as the own
/// `Removed`, `Added` and `Mutated` of the net `mirror` is the topology of,
/// in its ids, as a view of it takes them; a change its topology does not
/// name is left out.
fn translate_told(mirror: &Mirror, changes: &[PortChange]) -> (Vec<Event>, Vec<WireLook>) {
    let mut events = Vec::new();
    let mut looks = Vec::new();
    for (port, id, change) in changes {
        let (Ok(place), Some(Ok(token))) = (
            mirror.resolve_name(port),
            id.as_deref().map(mirror::token_id),
        ) else {
            continue;
        };
        match change {
            Change::Took => events.push(Event::Removed {
                place,
                token,
                firing: None,
            }),
            Change::Put { label, fill, .. } => {
                events.push(Event::Added {
                    place,
                    token,
                    firing: None,
                });
                looks.push((token, label.clone(), fill.clone()));
            }
            Change::PutBack { known } => {
                events.push(Event::Added {
                    place,
                    token,
                    firing: None,
                });
                if let Some(known) = known {
                    looks.push((token, known.label.clone(), known.fill.clone()));
                }
            }
            Change::Changed { label, fill, .. } => {
                events.push(Event::Mutated {
                    place,
                    token,
                    firing: None,
                });
                if let Some(label) = label {
                    looks.push((token, label.clone(), fill.clone()));
                }
            }
            Change::Hidden { .. } => {}
        }
    }
    (events, looks)
}

/// The counts and flights a mirror holds.
fn standing_of(mirror: &Mirror) -> Standing {
    let ids = |index: usize| u32::try_from(index).ok();
    Standing::new(
        mirror
            .places
            .iter()
            .enumerate()
            .filter_map(|(index, place)| Some((PlaceId::new(ids(index)?), place.count))),
        mirror
            .transitions
            .iter()
            .enumerate()
            .filter(|(_, transition)| transition.in_flight)
            .filter_map(|(index, _)| Some(petritype::TransitionId::new(ids(index)?))),
    )
}

/// The tokens a mirror lists in each place, oldest first, with their looks,
/// and the nets each token that holds some holds.
fn tokens_of(mirror: &Mirror) -> Listed {
    let mut tokens = Vec::new();
    let mut carried = Vec::new();
    for (index, record) in mirror.places.iter().enumerate() {
        let Ok(index) = u32::try_from(index) else {
            continue;
        };
        let place = PlaceId::new(index);
        let listed: Vec<WireLook> = record
            .tokens
            .iter()
            .filter_map(|&token| {
                let label = mirror.label(place, token)?;
                let colour = mirror.fill(place, token).map(str::to_string);
                Some((token, label, colour))
            })
            .collect();
        for &token in &record.tokens {
            if let Some(nets) = mirror.inner_nets(place, token) {
                let ids: Vec<String> = nets
                    .iter()
                    .map(|net| net.nested_id.clone())
                    .filter(|id| !id.is_empty())
                    .collect();
                if !ids.is_empty() {
                    carried.push((token, ids));
                }
            }
        }
        if !listed.is_empty() {
            tokens.push((place, listed));
        }
    }
    (tokens, carried)
}

/// The looks a state notification of a net gives the tokens it put down or
/// changed, in that net's ids.
pub(crate) fn looks_of(mirror: &Mirror, notification: &Notification) -> Vec<WireLook> {
    mirror::changes(notification)
        .into_iter()
        .filter_map(|(place, id, change)| {
            let token = mirror::token_id(id.as_deref()?).ok()?;
            mirror.resolve_name(&place).ok()?;
            match change {
                Change::Put { label, fill, .. } => Some((token, label, fill)),
                Change::Changed {
                    label: Some(label),
                    fill,
                    ..
                } => Some((token, label, fill)),
                _ => None,
            }
        })
        .collect()
}

impl RemoteNet {
    /// Whether the connection records the inner nets it hears of, as the
    /// viewer's recording says: off until the thumbnail's histories turn it
    /// on. Turned off, every record is forgotten and nothing more is
    /// asked.
    pub(crate) fn set_recording(&mut self, on: bool) {
        if self.recording != on {
            self.recording = on;
            if !on {
                self.recorded.clear();
            }
        }
    }

    /// Whether the connection records the inner nets it hears of.
    pub(crate) fn is_recording(&self) -> bool {
        self.recording
    }

    /// What the connection learnt in this frame for the history of each
    /// net, in order: read, never drained, and forgotten at the start of the
    /// next frame.
    pub(crate) fn tape(&self) -> &[Taped] {
        &self.tape
    }

    /// Notes what one net took from the notification being handled, on the
    /// arrival that notification is: made at its first change, so that a
    /// notification that moves no net is no arrival.
    pub(crate) fn note_change(&mut self, change: NetChange) {
        if change.events.is_empty() {
            return;
        }
        match self.arriving.and_then(|at| self.tape.get_mut(at)) {
            Some(Taped::Arrival { changes, .. }) => changes.push(change),
            _ => {
                self.arriving = Some(self.tape.len());
                self.tape.push(Taped::Arrival {
                    changes: vec![change],
                    early: Vec::new(),
                });
            }
        }
    }

    /// Notes that the notification being handled moved an inner net whose
    /// state has not come yet, on its arrival.
    fn note_early(&mut self, nested_id: &str) {
        match self.arriving.and_then(|at| self.tape.get_mut(at)) {
            Some(Taped::Arrival { early, .. }) => {
                if !early.iter().any(|id| id == nested_id) {
                    early.push(nested_id.to_string());
                }
            }
            _ => {
                self.arriving = Some(self.tape.len());
                self.tape.push(Taped::Arrival {
                    changes: Vec::new(),
                    early: vec![nested_id.to_string()],
                });
            }
        }
    }

    /// The recorded net `nested_id`, made when it is heard of first: begun
    /// at once on the mirror of a view of it whose state is in, which is the
    /// read its record needs; otherwise with its state asked for.
    fn recorded_mut(&mut self, nested_id: &str) -> Option<&mut Recorded> {
        if !self.recording || nested_id.is_empty() {
            return None;
        }
        if !self.recorded.contains_key(nested_id) && !self.begin_from_view(nested_id) {
            self.recorded
                .insert(nested_id.to_string(), Recorded::default());
            self.ask_recorded(nested_id);
        }
        self.recorded.get_mut(nested_id)
    }

    /// Begins the record of `nested_id` on the mirror of a view of it whose
    /// state is in, with nothing before it; whether there was one.
    fn begin_from_view(&mut self, nested_id: &str) -> bool {
        let Some(mirror) = self
            .view_of(nested_id)
            .and_then(|id| self.inner.get(&id))
            .filter(|view| view.live && !view.net.is_syncing())
            .map(|view| &view.net.mirror)
        else {
            return false;
        };
        let standing = standing_of(mirror);
        let (tokens, carried) = tokens_of(mirror);
        let mut kept = mirror.clone();
        kept.tokens.clear();
        kept.events.clear();
        for place in &mut kept.places {
            place.tokens.clear();
        }
        let version = kept.marking_stamp;
        let path = kept.path.clone().unwrap_or_default();
        let shape = Box::new(mirror.kept_shape());
        let name = name_of(&path, &kept);
        self.recorded.insert(
            nested_id.to_string(),
            Recorded {
                mirror: Some(kept),
                asking: None,
                begun: true,
                early: Vec::new(),
                version,
                path,
                held_by: None,
                owed: None,
            },
        );
        self.arriving = None;
        self.tape.push(Taped::Read {
            nested_id: nested_id.to_string(),
            standing,
            tokens,
            carried,
            early: Vec::new(),
            shape,
            name,
        });
        true
    }

    /// Asks for a recorded net's state, unless that is asked already.
    pub(super) fn ask_recorded(&mut self, nested_id: &str) {
        if self
            .recorded
            .get(nested_id)
            .is_none_or(|recorded| recorded.asking.is_some())
        {
            return;
        }
        let pending = Pending::Record(nested_id.to_string());
        let sent = self.send_quietly("get_state", json!({ "nested_id": nested_id }), pending);
        if let Some(recorded) = self.recorded.get_mut(nested_id) {
            recorded.asking = sent;
        }
    }

    /// A `nested` notification, for the record of the net it is about: kept
    /// until its state comes, or read into its events; and where it is,
    /// which names the token above that holds it. A `reloaded` inside it
    /// replaced it wholesale, and it is read again.
    pub(crate) fn record_nested(
        &mut self,
        path: &[PathStep],
        nested_id: &str,
        event: &Notification,
    ) {
        if !self.recording {
            return;
        }
        let holder = self.holder_of(path);
        let Some(recorded) = self.recorded_mut(nested_id) else {
            return;
        };
        if !path.is_empty() {
            recorded.path = path.to_vec();
        }
        let carried = holder.filter(|held| recorded.held_by.as_ref() != Some(held));
        if let Some(held) = &carried {
            recorded.held_by = Some(held.clone());
        }
        if let Some((net, token)) = carried {
            self.tape.push(Taped::Carried {
                net,
                token,
                nets: vec![nested_id.to_string()],
            });
            // A carried fact is no arrival of its own.
            self.arriving = None;
        }
        if matches!(event, Notification::Reloaded { .. }) {
            self.reread_recorded(nested_id);
            return;
        }
        self.record_around(path, nested_id, event);
        let Some(version) = event.state_stamp() else {
            return;
        };
        let Some(recorded) = self.recorded.get_mut(nested_id) else {
            return;
        };
        if !recorded.begun {
            recorded.early.push(Early::Own(Box::new(event.clone())));
            self.note_early(nested_id);
            return;
        }
        if version <= recorded.version {
            return;
        }
        recorded.version = version;
        let Some(mirror) = recorded.mirror.as_ref() else {
            return;
        };
        let told = told_of(mirror, event);
        let translated = translate(mirror, event);
        if let Some((events, looks)) = translated {
            self.note_change(NetChange {
                net: Some(nested_id.to_string()),
                events,
                looks,
            });
        }
        for (subnet, version, changes) in told {
            self.record_told(&subnet, version, changes);
        }
    }

    /// The token of the net above that holds the net at `path`, by the
    /// path's last step: the loaded net's for a path of one step, a
    /// recorded net's whose path is the rest; `None` for a subnet and for a
    /// net above that is not known.
    fn holder_of(&self, path: &[PathStep]) -> Option<(Option<String>, TokenId)> {
        let (last, above) = path.split_last()?;
        let PathStep::Token { token, .. } = last else {
            return None;
        };
        let token = mirror::token_id(token).ok()?;
        if above.is_empty() {
            return Some((None, token));
        }
        self.recorded
            .iter()
            .find(|(_, recorded)| recorded.path == above)
            .map(|(id, _)| (Some(id.clone()), token))
    }

    /// The state notification `told` of the loaded net, for the records of
    /// its subnets: each change of a subnet's port is that subnet's.
    pub(crate) fn record_outer_told(&mut self, told: &Notification) {
        if !self.recording {
            return;
        }
        for (subnet, version, changes) in told_of(&self.outer.mirror, told) {
            self.record_told(&subnet, version, changes);
        }
    }

    /// An event of the subnet `nested_id` at `path` that changed its own
    /// ports, told by the subnet (protocol §12.7), for the net around it,
    /// whose places they are too, at the version the event gives for that
    /// net: the loaded net's while its state is in, or a recorded net's,
    /// known by its topology, or by its path while its state is not in.
    fn record_around(&mut self, path: &[PathStep], nested_id: &str, event: &Notification) {
        let Some(version) = event.outer_stamp() else {
            return;
        };
        let Some((PathStep::Subnet { place: subnet }, above)) = path.split_last() else {
            return;
        };
        let changes: Vec<PortChange> = mirror::changes(event)
            .into_iter()
            // A port of one of the subnet's own subnet places is that one's.
            .filter(|(place, _, _)| place.port.is_none())
            .map(|(place, id, change)| (PlaceName::port(subnet.clone(), place.place), id, change))
            .collect();
        if above.is_empty() {
            if self.holds_state(Scope::Outer)
                && !self.outer.is_syncing()
                && version > self.outer.mirror.marking_stamp
            {
                let (events, looks) = translate_told(&self.outer.mirror, &changes);
                self.note_change(NetChange {
                    net: None,
                    events,
                    looks,
                });
            }
            return;
        }
        let around = self
            .recorded
            .iter()
            .find(|(_, recorded)| match &recorded.mirror {
                Some(mirror) => mirror.subnet_place_of(nested_id).is_some(),
                None => recorded.path == above,
            })
            .map(|(id, _)| id.clone());
        if let Some(around) = around {
            self.record_told(&around, version, changes);
        }
    }

    /// Changes of the ports of the inner net `nested_id` the net on their
    /// other side told, at the version given for it: kept until its state
    /// comes, or read into its own events.
    fn record_told(&mut self, nested_id: &str, version: u64, changes: Vec<PortChange>) {
        let Some(recorded) = self.recorded_mut(nested_id) else {
            return;
        };
        if !recorded.begun {
            recorded.early.push(Early::Told { version, changes });
            self.note_early(nested_id);
            return;
        }
        if version <= recorded.version {
            return;
        }
        recorded.version = version;
        let Some(mirror) = recorded.mirror.as_ref() else {
            return;
        };
        let (events, looks) = translate_told(mirror, &changes);
        self.note_change(NetChange {
            net: Some(nested_id.to_string()),
            events,
            looks,
        });
    }

    /// A recorded net's state answered: the first one begins its record on
    /// it, with what came before it; a later one, after a gap, gives its
    /// counts as they stand. A busy net's refusal keeps the record as it
    /// is, what came for it included, and the read is owed. `unknown_net`
    /// says it is gone, and what came for it is dropped with it, there being
    /// no state to begin on.
    pub(crate) fn on_recorded_state(
        &mut self,
        nested_id: &str,
        request: &str,
        outcome: Result<Value, wire::ErrorBody>,
    ) {
        let refused = self.refused_now();
        let Some(recorded) = self.recorded.get_mut(nested_id) else {
            return;
        };
        if recorded.asking.as_deref() != Some(request) {
            return;
        }
        recorded.asking = None;
        if let Err(error) = &outcome
            && super::says_busy(error)
        {
            recorded.owed = Some(refused);
            return;
        }
        let begun = recorded.begun;
        let mirror = outcome
            .map_err(|error| error.to_string())
            .and_then(|result| wire::decode::<wire::State>("get_state", result))
            .and_then(Mirror::from_state);
        let mirror = match mirror {
            Ok(mirror) => mirror,
            Err(error) => {
                debug!("no record of the inner net {nested_id}: {error}");
                if !begun {
                    self.recorded.remove(nested_id);
                }
                return;
            }
        };
        let standing = standing_of(&mirror);
        let reflected = mirror.marking_stamp;
        if begun {
            recorded.version = recorded.version.max(reflected);
            self.arriving = None;
            self.tape.push(Taped::Reread {
                nested_id: nested_id.to_string(),
                standing,
            });
            return;
        }
        let (tokens, carried) = tokens_of(&mirror);
        let mut last = reflected;
        let early: Vec<(NetChange, bool)> = std::mem::take(&mut recorded.early)
            .into_iter()
            .map(|early| {
                let version = early.version();
                last = last.max(version);
                let (events, looks) = match &early {
                    Early::Own(notification) => {
                        translate(&mirror, notification).unwrap_or_default()
                    }
                    Early::Told { changes, .. } => translate_told(&mirror, changes),
                };
                let change = NetChange {
                    net: Some(nested_id.to_string()),
                    events,
                    looks,
                };
                (change, version <= reflected)
            })
            .collect();
        recorded.version = last;
        recorded.begun = true;
        let shape = Box::new(mirror.kept_shape());
        let name = name_of(mirror.path.as_deref().unwrap_or(&recorded.path), &mirror);
        let mut kept = mirror;
        kept.tokens.clear();
        for place in &mut kept.places {
            place.tokens.clear();
        }
        recorded.mirror = Some(kept);
        self.arriving = None;
        self.tape.push(Taped::Read {
            nested_id: nested_id.to_string(),
            standing,
            tokens,
            carried,
            early,
            shape,
            name,
        });
    }

    /// The recorded nets whose state has been read, and is not being read
    /// again, that `above` says have moved past the stamp given with their
    /// nested id, the one their record stands at.
    pub(super) fn records_where(&self, above: impl Fn(&str, u64) -> bool) -> Vec<String> {
        self.recorded
            .iter()
            .filter(|(_, recorded)| {
                recorded.begun && recorded.asking.is_none() && recorded.owed.is_none()
            })
            .filter(|(id, recorded)| above(id, recorded.version))
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Asks again for a recorded net's state, after a gap in what was heard
    /// of it: at once, or while the net is busy, once the busy time is over.
    pub(super) fn reread_recorded(&mut self, nested_id: &str) {
        if self.busy {
            if let Some(recorded) = self
                .recorded
                .get_mut(nested_id)
                .filter(|recorded| recorded.asking.is_none())
            {
                recorded.owed.get_or_insert(Owed::Free);
            }
            return;
        }
        self.ask_recorded(nested_id);
    }

    /// A gap in the stream: every recorded net is read again.
    pub(crate) fn reread_every_recorded(&mut self) {
        let ids: Vec<String> = self.recorded.keys().cloned().collect();
        for id in ids {
            self.reread_recorded(&id);
        }
    }

    /// The loaded net was replaced: every inner net is gone, and so is
    /// every record of one.
    pub(crate) fn forget_recorded(&mut self) {
        self.recorded.clear();
    }

    /// Forgets the record of one inner net, whose history was taken for
    /// the budget: its next notification asks for its state again and
    /// begins it afresh.
    pub(crate) fn forget_recorded_net(&mut self, nested_id: &str) {
        self.recorded.remove(nested_id);
    }

    /// A read of a token of one net said which nets it holds: noted for the
    /// history of that net.
    pub(crate) fn record_carried(&mut self, scope: Scope, token: TokenId) {
        if !self.recording {
            return;
        }
        let Some(net) = self.followed(scope) else {
            return;
        };
        let Some(place) = net.mirror.place_of(token) else {
            return;
        };
        let nets: Vec<String> = net
            .mirror
            .inner_nets(place, token)
            .unwrap_or_default()
            .iter()
            .map(|net| net.nested_id.clone())
            .filter(|id| !id.is_empty())
            .collect();
        if nets.is_empty() {
            return;
        }
        let net = match scope {
            Scope::Outer => None,
            Scope::Inner(view) => self
                .inner_address(view)
                .map(|address| address.nested_id.clone()),
        };
        if matches!(scope, Scope::Inner(_)) && net.is_none() {
            return;
        }
        self.arriving = None;
        self.tape.push(Taped::Carried { net, token, nets });
    }
}

/// An inner net's name, by the last step of its path: its name within its
/// token, or its subnet place's name; with no step, the name its state
/// gave.
fn name_of(path: &[PathStep], mirror: &Mirror) -> String {
    match path.last() {
        Some(PathStep::Token { net, .. }) => net.clone(),
        Some(PathStep::Subnet { place }) => place.clone(),
        None => mirror.net_name.clone().unwrap_or_default(),
    }
}

/// Each subnet whose ports a state notification of the net `mirror` holds
/// changed, by its nested id, with the version given for it and its ports'
/// changes by their names (protocol §12.7).
fn told_of(mirror: &Mirror, told: &Notification) -> Vec<(String, u64, Vec<PortChange>)> {
    let Some(versions) = told.subnet_stamps() else {
        return Vec::new();
    };
    let all = mirror::changes(told);
    versions
        .iter()
        .filter_map(|(name, &version)| {
            let subnet = mirror.place_id(name).ok()?;
            let nested_id = mirror.place(subnet)?.subnet.as_ref()?.nested_id.clone();
            if nested_id.is_empty() {
                return None;
            }
            let changes: Vec<PortChange> = all
                .iter()
                .filter(|(place, _, _)| place.place == *name)
                .filter_map(|(place, id, change)| {
                    Some((
                        PlaceName::own(place.port.clone()?),
                        id.clone(),
                        change.clone(),
                    ))
                })
                .collect();
            Some((nested_id, version, changes))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use petritype::{Does, Event, PlaceId, TokenId, TransitionId};
    use proptest::prelude::*;
    use serde_json::{Value, json};

    use super::{
        NetChange, PortChange, Taped, looks_of, standing_of, tokens_of, translate, translate_told,
    };
    use crate::remote::mirror::{self, Change, Known, Mirror};
    use crate::remote::testing::{
        CABIN, cabin, cabin_path, city, kiln_net, live_on, no_progress, place, transition,
        transition_state,
    };
    use crate::remote::wire::{self, FiringToken, Notification, PlaceName, Produced, PutBack};

    /// The record of a net inside takes a batch firing's times from its
    /// `reserved`, or its `launched` where it was not reserved first, as a
    /// net in process logs them; a launch that tells none records none.
    #[test]
    fn a_batch_firings_times_are_recorded_as_its_first_moment_told_them() {
        let mirror = Mirror::from_local(&kiln_net(&[], &[]), "kiln");
        let recorded = |method: &str, fields: Value| -> Vec<Option<u32>> {
            let mut params = json!({"firing": 1, "transition": "Throw", "tokens": [],
                                    "marking_stamp": 2, "running": false, "running_stamp": 0});
            if let (Some(params), Value::Object(fields)) = (params.as_object_mut(), fields) {
                params.extend(fields);
            }
            let notification: Notification =
                serde_json::from_value(json!({"method": method, "params": params})).expect("reads");
            let (events, _) = translate(&mirror, &notification).expect("a firing");
            events
                .into_iter()
                .filter_map(|event| match event {
                    Event::Reserved { times, .. } | Event::Launched { times, .. } => Some(times),
                    _ => None,
                })
                .collect()
        };
        let at = "2026-12-14T08:00:00.000Z";
        assert_eq!(
            recorded("reserved", json!({"reserved_at": at, "times": 2})),
            [Some(2)]
        );
        assert_eq!(
            recorded("launched", json!({"launched_at": at, "times": 3})),
            [Some(3)]
        );
        assert_eq!(
            recorded("launched", json!({"launched_at": at, "tokens": null})),
            [None]
        );
    }

    fn base_mirror() -> Mirror {
        let state = json!({
            "protocol_version": 4, "runtime": "rust", "net": "bench", "generation": 1,
            "marking_stamp": 10, "running": false, "running_stamp": 0,
            "topology": {
                "places": [place("In"), place("Out")],
                "transitions": [transition("Work")],
                "arcs": [
                    {"name": "take_in", "place": "In", "transition": "Work",
                     "direction": "in", "does": "take"},
                    {"name": "read_in", "place": "In", "transition": "Work",
                     "direction": "in", "does": "read"},
                    {"name": "out_arc", "place": "Out", "transition": "Work",
                     "direction": "out", "count": 1},
                ],
                "tie_break": "first_declared",
            },
            "transitions": {"Work": transition_state(1)},
            "marking": {"places": {
                "In": {"count": 2, "tokens": [
                    {"id": "1", "label": "a"},
                    {"id": "2", "label": "b"},
                ]},
                "Out": {"count": 1, "tokens": [{"id": "3", "label": "c"}]},
            }},
            "progress": no_progress(),
            "abandoned": [], "threads": {"limit": 4, "in_use": []},
            "clock": {"kind": "real", "now": "2026-12-14T08:00:00.000Z"},
        });
        let decoded: wire::State = wire::decode("get_state", state).expect("valid state");
        Mirror::from_state(decoded).expect("mirror builds")
    }

    fn place_name_str() -> impl Strategy<Value = String> {
        prop::sample::select(vec!["In".to_string(), "Out".to_string()])
    }

    fn timestamp_str() -> impl Strategy<Value = String> {
        prop::sample::select(vec![
            "2026-12-14T08:00:00.000Z".to_string(),
            "1970-01-01T00:00:00Z".to_string(),
            "not-a-time".to_string(),
        ])
    }

    fn failure_kind_str() -> impl Strategy<Value = String> {
        prop::sample::select(vec![
            "transition_function".to_string(),
            "placement_function".to_string(),
            "net_function".to_string(),
            "token_copy".to_string(),
            "parameter_copy".to_string(),
            "result".to_string(),
            "timed_out".to_string(),
            "cancelled".to_string(),
            "deadline_passed".to_string(),
            "custom".to_string(),
        ])
    }

    /// The kind a `failed` or a `try_failed` tells, as the wire words it.
    #[cfg(feature = "serde")]
    fn told_kind(notification: &Notification) -> Option<&str> {
        match notification {
            Notification::Failed { kind, .. } | Notification::TryFailed { kind, .. } => {
                Some(kind.as_str())
            }
            _ => None,
        }
    }

    /// The word a saved record keeps for a failure the wire told as `told`:
    /// the wire's own for each word the protocol has, and the transition
    /// function's failing for any other.
    #[cfg(feature = "serde")]
    fn saved_word(told: &str) -> String {
        const PROTOCOL: [&str; 9] = [
            "transition_function",
            "placement_function",
            "net_function",
            "token_copy",
            "parameter_copy",
            "result",
            "timed_out",
            "deadline_passed",
            "cancelled",
        ];
        let word = if PROTOCOL.contains(&told) {
            told
        } else {
            "transition_function"
        };
        word.to_string()
    }

    /// The kinds of the failures among `events`, as the core writes them in
    /// a saved record.
    #[cfg(feature = "serde")]
    fn saved_kinds(events: &[Event]) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Failed { kind, .. } | Event::TryFailed { kind, .. } => Some(
                    serde_json::to_value(kind)
                        .expect("a kind is written")
                        .as_str()
                        .expect("as a word")
                        .to_string(),
                ),
                _ => None,
            })
            .collect()
    }

    fn short_text() -> impl Strategy<Value = String> {
        prop::sample::select(vec![
            String::new(),
            "alpha".to_string(),
            "beta".to_string(),
            "#ff00aa".to_string(),
            "err msg".to_string(),
        ])
    }

    fn opt_fill() -> impl Strategy<Value = Option<String>> {
        prop::option::of(prop::sample::select(vec![
            "#112233".to_string(),
            "#aabbcc".to_string(),
        ]))
    }

    fn firing_tokens_strategy() -> impl Strategy<Value = Vec<FiringToken>> {
        prop::collection::vec(
            (any::<bool>(), 1u64..=5).prop_map(|(take, id)| FiringToken {
                arc: if take {
                    "take_in".to_string()
                } else {
                    "read_in".to_string()
                },
                place: PlaceName::own("In"),
                id: id.to_string(),
                does: if take { Does::Take } else { Does::Read },
            }),
            0..=3,
        )
    }

    fn produced_strategy() -> impl Strategy<Value = Vec<Produced>> {
        prop::collection::vec(
            (10u64..=30, short_text(), opt_fill()).prop_map(|(id, label, fill)| Produced {
                arc: "out_arc".to_string(),
                place: PlaceName::own("Out"),
                id: id.to_string(),
                label,
                fill,
                keys: None,
            }),
            0..=3,
        )
    }

    fn put_back_strategy() -> impl Strategy<Value = Vec<PutBack>> {
        prop::collection::vec(
            (1u64..=5).prop_map(|id| PutBack {
                arc: "take_in".to_string(),
                place: PlaceName::own("In"),
                id: id.to_string(),
            }),
            0..=2,
        )
    }

    fn launch_value_strategy() -> impl Strategy<Value = Option<Value>> {
        prop_oneof![
            Just(None),
            Just(Some(json!(true))),
            Just(Some(json!(false))),
            Just(Some(json!(42))),
            Just(Some(json!(3.5))),
            Just(Some(json!("ok"))),
            Just(Some(json!(null))),
        ]
    }

    fn valid_notification_strategy() -> BoxedStrategy<Notification> {
        let added = (
            place_name_str(),
            10u64..=50,
            prop::option::of(1u64..=10),
            short_text(),
            opt_fill(),
            any::<bool>(),
        )
            .prop_map(
                |(place, id, firing, label, fill, running)| Notification::Added {
                    place,
                    port: None,
                    id: id.to_string(),
                    firing,
                    label,
                    fill,
                    keys: None,
                    subnet_marking_stamps: BTreeMap::new(),
                    outer_marking_stamp: None,
                    marking_stamp: 11,
                    running,
                    running_stamp: u64::from(running),
                },
            )
            .boxed();

        let removed = (
            place_name_str(),
            1u64..=5,
            prop::option::of(1u64..=10),
            any::<bool>(),
        )
            .prop_map(|(place, id, firing, running)| Notification::Removed {
                place,
                port: None,
                id: id.to_string(),
                firing,
                subnet_marking_stamps: BTreeMap::new(),
                outer_marking_stamp: None,
                marking_stamp: 11,
                running,
                running_stamp: u64::from(running),
            })
            .boxed();

        let mutated = (
            place_name_str(),
            1u64..=5,
            prop::option::of(1u64..=10),
            prop::option::of(short_text()),
            opt_fill(),
            any::<bool>(),
        )
            .prop_map(
                |(place, id, firing, label, fill, running)| Notification::Mutated {
                    place,
                    port: None,
                    id: id.to_string(),
                    firing,
                    label,
                    fill,
                    keys: None,
                    subnet_marking_stamps: BTreeMap::new(),
                    outer_marking_stamp: None,
                    marking_stamp: 11,
                    running,
                    running_stamp: u64::from(running),
                },
            )
            .boxed();

        let reserved = (
            1u64..=10,
            timestamp_str(),
            prop::option::of(timestamp_str()),
            firing_tokens_strategy(),
            prop::option::of(1u32..=5),
            any::<bool>(),
        )
            .prop_map(|(firing, reserved_at, due_at, tokens, times, running)| {
                Notification::Reserved {
                    firing,
                    transition: "Work".to_string(),
                    reserved_at,
                    due_at,
                    tokens,
                    room_reserved: Vec::new(),
                    left_behind: Vec::new(),
                    times,
                    subnet_marking_stamps: BTreeMap::new(),
                    outer_marking_stamp: None,
                    marking_stamp: 11,
                    running,
                    running_stamp: u64::from(running),
                }
            })
            .boxed();

        let launched = (
            1u64..=10,
            timestamp_str(),
            prop::option::of(timestamp_str()),
            prop::option::of(timestamp_str()),
            prop::option::of(firing_tokens_strategy()),
            launch_value_strategy(),
            prop::option::of(1u32..=5),
            any::<bool>(),
        )
            .prop_map(
                |(
                    firing,
                    launched_at,
                    due_at,
                    deadline_at,
                    tokens,
                    launch_value,
                    times,
                    running,
                )| Notification::Launched {
                    firing,
                    transition: "Work".to_string(),
                    launched_at,
                    due_at,
                    deadline_at,
                    tokens,
                    launch_value,
                    room_reserved: Vec::new(),
                    left_behind: Vec::new(),
                    times,
                    subnet_marking_stamps: BTreeMap::new(),
                    outer_marking_stamp: None,
                    marking_stamp: 11,
                    running,
                    running_stamp: u64::from(running),
                },
            )
            .boxed();

        let landed = (
            1u64..=10,
            produced_strategy(),
            prop::option::of(short_text()),
            any::<bool>(),
        )
            .prop_map(|(firing, produced, note, running)| Notification::Landed {
                firing,
                transition: "Work".to_string(),
                produced,
                duration_ms: Some(1.5),
                note,
                subnet_marking_stamps: BTreeMap::new(),
                outer_marking_stamp: None,
                marking_stamp: 11,
                running,
                running_stamp: u64::from(running),
            })
            .boxed();

        let failed = (
            1u64..=10,
            failure_kind_str(),
            short_text(),
            put_back_strategy(),
            any::<bool>(),
            any::<bool>(),
        )
            .prop_map(
                |(firing, kind, error, put_back, abandoned, running)| Notification::Failed {
                    firing,
                    transition: "Work".to_string(),
                    kind,
                    error,
                    put_back,
                    abandoned,
                    subnet_marking_stamps: BTreeMap::new(),
                    outer_marking_stamp: None,
                    marking_stamp: 11,
                    running,
                    running_stamp: u64::from(running),
                },
            )
            .boxed();

        let try_failed = (
            1u64..=10,
            1u32..=4,
            failure_kind_str(),
            short_text(),
            timestamp_str(),
            any::<bool>(),
            any::<bool>(),
        )
            .prop_map(
                |(firing, try_number, kind, error, next_try_at, abandoned, running)| {
                    Notification::TryFailed {
                        firing,
                        transition: "Work".to_string(),
                        try_number,
                        kind,
                        error,
                        next_try_at,
                        abandoned,
                        marking_stamp: 11,
                        running,
                        running_stamp: u64::from(running),
                    }
                },
            )
            .boxed();

        let try_launched = (1u64..=10, 2u32..=5, timestamp_str(), any::<bool>())
            .prop_map(
                |(firing, try_number, launched_at, running)| Notification::TryLaunched {
                    firing,
                    transition: "Work".to_string(),
                    try_number,
                    launched_at,
                    marking_stamp: 11,
                    running,
                    running_stamp: u64::from(running),
                },
            )
            .boxed();

        prop_oneof![
            added,
            removed,
            mutated,
            reserved,
            launched,
            landed,
            failed,
            try_failed,
            try_launched,
        ]
        .boxed()
    }

    fn port_change_strategy() -> impl Strategy<Value = PortChange> {
        let place = prop::sample::select(vec![
            PlaceName::own("In"),
            PlaceName::own("Out"),
            PlaceName::own("Unknown"),
            PlaceName::port("In", "MissingPort"),
        ]);
        let id = prop::sample::select(vec![
            None,
            Some("1".to_string()),
            Some("42".to_string()),
            Some("not-an-int".to_string()),
        ]);
        let change = prop_oneof![
            Just(Change::Took),
            (short_text(), opt_fill()).prop_map(|(label, fill)| Change::Put {
                label,
                fill,
                keys: None,
            }),
            prop::option::of((short_text(), opt_fill())).prop_map(|known| Change::PutBack {
                known: known.map(|(label, fill)| Known {
                    label,
                    fill,
                    keys: None,
                    after: None,
                }),
            }),
            (prop::option::of(short_text()), opt_fill()).prop_map(|(label, fill)| {
                Change::Changed {
                    label,
                    fill,
                    keys: None,
                }
            }),
            Just(Change::Hidden {
                kind: "added".to_string(),
            }),
        ];
        (place, id, change)
    }

    #[derive(Debug, Clone)]
    enum TapeOp {
        NoteEmpty,
        NoteChange { net: Option<String>, token: u64 },
        NoteEarly(String),
        NextNotification,
    }

    fn tape_op_strategy() -> impl Strategy<Value = TapeOp> {
        let net_id = prop::sample::select(vec!["n1".to_string(), "n2".to_string()]);
        prop_oneof![
            1 => Just(TapeOp::NoteEmpty),
            3 => (prop::option::of(net_id.clone()), 1u64..=20)
                .prop_map(|(net, token)| TapeOp::NoteChange { net, token }),
            3 => net_id.prop_map(TapeOp::NoteEarly),
            2 => Just(TapeOp::NextNotification),
        ]
    }

    fn nested_cabin_added(token_id: u64, version: u64) -> String {
        json!({"method": "nested", "params": {
            "path": cabin_path(), "nested_id": CABIN,
            "event": {"method": "added", "params": {"place": "Door", "id": token_id.to_string(),
                                                    "label": format!("\"P{token_id}\""),
                                                    "marking_stamp": version,
                                                    "running": false, "running_stamp": 0}},
            "marking_stamp": 3, "running": false, "running_stamp": 0}})
        .to_string()
    }

    proptest! {
        #![proptest_config(crate::prop::config(128))]

        #[test]
        fn translate_matches_mirror_apply_events_and_looks_of(
            notification in valid_notification_strategy(),
        ) {
            let base = base_mirror();
            let mut applied_mirror = base.clone();
            let outcome = applied_mirror.apply(notification.clone());
            prop_assert!(
                matches!(outcome, Ok(_) | Err(mirror::Gap::UnknownTokens(_))),
                "valid notification failed to apply: {outcome:?}"
            );
            let (events, looks) = translate(&base, &notification).expect("translates");
            #[cfg(feature = "serde")]
            if let Some(told) = told_kind(&notification) {
                prop_assert_eq!(saved_kinds(&events), [saved_word(told)]);
            }
            prop_assert_eq!(events, applied_mirror.events);
            prop_assert_eq!(looks, looks_of(&base, &notification));
        }

        #[test]
        fn translate_told_matches_port_change_rules(
            changes in prop::collection::vec(port_change_strategy(), 0..=16),
        ) {
            let mirror = base_mirror();
            let (events, looks) = translate_told(&mirror, &changes);

            let mut expected_events = Vec::new();
            let mut expected_looks = Vec::new();
            for (port, id, change) in &changes {
                let (Ok(place), Some(Ok(token))) = (
                    mirror.resolve_name(port),
                    id.as_deref().map(mirror::token_id),
                ) else {
                    continue;
                };
                match change {
                    Change::Took => expected_events.push(Event::Removed {
                        place,
                        token,
                        firing: None,
                    }),
                    Change::Put { label, fill, .. } => {
                        expected_events.push(Event::Added {
                            place,
                            token,
                            firing: None,
                        });
                        expected_looks.push((token, label.clone(), fill.clone()));
                    }
                    Change::PutBack { known } => {
                        expected_events.push(Event::Added {
                            place,
                            token,
                            firing: None,
                        });
                        if let Some(known) = known {
                            expected_looks.push((token, known.label.clone(), known.fill.clone()));
                        }
                    }
                    Change::Changed { label, fill, .. } => {
                        expected_events.push(Event::Mutated {
                            place,
                            token,
                            firing: None,
                        });
                        if let Some(label) = label {
                            expected_looks.push((token, label.clone(), fill.clone()));
                        }
                    }
                    Change::Hidden { .. } => {}
                }
            }
            prop_assert_eq!(events, expected_events);
            prop_assert_eq!(looks, expected_looks);
        }

        #[test]
        fn standing_of_matches_place_counts_and_in_flight_flags(
            counts in prop::collection::vec(0usize..=20, 1..=5),
            flights in prop::collection::vec(any::<bool>(), 0..=5),
        ) {
            let places: Vec<Value> = (0..counts.len())
                .map(|i| place(&format!("P{i}")))
                .collect();
            let transitions: Vec<Value> = (0..flights.len())
                .map(|i| transition(&format!("T{i}")))
                .collect();
            let state = json!({
                "protocol_version": 4, "runtime": "rust", "net": "s", "generation": 1,
                "marking_stamp": 1, "running": false, "running_stamp": 0,
                "topology": {
                    "places": places,
                    "transitions": transitions,
                    "arcs": [],
                    "tie_break": "first_declared",
                },
                "transitions": {},
                "marking": {"places": {}},
                "progress": no_progress(),
                "abandoned": [], "threads": {"limit": 4, "in_use": []},
                "clock": {"kind": "real", "now": "2026-12-14T08:00:00.000Z"},
            });
            let mut mirror = Mirror::from_state(wire::decode("get_state", state).expect("state"))
                .expect("mirror");
            for (i, &count) in counts.iter().enumerate() {
                mirror.places[i].count = count;
            }
            for (i, &flying) in flights.iter().enumerate() {
                mirror.transitions[i].in_flight = flying;
            }
            let standing = standing_of(&mirror);
            let expected_counts: Vec<(PlaceId, usize)> = counts
                .iter()
                .enumerate()
                .filter(|&(_, &c)| c > 0)
                .map(|(i, &c)| (PlaceId::new(i as u32), c))
                .collect();
            prop_assert_eq!(standing.counts(), expected_counts.as_slice());
            for (i, &c) in counts.iter().enumerate() {
                prop_assert_eq!(standing.count(PlaceId::new(i as u32)), c);
            }
            for (i, &flying) in flights.iter().enumerate() {
                prop_assert_eq!(standing.is_in_flight(TransitionId::new(i as u32)), flying);
            }
        }

        #[test]
        fn tokens_of_preserves_order_looks_and_filters_empty_nested_ids(
            per_place in prop::collection::vec(
                prop::collection::vec(
                    (
                        short_text(),
                        opt_fill(),
                        prop::collection::vec(
                            prop::sample::select(vec![
                                String::new(),
                                "n1".to_string(),
                                "n2".to_string(),
                            ]),
                            0..=3,
                        ),
                    ),
                    0..=4,
                ),
                1..=4,
            ),
        ) {
            let mut next_tok: u64 = 1;
            let mut places_topo = Vec::new();
            let mut marking_places = serde_json::Map::new();
            let mut expected_tokens = Vec::new();
            let mut expected_carried = Vec::new();

            for (p_idx, specs) in per_place.iter().enumerate() {
                let p_name = format!("P{p_idx}");
                places_topo.push(place(&p_name));
                let place_id = PlaceId::new(p_idx as u32);
                let mut wire_tokens = Vec::new();
                let mut place_looks = Vec::new();

                for (label, fill, net_ids) in specs {
                    let tok_num = next_tok;
                    next_tok += 1;
                    let token_id = TokenId::new(tok_num);
                    let mut entry = json!({ "id": tok_num.to_string(), "label": label });
                    if let Some(fill) = fill {
                        entry["fill"] = json!(fill);
                    }
                    if !net_ids.is_empty() {
                        let nets: Vec<Value> = net_ids
                            .iter()
                            .map(|nid| {
                                json!({
                                    "name": "sub",
                                    "nested_id": nid,
                                    "path": [{"place": p_name, "token": tok_num.to_string(), "net": "sub"}],
                                    "marking_stamp": 0,
                                    "count": 0,
                                })
                            })
                            .collect();
                        entry["nets"] = Value::Array(nets);
                    }
                    wire_tokens.push(entry);
                    place_looks.push((token_id, label.clone(), fill.clone()));
                    let non_empty: Vec<String> = net_ids
                        .iter()
                        .filter(|id| !id.is_empty())
                        .cloned()
                        .collect();
                    if !non_empty.is_empty() {
                        expected_carried.push((token_id, non_empty));
                    }
                }
                marking_places.insert(
                    p_name,
                    json!({ "count": wire_tokens.len(), "tokens": wire_tokens }),
                );
                if !place_looks.is_empty() {
                    expected_tokens.push((place_id, place_looks));
                }
            }

            let state = json!({
                "protocol_version": 4, "runtime": "rust", "net": "t", "generation": 1,
                "marking_stamp": 1, "running": false, "running_stamp": 0,
                "topology": {
                    "places": places_topo,
                    "transitions": [],
                    "arcs": [],
                    "tie_break": "first_declared",
                },
                "transitions": {},
                "marking": {"places": marking_places},
                "progress": no_progress(),
                "abandoned": [], "threads": {"limit": 4, "in_use": []},
                "clock": {"kind": "real", "now": "2026-12-14T08:00:00.000Z"},
            });
            let mirror = Mirror::from_state(wire::decode("get_state", state).expect("state"))
                .expect("mirror");
            let (tokens, carried) = tokens_of(&mirror);
            prop_assert_eq!(tokens, expected_tokens);
            prop_assert_eq!(carried, expected_carried);
        }

        #[test]
        fn looks_of_drops_unknown_places_and_invalid_ids(
            known_place in any::<bool>(),
            valid_id in any::<bool>(),
            label in prop::option::of(short_text()),
            fill in opt_fill(),
        ) {
            let mirror = base_mirror();
            let place_name = if known_place { "In" } else { "Nope" }.to_string();
            let id = if valid_id { "7" } else { "bad" }.to_string();
            let mutated = Notification::Mutated {
                place: place_name,
                port: None,
                id,
                firing: None,
                label: label.clone(),
                fill: fill.clone(),
                keys: None,
                subnet_marking_stamps: BTreeMap::new(),
                outer_marking_stamp: None,
                marking_stamp: 11,
                running: false,
                running_stamp: 0,
            };
            let looks = looks_of(&mirror, &mutated);
            let expected = if known_place && valid_id {
                label
                    .map(|l| (TokenId::new(7), l, fill))
                    .into_iter()
                    .collect()
            } else {
                Vec::new()
            };
            prop_assert_eq!(looks, expected);
        }

        #[test]
        fn arrival_coalescing_and_set_recording_off(
            ops in prop::collection::vec(tape_op_strategy(), 1..=30),
        ) {
            let (mut remote, handle) = live_on(city(1));
            remote.set_recording(true);
            handle.take_sent();

            let mut expected: Vec<(Vec<NetChange>, Vec<String>)> = Vec::new();
            let mut open = false;

            for op in ops {
                match op {
                    TapeOp::NoteEmpty => {
                        remote.note_change(NetChange::default());
                    }
                    TapeOp::NoteChange { net, token } => {
                        let change = NetChange {
                            net,
                            events: vec![Event::Added {
                                place: PlaceId::new(0),
                                token: TokenId::new(token),
                                firing: None,
                            }],
                            looks: Vec::new(),
                        };
                        remote.note_change(change.clone());
                        if open {
                            expected.last_mut().expect("open").0.push(change);
                        } else {
                            expected.push((vec![change], Vec::new()));
                            open = true;
                        }
                    }
                    TapeOp::NoteEarly(id) => {
                        remote.note_early(&id);
                        if open {
                            let early = &mut expected.last_mut().expect("open").1;
                            if !early.contains(&id) {
                                early.push(id);
                            }
                        } else {
                            expected.push((Vec::new(), vec![id]));
                            open = true;
                        }
                    }
                    TapeOp::NextNotification => {
                        remote.arriving = None;
                        open = false;
                    }
                }
            }

            let actual: Vec<(Vec<NetChange>, Vec<String>)> = remote
                .tape()
                .iter()
                .filter_map(|entry| match entry {
                    Taped::Arrival { changes, early } => Some((changes.clone(), early.clone())),
                    _ => None,
                })
                .collect();
            prop_assert_eq!(actual, expected);

            // Turning recording off clears all records and suppresses future requests.
            handle.push(nested_cabin_added(50, 6));
            remote.pump();
            prop_assert!(remote.recorded.contains_key(CABIN));
            handle.take_sent();

            remote.set_recording(false);
            prop_assert!(!remote.is_recording());
            prop_assert!(remote.recorded.is_empty());

            handle.push(nested_cabin_added(51, 7));
            remote.pump();
            prop_assert!(remote.recorded.is_empty());
            prop_assert!(handle.sent_requests().is_empty());
        }
    }

    proptest! {
        #![proptest_config(crate::prop::config(64))]

        #[test]
        fn early_buffering_and_on_recorded_state_replay(
            early_stamps in prop::collection::vec(1u64..=12, 1..=10),
            reflected in 1u64..=10,
            post_stamps in prop::collection::vec(1u64..=16, 0..=8),
        ) {
            let (mut remote, handle) = live_on(city(1));
            remote.set_recording(true);
            handle.take_sent();

            for (i, &ver) in early_stamps.iter().enumerate() {
                handle.push(nested_cabin_added(100 + i as u64, ver));
            }
            remote.pump();

            // Exactly one `get_state` is sent for the inner net despite multiple early events.
            let sent = handle.sent_requests();
            handle.take_sent();
            prop_assert_eq!(sent.len(), 1);
            prop_assert_eq!(sent[0].1.as_str(), "get_state");
            prop_assert_eq!(sent[0].2["nested_id"].as_str(), Some(CABIN));
            let req_id = sent[0].0.clone();

            let early_arrivals: usize = remote
                .tape()
                .iter()
                .filter(|entry| {
                    matches!(entry, Taped::Arrival { early, .. } if early.iter().any(|id| id == CABIN))
                })
                .count();
            prop_assert_eq!(early_arrivals, early_stamps.len());

            // Answer `get_state` at `reflected`: every early event is translated and tagged `v <= reflected`.
            let mut state = cabin(1);
            state["marking_stamp"] = json!(reflected);
            handle.push(json!({ "id": req_id, "result": state }).to_string());
            remote.pump();

            let read = remote.tape().iter().find_map(|entry| match entry {
                Taped::Read {
                    nested_id, early, ..
                } if nested_id == CABIN => Some(early.clone()),
                _ => None,
            });
            let early = read.expect("a Taped::Read for the cabin");
            prop_assert_eq!(early.len(), early_stamps.len());
            for ((change, already_reflected), &ver) in early.iter().zip(&early_stamps) {
                prop_assert_eq!(*already_reflected, ver <= reflected);
                prop_assert_eq!(change.net.as_deref(), Some(CABIN));
                prop_assert_eq!(change.events.len(), 1);
            }

            // Subsequent notifications only emit arrivals when strictly newer than the high-water mark.
            let mut high = early_stamps
                .iter()
                .copied()
                .chain([reflected])
                .max()
                .unwrap_or(reflected);
            let mut expected_post = 0usize;
            for (i, &ver) in post_stamps.iter().enumerate() {
                handle.push(nested_cabin_added(200 + i as u64, ver));
                if ver > high {
                    high = ver;
                    expected_post += 1;
                }
            }
            remote.pump();
            let actual_post: usize = remote
                .tape()
                .iter()
                .filter(|entry| {
                    matches!(
                        entry,
                        Taped::Arrival { changes, .. }
                            if changes.iter().any(|c| c.net.as_deref() == Some(CABIN) && !c.events.is_empty())
                    )
                })
                .count();
            prop_assert_eq!(actual_post, expected_post);
        }
    }
}
