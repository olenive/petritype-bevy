//! Inner views of a net in process (DESIGN §3.5): the same views a remote
//! connection keeps, read straight off the nets a token holds.
//!
//! A view is opened on one net of a token, at any depth: a token of the net
//! in process, or a token of a net another view shows. It keeps a mirror of
//! that inner net, read whole from it ([`Mirror::from_local`]) whenever it
//! has changed, so that the panes and the canvas draw it exactly as they
//! draw a remote inner net, and so that it can still be drawn while a body
//! holds its token and the net cannot be reached. Its events come from the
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
//! is tried first, and the nested places of the net above are searched when
//! it is not there. A view whose net cannot be found while no firing is in
//! flight above it is gone, and every view below it with it; a reset (a new
//! net in process) takes every view.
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
use petritype::{Event, Net, NetId, PlaceId, TokenId, TransitionId};
use petritype_layout::PlaceKind;

use crate::reader::{Epoch, NetView};
use crate::remote::{Followed, GONE, InnerStatus, InnerViewId, Mirror, OuterTouch, PathStep, Peek};

/// What a view of a net in process says about a token whose body is
/// running, which nothing can read inside until it lands.
pub(crate) const IN_A_BODY: &str = "its token is in a body's hands";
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
    /// Whether the net could be reached when last looked for.
    reachable: bool,
    /// Firings of the net above that touched it since it opened.
    outer_fired: u64,
    /// The serial of the firing above that last touched it.
    touched_by: u64,
    /// The last touch from above.
    touch: Option<OuterTouch>,
    /// The last touch came with no firing above under way.
    pending: bool,
    /// Its own firing under way, for the views below it.
    firing: Option<(String, u64)>,
    /// Shown from the history rather than live (DESIGN §3.14): its mirror is
    /// the kept shape, never read again, and nothing is routed to it.
    kept: bool,
}

/// The inner views of a net in process: what [`RemoteNet`]'s are for a
/// remote one, kept by [`MirrorPlugin`](crate::MirrorPlugin) beside the
/// `NetRes` (DESIGN §3.5).
///
/// [`RemoteNet`]: crate::RemoteNet
#[derive(Resource, Debug, Default)]
pub(crate) struct LocalViews {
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
    /// The firing of the net in process under way.
    outer_firing: Option<(String, u64)>,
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
    /// Counts the firings, at every level.
    serial: u64,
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
/// there, otherwise the first token of a nested place that holds it. A
/// port is a place of its subnet, so a token in a port is found through
/// the subnet's view, not here.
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
    net.places()
        .filter(|(_, info)| info.nested && info.port_of.is_none())
        .find_map(|(place, _)| {
            net.tokens(place).find_map(|(token, _)| {
                net_of(net, place, token, id).map(|inner| (place, Held::Token(token), inner))
            })
        })
}

/// The way down to a net, each level's place and, for a token's net, the
/// token and which of its nets ([`path_to`]).
pub(crate) type Path = Vec<(PlaceId, Option<(TokenId, usize)>)>;

/// The way down from `net` to the net `id` inside it, at any depth: each
/// level's place and, for a token's net, the token and which of its nets,
/// from 0; for a subnet, `None`. `None` when no net inside holds it now, a
/// net whose token a body holds among them. A port is crossed through its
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
        Event::Fired {
            consumed, produced, ..
        } => [
            each(consumed, Change::Removed),
            each(produced, Change::Added),
        ]
        .concat(),
        Event::Launched { consumed, .. } => each(consumed, Change::Removed),
        Event::Distributed { produced, .. } => each(produced, Change::Added),
        // Put back with the ids they had, or gone.
        Event::Failed {
            consumed, restored, ..
        } => each(
            consumed,
            if *restored {
                Change::Added
            } else {
                Change::Removed
            },
        ),
        Event::Added { place, token } => vec![(*place, *token, Change::Added)],
        Event::Removed { place, token } => vec![(*place, *token, Change::Removed)],
        Event::Mutated { place, token } => vec![(*place, *token, Change::Mutated)],
        _ => Vec::new(),
    }
}

/// The name of a transition of a net in process.
fn transition_name(net: &Net, transition: TransitionId) -> Option<String> {
    net.transitions()
        .find(|(id, _)| *id == transition)
        .map(|(_, info)| info.name.to_string())
}

/// A peek into a net in process: every place with its count, the fireable
/// transitions, whether it is closed or declared open, and whether it
/// marks a port, read straight off it.
pub(crate) fn peek_of(net: &Net) -> Peek {
    let fireable = net.fireable();
    Peek::new(
        net.state_counter(),
        net.places()
            .map(|(_, info)| (info.name.to_string(), info.count))
            .collect(),
        net.transitions()
            .filter(|(id, _)| fireable.contains(id))
            .map(|(_, info)| info.name.to_string())
            .collect(),
        (
            net.is_closed(),
            net.is_open(),
            net.places().any(|(_, info)| info.port),
        ),
    )
}

impl LocalViews {
    /// The views from the outermost down to `id`.
    fn chain(&self, id: InnerViewId) -> Vec<InnerViewId> {
        let mut chain = vec![id];
        let mut at = id;
        while let Some(parent) = self.views.get(&at).and_then(|view| view.parent) {
            chain.push(parent);
            at = parent;
        }
        chain.reverse();
        chain
    }

    /// The net a view shows, found from `outer` level by level, where each
    /// token is now; `None` while a body holds a token on the way.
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
                reachable: false,
                outer_fired: 0,
                touched_by: 0,
                touch: None,
                pending: false,
                firing: None,
                kept: true,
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
    pub(crate) fn canvas_net_view(&self, outer: &Net) -> Option<NetView<'_>> {
        self.net_view(outer, self.canvas_view()?)
    }

    /// A view of an open view's net, read from its mirror.
    pub(crate) fn net_view(&self, outer: &Net, id: InnerViewId) -> Option<NetView<'_>> {
        let view = self.views.get(&id)?;
        Some(NetView::of_mirror(
            &view.net,
            view.epoch,
            outer.is_resettable(),
        ))
    }

    /// How a view is: live while its mirror stands, its net reachable or
    /// its token in a body's hands; gone, with why, until its holders let
    /// go.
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

    /// A view's firings: its net's own, and the firings above that touched
    /// it since it opened.
    pub(crate) fn fired(&self, id: InnerViewId) -> Option<(u64, u64)> {
        let view = self.views.get(&id)?;
        Some((view.net.mirror.progress.step_count, view.outer_fired))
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
                    return Some(IN_A_BODY.to_string());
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
                    return Some(IN_A_BODY.to_string());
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
            .ok_or_else(|| IN_A_BODY.to_string())?;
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
        let above = above.ok_or_else(|| IN_A_BODY.to_string())?;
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
                reachable: true,
                outer_fired: 0,
                touched_by: 0,
                touch: None,
                pending: false,
                firing: None,
                kept: false,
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
            for _ in self.shown.drain(at..) {
                holds = holds.saturating_sub(1);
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
            self.claim_pending(None, None);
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
    fn walk(&mut self, outer: &Net, level: Option<InnerViewId>, event: &Event) {
        match event {
            Event::Launched { transition, .. } | Event::Fired { transition, .. } => {
                let name = match level {
                    None => transition_name(outer, *transition),
                    Some(view) => self
                        .views
                        .get(&view)
                        .and_then(|view| view.net.mirror.transition(*transition))
                        .map(|record| record.name.clone()),
                }
                .unwrap_or_default();
                self.serial += 1;
                let firing = Some((name.clone(), self.serial));
                match level {
                    None => self.outer_firing = firing,
                    Some(view) => {
                        if let Some(view) = self.views.get_mut(&view) {
                            view.firing = firing;
                        }
                    }
                }
                self.claim_pending(level, Some(name));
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
                    self.touch(view, event);
                    self.walk(outer, Some(view), event);
                }
            }
            _ => {}
        }
        self.tell_ports(outer, level, event);
        if matches!(
            event,
            Event::Fired { .. } | Event::Distributed { .. } | Event::Failed { .. }
        ) {
            match level {
                None => self.outer_firing = None,
                Some(view) => {
                    if let Some(view) = self.views.get_mut(&view) {
                        view.firing = None;
                    }
                }
            }
        }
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
            let told = match change {
                Change::Added => Event::Added { place, token },
                Change::Removed => Event::Removed { place, token },
                Change::Mutated => Event::Mutated { place, token },
            };
            if let Some(open) = self.views.get_mut(&view) {
                open.net.mirror.events.push(told.clone());
                open.told += 1;
            }
            self.touch(view, &told);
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

    /// Notes a change inside a view's net that is not one of its own
    /// firings: a touch by the firing of the net above under way, or one
    /// the next firing above claims.
    fn touch(&mut self, id: InnerViewId, event: &Event) {
        let place = match event {
            Event::Added { place, .. }
            | Event::Removed { place, .. }
            | Event::Mutated { place, .. } => Some(*place),
            Event::ParamChanged { .. } => None,
            _ => return,
        };
        self.stamp += 1;
        let stamp = self.stamp;
        let firing = match self.views.get(&id).and_then(|view| view.parent) {
            None => self.outer_firing.clone(),
            Some(parent) => self.views.get(&parent).and_then(|view| view.firing.clone()),
        };
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        match firing {
            Some((transition, serial)) => {
                if view.touched_by != serial {
                    view.touched_by = serial;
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

    /// A firing of the net above the views whose parent is `parent` began,
    /// `transition`: the touches no firing was under way for are its, as a
    /// firing reported in one piece writes what it did inside first. With
    /// no transition, the batch is over and they were from outside.
    fn claim_pending(&mut self, parent: Option<InnerViewId>, transition: Option<String>) {
        let serial = self.serial;
        for view in self.views.values_mut() {
            if !view.pending || (transition.is_some() && view.parent != parent) {
                continue;
            }
            view.pending = false;
            let Some(transition) = &transition else {
                continue;
            };
            if view.touched_by != serial {
                view.touched_by = serial;
                view.outer_fired += 1;
            }
            if let Some(touch) = view.touch.as_mut() {
                self.stamp += 1;
                touch.transition = Some(transition.clone());
                touch.stamp = self.stamp;
            }
            self.revision += 1;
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
        let Some(view) = self.views.get_mut(&id) else {
            return false;
        };
        view.reachable = true;
        let epoch = Epoch::Local {
            net: inner.id(),
            topology: inner.topology_counter(),
        };
        let version = version_of(inner, view.told);
        if view.read_at != version || view.epoch != epoch {
            let events = std::mem::take(&mut view.net.mirror.events);
            view.net.mirror = Mirror::from_local(inner, &view.name);
            view.net.mirror.marking_version = version;
            view.net.mirror.events = events;
            view.read_at = version;
            view.epoch = epoch;
            self.revision += 1;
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
    /// found and its mirror read again if it changed; a view whose net is
    /// not found while nothing above it is in flight is gone, and the views
    /// below it with it.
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
            // A body may hold its token, or the token of a net above it.
            let parent = self.views.get(&id).and_then(|view| view.parent);
            let in_flight = match parent {
                None => !outer.in_flight().is_empty(),
                Some(parent) => self
                    .views
                    .get(&parent)
                    .is_none_or(|above| !above.reachable || above.net.mirror.in_flight_count() > 0),
            };
            if !in_flight {
                self.gone(id, GONE);
            }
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
    use petritype::{NetBuilder, TakeEdge};

    /// A desk holding a net with `Todo` 1 and 2, its port, and `Ship`
    /// moving it to `Shipped`, both nested places. The office declares
    /// itself open, so that the program reaches into it from outside.
    fn office() -> (Net, PlaceId, PlaceId) {
        let mut inner = NetBuilder::new();
        let todo = inner.place::<u32>("Todo");
        inner.port(todo);
        inner.seed(todo, [1, 2]);
        let inner = inner.build().expect("the inner net builds");
        let mut b = NetBuilder::new();
        b.open();
        let desk = b.place_nested::<Net>("Desk");
        let shipped = b.place_nested::<Net>("Shipped");
        b.seed(desk, [inner]);
        b.transition("Ship", (TakeEdge(desk),), (shipped,), |net: Net| (net,));
        (b.build().expect("the net builds"), desk.id(), shipped.id())
    }

    fn front(net: &Net, place: PlaceId) -> TokenId {
        net.tokens(place).next().expect("a token").0
    }

    #[test]
    fn a_view_follows_its_net_as_its_token_moves_and_waits_while_a_body_holds_it() {
        let (mut net, desk, shipped) = office();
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

        // Launched: the token is in a body's hands, and the view stands.
        let ship = net.transitions().next().expect("Ship").0;
        let firing = net.launch(ship).expect("Ship launches");
        views.follow(&net);
        assert_eq!(views.status(id), Some(InnerStatus::Live));
        assert!(views.resolve(&net, id).is_none(), "out of reach");
        assert!(views.net_view(&net, id).is_some(), "its mirror stands");
        // Landed under a new id, in another place: found again.
        net.distribute(firing.run()).expect("Ship lands");
        let events: Vec<Event> = net.drain_events().collect();
        views.route(&net, &events);
        views.follow(&net);
        assert_eq!(views.status(id), Some(InnerStatus::Live));
        assert!(views.resolve(&net, id).is_some());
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

    #[test]
    fn an_inner_event_is_routed_to_its_view_and_a_change_from_outside_touches_it() {
        let (mut net, desk, _) = office();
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
        level.transition("Go Up", (TakeEdge(hall),), (stairs,), |n: u32| (n,));
        let level = level.build().expect("a level");
        let mut b = NetBuilder::new();
        let door = b.place::<u32>("Door");
        let level_1 = b.subnet_place("Level 1", level);
        let hall = b.port_of::<u32>(level_1, "Hall");
        b.seed(door, [7]);
        b.transition("Enter", (TakeEdge(door),), (hall,), |n: u32| (n,));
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
        let mut views = LocalViews::default();
        let id = views.open_subnet(&net, None, level).expect("opens");
        let before = views
            .net_view(&net, id)
            .map(|view| view.version())
            .expect("a view");
        views.new_frame();
        // `Enter` puts the hero into the hall, told by the world alone.
        net.step().expect("Enter fires");
        let events: Vec<Event> = net.drain_events().collect();
        assert!(matches!(&events[..], [Event::Fired { produced, .. }] if produced[0].0 == hall));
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
        net.step_deep().expect("Go Up fires");
        let events: Vec<Event> = net.drain_events().collect();
        assert!(matches!(&events[..], [Event::Subnet { place, .. }] if *place == level));
        views.route(&net, &events);
        views.follow(&net);
        assert!(matches!(views.events(id), [Event::Fired { .. }]));
        let view = views.net_view(&net, id).expect("a view");
        assert_eq!(view.count(inner_hall), 0);
        assert_eq!(
            view.subnet(PlaceId::new(1)).map(|floor| floor.count),
            Some(1)
        );
    }
}
