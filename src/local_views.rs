//! Inner views of a net in process (DESIGN §3.5): the same views a remote
//! connection keeps, read straight off the nets a token holds.
//!
//! A view is opened on one net of a token, at any depth: a token of the net
//! in process, or a token of a net another view shows. It keeps a mirror of
//! that inner net, read whole from it ([`Mirror::from_local`]) whenever it
//! has changed, so that the panes and the canvas draw it exactly as they
//! draw a remote inner net, with who holds it while a firing holds the
//! token that carries it. Its events come from the
//! outer log: every [`Event::Nested`] the canvas drains is routed to the
//! view of the net it names, unwrapped once per level, and kept for the
//! frame, as a remote view's are. A change inside it that is not one of its
//! own firings is the firing of the net above touching it, noted as a
//! remote one is. While the canvas shows an inner net, the log's events are
//! kept for the frame as they came too, for the activity of the net in
//! process that the thumbnail keeps meanwhile, as a remote connection keeps
//! the loaded net's.
//!
//! The inner net is found by its id, the core's [`NetId`], which stays the
//! same while its token moves and changes id: where the token was last seen
//! is tried first, then the nested places of the net above, then the tokens
//! its firings in flight took. A view whose net cannot be found is gone,
//! and every view below it with it; a reset (a new net in process) takes
//! every view.
//!
//! A view may be opened on the subnet of a subnet place too (DESIGN
//! §3.12), read with `Net::subnet`: it never moves, and lives as long as
//! the net around it, so it closes only on a reset. Its events come from
//! the outer log as [`Event::Subnet`], routed by its id as a token's net's
//! are. A port place is in both nets, and a change of it is told once, by
//! the net whose transition made it: one the net around the subnet tells,
//! naming the port by the place it has for it, is applied to the subnet's
//! view too, as an `Added`, `Removed` or `Mutated` of the port in the
//! subnet's own ids, a touch from above, and moves the view's version by
//! one, so that its drawing and its counts never disagree with the net
//! around it. One the subnet tells reaches the net around it through the
//! outer log and that net's reads.

use std::collections::BTreeMap;

use bevy::prelude::*;
use petritype::{Does, Event, FiringId, Net, NetId, PlaceId, TokenId, TransitionId};
use petritype_layout::PlaceKind;

use crate::mirror::{placed, taken};
use crate::reader::{Epoch, KeptStatuses, NetView, ThreadLimit};
use crate::remote::{Followed, GONE, InnerStatus, InnerViewId, Mirror, OuterTouch, PathStep, Peek};

/// Why a view of a place's subnet would not open: the place holds none.
pub(crate) const NO_SUBNET: &str = "this place holds no subnet";
/// Why nothing live opens inside a net the canvas shows from the history
/// (DESIGN §3.14): there is no live net behind it.
pub(crate) const FROM_HISTORY: &str = "this net is shown from the history: nothing in it is live";

/// Where a view's net is held in the net above it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    /// By a token, last seen under this id.
    Token(TokenId),
    /// As the subnet of the place, which never moves.
    Subnet,
}

/// One inner view of a net in process.
#[derive(Debug)]
struct LocalView {
    /// The inner net's id.
    net_id: u64,
    /// Its name within its token, or for a subnet its subnet place's name.
    name: String,
    /// The view whose net holds this one's; `None` for a net of the net in
    /// process.
    parent: Option<InnerViewId>,
    /// Where it was last seen, in the net above: the place, and the token
    /// that holds it or the subnet place's own hold.
    place: PlaceId,
    held: Held,
    /// How many changes of its ports the net above told, each applied to
    /// this view too: what its version is ahead of its net's state counter
    /// by, the net above's changes not moving that counter.
    told: u64,
    /// Its mirror, and the events routed to it in this frame.
    net: Followed,
    /// Its id and topology counter, for whoever draws it.
    epoch: Epoch,
    /// How many presentations, and views below it, hold it.
    holds: usize,
    /// The inner net's state counter when the mirror was read.
    read_at: u64,
    /// The tree's thread limit, threads in use and refusal of a thread when
    /// the mirror was read: what says whether a transition of the net waits
    /// for a thread, which a firing of another net of the tree moves and
    /// the net's own counter does not; `None` for a view the history keeps.
    threads: Option<ThreadLimit>,
    /// Whether the net could be reached when last looked for.
    reachable: bool,
    /// Firings of the net above that touched it since it opened.
    outer_fired: u64,
    /// The firing above that last touched it, by its id in the net above.
    touched_by: Option<FiringId>,
    /// The last touch from above.
    touch: Option<OuterTouch>,
    /// The last touch came with no firing above under way.
    pending: bool,
    /// Its own firings under way, each with its transition's name as its
    /// launch told it: what names the firing a write below it names.
    firing: Vec<(String, FiringId)>,
    /// Shown from the history rather than live (DESIGN §3.14): its mirror is
    /// the kept shape, never read again, and nothing is routed to it.
    kept: bool,
    /// Its mirror is to be read again though its state counter has not
    /// moved: the firing above that holds it failed, its function
    /// abandoned, and the room it reserved here came back (protocol §12.3).
    stale: bool,
}

/// The inner views of a net in process: what [`RemoteNet`]'s are for a
/// remote one, kept by [`MirrorPlugin`](crate::MirrorPlugin) beside the
/// `NetRes` (DESIGN §3.5); and the statuses of the net in process itself,
/// kept for each change of it ([`KeptStatuses`]).
///
/// [`RemoteNet`]: crate::RemoteNet
#[derive(Resource, Debug, Default)]
pub(crate) struct LocalViews {
    /// The statuses of the net in process, which every view of it the
    /// viewer's systems take reads.
    statuses: KeptStatuses,
    views: BTreeMap<InnerViewId, LocalView>,
    /// Views whose net is gone that a presentation still holds: why, and
    /// how many holds are left.
    gone: BTreeMap<InnerViewId, (String, usize)>,
    /// The next view's number.
    next: u64,
    /// The views the canvas descended through, outermost first.
    shown: Vec<InnerViewId>,
    /// What the status line says about the last descend or ascend.
    notice: Option<String>,
    /// Moves whenever something shown changes that no version says.
    revision: u64,
    /// The net in process the views belong to: another one is a reset.
    outer: Option<NetId>,
    /// The firings of the net in process under way, each with its
    /// transition's name as its launch told it: what names the firing a
    /// write below it names.
    outer_firing: Vec<(String, FiringId)>,
    /// The events the net in process logged in this frame while the canvas
    /// showed an inner net, which the canvas's drain did not hand on: what
    /// the activity of the net in process, kept while the canvas is inside,
    /// takes (`ThumbnailPlugin`).
    outer_events: Vec<Event>,
    /// Every event the net in process logged in this frame, in the order it
    /// logged them, whatever the canvas shows: what the thumbnail's
    /// histories record every net from, each event one position on the
    /// session's sequence.
    tape: Vec<Event>,
    /// Counts the touches, for their stamps.
    stamp: u64,
}

/// The net `nested_id` among the nets of `token` in `place` of `net`.
fn net_of(net: &Net, place: PlaceId, token: TokenId, id: u64) -> Option<&Net> {
    net.nested(place, token)?
        .into_iter()
        .find(|(_, inner)| inner.id().get() == id)
        .map(|(_, inner)| inner)
}

/// Where the net `id` is in `net`: the subnet of the place it was seen in,
/// which never moves; or a token's, where it was last seen if it is still
/// there, otherwise the first token of a nested place that holds it, or a
/// token a firing in flight or a firing reserved took, read where the net
/// keeps it ([`Net::taken_token`]). A port is a place of its subnet, so a
/// token in a port is found through the subnet's view, not here.
fn find(net: &Net, id: u64, seen: (PlaceId, Held)) -> Option<(PlaceId, Held, &Net)> {
    let token = match seen.1 {
        Held::Subnet => {
            return net
                .subnet(seen.0)
                .filter(|subnet| subnet.id().get() == id)
                .map(|subnet| (seen.0, Held::Subnet, subnet));
        }
        Held::Token(token) => token,
    };
    if let Some(inner) = net_of(net, seen.0, token, id) {
        return Some((seen.0, seen.1, inner));
    }
    let placed = net
        .places()
        .filter(|(_, info)| info.nested && info.port_of.is_none())
        .find_map(|(place, _)| {
            net.tokens(place).find_map(|(token, _)| {
                net_of(net, place, token, id).map(|inner| (place, Held::Token(token), inner))
            })
        });
    placed.or_else(|| {
        let reserved = net
            .firings_reserved()
            .into_iter()
            .map(|firing| firing.tokens);
        net.firings_in_flight()
            .into_iter()
            .map(|firing| firing.tokens)
            .chain(reserved)
            .flatten()
            .filter(|token| token.does == Does::Take)
            .find_map(|token| {
                net.taken_token(token.place, token.id)?
                    .nested()?
                    .into_iter()
                    .find(|(_, inner)| inner.id().get() == id)
                    .map(|(_, inner)| (token.place, Held::Token(token.id), inner))
            })
    })
}

/// The way down to a net, each level's place and, for a token's net, the
/// token and which of its nets ([`path_to`]).
pub(crate) type Path = Vec<(PlaceId, Option<(TokenId, usize)>)>;

/// The way down from `net` to the net `id` inside it, at any depth: each
/// level's place and, for a token's net, the token and which of its nets,
/// from 0; for a subnet, `None`. `None` when no net inside holds it now, a
/// net whose token a firing holds among them. A port is crossed through its
/// subnet, as [`find`] crosses it.
pub(crate) fn path_to(net: &Net, id: u64) -> Option<Path> {
    for (place, info) in net.places() {
        if info.subnet
            && let Some(subnet) = net.subnet(place)
        {
            if subnet.id().get() == id {
                return Some(vec![(place, None)]);
            }
            if let Some(mut rest) = path_to(subnet, id) {
                rest.insert(0, (place, None));
                return Some(rest);
            }
        }
        if info.nested && info.port_of.is_none() {
            for (token, _) in net.tokens(place) {
                let nets = net.nested(place, token).unwrap_or_default();
                for (index, (_, inner)) in nets.into_iter().enumerate() {
                    let step = (place, Some((token, index)));
                    if inner.id().get() == id {
                        return Some(vec![step]);
                    }
                    if let Some(mut rest) = path_to(inner, id) {
                        rest.insert(0, step);
                        return Some(rest);
                    }
                }
            }
        }
    }
    None
}

/// Calls `f` with the net at the end of `path` down from `net`, reached as
/// a program reaches a net inside: a token's net through
/// [`Net::nested_scope`], a subnet through [`Net::subnet_scope`], each level
/// lifting what `f` did into the one above as its call returns. `Ok(None)`
/// when a token no longer holds the net the path numbers; `Err` with the
/// library's reason where a level refuses to lend its net.
pub(crate) fn reach<R>(
    net: &mut Net,
    path: &[(PlaceId, Option<(TokenId, usize)>)],
    f: &mut dyn FnMut(&mut Net) -> R,
) -> Result<Option<R>, petritype::NetError> {
    let Some((&(place, held), rest)) = path.split_first() else {
        return Ok(Some(f(net)));
    };
    match held {
        None => net.subnet_scope(place, |subnet| reach(subnet, rest, f))?,
        Some((token, index)) => {
            net.nested_scope(place, token, |nets| match nets.get_mut(index) {
                Some((_, inner)) => reach(inner, rest, f),
                None => Ok(None),
            })?
        }
    }
}

/// How a view's version stands: its net's state counter, and the changes
/// of its ports the net above told.
fn version_of(inner: &Net, told: u64) -> u64 {
    inner.state_counter() + told
}

/// A change of a port a net told, which the view of its subnet takes too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    /// A token came into it.
    Added,
    /// A token left it.
    Removed,
    /// A token in it changed in place.
    Mutated,
}

/// The tokens an event of a net put into, took from or changed in its
/// places, in the order it tells them: what a port of a subnet place takes
/// from it.
pub(crate) fn changes(event: &Event) -> Vec<(PlaceId, TokenId, Change)> {
    let each = |entries: &[(PlaceId, TokenId)], change: Change| {
        entries
            .iter()
            .map(move |&(place, token)| (place, token, change))
            .collect::<Vec<_>>()
    };
    match event {
        // What it took, not what it reads, which stays where it is.
        // A reservation takes its tokens; its launch tells none.
        Event::Reserved { tokens, .. }
        | Event::Launched {
            tokens: Some(tokens),
            ..
        } => each(&taken(tokens), Change::Removed),
        Event::Landed { produced, .. } => each(&placed(produced), Change::Added),
        // Put back where they stood, with the ids they had.
        Event::Failed { put_back, .. } => each(&placed(put_back), Change::Added),
        Event::Added { place, token, .. } => vec![(*place, *token, Change::Added)],
        Event::Removed { place, token, .. } => vec![(*place, *token, Change::Removed)],
        Event::Mutated { place, token, .. } => vec![(*place, *token, Change::Mutated)],
        _ => Vec::new(),
    }
}

/// The firings that hold the net `id` inside the net in process `outer`,
/// as the wire names them: the net in process's own with no nested id, as
/// the outer net is named.
fn held_by(outer: &Net, id: NetId) -> Vec<crate::remote::WireHolder> {
    let own = outer.id().to_string();
    crate::reader::local_holders(outer, outer.net_held_by(id))
        .into_iter()
        .map(|holder| crate::remote::WireHolder {
            nested_id: holder.nested_id.filter(|nested_id| *nested_id != own),
            ..holder
        })
        .collect()
}

/// The holders of each token in a port of `subnet`, the subnet of the
/// place `at` of `around`, as `around` names them (the firings of both
/// sides), by the port's place in the subnet and the token: the net in
/// process, `outer`, with no nested id, as the outer net is named.
fn ports_held(
    outer: &Net,
    around: &Net,
    at: PlaceId,
    subnet: &Net,
) -> Vec<(PlaceId, TokenId, Vec<crate::remote::WireHolder>)> {
    let own = outer.id().to_string();
    let mut held = Vec::new();
    for (window, info) in around.places() {
        if info.port_of != Some(at) {
            continue;
        }
        let Some(port) = subnet.place_named(info.name) else {
            continue;
        };
        for (token, _) in around.tokens(window) {
            let holders = crate::reader::local_holders(around, around.token_held_by(window, token))
                .into_iter()
                .map(|holder| crate::remote::WireHolder {
                    nested_id: holder.nested_id.filter(|nested_id| *nested_id != own),
                    ..holder
                })
                .collect();
            held.push((port, token, holders));
        }
    }
    held
}

/// The name of a transition of a net in process.
fn transition_name(net: &Net, transition: TransitionId) -> Option<String> {
    net.transitions()
        .find(|(id, _)| *id == transition)
        .map(|(_, info)| info.name.to_string())
}

/// A peek into a net in process: every place with its count, the enabled
/// transitions, whether it is encapsulated or declared exposed, and whether it
/// marks a port, read straight off it.
pub(crate) fn peek_of(net: &Net) -> Peek {
    let enabled = crate::reader::local_enabled(net);
    Peek::new(
        net.state_counter(),
        net.places()
            .map(|(_, info)| (info.name.to_string(), info.count))
            .collect(),
        net.transitions()
            .filter(|(id, _)| enabled.contains(id))
            .map(|(_, info)| info.name.to_string())
            .collect(),
        (
            net.is_encapsulated(),
            net.is_exposed(),
            net.places().any(|(_, info)| info.port),
        ),
    )
}

impl LocalViews {
    /// A view of `net`, the net in process, reading the statuses kept of
    /// it ([`KeptStatuses`]).
    pub(crate) fn outer_view<'a>(&'a self, net: &'a Net) -> NetView<'a> {
        NetView::of_local_kept(net, &self.statuses)
    }

    /// The views from the outermost down to `id`.
    fn chain(&self, id: InnerViewId) -> Vec<InnerViewId> {
        let mut chain = vec![id];
        let mut at = id;
        while let Some(parent) = self.views.get(&at).and_then(|view| view.parent) {
            if chain.contains(&parent) {
                break;
            }
            chain.push(parent);
            at = parent;
        }
        chain.reverse();
        chain
    }

    /// The net a view shows, found from `outer` level by level, where each
    /// token is now; `None` while a firing holds a token on the way.
    pub(crate) fn resolve<'n>(&self, outer: &'n Net, id: InnerViewId) -> Option<&'n Net> {
        let mut net = outer;
        for level in self.chain(id) {
            let view = self.views.get(&level).filter(|view| !view.kept)?;
            net = find(net, view.net_id, (view.place, view.held))?.2;
        }
        Some(net)
    }

    /// As [`resolve`](LocalViews::resolve), noting where each token is now.
    fn locate<'n>(&mut self, outer: &'n Net, id: InnerViewId) -> Option<&'n Net> {
        let mut net = outer;
        for level in self.chain(id) {
            let view = self.views.get(&level).filter(|view| !view.kept)?;
            let (place, held, inner) = find(net, view.net_id, (view.place, view.held))?;
            if let Some(view) = self.views.get_mut(&level) {
                view.place = place;
                view.held = held;
            }
            net = inner;
        }
        Some(net)
    }

    /// The view of the inner net with this id, if one is open.
    pub(crate) fn view_of(&self, net_id: u64) -> Option<InnerViewId> {
        self.views
            .iter()
            .find(|(_, view)| view.net_id == net_id && !view.kept)
            .map(|(&id, _)| id)
    }

    /// Whether a view shows its net from the history rather than live.
    pub(crate) fn is_kept(&self, id: InnerViewId) -> bool {
        self.views.get(&id).is_some_and(|view| view.kept)
    }

    /// The net id of a view's net.
    pub(crate) fn net_id(&self, id: InnerViewId) -> Option<u64> {
        self.views.get(&id).map(|view| view.net_id)
    }

    /// Opens and holds a view of the net `net_id` as the history kept it,
    /// `mirror` its kept shape and `epoch` its own (DESIGN §3.14): held in
    /// `place` of the net of `within` (the net in process for `None`) by
    /// `token` at the moment shown, or as the subnet of `place` for `None`,
    /// and called `name`, one level below `within`, which it holds. Its view
    /// follows nothing: it is the history's to draw. What the canvas and a
    /// pane opened from the history hold.
    pub(crate) fn open_kept(
        &mut self,
        within: Option<InnerViewId>,
        (place, token): (PlaceId, Option<TokenId>),
        name: &str,
        net_id: u64,
        mirror: Mirror,
        epoch: Epoch,
    ) -> InnerViewId {
        if let Some(parent) = within.and_then(|parent| self.views.get_mut(&parent)) {
            parent.holds += 1;
        }
        self.next += 1;
        let id = InnerViewId::new(self.next);
        // Its fields are the remote module's; the mirror alone is set here.
        #[allow(clippy::field_reassign_with_default)]
        let net = {
            let mut net = Followed::default();
            net.mirror = mirror;
            net
        };
        self.views.insert(
            id,
            LocalView {
                net_id,
                name: name.to_string(),
                parent: within,
                place,
                held: token.map_or(Held::Subnet, Held::Token),
                told: 0,
                net,
                epoch,
                holds: 1,
                read_at: 0,
                threads: None,
                reachable: false,
                outer_fired: 0,
                touched_by: None,
                touch: None,
                pending: false,
                firing: Vec::new(),
                kept: true,
                stale: false,
            },
        );
        self.revision += 1;
        id
    }

    /// Shows a view this source opened on the canvas, one level down: a view
    /// of a net as the history kept it ([`open_kept`](LocalViews::open_kept)).
    pub(crate) fn show_opened(&mut self, id: InnerViewId) {
        self.shown.push(id);
        self.notice = None;
        self.revision += 1;
    }

    /// Opens and holds a live view of the net `net_id` where it is now, down
    /// its whole path from the net in process ([`path_to`]), each level
    /// above it held by the one below as ever: what a pane that showed the
    /// net from the history comes to when the history goes off (DESIGN
    /// §3.14). `None` when the net is not found, nothing then held.
    pub(crate) fn open_live(&mut self, outer: &Net, net_id: u64) -> Option<InnerViewId> {
        let path = path_to(outer, net_id)?;
        let mut opened: Vec<InnerViewId> = Vec::new();
        for (place, held) in path {
            let within = opened.last().copied();
            let next = match held {
                Some((token, index)) => self.open(outer, within, place, token, index),
                None => self.open_subnet(outer, within, place),
            };
            match next {
                Ok(id) => opened.push(id),
                Err(_) => {
                    for id in opened.into_iter().rev() {
                        self.close(id);
                    }
                    return None;
                }
            }
        }
        let last = opened.pop()?;
        // Each level above is held by the one below it; this open's own
        // holds of them go.
        for id in opened.into_iter().rev() {
            self.close(id);
        }
        Some(last)
    }

    /// The view the canvas shows, after a descend.
    pub(crate) fn canvas_view(&self) -> Option<InnerViewId> {
        self.shown.last().copied()
    }

    /// The views the canvas descended through, outermost first.
    pub(crate) fn shown_levels(&self) -> &[InnerViewId] {
        &self.shown
    }

    /// Shows the net `net_id` live on the canvas where it is now, down its
    /// whole path from the net in process ([`path_to`]), every level the
    /// canvas showed left first: what a net the canvas showed from the
    /// history comes to when the history goes off (DESIGN §3.14). Whether
    /// it was found and shown.
    pub(crate) fn show_live(&mut self, outer: &Net, net_id: u64) -> bool {
        let Some(path) = path_to(outer, net_id) else {
            return false;
        };
        while self.ascend() {}
        for (place, held) in path {
            let went = match held {
                Some((token, index)) => self.descend(outer, place, token, index),
                None => self.descend_subnet(outer, place),
            };
            if !went {
                return false;
            }
        }
        true
    }

    /// A view of the canvas's view's net, if the canvas shows one.
    pub(crate) fn canvas_net_view<'a>(&'a self, outer: &'a Net) -> Option<NetView<'a>> {
        self.net_view(outer, self.canvas_view()?)
    }

    /// A view of an open view's net, read from its mirror and going by
    /// `outer`'s clock.
    pub(crate) fn net_view<'a>(&'a self, outer: &'a Net, id: InnerViewId) -> Option<NetView<'a>> {
        let view = self.views.get(&id)?;
        Some(NetView::of_mirror(&view.net, view.epoch, Some(outer)))
    }

    /// How a view is: live while its net is reached; gone, with why, until
    /// its holders let go.
    pub(crate) fn status(&self, id: InnerViewId) -> Option<InnerStatus> {
        if self.views.contains_key(&id) {
            return Some(InnerStatus::Live);
        }
        self.gone
            .get(&id)
            .map(|(reason, _)| InnerStatus::Gone(reason.clone()))
    }

    /// Every view open, and every one gone that a presentation holds, in
    /// the order they were opened.
    pub(crate) fn views(&self) -> Vec<InnerViewId> {
        let mut views: Vec<InnerViewId> =
            self.views.keys().chain(self.gone.keys()).copied().collect();
        views.sort();
        views
    }

    /// The events routed to a view in this frame.
    pub(crate) fn events(&self, id: InnerViewId) -> &[Event] {
        self.views
            .get(&id)
            .map_or(&[][..], |view| &view.net.mirror.events)
    }

    /// The events the net in process logged in this frame while the canvas
    /// showed an inner net, its `Nested` and `Subnet` events among them, as
    /// the canvas takes them while it shows the net in process.
    pub(crate) fn outer_events(&self) -> &[Event] {
        &self.outer_events
    }

    /// Every event the net in process logged in this frame, its `Nested`
    /// and `Subnet` events among them, in the order it logged them,
    /// whatever the canvas shows.
    pub(crate) fn tape(&self) -> &[Event] {
        &self.tape
    }

    /// A view's firings: its net's own landed, and the firings above that
    /// touched it since it opened.
    pub(crate) fn fired(&self, id: InnerViewId) -> Option<(u64, u64)> {
        let view = self.views.get(&id)?;
        Some((view.net.mirror.progress.counts.landed, view.outer_fired))
    }

    /// The last touch of a view's net from above.
    pub(crate) fn outer_touch(&self, id: InnerViewId) -> Option<&OuterTouch> {
        self.views.get(&id).and_then(|view| view.touch.as_ref())
    }

    /// A view's net's name within its token: `""` for a token that is
    /// itself a net.
    pub(crate) fn name(&self, id: InnerViewId) -> Option<&str> {
        self.views.get(&id).map(|view| view.name.as_str())
    }

    /// Where a view is, for a status line or a window's title: each level,
    /// its place, token and net's name, `Depot/#17/cabin > Door/#3/luggage`,
    /// a subnet's by its place's name (`Level 3`); a net in process has no
    /// name of its own to begin with.
    pub(crate) fn breadcrumb(&self, outer: &Net, id: InnerViewId) -> Option<String> {
        let mut levels = Vec::new();
        for level in self.chain(id) {
            levels.push(self.step(outer, level)?.to_string());
        }
        Some(levels.join(" > "))
    }

    /// The step down from the net above to the net of view `id`, as the
    /// breadcrumb writes it: its place, token and net's name, or a subnet's
    /// place.
    fn step(&self, outer: &Net, id: InnerViewId) -> Option<PathStep> {
        let view = self.views.get(&id)?;
        // The place's name, from the net above: the net in process, or the
        // view above's mirror.
        let place = match view.parent {
            None => outer
                .places()
                .find(|(place, _)| *place == view.place)
                .map(|(_, info)| info.name.to_string()),
            Some(parent) => self
                .views
                .get(&parent)
                .and_then(|above| above.net.mirror.place(view.place))
                .map(|place| place.name.clone()),
        }
        .unwrap_or_default();
        Some(match view.held {
            Held::Token(token) => PathStep::token(place, token.to_string(), view.name.clone()),
            Held::Subnet => PathStep::subnet(place),
        })
    }

    /// What the breadcrumb calls the level of view `id`, `Shipped/#3/`.
    pub(crate) fn level_name(&self, outer: &Net, id: InnerViewId) -> Option<String> {
        self.step(outer, id).map(|step| step.to_string())
    }

    /// The net that holds the net of view `id`: `Some(Some(parent))` for
    /// the net of the view above, `Some(None)` for the net in process. A
    /// view follows its net only inside the net above it, so this holds
    /// while the view does.
    pub(crate) fn holder(&self, id: InnerViewId) -> Option<Option<InnerViewId>> {
        self.views.get(&id).map(|view| view.parent)
    }

    /// The canvas's notice: why a descend did nothing, or why the canvas
    /// went back up by itself.
    pub(crate) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Puts something on the status line.
    pub(crate) fn set_notice(&mut self, notice: String) {
        self.notice = Some(notice);
        self.revision += 1;
    }

    /// A number that moves whenever something about the views changes that
    /// no version says.
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// Why a view of the net numbered `index` of `token`, in `place` of the
    /// net in process (`within` `None`) or of a view's net, would not open,
    /// or `None` if it would.
    pub(crate) fn blocker(
        &self,
        outer: &Net,
        within: Option<InnerViewId>,
        place: PlaceId,
        token: TokenId,
        index: usize,
    ) -> Option<String> {
        let count = match within {
            None => outer.nested(place, token).map(|nets| nets.len()),
            Some(view) => {
                let Some(above) = self.views.get(&view) else {
                    return Some(GONE.to_string());
                };
                if above.kept {
                    return Some(FROM_HISTORY.to_string());
                }
                if !above.reachable {
                    return Some(GONE.to_string());
                }
                above.net.mirror.inner_nets(place, token).map(<[_]>::len)
            }
        };
        match count {
            None | Some(0) => Some("this token holds no nets".to_string()),
            Some(count) if index >= count => Some(crate::remote::holds_not(count, index)),
            Some(_) => None,
        }
    }

    /// Why a view of the subnet of `place`, a place of the net in process
    /// (`within` `None`) or of a view's net, would not open, or `None` if it
    /// would.
    pub(crate) fn subnet_blocker(
        &self,
        outer: &Net,
        within: Option<InnerViewId>,
        place: PlaceId,
    ) -> Option<String> {
        let holds = match within {
            None => outer.subnet(place).is_some(),
            Some(view) => {
                let Some(above) = self.views.get(&view) else {
                    return Some(GONE.to_string());
                };
                if above.kept {
                    return Some(FROM_HISTORY.to_string());
                }
                if !above.reachable {
                    return Some(GONE.to_string());
                }
                above
                    .net
                    .mirror
                    .place(place)
                    .is_some_and(|record| record.subnet.is_some())
            }
        };
        (!holds).then(|| NO_SUBNET.to_string())
    }

    /// Opens a view of the net numbered `index` of `token`, in `place` of
    /// the net in process or of the view `within`'s net, holds and returns
    /// it, or holds the view of that net already open. A child view holds
    /// its parent. Its mirror is read at once: a net in process is there to
    /// be read.
    pub(crate) fn open(
        &mut self,
        outer: &Net,
        within: Option<InnerViewId>,
        place: PlaceId,
        token: TokenId,
        index: usize,
    ) -> Result<InnerViewId, String> {
        if let Some(reason) = self.blocker(outer, within, place, token, index) {
            return Err(reason);
        }
        let above = match within {
            None => Some(outer),
            Some(view) => self.resolve(outer, view),
        };
        let (name, inner) = above
            .and_then(|above| above.nested(place, token))
            .and_then(|nets| nets.into_iter().nth(index))
            .ok_or_else(|| GONE.to_string())?;
        Ok(self.hold_or_open(within, place, Held::Token(token), name, inner))
    }

    /// Opens a view of the subnet of the subnet place `place`, a place of
    /// the net in process or of the view `within`'s net, holds and returns
    /// it, or holds the view of that subnet already open (DESIGN §3.12).
    pub(crate) fn open_subnet(
        &mut self,
        outer: &Net,
        within: Option<InnerViewId>,
        place: PlaceId,
    ) -> Result<InnerViewId, String> {
        if let Some(reason) = self.subnet_blocker(outer, within, place) {
            return Err(reason);
        }
        let above = match within {
            None => Some(outer),
            Some(view) => self.resolve(outer, view),
        };
        let above = above.ok_or_else(|| GONE.to_string())?;
        let inner = above.subnet(place).ok_or_else(|| NO_SUBNET.to_string())?;
        let name = above
            .places()
            .find(|(id, _)| *id == place)
            .map(|(_, info)| info.name)
            .unwrap_or_default();
        Ok(self.hold_or_open(within, place, Held::Subnet, name, inner))
    }

    /// Holds the view of `inner` already open, or opens one, held once, its
    /// mirror read now; a new child view holds its parent.
    fn hold_or_open(
        &mut self,
        within: Option<InnerViewId>,
        place: PlaceId,
        held: Held,
        name: &str,
        inner: &Net,
    ) -> InnerViewId {
        let net_id = inner.id().get();
        if let Some(id) = self.view_of(net_id)
            && let Some(view) = self.views.get_mut(&id)
        {
            view.holds += 1;
            return id;
        }
        if let Some(parent) = within.and_then(|parent| self.views.get_mut(&parent)) {
            parent.holds += 1;
        }
        self.next += 1;
        let id = InnerViewId::new(self.next);
        let mut net = Followed::default();
        net.mirror = Mirror::from_local(inner, name);
        self.views.insert(
            id,
            LocalView {
                net_id,
                name: name.to_string(),
                parent: within,
                place,
                held,
                told: 0,
                net,
                epoch: Epoch::Local {
                    net: inner.id(),
                    topology: inner.topology_counter(),
                },
                holds: 1,
                read_at: inner.state_counter(),
                threads: Some(ThreadLimit::of_net(inner)),
                reachable: true,
                outer_fired: 0,
                touched_by: None,
                touch: None,
                pending: false,
                firing: Vec::new(),
                kept: false,
                stale: false,
            },
        );
        self.revision += 1;
        id
    }

    /// Releases one hold of a view, which closes with the last, releasing
    /// its parent in turn.
    pub(crate) fn close(&mut self, id: InnerViewId) {
        if let Some(view) = self.views.get_mut(&id) {
            view.holds = view.holds.saturating_sub(1);
            if view.holds == 0 {
                let parent = view.parent;
                self.views.remove(&id);
                self.revision += 1;
                if let Some(parent) = parent {
                    self.close(parent);
                }
            }
        } else if let Some((_, holds)) = self.gone.get_mut(&id) {
            *holds = holds.saturating_sub(1);
            if *holds == 0 {
                self.gone.remove(&id);
            }
        }
    }

    /// Why a descend into the net numbered `index` of `token`, in `place`
    /// of the net the canvas shows, would do nothing.
    pub(crate) fn descend_blocker(
        &self,
        outer: &Net,
        place: PlaceId,
        token: TokenId,
        index: usize,
    ) -> Option<String> {
        self.blocker(outer, self.canvas_view(), place, token, index)
    }

    /// Shows the net numbered `index` of `token`, in `place` of the net
    /// the canvas shows, on the canvas: one level further down. Returns
    /// whether it does; the notice says why not.
    pub(crate) fn descend(
        &mut self,
        outer: &Net,
        place: PlaceId,
        token: TokenId,
        index: usize,
    ) -> bool {
        let opened = self.open(outer, self.canvas_view(), place, token, index);
        self.shown_or_notice(opened)
    }

    /// Why a descend into the subnet of `place`, a place of the net the
    /// canvas shows, would do nothing.
    pub(crate) fn descend_subnet_blocker(&self, outer: &Net, place: PlaceId) -> Option<String> {
        self.subnet_blocker(outer, self.canvas_view(), place)
    }

    /// Shows the subnet of `place`, a subnet place of the net the canvas
    /// shows, on the canvas: one level further down. Returns whether it
    /// does; the notice says why not.
    pub(crate) fn descend_subnet(&mut self, outer: &Net, place: PlaceId) -> bool {
        let opened = self.open_subnet(outer, self.canvas_view(), place);
        self.shown_or_notice(opened)
    }

    /// The canvas goes down to the view `opened` opened, or says why not.
    fn shown_or_notice(&mut self, opened: Result<InnerViewId, String>) -> bool {
        match opened {
            Ok(id) => {
                self.shown.push(id);
                self.notice = None;
                self.revision += 1;
                true
            }
            Err(reason) => {
                info!("not descending: {reason}");
                self.set_notice(reason);
                false
            }
        }
    }

    /// Goes one level back up, returning whether the canvas showed an inner
    /// net.
    pub(crate) fn ascend(&mut self) -> bool {
        let Some(id) = self.shown.pop() else {
            return false;
        };
        self.notice = None;
        self.close(id);
        self.revision += 1;
        true
    }

    /// A view's net is gone: it closes, with every view below it, the
    /// canvas goes back up past it, and its holders find it gone.
    fn gone(&mut self, id: InnerViewId, reason: &str) {
        let children: Vec<InnerViewId> = self
            .views
            .iter()
            .filter(|(_, view)| view.parent == Some(id))
            .map(|(&child, _)| child)
            .collect();
        for child in children {
            self.gone(child, reason);
        }
        let Some(view) = self.views.remove(&id) else {
            return;
        };
        let mut holds = view.holds;
        if let Some(at) = self.shown.iter().position(|shown| *shown == id) {
            // The canvas held this level, and any levels below it that do not
            // have it as their parent still hold their own views.
            let drained: Vec<InnerViewId> = self.shown.drain(at..).collect();
            for shown in drained.into_iter().rev() {
                if shown == id {
                    holds = holds.saturating_sub(1);
                } else {
                    self.close(shown);
                }
            }
            self.notice = Some(reason.to_string());
        }
        if let Some(parent) = view.parent {
            self.close(parent);
        }
        if holds > 0 {
            self.gone.insert(id, (reason.to_string(), holds));
        }
        self.revision += 1;
    }

    /// Forgets the events routed in the last frame, and those the net in
    /// process logged while the canvas was inside: the start of a frame.
    pub(crate) fn new_frame(&mut self) {
        for view in self.views.values_mut() {
            view.net.mirror.events.clear();
        }
        self.outer_events.clear();
        self.tape.clear();
    }

    /// Routes events the net in process logged to the views of the nets
    /// they happened in, at any depth, and returns the ones of the net the
    /// canvas shows, when it shows an inner one, its mirror read again; the
    /// events of the net in process are then kept for the frame
    /// ([`outer_events`](LocalViews::outer_events)). Every event an outer
    /// firing lifted from inside a token is a touch of that net when it is
    /// not one of the net's own firings.
    pub(crate) fn route(&mut self, outer: &Net, events: &[Event]) -> Option<Vec<Event>> {
        if self.outer != Some(outer.id()) {
            // A new net in process: a reset, which takes every view.
            if self.outer.is_some() {
                self.all_gone(&format!("{} reset", crate::remote::GONE_BECAUSE));
            }
            self.outer = Some(outer.id());
        }
        self.tape.extend_from_slice(events);
        let canvas = self.canvas_view();
        let before = canvas.map(|id| self.events(id).len());
        if !self.views.is_empty() {
            for event in events {
                self.walk(outer, None, event);
            }
            self.settle_pending();
        }
        let canvas = canvas?;
        self.outer_events.extend_from_slice(events);
        self.refresh(outer, canvas);
        let routed = self.events(canvas);
        Some(routed[before.unwrap_or(0).min(routed.len())..].to_vec())
    }

    /// One event at `level` (the net in process for `None`): a firing
    /// remembered, and a `Nested` handed to the view of its net and walked
    /// in turn.
    ///
    /// What a firing's transition function wrote into the nets of the
    /// tokens it put down lands with it, lifted just before its `Landed`,
    /// as the wire tells it: the firing is under way for those lines since
    /// its `Launched`, and over at the `Landed` or `Failed` with its id.
    fn walk(&mut self, outer: &Net, level: Option<InnerViewId>, event: &Event) {
        match event {
            Event::Launched {
                firing, transition, ..
            } => {
                let name = match level {
                    None => transition_name(outer, *transition),
                    Some(view) => self
                        .views
                        .get(&view)
                        .and_then(|view| view.net.mirror.transition(*transition))
                        .map(|record| record.name.clone()),
                }
                .unwrap_or_default();
                let firing = (name, *firing);
                match level {
                    None => self.outer_firing.push(firing),
                    Some(view) => {
                        if let Some(view) = self.views.get_mut(&view) {
                            view.firing.push(firing);
                        }
                    }
                }
            }
            // What a token's net, or the subnet of a subnet place, logged:
            // the view of that net takes it, by its id, and walks it in
            // turn. A change the subnet made itself through the program
            // (`subnet_scope`) is a touch from outside, as one made in a
            // token's net is.
            Event::Nested {
                nested_id, event, ..
            }
            | Event::Subnet {
                nested_id, event, ..
            } => {
                if let Some(view) = self.view_of(nested_id.get()) {
                    if let Some(open) = self.views.get_mut(&view) {
                        open.net.mirror.events.push((**event).clone());
                    }
                    // A write a transition function made names its firing,
                    // of the net at this level; one without was made from
                    // outside any.
                    let touched = match &**event {
                        Event::Added { place, firing, .. }
                        | Event::Removed { place, firing, .. }
                        | Event::Mutated { place, firing, .. } => Some((Some(*place), *firing)),
                        Event::ParamChanged { .. } => Some((None, None)),
                        _ => None,
                    };
                    if let Some((place, firing)) = touched {
                        let firing =
                            firing.map(|firing| (self.firing_name(outer, level, firing), firing));
                        self.touch(view, place, firing);
                    }
                    self.walk(outer, Some(view), event);
                }
            }
            _ => {}
        }
        self.tell_ports(outer, level, event);
        if let Event::Landed { firing, .. } | Event::Failed { firing, .. } = event {
            self.end_firing(level, *firing);
        }
        // A failed firing whose function runs on still holds the nets its
        // tokens carry, but the room it reserved in them comes back now:
        // those it holds are read again, which their own counters do not
        // say. Its start and its end, and every other change of who holds
        // a net, [`refresh`](LocalViews::refresh) finds by the holders.
        if let Event::Failed {
            firing,
            abandoned: true,
            ..
        } = event
        {
            for view in self.views.values_mut() {
                if view.parent == level
                    && !view.kept
                    && view
                        .net
                        .mirror
                        .held_by
                        .iter()
                        .any(|holder| holder.firing == firing.get())
                {
                    view.stale = true;
                }
            }
        }
    }

    /// The firing `firing` of the net at `level` is over, and no longer
    /// among those under way; the others are.
    fn end_firing(&mut self, level: Option<InnerViewId>, firing: FiringId) {
        let under_way = match level {
            None => &mut self.outer_firing,
            Some(view) => match self.views.get_mut(&view) {
                Some(view) => &mut view.firing,
                None => return,
            },
        };
        under_way.retain(|(_, id)| *id != firing);
    }

    /// Hands every change of a port that the net at `level` (the net in
    /// process for `None`) told, naming the port by the place it has for it,
    /// to the view of the port's subnet, if one is open: as an `Added`,
    /// `Removed` or `Mutated` of the port in the subnet's own ids, a touch
    /// by that net's firing under way, and one more for the view's version
    /// (DESIGN §3.12). The subnet tells none of these itself: a change is
    /// told once, by the net whose transition made it.
    fn tell_ports(&mut self, outer: &Net, level: Option<InnerViewId>, event: &Event) {
        for (window, token, change) in changes(event) {
            let Some((view, place)) = self.port_target(outer, level, window) else {
                continue;
            };
            // A change of a port the net around made, no transition
            // function's write into the subnet.
            let firing = None;
            let told = match change {
                Change::Added => Event::Added {
                    place,
                    token,
                    firing,
                },
                Change::Removed => Event::Removed {
                    place,
                    token,
                    firing,
                },
                Change::Mutated => Event::Mutated {
                    place,
                    token,
                    firing,
                },
            };
            if let Some(open) = self.views.get_mut(&view) {
                open.net.mirror.events.push(told.clone());
                open.told += 1;
            }
            // Made by the firing of this level the event tells of.
            let by = match event {
                Event::Launched { firing, .. }
                | Event::Landed { firing, .. }
                | Event::Failed { firing, .. } => {
                    Some((self.firing_name(outer, level, *firing), *firing))
                }
                _ => None,
            };
            self.touch(view, Some(place), by);
        }
    }

    /// The open view of the subnet whose port the place `window` of the
    /// net at `level` is, and the port's place in that subnet; `None` for a
    /// place that is no port, or a subnet no view is open on.
    fn port_target(
        &self,
        outer: &Net,
        level: Option<InnerViewId>,
        window: PlaceId,
    ) -> Option<(InnerViewId, PlaceId)> {
        let (subnet, place) = match level {
            None => {
                let (_, info) = outer.places().find(|(id, _)| *id == window)?;
                let subnet = outer.subnet(info.port_of?)?;
                (subnet.id().get(), subnet.place_named(info.name)?)
            }
            Some(view) => {
                let mirror = &self.views.get(&view)?.net.mirror;
                let record = mirror.place(window)?;
                let PlaceKind::Port(holder) = record.kind else {
                    return None;
                };
                let subnet = mirror.place(holder)?.subnet.as_ref()?;
                (subnet.nested_id.parse::<u64>().ok()?, record.port_in?)
            }
        };
        Some((self.view_of(subnet)?, place))
    }

    /// The name of the transition of the firing `firing` of the net at
    /// `level` (the net in process for `None`): as its launch told it, or
    /// for one launched before, as the net says now; empty where neither
    /// does.
    fn firing_name(&self, outer: &Net, level: Option<InnerViewId>, firing: FiringId) -> String {
        let told = match level {
            None => Some(&self.outer_firing),
            Some(view) => self.views.get(&view).map(|view| &view.firing),
        };
        if let Some((name, _)) = told.and_then(|told| told.iter().find(|(_, id)| *id == firing)) {
            return name.clone();
        }
        let transition = match level {
            None => outer
                .firings_in_flight()
                .into_iter()
                .find(|each| each.firing == firing)
                .and_then(|each| transition_name(outer, each.transition)),
            Some(view) => self.views.get(&view).and_then(|view| {
                let flight = view.net.mirror.flights.get(&firing)?;
                view.net
                    .mirror
                    .transition(flight.transition)
                    .map(|record| record.name.clone())
            }),
        };
        transition.unwrap_or_default()
    }

    /// Notes a change inside a view's net, at `place` or at none, that is
    /// not one of its own firings: a touch by `firing`, the firing of the
    /// net above that made it, by its transition's name and id, or, for
    /// `None`, a change from outside any firing.
    fn touch(
        &mut self,
        id: InnerViewId,
        place: Option<PlaceId>,
        firing: Option<(String, FiringId)>,
    ) {
        self.stamp += 1;
        let stamp = self.stamp;
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        match firing {
            Some((transition, firing)) => {
                if view.touched_by != Some(firing) {
                    view.touched_by = Some(firing);
                    view.outer_fired += 1;
                    view.touch = None;
                }
                view.pending = false;
                let touch = view
                    .touch
                    .get_or_insert_with(|| OuterTouch::new(Some(transition), stamp));
                touch.stamp = stamp;
                if let Some(place) = place
                    && !touch.places.contains(&place)
                {
                    touch.places.push(place);
                }
            }
            None => {
                if !view.pending {
                    view.pending = true;
                    view.touch = None;
                }
                let touch = view
                    .touch
                    .get_or_insert_with(|| OuterTouch::new(None, stamp));
                touch.stamp = stamp;
                if let Some(place) = place
                    && !touch.places.contains(&place)
                {
                    touch.places.push(place);
                }
            }
        }
        self.revision += 1;
    }

    /// The batch is over: the touches no firing was under way for were
    /// made from outside one, and later ones are another touch.
    fn settle_pending(&mut self) {
        for view in self.views.values_mut() {
            view.pending = false;
        }
    }

    /// Finds a view's net again and reads its mirror afresh if it changed;
    /// returns whether the net was reached.
    fn refresh(&mut self, outer: &Net, id: InnerViewId) -> bool {
        if self.is_kept(id) {
            return true;
        }
        let Some(inner) = self.locate(outer, id) else {
            if let Some(view) = self.views.get_mut(&id) {
                view.reachable = false;
            }
            return false;
        };
        // A subnet's ports are held from the net around it too, which the
        // subnet does not see: the net around names both sides' firings.
        let ports = match self.views.get(&id) {
            Some(view) if view.held == Held::Subnet => {
                let around = match view.parent {
                    None => Some(outer),
                    Some(parent) => self.resolve(outer, parent),
                };
                around.map_or_else(Vec::new, |around| {
                    ports_held(outer, around, view.place, inner)
                })
            }
            _ => Vec::new(),
        };
        let Some(view) = self.views.get_mut(&id) else {
            return false;
        };
        view.reachable = true;
        let epoch = Epoch::Local {
            net: inner.id(),
            topology: inner.topology_counter(),
        };
        let version = version_of(inner, view.told);
        // Who holds it, which its own state counter does not say: a firing
        // above that took or reads the token that carries it. While one
        // does, the room it reserved here is counted coming and taken for
        // the net's own transitions, so a change of holders, or of the
        // room alone (`stale`), reads the mirror again.
        let held_by = held_by(outer, inner.id());
        // The tree's threads, which a firing of any net of it moves: whether
        // a transition here waits for a thread is read with the mirror.
        let threads = Some(ThreadLimit::of_net(inner));
        if view.read_at != version
            || view.epoch != epoch
            || view.stale
            || view.net.mirror.held_by != held_by
            || view.threads != threads
        {
            let events = std::mem::take(&mut view.net.mirror.events);
            // What is enabled, firable or waiting may have moved with no
            // change of the version, as for a thread freed: the stamp says
            // so to whoever draws it.
            let stamp = view.net.mirror.enabled_stamp + 1;
            view.net.mirror = Mirror::from_local(inner, &view.name);
            view.net.mirror.marking_stamp = version;
            view.net.mirror.enabled_stamp = stamp;
            view.net.mirror.events = events;
            view.read_at = version;
            view.epoch = epoch;
            view.stale = false;
            view.threads = threads;
            self.revision += 1;
        }
        if view.net.mirror.held_by != held_by {
            view.net.mirror.held_by = held_by;
            self.revision += 1;
        }
        for (place, token, holders) in ports {
            if view.net.mirror.holders_of(place, token) != holders.as_slice() {
                view.net.mirror.set_holders(place, token, holders);
                self.revision += 1;
            }
        }
        true
    }

    /// Every view is gone.
    fn all_gone(&mut self, reason: &str) {
        let views: Vec<InnerViewId> = self.views.keys().copied().collect();
        for id in views {
            self.gone(id, reason);
        }
    }

    /// Once a frame, after the canvas drained the log: every view's net is
    /// found and its mirror read again if it changed, a net whose token a
    /// firing took among them; a view whose net is not found is gone, and
    /// the views below it with it.
    pub(crate) fn follow(&mut self, outer: &Net) {
        if self.outer != Some(outer.id()) {
            if self.outer.is_some() {
                self.all_gone(&format!("{} reset", crate::remote::GONE_BECAUSE));
            }
            self.outer = Some(outer.id());
        }
        let ids: Vec<InnerViewId> = self.views.keys().copied().collect();
        for id in ids {
            if !self.views.contains_key(&id) || self.refresh(outer, id) {
                continue;
            }
            self.gone(id, GONE);
        }
    }

    /// A peek into the net `nested_id` of `token`, in `place` of the net in
    /// process (`within` `None`) or of a view's net, read straight off it.
    pub(crate) fn peek(
        &self,
        outer: &Net,
        within: Option<InnerViewId>,
        place: PlaceId,
        token: TokenId,
        nested_id: &str,
    ) -> Option<Peek> {
        let above = match within {
            None => outer,
            Some(view) => self.resolve(outer, view)?,
        };
        let id = nested_id.parse::<u64>().ok()?;
        net_of(above, place, token, id).map(peek_of)
    }
}

/// Starts a frame: forgets the events routed to the views in the last.
pub(crate) fn new_frame(mut views: ResMut<LocalViews>) {
    if !views.views.is_empty() || !views.outer_events.is_empty() || !views.tape.is_empty() {
        views.new_frame();
    }
}

/// Follows every view's net once the canvas has drained the log: finds it,
/// reads it again if it changed, and closes the views whose nets are gone.
pub(crate) fn follow(net: Res<crate::mirror::NetRes>, mut views: ResMut<LocalViews>) {
    if !views.views.is_empty() || views.outer != Some(net.0.id()) {
        views.follow(&net.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use petritype::{CarryOn, Launch, Lent, NetBuilder, NetError, PassOn, TakeArc};

    /// A desk holding a net with `Todo` 1 and 2, its port, and `Ship`
    /// moving it to `Shipped`, both nested places. The office declares
    /// itself exposed, so that the program reaches into it from outside.
    fn office() -> (Net, PlaceId, PlaceId) {
        let mut inner = NetBuilder::new();
        let todo = inner.place::<u32>("Todo");
        inner.port(todo);
        inner.seed(todo, [1, 2]);
        let inner = inner.build().expect("the inner net builds");
        let mut b = NetBuilder::new();
        b.exposed();
        let desk = b.place_nested::<Net>("Desk");
        let shipped = b.place_nested::<Net>("Shipped");
        b.seed(desk, [inner]);
        b.transition(
            "Ship",
            (TakeArc::new(desk).named("net"),),
            (shipped.named("shipped").passing_on("net"),),
            |net: Lent<Net>| (net.pass_on(),),
        );
        (b.build().expect("the net builds"), desk.id(), shipped.id())
    }

    fn front(net: &Net, place: PlaceId) -> TokenId {
        net.tokens(place).next().expect("a token").0
    }

    /// A stop whose `Board` takes a rider and the bus, a net whose `Seats`
    /// (room for two) seats one, reserving a seat there for the rider, and
    /// runs `function`, waiting for its launch when `waits`; the bus's own
    /// `Squeeze` seats its spare rider. The stop, its `Stop`, `Board`, and
    /// the bus's `Seats` and `Squeeze`.
    fn bus_stop(
        waits: bool,
        function: impl Fn(Lent<String>, Lent<Net>) -> Result<(PassOn<Net>,), NetError>
        + Send
        + Sync
        + 'static,
    ) -> (Net, PlaceId, TransitionId, PlaceId, TransitionId) {
        use petritype::Reach;
        let mut b = NetBuilder::new();
        let seats = b.place::<String>("Seats");
        let spare = b.place::<String>("Spare");
        b.port(seats);
        b.capacity(seats, 2);
        b.seed(seats, ["Cy".to_owned()]);
        b.seed(spare, ["Di".to_owned()]);
        let squeeze = b
            .transition(
                "Squeeze",
                (TakeArc::new(spare).named("rider"),),
                (seats.named("seat").passing_on("rider"),),
                |rider: Lent<String>| (rider.pass_on(),),
            )
            .id();
        let bus = b.build().expect("the bus builds");
        let mut b = NetBuilder::new();
        let queue = b.place::<String>("Queue");
        let stop = b.place_nested::<Net>("Stop");
        b.exposed();
        b.seed(queue, ["Ada".to_owned()]);
        b.seed(stop, [bus]);
        let mut board = b.transition(
            "Board",
            (
                TakeArc::new(queue).named("rider"),
                TakeArc::new(stop)
                    .reaching([Reach::new("Seats").passing_on("rider")])
                    .named("bus"),
            ),
            (stop.named("bus").passing_on("bus"),),
            function,
        );
        if waits {
            board.waits_for_launch();
        }
        let board = board.id();
        let net = b.build().expect("the stop builds");
        (net, stop.id(), board, seats.id(), squeeze)
    }

    /// `Board`'s transition function: the rider takes the seat reserved.
    fn seat(rider: Lent<String>, bus: Lent<Net>) -> Result<(PassOn<Net>,), NetError> {
        let seats = bus.place_ref::<String>("Seats").expect("seats");
        bus.net().put_lent(seats, rider)?;
        Ok((bus.pass_on(),))
    }

    /// The view `id` of the bus, after the events of `net` are routed and
    /// the views follow: what is coming to its `seats`, whether its
    /// `squeeze` is enabled, and how many firings hold it.
    fn bus_seen(
        views: &mut LocalViews,
        net: &mut Net,
        id: InnerViewId,
        (seats, squeeze): (PlaceId, TransitionId),
    ) -> (u32, bool, usize) {
        let events: Vec<Event> = net.drain_events().collect();
        views.route(net, &events);
        views.follow(net);
        let view = views.net_view(net, id).expect("its view");
        let coming = view
            .places()
            .into_iter()
            .find(|place| place.id == seats)
            .and_then(|place| place.holding)
            .expect("a capacity")
            .coming;
        (
            coming,
            view.enabled().contains(&squeeze),
            view.held_by().len(),
        )
    }

    /// A view of a net a firing of the net around takes follows that
    /// firing, though the net's own counter does not move: the room it
    /// reserves there is coming to the place, and the net's own transition
    /// that would put there is held back by it, while it is reserved and
    /// launched; both come back as it lands, and again as a reservation is
    /// cancelled. Read whole only at those moments.
    #[test]
    fn a_view_of_a_net_a_firing_takes_follows_the_room_it_reserves_there() {
        let (mut net, stop, board, seats, squeeze) = bus_stop(true, seat);
        net.record_events(true);
        let mut views = LocalViews::default();
        let bus = front(&net, stop);
        let id = views.open(&net, None, stop, bus, 0).expect("opens");
        let seen =
            |views: &mut LocalViews, net: &mut Net| bus_seen(views, net, id, (seats, squeeze));
        assert_eq!(seen(&mut views, &mut net), (0, true, 0), "free");
        let revision = views.revision();
        views.follow(&net);
        assert_eq!(views.revision(), revision, "nothing read again");

        net.fire(board).expect("Board fires").expect("reserved");
        assert_eq!(seen(&mut views, &mut net), (1, false, 1), "reserved");
        net.cancel(board).expect("Board's reservation is cancelled");
        assert_eq!(seen(&mut views, &mut net), (0, true, 0), "cancelled");
        let revision = views.revision();
        views.follow(&net);
        assert_eq!(views.revision(), revision, "nothing read again");
        let reserved = net.fire(board).expect("Board fires").expect("reserved");
        assert_eq!(seen(&mut views, &mut net), (1, false, 1), "reserved again");
        net.launch(reserved.id(), petritype::control::Value::None)
            .expect("Board launches");
        assert_eq!(seen(&mut views, &mut net), (1, false, 1), "launched");
        let landed = net.wait(&[reserved]).expect("of this net");
        assert!(landed[0].landed(), "Board lands");
        assert_eq!(
            seen(&mut views, &mut net),
            (0, false, 0),
            "landed: the seat taken, none coming"
        );
        assert_eq!(
            views.net_view(&net, id).map(|view| view.count(seats)),
            Some(2)
        );
    }

    /// A firing of the net around that fails with its function abandoned
    /// gives back the room it reserved in the net it took as it fails,
    /// though the function holds the net until it returns: the view reads
    /// the room back then, neither the net's counter nor its holders having
    /// moved, and says the net is free once the function has returned.
    #[test]
    fn a_view_of_a_net_an_abandoned_function_holds_reads_the_room_back_as_its_firing_fails() {
        use std::sync::{Arc, Barrier, mpsc};
        let (started, gate) = (Arc::new(Barrier::new(2)), Arc::new(Barrier::new(2)));
        let (starts, held) = (Arc::clone(&started), Arc::clone(&gate));
        let (mut net, stop, board, seats, squeeze) = bus_stop(false, move |_, bus| {
            starts.wait();
            held.wait();
            Ok((bus.pass_on(),))
        });
        net.record_events(true);
        let (tell, returned) = mpsc::channel();
        net.wake_on_return(move || {
            let _ = tell.send(());
        });
        let mut views = LocalViews::default();
        let id = views
            .open(&net, None, stop, front(&net, stop), 0)
            .expect("opens");
        let seen =
            |views: &mut LocalViews, net: &mut Net| bus_seen(views, net, id, (seats, squeeze));
        assert_eq!(seen(&mut views, &mut net), (0, true, 0), "free");

        net.fire(board).expect("Board launches").expect("named");
        started.wait();
        assert_eq!(seen(&mut views, &mut net), (1, false, 1), "in flight");
        assert_eq!(net.cancel_in_flight().len(), 1, "Board cancelled");
        assert_eq!(net.abandoned().len(), 1, "its function has not returned");
        assert_eq!(
            seen(&mut views, &mut net),
            (0, true, 1),
            "the room back, the net held by the function"
        );
        gate.wait();
        returned.recv().expect("the function returns");
        net.catch_up().expect("nothing is due");
        assert!(net.abandoned().is_empty(), "returned");
        assert_eq!(seen(&mut views, &mut net), (0, true, 0), "free");
    }

    /// A view of a net inside a net in process says a transition of it
    /// waits for a thread while a firing of the net around holds the one
    /// thread the tree has, and no more once that firing lands and frees
    /// it, though the net inside does not change: the view reads its net
    /// again whenever the tree's threads in use move. It says so again when
    /// the net around takes the thread once more.
    #[test]
    fn a_view_of_a_net_inside_sees_a_thread_the_net_around_frees() {
        use std::num::NonZeroUsize;
        let one = Launch {
            threads: NonZeroUsize::new(1),
            wait: false,
        };
        let mut till = NetBuilder::new();
        let coins = till.place::<u32>("Coins");
        till.seed(coins, [1]);
        let sell = till
            .transition(
                "Sell",
                (TakeArc::new(coins).named("coin"),),
                (),
                |_: Lent<u32>| {},
            )
            .id();
        let gate = crate::gate::Gate::default();
        let holding = gate.clone();
        let mut b = NetBuilder::new();
        let desk = b.place::<u32>("Desk");
        let tills = b.place_nested::<Net>("Tills");
        b.seed(desk, [1, 2]);
        b.seed(tills, [till.build().expect("a till")]);
        let hold = b
            .transition(
                "Hold",
                (TakeArc::new(desk).named("desk"),),
                (),
                move |_: Lent<u32>| holding.wait(),
            )
            .id();
        let mut net = b.build().expect("a shop");
        net.record_events(true);
        let mut views = LocalViews::default();
        let id = views
            .open(&net, None, tills.id(), front(&net, tills.id()), 0)
            .expect("opens");
        // What the view says, which is what the net inside says.
        let waits = |views: &mut LocalViews, net: &mut Net| {
            let events: Vec<Event> = net.drain_events().collect();
            views.route(net, &events);
            views.follow(net);
            let said = views
                .net_view(net, id)
                .expect("its view")
                .is_waiting_for_thread(sell);
            let inside = net
                .nested(tills.id(), front(net, tills.id()))
                .expect("its net")[0]
                .1
                .is_waiting_for_thread(sell);
            assert_eq!(said, inside, "the view says what the net inside says");
            said
        };
        assert!(!waits(&mut views, &mut net), "a thread free");

        let first = net
            .fire_with(hold, one)
            .expect("Hold launches")
            .expect("named");
        assert!(waits(&mut views, &mut net), "Hold holds the one thread");
        gate.let_through(1);
        let landed = net.wait(&[first]).expect("of this net");
        assert!(landed[0].landed(), "Hold lands");
        assert!(!waits(&mut views, &mut net), "the thread freed");

        let second = net
            .fire_with(hold, one)
            .expect("Hold launches")
            .expect("named");
        assert!(waits(&mut views, &mut net), "taken again");
        gate.open();
        net.wait(&[second]).expect("of this net");
    }

    /// The canvas, gone down into a net inside a net in process, draws a
    /// transition of it waiting while a firing of the net around holds the
    /// one thread the tree has, and lit once that firing lands and frees
    /// it, though the net inside does not change.
    #[test]
    fn the_canvas_inside_draws_a_thread_the_net_around_frees() {
        use std::num::NonZeroUsize;
        use std::time::Duration;

        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::{Executor, Pace};
        use crate::view::{InPane, TransitionState, TransitionView};

        let mut till = NetBuilder::new();
        let coins = till.place::<u32>("Coins");
        till.seed(coins, [1]);
        let sell = till
            .transition(
                "Sell",
                (TakeArc::new(coins).named("coin"),),
                (),
                |_: Lent<u32>| {},
            )
            .id();
        let gate = crate::gate::Gate::default();
        let holding = gate.clone();
        let mut b = NetBuilder::new();
        let desk = b.place::<u32>("Desk");
        let tills = b.place_nested::<Net>("Tills");
        b.seed(desk, [1]);
        b.seed(tills, [till.build().expect("a till")]);
        let hold = b
            .transition(
                "Hold",
                (TakeArc::new(desk).named("desk"),),
                (),
                move |_: Lent<u32>| holding.wait(),
            )
            .id();
        let net = b.build().expect("a shop");
        let token = front(&net, tills.id());
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(MirrorPlugin)
            .insert_resource(NetRes(net))
            .insert_resource(Executor::Blocking)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            });
        app.update();
        let descended = app
            .world_mut()
            .resource_scope(|world, mut views: Mut<LocalViews>| {
                views.descend(&world.resource::<NetRes>().0, tills.id(), token, 0)
            });
        assert!(descended, "the canvas goes down into the till");
        let drawn = |app: &mut App| {
            app.update();
            app.update();
            let mut views = app
                .world_mut()
                .query_filtered::<&TransitionView, Without<InPane>>();
            views
                .iter(app.world())
                .find(|view| view.id == sell)
                .map(|view| view.state)
                .expect("Sell is drawn")
        };
        assert_eq!(drawn(&mut app), TransitionState::Enabled);
        let firing = app
            .world_mut()
            .resource_mut::<NetRes>()
            .0
            .fire_with(
                hold,
                Launch {
                    threads: NonZeroUsize::new(1),
                    wait: false,
                },
            )
            .expect("Hold launches")
            .expect("named");
        assert_eq!(drawn(&mut app), TransitionState::Waiting, "no thread left");
        gate.open();
        let landed = app
            .world_mut()
            .resource_mut::<NetRes>()
            .0
            .wait(&[firing])
            .expect("of this net");
        assert!(landed[0].landed(), "Hold lands");
        assert_eq!(
            drawn(&mut app),
            TransitionState::Enabled,
            "the thread freed"
        );
    }

    /// A view follows its net as its token moves; while a firing holds the
    /// token, the net is read at once where the net keeps it, and the view
    /// says which firing holds it, until it lands.
    #[test]
    fn a_view_follows_its_net_as_its_token_moves_and_is_read_while_a_firing_holds_it() {
        let (mut net, desk, shipped) = office();
        net.record_events(true);
        let mut views = LocalViews::default();
        let token = front(&net, desk);
        let id = views.open(&net, None, desk, token, 0).expect("opens");
        assert_eq!(views.status(id), Some(InnerStatus::Live));
        assert_eq!(
            views
                .net_view(&net, id)
                .map(|view| view.count(PlaceId::new(0))),
            Some(2)
        );
        // A second open holds the same view.
        assert_eq!(views.open(&net, None, desk, token, 0), Ok(id));
        assert_eq!(
            views.open(&net, None, desk, token, 1),
            Err("this token holds 1 net, not 2".to_string())
        );

        // Launched: the token is in a transition function's hands, and the
        // net is read where the net keeps the token, held by the firing.
        let ship = net.transitions().next().expect("Ship").0;
        let firing = net.fire(ship).expect("Ship launches").expect("named");
        views.follow(&net);
        assert_eq!(views.status(id), Some(InnerStatus::Live));
        assert!(views.resolve(&net, id).is_some(), "read at once");
        let held = |views: &LocalViews, net: &Net| {
            views
                .net_view(net, id)
                .expect("its view")
                .held_by()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            held(&views, &net),
            [format!(
                "firing {} of Ship in the outer net",
                firing.id().get()
            )]
        );
        // Passed on into another place, under the id it had: found again.
        let landed = net.wait(&[firing]).expect("of this net");
        assert!(landed[0].landed(), "Ship lands");
        assert_eq!(front(&net, shipped), token);
        let events: Vec<Event> = net.drain_events().collect();
        views.route(&net, &events);
        views.follow(&net);
        assert_eq!(views.status(id), Some(InnerStatus::Live));
        assert!(views.resolve(&net, id).is_some());
        assert!(held(&views, &net).is_empty(), "free once it landed");
        assert_eq!(
            views.breadcrumb(&net, id),
            Some(format!("Shipped/#{}/", front(&net, shipped)))
        );

        // Removed from outside, nothing in flight: gone, until let go.
        let moved = front(&net, shipped);
        net.remove(shipped, moved).expect("removed");
        views.follow(&net);
        assert_eq!(views.status(id), Some(InnerStatus::Gone(GONE.into())));
        views.close(id);
        views.close(id);
        assert_eq!(views.status(id), None);
    }

    /// A net carried by a token a firing reserved took is found where the
    /// net keeps the token, as one a firing in flight took is: its view
    /// stays live while the reservation stands. A reservation in a net
    /// inside is launched through the scopes, level by level, as the
    /// program reaches it, the launch lifted into the outer log.
    #[test]
    fn a_net_a_reservation_holds_stays_in_view_and_a_reservation_inside_is_launched_by_its_path() {
        let mut inner = NetBuilder::new();
        let todo = inner.place::<u32>("Todo");
        let done = inner.place::<u32>("Done");
        inner.seed(todo, [1]);
        let approve = inner
            .transition(
                "Approve",
                (TakeArc::new(todo).named("job"),),
                (done.named("done").passing_on("job"),),
                |job: Lent<u32>| (job.pass_on(),),
            )
            .waits_for_launch()
            .id();
        let inner = inner.build().expect("the inner net builds");
        let inner_id = inner.id().get();
        let mut b = NetBuilder::new();
        b.exposed();
        let desk = b.place_nested::<Net>("Desk");
        let shipped = b.place_nested::<Net>("Shipped");
        b.seed(desk, [inner]);
        b.stepping(desk, petritype::Stepping::Passive);
        let ship = b
            .transition(
                "Ship",
                (TakeArc::new(desk).named("net"),),
                (shipped.named("shipped").passing_on("net"),),
                |net: Lent<Net>| (net.pass_on(),),
            )
            .waits_for_launch()
            .id();
        let mut net = b.build().expect("the net builds");
        net.record_events(true);
        let token = front(&net, desk.id());

        // A reservation inside, launched by its path.
        net.nested_scope(desk.id(), token, |nets| nets[0].1.fire(approve))
            .expect("the desk's net")
            .expect("Approve reserves")
            .expect("named");
        let path = path_to(&net, inner_id).expect("the desk's net");
        assert_eq!(path, [(desk.id(), Some((token, 0)))]);
        net.drain_events().for_each(drop);
        let launched = reach(&mut net, &path, &mut |inner| {
            inner.launch_with(approve, petritype::control::Value::None, Launch::WAIT)
        })
        .expect("reached")
        .expect("the net is there")
        .expect("Approve launches");
        assert!(launched.outcome().is_some_and(petritype::Outcome::landed));
        let lifted: Vec<Event> = net.drain_events().collect();
        assert!(
            lifted
                .iter()
                .any(|event| matches!(event, Event::Nested { event, .. }
                if matches!(**event, Event::Launched { transition, .. } if transition == approve))),
            "{lifted:?}"
        );
        let held = net.nested(desk.id(), token).expect("a nested place");
        assert_eq!(held[0].1.count(done.id()), 1, "landed inside");

        // The desk's token reserved: its net is found where the net keeps it.
        let mut views = LocalViews::default();
        let id = views.open(&net, None, desk.id(), token, 0).expect("opens");
        let reserved = net.fire(ship).expect("Ship reserves").expect("named");
        assert!(reserved.is_reserved());
        assert_eq!(net.count(desk.id()), 0, "the token is taken");
        views.follow(&net);
        assert_eq!(views.status(id), Some(InnerStatus::Live));
        assert_eq!(
            views.resolve(&net, id).map(|inner| inner.count(done.id())),
            Some(1),
            "read where the net keeps the token"
        );
        // Reserved, its nets are held still: a scope does not lend them.
        assert!(matches!(
            reach(&mut net, &path, &mut |_| ()),
            Err(NetError::NoSuchToken { place, .. }) if place == desk.id()
        ));
    }

    /// A reservation inside a token's net moves with the token: the view
    /// opened on the net at `Desk` follows it to `Shipped`, the reservation
    /// still shown, its token drawn where it stood. `Scrap`, which cancels
    /// what is reserved, takes the token: the view is handed the
    /// reservation's failure, cancelled, its token put back, in the frame
    /// that has the landing after it, and is gone once the views follow.
    #[test]
    fn a_reservation_inside_moves_with_its_token_and_a_take_that_cancels_ends_it() {
        use petritype::FailureKind;
        let mut inner = NetBuilder::new();
        let todo = inner.place::<u32>("Todo");
        let done = inner.place::<u32>("Done");
        inner.seed(todo, [1]);
        let approve = inner
            .transition(
                "Approve",
                (TakeArc::new(todo).named("job"),),
                (done.named("done").passing_on("job"),),
                |job: Lent<u32>| (job.pass_on(),),
            )
            .waits_for_launch()
            .id();
        let inner = inner.build().expect("the inner net builds");
        let mut b = NetBuilder::new();
        let desk = b.place_nested::<Net>("Desk");
        let shipped = b.place_nested::<Net>("Shipped");
        b.seed(desk, [inner]);
        b.stepping(desk, petritype::Stepping::Passive);
        b.stepping(shipped, petritype::Stepping::Passive);
        let ship = b
            .transition(
                "Ship",
                (TakeArc::new(desk).named("net"),),
                (shipped.named("shipped").passing_on("net"),),
                |net: Lent<Net>| (net.pass_on(),),
            )
            .id();
        let scrap = b
            .transition(
                "Scrap",
                (TakeArc::new(shipped).cancels_reserved().named("net"),),
                (),
                |_: Lent<Net>| {},
            )
            .id();
        let mut net = b.build().expect("the net builds");
        net.record_events(true);
        let token = front(&net, desk.id());
        let mut views = LocalViews::default();
        let id = views.open(&net, None, desk.id(), token, 0).expect("opens");
        net.nested_scope(desk.id(), token, |nets| nets[0].1.fire(approve))
            .expect("the desk's net")
            .expect("Approve reserves")
            .expect("named");
        let seen = |views: &mut LocalViews, net: &mut Net| {
            views.new_frame();
            let events: Vec<Event> = net.drain_events().collect();
            views.route(net, &events);
            views.follow(net);
            let view = views.net_view(net, id).expect("its view");
            (
                view.is_reserved(approve),
                view.drawn_tokens(todo.id()).len(),
                view.count(todo.id()),
            )
        };
        assert_eq!(seen(&mut views, &mut net), (true, 1, 0), "reserved");

        // Shipped with the reservation standing.
        let shipping = net.fire(ship).expect("Ship launches").expect("named");
        assert!(net.wait(&[shipping]).expect("of this net")[0].landed());
        assert_eq!(net.count(shipped.id()), 1);
        assert_eq!(seen(&mut views, &mut net), (true, 1, 0), "still reserved");
        assert_eq!(views.status(id), Some(InnerStatus::Live));
        assert_eq!(
            views
                .breadcrumb(&net, id)
                .as_deref()
                .map(|crumb| crumb.contains("Shipped/")),
            Some(true),
            "{:?}",
            views.breadcrumb(&net, id)
        );

        // Scrapped: the reservation cancelled, then the net gone.
        let scrapping = net.fire(scrap).expect("Scrap launches").expect("named");
        assert!(net.wait(&[scrapping]).expect("of this net")[0].landed());
        views.new_frame();
        let events: Vec<Event> = net.drain_events().collect();
        let cancelled = events.iter().position(|event| {
            matches!(event, Event::Nested { event, .. }
                if matches!(**event, Event::Failed { kind: FailureKind::Cancelled, transition, .. }
                    if transition == approve))
        });
        let landed = events.iter().position(
            |event| matches!(event, Event::Landed { transition, .. } if *transition == scrap),
        );
        assert!(
            cancelled.zip(landed).is_some_and(|(c, l)| c < l),
            "{events:?}"
        );
        views.route(&net, &events);
        assert!(
            matches!(views.events(id), [Event::Failed { kind: FailureKind::Cancelled, put_back, .. }]
                if put_back.len() == 1 && put_back[0].place == todo.id()),
            "{:?}",
            views.events(id)
        );
        views.follow(&net);
        assert!(
            matches!(views.status(id), Some(InnerStatus::Gone(_))),
            "{:?}",
            views.status(id)
        );
    }

    #[test]
    fn a_reset_takes_every_view_and_the_canvas_back_up() {
        let (net, desk, _) = office();
        let mut views = LocalViews::default();
        views.follow(&net);
        let token = front(&net, desk);
        assert!(views.descend(&net, desk, token, 0));
        let id = views.canvas_view().expect("descended");
        // A reset builds a new net.
        let (fresh, _, _) = office();
        views.follow(&fresh);
        assert_eq!(views.canvas_view(), None, "back up");
        assert_eq!(views.notice(), Some("inner net gone: reset"));
        assert_eq!(views.status(id), None, "only the canvas held it");
    }

    /// What a transition function writes into the net of a token it took
    /// lands with its firing, logged just before the firing's `Landed`, as
    /// the wire tells it, under the place and the id that landing
    /// announces: a touch by that firing, whether it is fired in one call
    /// or launched and landed in two, and for a token carried on under a
    /// new id too. The firing is over at the `Landed` with its id: a change
    /// made inside from outside just after it is no firing's, and one made
    /// before its launch was never its.
    /// The firing under way is paired with its landing by its id: another
    /// firing's landing in between leaves it under way, so a write its
    /// function makes is still its touch; and a change made inside from
    /// outside before a launch stays no firing's.
    #[test]
    fn a_landing_ends_only_the_firing_under_way_with_its_id() {
        let mut inner = NetBuilder::new();
        let todo = inner.place::<u32>("Todo");
        inner.port(todo);
        inner.seed(todo, [1]);
        let inner = inner.build().expect("the inner net builds");
        let mut b = NetBuilder::new();
        b.exposed();
        let desk = b.place_nested::<Net>("Desk");
        b.seed(desk, [inner]);
        let bell = b.place::<u32>("Bell");
        b.seed(bell, [1]);
        // Note waits at the gate, so that it stays in flight while Ring
        // launches and lands.
        let gate = crate::gate::Gate::default();
        let noting = gate.clone();
        let note = b
            .transition(
                "Note",
                (TakeArc::new(desk).reaching(["Todo"]).named("desk"),),
                (desk.named("desk").passing_on("desk"),),
                move |desk: Lent<Net>| -> Result<(PassOn<Net>,), NetError> {
                    noting.wait();
                    let todo = desk.place_ref::<u32>("Todo").expect("the Todo place");
                    desk.net().put(todo, 3)?;
                    Ok((desk.pass_on(),))
                },
            )
            .id();
        let ring = b
            .transition(
                "Ring",
                (TakeArc::new(bell).named("bell"),),
                (bell.named("bell").passing_on("bell"),),
                |bell: Lent<u32>| (bell.pass_on(),),
            )
            .id();
        let mut net = b.build().expect("the net builds");
        net.record_events(true);
        let mut views = LocalViews::default();
        let token = front(&net, desk.id());
        let id = views.open(&net, None, desk.id(), token, 0).expect("opens");
        views.new_frame();
        let touch = |views: &LocalViews| {
            let touch = views.outer_touch(id).expect("touched from above");
            (touch.transition.clone(), touch.places.clone())
        };

        // A change from outside, then a firing that does not touch the
        // net, in one batch: the change stays from outside.
        net.nested_scope(desk.id(), token, |nets| nets[0].1.put(todo, 9))
            .expect("a nested place");
        net.fire_with(ring, Launch::WAIT).expect("Ring fires");
        let events: Vec<Event> = net.drain_events().collect();
        views.route(&net, &events);
        assert_eq!(touch(&views), (None, vec![todo.id()]), "from outside");
        assert_eq!(views.fired(id).map(|(_, above)| above), Some(0));

        // Note launched, Ring launched and landed while Note is in flight,
        // then Note landed with its write: Ring's landing did not end Note.
        let firing = net.fire(note).expect("Note launches").expect("named");
        let other = net.fire(ring).expect("Ring launches").expect("named");
        let landed = net.wait(&[other]).expect("of this net");
        assert!(landed[0].landed(), "Ring lands");
        let events: Vec<Event> = net.drain_events().collect();
        views.route(&net, &events);
        gate.open();
        let landed = net.wait(&[firing]).expect("of this net");
        assert!(landed[0].landed(), "Note lands");
        let events: Vec<Event> = net.drain_events().collect();
        assert!(
            matches!(events[..], [Event::Nested { .. }, Event::Landed { .. }]),
            "the write comes just before Note's landing: {events:?}"
        );
        views.route(&net, &events);
        assert_eq!(touch(&views), (Some("Note".into()), vec![todo.id()]));
        assert_eq!(views.fired(id).map(|(_, above)| above), Some(1));
    }

    #[test]
    fn a_write_that_lands_with_a_firing_is_that_firings_touch() {
        let mut inner = NetBuilder::new();
        let todo = inner.place::<u32>("Todo");
        inner.port(todo);
        inner.seed(todo, [1, 2]);
        let inner = inner.build().expect("the inner net builds");
        let mut b = NetBuilder::new();
        b.exposed();
        let desk = b.place_nested::<Net>("Desk");
        b.seed(desk, [inner]);
        let note = b
            .transition(
                "Note",
                (TakeArc::new(desk).reaching(["Todo"]).named("desk"),),
                (desk.named("desk").passing_on("desk"),),
                |desk: Lent<Net>| -> Result<(PassOn<Net>,), NetError> {
                    let todo = desk.place_ref::<u32>("Todo").expect("the Todo place");
                    desk.net().put(todo, 3)?;
                    Ok((desk.pass_on(),))
                },
            )
            .id();
        let renew = b
            .transition(
                "Renew",
                (TakeArc::new(desk).reaching(["Todo"]).named("desk"),),
                (desk.named("desk"),),
                |desk: Lent<Net>| -> Result<(CarryOn<Net>,), NetError> {
                    let todo = desk.place_ref::<u32>("Todo").expect("the Todo place");
                    desk.net().put(todo, 5)?;
                    Ok((desk.carry_on(Net::stand_in()),))
                },
            )
            .id();
        let mut net = b.build().expect("the net builds");
        net.record_events(true);
        net.switch_off(renew).expect("Renew switched off");
        net.drain_events().for_each(drop);
        let mut views = LocalViews::default();
        let token = front(&net, desk.id());
        let id = views.open(&net, None, desk.id(), token, 0).expect("opens");
        views.new_frame();
        let touched_by = |views: &LocalViews| {
            let touch = views.outer_touch(id).expect("touched from above");
            (touch.transition.clone(), touch.places.clone())
        };

        // Fired in one call: the launch, the write, then the landing.
        net.fire_with(note, Launch::WAIT).expect("Note fires");
        let events: Vec<Event> = net.drain_events().collect();
        assert!(
            matches!(
                events[..],
                [Event::Launched { firing: a, .. }, Event::Nested { .. }, Event::Landed { firing: b, .. }]
                    if a == b
            ),
            "the write comes between the launch and the landing: {events:?}"
        );
        views.route(&net, &events);
        assert_eq!(touched_by(&views), (Some("Note".into()), vec![todo.id()]));
        assert_eq!(views.fired(id).map(|(_, above)| above), Some(1));

        // Fired again, and a change made inside from outside right after it,
        // in one batch: the last touch is no firing's.
        net.fire_with(note, Launch::WAIT).expect("Note fires");
        net.nested_scope(desk.id(), token, |nets| nets[0].1.put(todo, 4))
            .expect("a nested place");
        let events: Vec<Event> = net.drain_events().collect();
        views.route(&net, &events);
        assert_eq!(touched_by(&views).0, None, "from outside");
        assert_eq!(views.fired(id).map(|(_, above)| above), Some(2));

        // Launched, and landed with the write just before the `Landed`.
        let firing = net.fire(note).expect("Note launches").expect("named");
        let events: Vec<Event> = net.drain_events().collect();
        views.route(&net, &events);
        let landed = net.wait(&[firing]).expect("of this net");
        assert!(landed[0].landed(), "Note lands");
        let events: Vec<Event> = net.drain_events().collect();
        assert!(
            matches!(events[..], [Event::Nested { .. }, Event::Landed { .. }]),
            "the write comes just before the landing: {events:?}"
        );
        views.route(&net, &events);
        assert_eq!(touched_by(&views), (Some("Note".into()), vec![todo.id()]));
        assert_eq!(views.fired(id).map(|(_, above)| above), Some(3));

        // Carried on under a new id: the write names the id the `Landed`
        // after it announces, and the view follows its net there.
        net.switch_on(renew).expect("Renew switched on");
        net.switch_off(note).expect("Note switched off");
        net.drain_events().for_each(drop);
        net.fire_with(renew, Launch::WAIT).expect("Renew fires");
        let events: Vec<Event> = net.drain_events().collect();
        let renewed = front(&net, desk.id());
        assert_ne!(renewed, token, "a new id");
        assert!(
            matches!(
                &events[..],
                [Event::Launched { .. }, Event::Nested { place, token: named, .. }, Event::Landed { produced, .. }]
                    if (*place, *named) == (desk.id(), renewed)
                        && placed(produced) == [(desk.id(), renewed)]
            ),
            "the write names the new id before the firing announces it: {events:?}"
        );
        views.route(&net, &events);
        assert_eq!(touched_by(&views), (Some("Renew".into()), vec![todo.id()]));
        assert_eq!(views.fired(id).map(|(_, above)| above), Some(4));
        views.follow(&net);
        assert_eq!(views.status(id), Some(InnerStatus::Live));
        let shown = views.net_view(&net, id).expect("shown");
        assert_eq!(shown.count(todo.id()), 7, "1, 2, 3, 3, 4, 3 and 5");
    }

    /// A token at a subnet's port that a firing of the net around reads is
    /// held in the subnet's view too, which names that firing with its net,
    /// though the subnet does not see the net around it; and free once the
    /// firing lands.
    #[test]
    fn a_port_the_net_around_reads_is_held_in_the_subnets_view() {
        let gate = crate::gate::Gate::default();
        let peeking = gate.clone();
        let mut b = NetBuilder::new();
        let tray = b.place::<u32>("Tray");
        b.port(tray);
        b.seed(tray, [7]);
        let oven = b.build().expect("the oven builds");
        let mut b = NetBuilder::new();
        let at = b.subnet_place("Oven", oven);
        let window = b.port_of::<u32>(at, "Tray");
        let cues = b.place::<u32>("Cues");
        b.seed(cues, [1]);
        let peek = b
            .transition(
                "Peek",
                (
                    TakeArc::new(cues).named("cue"),
                    petritype::ReadArc::new(window).named("tray"),
                ),
                (),
                move |_: Lent<u32>, _: &u32| peeking.wait(),
            )
            .id();
        let mut net = b.build().expect("the kitchen builds");
        let mut views = LocalViews::default();
        let id = views.open_subnet(&net, None, at.id()).expect("opens");
        let token = net.tokens(window.id()).next().expect("the tray's").0;
        let in_view = |views: &LocalViews, net: &Net| -> Vec<String> {
            views
                .net_view(net, id)
                .expect("its view")
                .token_holders(tray.id(), token)
                .iter()
                .map(ToString::to_string)
                .collect()
        };
        let firing = net.fire(peek).expect("Peek launches").expect("named");
        views.follow(&net);
        assert_eq!(
            in_view(&views, &net),
            [format!(
                "firing {} of Peek in the outer net",
                firing.id().get()
            )]
        );
        let around: Vec<String> = NetView::of_local(&net)
            .token_holders(window.id(), token)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(around, [format!("firing {} of Peek", firing.id().get())]);
        gate.open();
        net.wait(&[firing]).expect("of this net");
        views.follow(&net);
        assert!(in_view(&views, &net).is_empty(), "landed: free");
    }

    /// A write a transition function makes inside the net its token carries
    /// is put down to the firing it names, though another firing of the net
    /// above launched after it is under way when the write is told.
    #[test]
    fn a_write_is_put_down_to_the_firing_it_names_whichever_launched_last() {
        let noting = crate::gate::Gate::default();
        let tidying = crate::gate::Gate::default();
        let (note_gate, tidy_gate) = (noting.clone(), tidying.clone());
        let mut inner = NetBuilder::new();
        let todo = inner.place::<u32>("Todo");
        inner.port(todo);
        let inner = inner.build().expect("the inner net builds");
        let mut b = NetBuilder::new();
        b.exposed();
        let desk = b.place_nested::<Net>("Desk");
        let bin = b.place::<u32>("Bin");
        b.seed(desk, [inner]);
        b.seed(bin, [1]);
        let note = b
            .transition(
                "Note",
                (TakeArc::new(desk).reaching(["Todo"]).named("desk"),),
                (desk.named("desk").passing_on("desk"),),
                move |desk: Lent<Net>| -> Result<(PassOn<Net>,), NetError> {
                    note_gate.wait();
                    let todo = desk.place_ref::<u32>("Todo").expect("the Todo place");
                    desk.net().put(todo, 3)?;
                    Ok((desk.pass_on(),))
                },
            )
            .id();
        let tidy = b
            .transition(
                "Tidy",
                (TakeArc::new(bin).named("bin"),),
                (),
                move |_: Lent<u32>| tidy_gate.wait(),
            )
            .id();
        let mut net = b.build().expect("the net builds");
        net.record_events(true);
        net.drain_events().for_each(drop);
        let mut views = LocalViews::default();
        let token = front(&net, desk.id());
        let id = views.open(&net, None, desk.id(), token, 0).expect("opens");
        views.new_frame();

        let noted = net.fire(note).expect("Note launches").expect("named");
        let tidied = net.fire(tidy).expect("Tidy launches").expect("named");
        let events: Vec<Event> = net.drain_events().collect();
        views.route(&net, &events);
        let noted_id = noted.id();
        noting.open();
        net.wait(&[noted]).expect("of this net");
        let events: Vec<Event> = net.drain_events().collect();
        assert!(
            matches!(
                events[..],
                [Event::Nested { .. }, Event::Landed { firing, .. }] if firing == noted_id
            ),
            "{events:?}"
        );
        views.route(&net, &events);
        let touch = views.outer_touch(id).expect("touched from above");
        assert_eq!(
            (touch.transition.as_deref(), touch.places.as_slice()),
            (Some("Note"), [todo.id()].as_slice()),
            "the firing named, not Tidy, launched after it"
        );
        tidying.open();
        net.wait(&[tidied]).expect("of this net");
    }

    #[test]
    fn an_inner_event_is_routed_to_its_view_and_a_change_from_outside_touches_it() {
        let (mut net, desk, _) = office();
        net.record_events(true);
        let mut views = LocalViews::default();
        let token = front(&net, desk);
        let id = views.open(&net, None, desk, token, 0).expect("opens");
        views.new_frame();
        // A change made inside from outside any firing.
        let todo = PlaceId::new(0);
        net.nested_scope(desk, token, |nets| {
            let place = nets[0].1.place_ref::<u32>("Todo").expect("the Todo place");
            nets[0].1.put(place, 3);
        })
        .expect("a nested place");
        let events: Vec<Event> = net.drain_events().collect();
        assert!(
            views.route(&net, &events).is_none(),
            "the canvas shows the outer net"
        );
        assert!(matches!(views.events(id), [Event::Added { place, .. }] if *place == todo));
        views.follow(&net);
        assert_eq!(
            views.net_view(&net, id).map(|view| view.count(todo)),
            Some(3),
            "read again"
        );
        let touch = views.outer_touch(id).expect("touched from above");
        assert_eq!(
            (touch.transition.as_deref(), &touch.places[..]),
            (None, &[todo][..])
        );
        views.new_frame();
        assert!(views.events(id).is_empty(), "kept for one frame");
    }

    /// A world whose `Level 1` holds a `Floor` of its own: a door into the
    /// level's `Hall`, a port, and stairs from the hall into the floor's
    /// `Stairs`, its port. With the world's door, the level and its hall.
    fn tower() -> (Net, PlaceId, PlaceId, PlaceId) {
        let mut floor = NetBuilder::new();
        let stairs = floor.place::<u32>("Stairs");
        floor.port(stairs);
        let floor = floor.build().expect("a floor");
        let mut level = NetBuilder::new();
        let hall = level.place::<u32>("Hall");
        level.port(hall);
        let up = level.subnet_place("Floor", floor);
        let stairs = level.port_of::<u32>(up, "Stairs");
        level.transition(
            "Go Up",
            (TakeArc::new(hall).named("n"),),
            (stairs.named("stairs").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        );
        let level = level.build().expect("a level");
        let mut b = NetBuilder::new();
        let door = b.place::<u32>("Door");
        let level_1 = b.subnet_place("Level 1", level);
        let hall = b.port_of::<u32>(level_1, "Hall");
        b.seed(door, [7]);
        b.transition(
            "Enter",
            (TakeArc::new(door).named("n"),),
            (hall.named("hall").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        );
        (
            b.build().expect("a world"),
            door.id(),
            level_1.id(),
            hall.id(),
        )
    }

    #[test]
    fn a_subnets_view_is_opened_by_its_place_alone_at_any_depth_and_named_by_its_places() {
        let (net, door, level, _) = tower();
        let mut views = LocalViews::default();
        assert_eq!(
            views.subnet_blocker(&net, None, door),
            Some(NO_SUBNET.to_string())
        );
        let id = views.open_subnet(&net, None, level).expect("opens");
        assert_eq!(views.open_subnet(&net, None, level), Ok(id), "held again");
        assert_eq!(views.name(id), Some("Level 1"));
        // The floor, a subnet place of the level's net, from the level's view.
        let floor = PlaceId::new(1);
        let below = views.open_subnet(&net, Some(id), floor).expect("opens");
        assert_eq!(
            views.breadcrumb(&net, below).as_deref(),
            Some("Level 1 > Floor")
        );
        assert_eq!(
            views.net_view(&net, below).map(|view| view.places().len()),
            Some(1)
        );
        // The canvas goes down to it, and back up.
        assert!(views.descend_subnet(&net, level));
        assert_eq!(views.canvas_view(), Some(id));
        assert!(
            !views.descend_subnet(&net, PlaceId::new(0)),
            "the hall holds no subnet"
        );
        assert_eq!(views.notice(), Some(NO_SUBNET));
        assert!(views.ascend());
        assert_eq!(
            views.status(id),
            Some(InnerStatus::Live),
            "held by the open above"
        );
    }

    #[test]
    fn a_port_change_the_net_around_tells_reaches_the_subnets_view_in_its_own_ids() {
        let (mut net, _, level, hall) = tower();
        net.record_events(true);
        let mut views = LocalViews::default();
        let id = views.open_subnet(&net, None, level).expect("opens");
        let before = views
            .net_view(&net, id)
            .map(|view| view.version())
            .expect("a view");
        views.new_frame();
        // `Enter` puts the hero into the hall, told by the world alone: the
        // one firing anywhere, landed within the call.
        net.fire_with(None, Launch::WAIT).expect("Enter fires");
        let events: Vec<Event> = net.drain_events().collect();
        assert!(
            matches!(&events[..], [Event::Launched { .. }, Event::Landed { produced, .. }]
                if produced[0].place == hall),
            "{events:?}"
        );
        views.route(&net, &events);
        views.follow(&net);
        let inner_hall = PlaceId::new(0);
        assert!(
            matches!(views.events(id), [Event::Added { place, .. }] if *place == inner_hall),
            "{:?}",
            views.events(id)
        );
        let view = views.net_view(&net, id).expect("a view");
        assert_eq!(view.count(inner_hall), 1, "read again");
        assert_eq!(view.version(), before + 1, "one change, one version");
        let touch = views.outer_touch(id).expect("touched from above");
        assert_eq!(
            (touch.transition.as_deref(), &touch.places[..]),
            (Some("Enter"), &[inner_hall][..])
        );
        // The level's own firing takes it on: told by the level, lifted
        // into the world's log, routed to the view as the level's own.
        views.new_frame();
        net.fire(None)
            .expect("Go Up fires")
            .expect("a firing inside");
        let events: Vec<Event> = net.drain_events().collect();
        assert!(
            matches!(&events[..], [Event::Subnet { place: a, .. }, Event::Subnet { place: b, .. }]
                if (*a, *b) == (level, level)),
            "{events:?}"
        );
        views.route(&net, &events);
        views.follow(&net);
        assert!(
            matches!(
                views.events(id),
                [Event::Launched { firing: a, .. }, Event::Landed { firing: b, .. }] if a == b
            ),
            "{:?}",
            views.events(id)
        );
        let view = views.net_view(&net, id).expect("a view");
        assert_eq!(view.count(inner_hall), 0);
        assert_eq!(
            view.subnet(PlaceId::new(1)).map(|floor| floor.count),
            Some(1)
        );
    }

    #[test]
    fn gone_draining_non_child_shown_views_closes_them_and_keeps_own_holds() {
        let (mut net, desk, _) = office();
        let mut views = LocalViews::default();
        let token = front(&net, desk);
        // Canvas descends into the token's net, and a pane also holds it.
        assert!(views.descend(&net, desk, token, 0));
        let id = views.open(&net, None, desk, token, 0).expect("opens");
        assert_eq!(views.canvas_view(), Some(id));
        // A kept view with no parent is pushed onto `shown` below `id`.
        let kept_mirror = Mirror::from_local(&net, "kept").kept_shape();
        let kept = views.open_kept(
            None,
            (desk, None),
            "kept",
            999_999,
            kept_mirror,
            Epoch::Local {
                net: net.id(),
                topology: 0,
            },
        );
        views.show_opened(kept);
        assert_eq!(views.shown_levels(), [id, kept]);

        net.remove(desk, token).expect("removed");
        views.follow(&net);

        assert!(views.shown_levels().is_empty());
        assert_eq!(
            views.status(kept),
            None,
            "drained non-child view closed cleanly"
        );
        assert_eq!(
            views.status(id),
            Some(InnerStatus::Gone(GONE.into())),
            "pane's hold on the gone view is preserved"
        );
        views.close(id);
        assert!(views.views.is_empty());
        assert!(views.gone.is_empty());
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        struct WorldFixture {
            net: Net,
            desk: PlaceId,
            shipped: PlaceId,
            level: PlaceId,
            inner_sub: PlaceId,
            level_floor: PlaceId,
        }

        fn make_world() -> WorldFixture {
            let mut sub = NetBuilder::new();
            let pin = sub.place::<u32>("Pin");
            sub.port(pin);
            sub.seed(pin, [10]);
            let sub_net = sub.build().expect("sub builds");

            let mut inner_a = NetBuilder::new();
            inner_a.exposed();
            let todo_a = inner_a.place::<u32>("Todo");
            let done_a = inner_a.place::<u32>("Done");
            inner_a.port(todo_a);
            inner_a.seed(todo_a, [1, 2]);
            let sub_place = inner_a.subnet_place("Sub", sub_net);
            inner_a.transition(
                "Work",
                (TakeArc::new(todo_a).named("n"),),
                (done_a.named("done").passing_on("n"),),
                |n: Lent<u32>| (n.pass_on(),),
            );
            let inner_a_net = inner_a.build().expect("inner_a builds");

            let mut inner_b = NetBuilder::new();
            inner_b.exposed();
            let todo_b = inner_b.place::<u32>("Todo");
            let done_b = inner_b.place::<u32>("Done");
            inner_b.port(todo_b);
            inner_b.seed(todo_b, [5]);
            inner_b.transition(
                "Work",
                (TakeArc::new(todo_b).named("n"),),
                (done_b.named("done").passing_on("n"),),
                |n: Lent<u32>| (n.pass_on(),),
            );
            let inner_b_net = inner_b.build().expect("inner_b builds");

            let mut floor = NetBuilder::new();
            floor.exposed();
            let stairs = floor.place::<u32>("Stairs");
            floor.port(stairs);
            floor.seed(stairs, [9]);
            let floor_net = floor.build().expect("floor builds");

            let mut level_b = NetBuilder::new();
            level_b.exposed();
            let hall_in = level_b.place::<u32>("Hall");
            let inside = level_b.place::<u32>("Inside");
            level_b.port(hall_in);
            let floor_place = level_b.subnet_place("Floor", floor_net);
            level_b.transition(
                "Walk",
                (TakeArc::new(hall_in).named("n"),),
                (inside.named("inside").passing_on("n"),),
                |n: Lent<u32>| (n.pass_on(),),
            );
            let level_net = level_b.build().expect("level builds");

            let mut outer = NetBuilder::new();
            outer.exposed();
            let desk = outer.place_nested::<Net>("Desk");
            let shipped = outer.place_nested::<Net>("Shipped");
            outer.seed(desk, [inner_a_net, inner_b_net]);
            let level = outer.subnet_place("Level", level_net);
            let hall = outer.port_of::<u32>(level, "Hall");
            let door = outer.place::<u32>("Door");
            outer.seed(door, [1, 2, 3]);
            outer.transition(
                "Ship",
                (TakeArc::new(desk).named("net"),),
                (shipped.named("shipped").passing_on("net"),),
                |net: Lent<Net>| (net.pass_on(),),
            );
            outer.transition(
                "Return",
                (TakeArc::new(shipped).named("net"),),
                (desk.named("desk").passing_on("net"),),
                |net: Lent<Net>| (net.pass_on(),),
            );
            outer.transition(
                "Enter",
                (TakeArc::new(door).named("n"),),
                (hall.named("hall").passing_on("n"),),
                |n: Lent<u32>| (n.pass_on(),),
            );
            let mut net = outer.build().expect("outer builds");
            net.record_events(true);
            net.drain_events().for_each(drop);
            WorldFixture {
                net,
                desk: desk.id(),
                shipped: shipped.id(),
                level: level.id(),
                inner_sub: sub_place.id(),
                level_floor: floor_place.id(),
            }
        }

        #[derive(Debug, Clone)]
        enum LocalOp {
            OpenToken {
                place_idx: usize,
                token_slot: usize,
            },
            OpenSubnetOuter,
            OpenSubnetChild {
                view_idx: usize,
                place_choice: usize,
            },
            OpenKept {
                attach_to_canvas: bool,
                use_parent: bool,
                parent_idx: usize,
            },
            CloseHandle {
                idx: usize,
            },
            DescendToken {
                place_idx: usize,
                token_slot: usize,
            },
            DescendSubnet {
                place_choice: usize,
            },
            Ascend,
            FireNet,
            RemoveToken {
                place_idx: usize,
            },
            ResetNet,
            RouteAndFollow,
        }

        fn local_op_strategy() -> BoxedStrategy<LocalOp> {
            prop_oneof![
                3 => (0usize..2, 0usize..3)
                    .prop_map(|(place_idx, token_slot)| LocalOp::OpenToken {
                        place_idx,
                        token_slot,
                    }),
                2 => Just(LocalOp::OpenSubnetOuter),
                2 => (0usize..4, 0usize..2)
                    .prop_map(|(view_idx, place_choice)| LocalOp::OpenSubnetChild {
                        view_idx,
                        place_choice,
                    }),
                2 => (any::<bool>(), any::<bool>(), 0usize..4).prop_map(
                    |(attach_to_canvas, use_parent, parent_idx)| LocalOp::OpenKept {
                        attach_to_canvas,
                        use_parent,
                        parent_idx,
                    },
                ),
                3 => (0usize..8).prop_map(|idx| LocalOp::CloseHandle { idx }),
                2 => (0usize..2, 0usize..3)
                    .prop_map(|(place_idx, token_slot)| LocalOp::DescendToken {
                        place_idx,
                        token_slot,
                    }),
                2 => (0usize..3).prop_map(|place_choice| LocalOp::DescendSubnet { place_choice }),
                2 => Just(LocalOp::Ascend),
                3 => Just(LocalOp::FireNet),
                1 => (0usize..2).prop_map(|place_idx| LocalOp::RemoveToken { place_idx }),
                1 => Just(LocalOp::ResetNet),
                4 => Just(LocalOp::RouteAndFollow),
            ]
            .boxed()
        }

        fn check_structural_invariants(
            views: &LocalViews,
            handles: &[InnerViewId],
        ) -> Result<(), TestCaseError> {
            // Every shown level must be an open view.
            for &shown in &views.shown {
                let open = views.views.contains_key(&shown);
                prop_assert!(open);
            }

            // Open views: no orphan parents, acyclic parent chains, exact hold count.
            for (&id, view) in &views.views {
                if let Some(parent) = view.parent {
                    let parent_exists = views.views.contains_key(&parent);
                    prop_assert!(parent_exists);
                }
                let chain = views.chain(id);
                prop_assert!(!chain.is_empty());
                prop_assert_eq!(chain.last().copied(), Some(id));
                let mut seen = std::collections::HashSet::new();
                for &node in &chain {
                    let fresh = seen.insert(node);
                    prop_assert!(fresh);
                }

                let external = handles.iter().filter(|&&h| h == id).count();
                let shown = views.shown.iter().filter(|&&s| s == id).count();
                let children = views
                    .views
                    .values()
                    .filter(|other| other.parent == Some(id))
                    .count();
                prop_assert_eq!(view.holds, external + shown + children);
            }

            // Gone views: disjoint from open/shown, exact remaining external holds.
            for (&id, (_, holds)) in &views.gone {
                let not_open = !views.views.contains_key(&id);
                let not_shown = !views.shown.contains(&id);
                prop_assert!(not_open);
                prop_assert!(not_shown);
                let external = handles.iter().filter(|&&h| h == id).count();
                prop_assert_eq!(*holds, external);
                prop_assert!(*holds > 0);
            }

            Ok(())
        }

        proptest! {
            #![proptest_config(crate::prop::config(64))]

            #[test]
            fn local_views_stateful_invariants(
                ops in prop::collection::vec(local_op_strategy(), 1..=28),
            ) {
                let mut world = make_world();
                let mut views = LocalViews::default();
                views.follow(&world.net);
                let mut handles: Vec<InnerViewId> = Vec::new();
                let mut kept_seq = 100_000u64;

                for op in ops {
                    match op {
                        LocalOp::OpenToken {
                            place_idx,
                            token_slot,
                        } => {
                            let place = if place_idx == 0 {
                                world.desk
                            } else {
                                world.shipped
                            };
                            let tokens: Vec<TokenId> =
                                world.net.tokens(place).map(|(t, _)| t).collect();
                            if !tokens.is_empty() {
                                let token = tokens[token_slot % tokens.len()];
                                if let Ok(id) = views.open(&world.net, None, place, token, 0) {
                                    handles.push(id);
                                }
                            }
                        }
                        LocalOp::OpenSubnetOuter => {
                            if let Ok(id) = views.open_subnet(&world.net, None, world.level) {
                                handles.push(id);
                            }
                        }
                        LocalOp::OpenSubnetChild {
                            view_idx,
                            place_choice,
                        } => {
                            let open_ids: Vec<InnerViewId> =
                                views.views.keys().copied().collect();
                            if !open_ids.is_empty() {
                                let parent = open_ids[view_idx % open_ids.len()];
                                let place = if place_choice == 0 {
                                    world.inner_sub
                                } else {
                                    world.level_floor
                                };
                                if let Ok(id) =
                                    views.open_subnet(&world.net, Some(parent), place)
                                {
                                    handles.push(id);
                                }
                            }
                        }
                        LocalOp::OpenKept {
                            attach_to_canvas,
                            use_parent,
                            parent_idx,
                        } => {
                            let within = if use_parent && !views.views.is_empty() {
                                let open_ids: Vec<InnerViewId> =
                                    views.views.keys().copied().collect();
                                Some(open_ids[parent_idx % open_ids.len()])
                            } else {
                                None
                            };
                            kept_seq += 1;
                            let mirror = Mirror::from_local(&world.net, "kept").kept_shape();
                            let id = views.open_kept(
                                within,
                                (world.desk, None),
                                "kept",
                                kept_seq,
                                mirror,
                                Epoch::Local {
                                    net: world.net.id(),
                                    topology: 0,
                                },
                            );
                            if attach_to_canvas {
                                views.show_opened(id);
                            } else {
                                handles.push(id);
                            }
                        }
                        LocalOp::CloseHandle { idx } => {
                            if !handles.is_empty() {
                                let id = handles.swap_remove(idx % handles.len());
                                views.close(id);
                            }
                        }
                        LocalOp::DescendToken {
                            place_idx,
                            token_slot,
                        } => {
                            let place = if place_idx == 0 {
                                world.desk
                            } else {
                                world.shipped
                            };
                            let tokens: Vec<TokenId> =
                                world.net.tokens(place).map(|(t, _)| t).collect();
                            let token = if tokens.is_empty() {
                                TokenId::new(token_slot as u64)
                            } else {
                                tokens[token_slot % tokens.len()]
                            };
                            views.descend(&world.net, place, token, 0);
                        }
                        LocalOp::DescendSubnet { place_choice } => {
                            let place = match place_choice {
                                0 => world.level,
                                1 => world.inner_sub,
                                _ => world.level_floor,
                            };
                            views.descend_subnet(&world.net, place);
                        }
                        LocalOp::Ascend => {
                            views.ascend();
                        }
                        LocalOp::FireNet => {
                            let _ = world.net.fire_with(None, Launch::WAIT);
                        }
                        LocalOp::RemoveToken { place_idx } => {
                            let place = if place_idx == 0 {
                                world.desk
                            } else {
                                world.shipped
                            };
                            let first = world.net.tokens(place).next().map(|(token, _)| token);
                            if let Some(token) = first {
                                let _ = world.net.remove(place, token);
                            }
                        }
                        LocalOp::ResetNet => {
                            world = make_world();
                        }
                        LocalOp::RouteAndFollow => {
                            views.new_frame();
                            let events: Vec<Event> = world.net.drain_events().collect();
                            views.route(&world.net, &events);
                            views.follow(&world.net);

                            // Live views match Mirror::from_local on place counts and tokens.
                            for (&id, view) in &views.views {
                                if view.kept {
                                    continue;
                                }
                                let resolved = views.resolve(&world.net, id);
                                prop_assert!(resolved.is_some());
                                let expected =
                                    Mirror::from_local(resolved.unwrap(), &view.name);
                                prop_assert_eq!(
                                    view.net.mirror.places.len(),
                                    expected.places.len()
                                );
                                for (actual_p, expected_p) in view
                                    .net
                                    .mirror
                                    .places
                                    .iter()
                                    .zip(expected.places.iter())
                                {
                                    prop_assert_eq!(&actual_p.name, &expected_p.name);
                                    prop_assert_eq!(actual_p.count, expected_p.count);
                                    prop_assert_eq!(&actual_p.tokens, &expected_p.tokens);
                                }
                                prop_assert_eq!(
                                    view.net.mirror.progress.counts,
                                    expected.progress.counts
                                );
                            }
                        }
                    }

                    check_structural_invariants(&views, &handles)?;
                }

                // Final sync, then balanced ascend + close empties everything.
                views.new_frame();
                let events: Vec<Event> = world.net.drain_events().collect();
                views.route(&world.net, &events);
                views.follow(&world.net);
                check_structural_invariants(&views, &handles)?;

                while views.ascend() {}
                for id in handles.drain(..) {
                    views.close(id);
                }
                prop_assert!(views.views.is_empty());
                prop_assert!(views.gone.is_empty());
                prop_assert!(views.shown.is_empty());
            }
        }
    }
}
