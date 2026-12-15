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
            Early::Own(notification) => notification.state_version().unwrap_or(0),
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
        let version = kept.marking_version;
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
        let Some(version) = event.state_version() else {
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
        let Some(version) = event.outer_version() else {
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
                && version > self.outer.mirror.marking_version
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
        let reflected = mirror.marking_version;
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

    /// Asks again for a recorded net's state, after a gap in what was heard
    /// of it: at once, or while the net is busy, once the busy time is over.
    fn reread_recorded(&mut self, nested_id: &str) {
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
    let Some(versions) = told.subnet_versions() else {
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
    use petritype::Event;
    use serde_json::{Value, json};

    use super::translate;
    use crate::remote::mirror::Mirror;
    use crate::remote::testing::kiln_net;
    use crate::remote::wire::Notification;

    /// The record of a net inside takes a batch firing's times from its
    /// `reserved`, or its `launched` where it was not reserved first, as a
    /// net in process logs them; a launch that tells none records none.
    #[test]
    fn a_batch_firings_times_are_recorded_as_its_first_moment_told_them() {
        let mirror = Mirror::from_local(&kiln_net(&[], &[]), "kiln");
        let recorded = |method: &str, fields: Value| -> Vec<Option<u32>> {
            let mut params = json!({"firing": 1, "transition": "Throw", "tokens": [],
                                    "marking_version": 2, "running": false});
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
}
