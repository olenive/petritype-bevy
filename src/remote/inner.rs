//! Inner views: inner nets the connection follows beside the loaded one
//! (DESIGN §3.5).
//!
//! An inner view is opened for a token that holds nets, on the first of
//! them ([`RemoteNet::open_inner`]) or any other
//! ([`RemoteNet::open_inner_net`]), a token of the loaded net or of an inner
//! view's net: the views form a tree, a child holding its parent open and
//! closing with it, at any depth. Its state is read once with
//! `get_state {nested_id}` and kept from then on by the `nested`
//! notifications of that net, applied to a mirror of its own by the version
//! rule, its own `marking_version` driving it; every read made of it names
//! it by its nested id, which survives the token's moves. Any number may be
//! open at once, one per inner net: a second open of the same net holds the
//! view already open, and it closes when the last hold is released
//! ([`RemoteNet::close_inner`]). The canvas holds every level it descended
//! through ([`RemoteNet::descend`]), the side panel one for the token it
//! follows, and each inner window one.
//!
//! A view closes by itself when its net is gone: an answer `unknown_net` to
//! a read of it, an outer `reloaded` (a reset or a load), a `removed` of
//! the token holding it in the net above, or its parent's going. A token
//! taken by a firing of the net above that is not seen to come back by the
//! landing is asked after with a
//! `get_state {nested_id, token_limit: 0}`, whose `unknown_net` closes the
//! view too. Its status then says why
//! ([`InnerStatus::Gone`](InnerStatus::Gone)) until its holders let go.
//!
//! The runner tells what a firing does inside the tokens it holds between
//! that firing's `launched` and its landing (protocol §12.4): an inner
//! `added`, `removed`, `mutated` or `param_changed` read in between is the
//! firing of the net above touching the inner net, and each view keeps the
//! last such touch ([`OuterTouch`]) and how many firings above touched it
//! since it opened.
//!
//! A peek ([`RemoteNet::peek`]) is lighter than a view: the counts of an
//! inner net's places and its fireable transitions, read with one
//! `get_state {nested_id, token_limit: 0}`, again only when a `nested` of
//! that net has moved its version past the answer's.

use bevy::prelude::*;
use petritype::{PlaceId, TokenId};
use petritype_layout::PlaceKind;
use serde_json::{Value, json};

use super::busy::{self, Owed};
use super::mirror;
use super::wire::{self, Notification};
use super::{Address, Followed, Mirror, PathStep, Pending, Phase, RemoteNet, Scope, path_text};
use crate::reader::{NetView, SubnetActivity};

/// Why a transport that cannot name an inner net
/// ([`Transport::addresses_inner_nets`](super::Transport::addresses_inner_nets))
/// refuses every inner view. Every transport of this crate can since slice
/// 12; the capability stays for one that cannot.
pub(crate) const CANNOT_NAME_INNER_NETS: &str =
    "descend needs a connection that can name an inner net";
/// Why the canvas does not descend while the level it asked for is not in.
pub(crate) const WAITING: &str = "descend waits for the inner net";
/// What a view whose net went says.
pub(crate) const GONE: &str = "inner net gone";
/// The same, before a reason.
pub(crate) const GONE_BECAUSE: &str = "inner net gone:";

/// One inner view of a [`RemoteNet`]: an inner net the connection follows
/// beside the loaded one, opened for a token that holds it (DESIGN §3.5).
/// Ids are never reused within a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InnerViewId(u64);

impl InnerViewId {
    /// The id numbered `n`: what a source of inner views hands out, in
    /// the order it opens them.
    pub(crate) fn new(n: u64) -> Self {
        Self(n)
    }
}

/// How an inner view is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InnerStatus {
    /// Opened, and its state not yet in.
    Opening,
    /// Its mirror holds the inner net's state and follows its events.
    Live,
    /// Its net is gone, for the reason given (`inner net gone: reset`):
    /// the presentations showing it say so and fall back.
    Gone(String),
}

/// What an outer firing last did inside an inner view's net: the inner
/// places it touched with an `added`, `removed` or `mutated`, and the
/// firing's transition (DESIGN §3.5).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OuterTouch {
    /// The outer transition whose firing it was, or `None` for a change
    /// made from outside any firing (an `inject`).
    pub transition: Option<String>,
    /// The inner places touched, in the order they were.
    pub places: Vec<PlaceId>,
    /// Moves with every change the touch is made of, so that a
    /// presentation can tell a new one.
    pub stamp: u64,
}

impl OuterTouch {
    /// A touch by `transition`, of no place yet, stamped `stamp`.
    pub(crate) fn new(transition: Option<String>, stamp: u64) -> Self {
        Self {
            transition,
            places: Vec::new(),
            stamp,
        }
    }
}

/// A look inside an inner net without opening a view of it: its places'
/// counts, its fireable transitions and whether it is closed, from one
/// `get_state {nested_id, token_limit: 0}`, or read straight off a net in
/// process (DESIGN §6, §3.17).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Peek {
    /// The inner net's version the answer reflects.
    pub marking_version: u64,
    /// Every place, in topology order, with how many tokens it holds.
    pub places: Vec<(String, usize)>,
    /// The transitions that could fire, in topology order.
    pub fireable: Vec<String>,
    /// Whether the net is closed, so that from outside it tokens land only
    /// at its ports, as [`NetView::is_closed`](crate::NetView::is_closed)
    /// says of a net shown.
    pub closed: bool,
    /// Whether its definition declares it open, as
    /// [`NetView::is_open`](crate::NetView::is_open) says of a net shown.
    pub open: bool,
    /// Whether it marks one of its own places a port, for the inspector to
    /// say of a closed net that marks none that nothing from outside can
    /// be put into it.
    pub(crate) marks_port: bool,
}

impl Peek {
    /// A peek of a net read whole, `closed` and `open` as
    /// [`NetView::is_closed`](crate::NetView::is_closed) and
    /// [`NetView::is_open`](crate::NetView::is_open) would say them, and
    /// whether it marks a port.
    pub(crate) fn new(
        marking_version: u64,
        places: Vec<(String, usize)>,
        fireable: Vec<String>,
        (closed, open, marks_port): (bool, bool, bool),
    ) -> Self {
        Self {
            marking_version,
            places,
            fireable,
            closed,
            open,
            marks_port,
        }
    }
}

/// What is known of one peek.
#[derive(Debug, Default)]
pub(crate) struct PeekEntry {
    /// The last answer.
    answer: Option<Peek>,
    /// The highest version of the inner net a `nested` has said.
    seen: u64,
    /// Whether a request is in the air: one at most.
    asking: bool,
    /// Whether the inner net was answered `unknown_net`.
    gone: bool,
    /// A busy net refused the last ask: when it may be asked again while
    /// the net is still busy.
    pub(super) owed: Option<Owed>,
}

/// One inner view.
#[derive(Debug)]
pub(crate) struct Inner {
    /// Where the inner net is.
    pub(crate) address: Address,
    /// Its mirror and what has been asked of it.
    pub(crate) net: Followed,
    /// Whether its state is in.
    pub(crate) live: bool,
    /// How many presentations, and child views, hold it open.
    holds: usize,
    /// Whole states installed, for a presentation's epoch.
    pub(crate) sync: u64,
    /// The view whose net holds this one's in a token, which this view
    /// holds open; `None` for a net a token of the loaded net holds.
    pub(crate) parent: Option<InnerViewId>,
    /// The token holding it was taken by a firing of the net above: asked
    /// after at the landing unless it came back.
    orphaned: bool,
    /// Firings of the net above that touched it since it opened.
    outer_fired: u64,
    /// The serial of the firing above that last touched it.
    touched_by: u64,
    /// The last touch from above.
    touch: Option<OuterTouch>,
    /// The last touch came with no firing above under way, and is put down
    /// to the next one if it comes before the next answer: a runtime that
    /// reports a firing in one piece writes what its body did inside first.
    pending: bool,
    /// This net's own firing under way, from its `launched` to its
    /// landing, with its serial: what a change inside a child view's net in
    /// between is put down to.
    firing: Option<(String, u64)>,
    /// Shown from the history rather than live (DESIGN §3.14): its mirror is
    /// the kept shape, nothing is asked of it, and no line reaches it.
    pub(crate) kept: bool,
}

impl RemoteNet {
    /// Why [`open_inner`](RemoteNet::open_inner) for `token`, in `place`
    /// of the loaded net, would fail, or `None` if it would open (or hold)
    /// a view.
    pub fn inner_blocker(&self, place: PlaceId, token: TokenId) -> Option<String> {
        self.inner_net_blocker(None, place, token, 0)
    }

    /// Why [`open_inner_net`](RemoteNet::open_inner_net) would fail for
    /// the net numbered `net` (in the token's own order, from 0) of
    /// `token`, in `place` of the loaded net (`within` `None`) or of an
    /// inner view's net, or `None` if it would open (or hold) a view.
    pub fn inner_net_blocker(
        &self,
        within: Option<InnerViewId>,
        place: PlaceId,
        token: TokenId,
        net: usize,
    ) -> Option<String> {
        if !self.transport.addresses_inner_nets() {
            return Some(CANNOT_NAME_INNER_NETS.to_string());
        }
        let scope = within.map_or(Scope::Outer, Scope::Inner);
        if self.phase != Phase::Live {
            return Some("descend waits for the connection to be live".to_string());
        }
        if within.is_some_and(|id| self.is_kept(id)) {
            return Some(crate::local_views::FROM_HISTORY.to_string());
        }
        if !self.holds_state(scope) {
            return Some(match within.and_then(|id| self.inner_status(id)) {
                Some(InnerStatus::Gone(reason)) => reason,
                Some(_) => WAITING.to_string(),
                None => GONE.to_string(),
            });
        }
        let mirror = &self.followed(scope)?.mirror;
        let nets = mirror.inner_nets(place, token);
        match nets.and_then(|nets| nets.get(net)) {
            Some(found) if !found.nested_id.is_empty() => None,
            Some(_) => Some("this token's net has no nested id".to_string()),
            None => Some(match nets {
                Some(nets) => holds_not(nets.len(), net),
                None if self.nets_unknown(scope, place, token) => {
                    "this token's nets are not known yet".to_string()
                }
                None => "this token holds no nets".to_string(),
            }),
        }
    }

    /// Whether `token` sits in a nested place of one net and its nets have
    /// not been read yet.
    fn nets_unknown(&self, scope: Scope, place: PlaceId, token: TokenId) -> bool {
        let Some(net) = self.followed(scope) else {
            return false;
        };
        let mirror = &net.mirror;
        mirror.place(place).is_some_and(|p| p.nested)
            && mirror.label(place, token).is_some()
            && mirror.inner_nets(place, token).is_none()
            && (mirror.landed_nested.contains(&token) || net.fetching.contains(&token))
    }

    /// Opens an inner view of the first net `token`, in `place` of the
    /// loaded net, holds, and returns it; or holds the view of that net
    /// already open. A new view asks for the net's state with `get_state
    /// {nested_id}` and is [`Opening`](InnerStatus::Opening) until it
    /// arrives. Release it with [`close_inner`](RemoteNet::close_inner).
    ///
    /// # Errors
    ///
    /// Why not, as [`inner_blocker`](RemoteNet::inner_blocker) says: a
    /// transport that cannot name an inner net (`descend needs a connection
    /// that can name an inner net`), a connection not live, a token that
    /// holds no nets or whose nets are not known yet.
    pub fn open_inner(&mut self, place: PlaceId, token: TokenId) -> Result<InnerViewId, String> {
        self.open_inner_net(None, place, token, 0)
    }

    /// Opens an inner view of the net numbered `net` (in the token's own
    /// order, from 0) of `token`, in `place` of the loaded net (`within`
    /// `None`) or of the net of the inner view `within`: a view one level
    /// below that one, at any depth (DESIGN §3.5). The views form a tree: a
    /// child view holds its parent open, so that its token's comings and
    /// goings in the parent's net are followed, and closes with it when the
    /// parent's net is gone. Release it with
    /// [`close_inner`](RemoteNet::close_inner).
    ///
    /// # Errors
    ///
    /// Why not, as [`inner_net_blocker`](RemoteNet::inner_net_blocker)
    /// says.
    pub fn open_inner_net(
        &mut self,
        within: Option<InnerViewId>,
        place: PlaceId,
        token: TokenId,
        net: usize,
    ) -> Result<InnerViewId, String> {
        if let Some(reason) = self.inner_net_blocker(within, place, token, net) {
            return Err(reason);
        }
        let scope = within.map_or(Scope::Outer, Scope::Inner);
        let found = self
            .followed(scope)
            .and_then(|followed| followed.mirror.inner_nets(place, token))
            .and_then(|nets| nets.get(net))
            .cloned()
            .ok_or_else(|| "this token holds no nets".to_string())?;
        Ok(self.open_found(within, found))
    }

    /// Why [`open_subnet`](RemoteNet::open_subnet) would fail for the
    /// subnet place `place` of the loaded net (`within` `None`) or of an
    /// inner view's net, or `None` if it would open (or hold) a view of its
    /// subnet (DESIGN §3.12). The view is addressed by the nested id in
    /// the place's `subnet` entry, which the mirror keeps beside the place
    /// as a token's nets are kept beside the token.
    pub fn subnet_blocker(&self, within: Option<InnerViewId>, place: PlaceId) -> Option<String> {
        if !self.transport.addresses_inner_nets() {
            return Some(CANNOT_NAME_INNER_NETS.to_string());
        }
        let scope = within.map_or(Scope::Outer, Scope::Inner);
        if self.phase != Phase::Live {
            return Some("descend waits for the connection to be live".to_string());
        }
        if within.is_some_and(|id| self.is_kept(id)) {
            return Some(crate::local_views::FROM_HISTORY.to_string());
        }
        if !self.holds_state(scope) {
            return Some(match within.and_then(|id| self.inner_status(id)) {
                Some(InnerStatus::Gone(reason)) => reason,
                Some(_) => WAITING.to_string(),
                None => GONE.to_string(),
            });
        }
        let subnet = self
            .followed(scope)?
            .mirror
            .place(place)
            .and_then(|record| record.subnet.as_ref());
        match subnet {
            Some(found) if !found.nested_id.is_empty() => None,
            Some(_) => Some("this place's subnet has no nested id".to_string()),
            None => Some(crate::local_views::NO_SUBNET.to_string()),
        }
    }

    /// Opens an inner view of the subnet of the subnet place `place`, a
    /// place of the loaded net (`within` `None`) or of the net of the inner
    /// view `within`, holds and returns it, or holds the view of that
    /// subnet already open: a view like any other inner view, read with
    /// `get_state {nested_id}` and kept from the `nested` notifications of
    /// that subnet (DESIGN §3.12). A subnet lives as long as the net around
    /// it, so its view closes only on a reset or a reload.
    ///
    /// # Errors
    ///
    /// Why not, as [`subnet_blocker`](RemoteNet::subnet_blocker) says.
    pub fn open_subnet(
        &mut self,
        within: Option<InnerViewId>,
        place: PlaceId,
    ) -> Result<InnerViewId, String> {
        if let Some(reason) = self.subnet_blocker(within, place) {
            return Err(reason);
        }
        let scope = within.map_or(Scope::Outer, Scope::Inner);
        let found = self
            .followed(scope)
            .and_then(|followed| followed.mirror.place(place))
            .and_then(|record| record.subnet.clone())
            .ok_or_else(|| crate::local_views::NO_SUBNET.to_string())?;
        Ok(self.open_found(within, found))
    }

    /// Holds the view of the inner net `found` names, if one is open, or
    /// opens one and asks for its state; a new child view holds its parent.
    fn open_found(&mut self, within: Option<InnerViewId>, found: wire::NetRef) -> InnerViewId {
        if let Some(id) = self.view_of(&found.nested_id)
            && let Some(view) = self.inner.get_mut(&id)
        {
            view.holds += 1;
            return id;
        }
        let id = InnerViewId(self.next_view);
        self.next_view += 1;
        info!(
            "opening an inner view of {} ({})",
            path_text(&found.path),
            found.nested_id
        );
        // A child holds its parent: the parent's mirror is where its token
        // is followed.
        if let Some(parent) = within.and_then(|parent| self.inner.get_mut(&parent)) {
            parent.holds += 1;
        }
        self.inner.insert(
            id,
            Inner {
                address: Address {
                    nested_id: found.nested_id,
                    path: found.path,
                    name: found.name,
                },
                net: Followed::default(),
                live: false,
                holds: 1,
                sync: 0,
                parent: within,
                orphaned: false,
                outer_fired: 0,
                touched_by: 0,
                touch: None,
                pending: false,
                firing: None,
                kept: false,
            },
        );
        self.revision += 1;
        self.fetch_state(Scope::Inner(id));
        id
    }

    /// Shows a view this connection opened on the canvas, one level down,
    /// once its state is in: a view of a net as the history kept it
    /// ([`open_kept`](RemoteNet::open_kept)), whose state is in at once.
    pub(crate) fn show_opened(&mut self, id: InnerViewId) {
        self.descend_to(Ok(id));
    }

    /// Opens and holds a view of the inner net `address` names as the
    /// history kept it, `mirror` its kept shape (DESIGN §3.14): a view below
    /// `within` (the loaded net for `None`), which it holds, its state in at
    /// once, that asks nothing of the net process and takes no line. Whether
    /// the net lives or not makes no difference to it. What the canvas and a
    /// pane opened from the history hold.
    pub(crate) fn open_kept(
        &mut self,
        within: Option<InnerViewId>,
        address: Address,
        mirror: Mirror,
    ) -> InnerViewId {
        let id = InnerViewId(self.next_view);
        self.next_view += 1;
        if let Some(parent) = within.and_then(|parent| self.inner.get_mut(&parent)) {
            parent.holds += 1;
        }
        let net = Followed {
            mirror,
            ..Followed::default()
        };
        self.inner.insert(
            id,
            Inner {
                address,
                net,
                live: true,
                holds: 1,
                sync: 1,
                parent: within,
                orphaned: false,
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

    /// Shows on the canvas a live view of the inner net `nested_id`, called
    /// `name`, wherever it is, read with `get_state {nested_id}` and held by
    /// no view above it: where a net the canvas showed from the history is
    /// shown live when the history goes off, from the loaded net (DESIGN
    /// §3.14). Its path is the one its state gives. One gone meanwhile is
    /// answered `unknown_net`, which takes the canvas back up and says so.
    pub(crate) fn descend_by_id(&mut self, nested_id: &str, name: &str) -> bool {
        let id = self.open_by_id(nested_id, name);
        self.descend_to(Ok(id))
    }

    /// Opens and holds a live view of the inner net `nested_id`, called
    /// `name`, wherever it is, read with `get_state {nested_id}` and held by
    /// no view above it, or holds the one open: what a pane that showed the
    /// net from the history comes to when the history goes off (DESIGN
    /// §3.14). One gone meanwhile is answered `unknown_net`, and the view
    /// says so.
    pub(crate) fn open_by_id(&mut self, nested_id: &str, name: &str) -> InnerViewId {
        let found = wire::NetRef {
            name: name.to_string(),
            nested_id: nested_id.to_string(),
            path: Vec::new(),
            template: None,
            count: 0,
        };
        self.open_found(None, found)
    }

    /// Whether an inner view shows its net from the history rather than
    /// live.
    pub(crate) fn is_kept(&self, id: InnerViewId) -> bool {
        self.inner.get(&id).is_some_and(|view| view.kept)
    }

    /// Whether some mirror the connection follows live knows a token that
    /// holds the inner net `nested_id`: the loaded net's or a live view's.
    pub(crate) fn knows_holder(&self, nested_id: &str) -> bool {
        self.outer.mirror.holder(nested_id).is_some()
            || self
                .inner
                .values()
                .filter(|view| view.live && !view.kept)
                .any(|view| view.net.mirror.holder(nested_id).is_some())
    }

    /// Whether an inner view's net lives now, as far as the connection can
    /// tell: a live view's does; one shown from the history does while a
    /// mirror the connection follows live knows a token that holds it
    /// ([`knows_holder`](RemoteNet::knows_holder)), and a subnet's while
    /// the net around it does.
    pub(crate) fn kept_lives(&self, id: InnerViewId) -> bool {
        let Some(view) = self.inner.get(&id) else {
            return false;
        };
        if !view.kept {
            return true;
        }
        match view.address.path.last() {
            Some(PathStep::Subnet { .. }) => {
                view.parent.is_none_or(|parent| self.kept_lives(parent))
            }
            _ => self.knows_holder(&view.address.nested_id),
        }
    }

    /// The inner views the canvas descended through, outermost first, the
    /// one it shows or waits for last.
    pub(crate) fn shown_levels(&self) -> &[InnerViewId] {
        &self.shown
    }

    /// Releases one hold of an inner view. The view closes with the last,
    /// releasing its parent's in turn, and answers asked of it are
    /// discarded when they come. A view whose net is gone is forgotten with
    /// its last hold. A view closing while the connection projects its net
    /// (the canvas ascended from it) takes the projection with it: the far
    /// end is told to drop the filter, by the net's nested id (DESIGN §3.6).
    pub fn close_inner(&mut self, id: InnerViewId) {
        if let Some(view) = self.inner.get_mut(&id) {
            view.holds = view.holds.saturating_sub(1);
            if view.holds == 0 {
                debug!(
                    "closing the inner view of {}",
                    path_text(&view.address.path)
                );
                let parent = view.parent;
                self.inner.remove(&id);
                self.revision += 1;
                if let Some(projection) = self
                    .projection
                    .take_if(|projection| projection.scope == Scope::Inner(id))
                {
                    self.drop_filter(&projection);
                }
                if let Some(parent) = parent {
                    self.close_inner(parent);
                }
            }
        } else if let Some((_, holds)) = self.gone.get_mut(&id) {
            *holds = holds.saturating_sub(1);
            if *holds == 0 {
                self.gone.remove(&id);
            }
        }
    }

    /// Every inner view open, and every one whose net is gone that a
    /// presentation still holds, in the order they were opened.
    pub fn inner_views(&self) -> Vec<InnerViewId> {
        let mut views: Vec<InnerViewId> =
            self.inner.keys().chain(self.gone.keys()).copied().collect();
        views.sort();
        views
    }

    /// How an inner view is, or `None` for one closed and forgotten.
    pub fn inner_status(&self, id: InnerViewId) -> Option<InnerStatus> {
        match self.inner.get(&id) {
            Some(view) if view.live => Some(InnerStatus::Live),
            Some(_) => Some(InnerStatus::Opening),
            None => self
                .gone
                .get(&id)
                .map(|(reason, _)| InnerStatus::Gone(reason.clone())),
        }
    }

    /// Where an open inner view's net is.
    pub fn inner_address(&self, id: InnerViewId) -> Option<&Address> {
        self.inner.get(&id).map(|view| &view.address)
    }

    /// The view one level above an open inner view, whose net's token
    /// holds its net; `None` for a net a token of the loaded net holds.
    pub fn inner_parent(&self, id: InnerViewId) -> Option<InnerViewId> {
        self.inner.get(&id).and_then(|view| view.parent)
    }

    /// The net that holds the net of the open inner view `id`, as far as
    /// the views say: `Some(Some(parent))` for the net of the view above,
    /// `Some(None)` for the loaded net, and `None` when the views cannot
    /// say, because its path does not run one step on from the path of the
    /// view above (from the loaded net, for a view with none above it), as
    /// for a view opened by its nested id alone below the first level.
    pub(crate) fn inner_holder(&self, id: InnerViewId) -> Option<Option<InnerViewId>> {
        let view = self.inner.get(&id)?;
        let above: &[PathStep] = match view.parent {
            None => &[],
            Some(parent) => &self.inner.get(&parent)?.address.path,
        };
        let path = &view.address.path;
        (path.len() == above.len() + 1 && path.starts_with(above)).then_some(view.parent)
    }

    /// What the breadcrumb calls the level of the open inner view `id`: the
    /// last step of its path, `Depot/#17/cabin`, or a subnet's place's
    /// name; `None` while its path is unknown.
    pub(crate) fn inner_level_name(&self, id: InnerViewId) -> Option<String> {
        self.inner
            .get(&id)?
            .address
            .path
            .last()
            .map(ToString::to_string)
    }

    /// The inner view the canvas shows, after
    /// [`descend`](RemoteNet::descend): the deepest level asked, set as
    /// soon as the descend is.
    pub fn shown_inner(&self) -> Option<InnerViewId> {
        self.shown.last().copied()
    }

    /// Where an inner view is, for a status line or a window's title: the
    /// loaded net's name, then each step of the inner net's path, `transit >
    /// Depot/#17/cabin > Door/#3/luggage`, a subnet's by its place's name
    /// (`world > Level 3`). Text built from the steps, for display only.
    pub fn inner_breadcrumb(&self, id: InnerViewId) -> Option<String> {
        let address = self.inner_address(id)?;
        let outer = self.outer.mirror.net_name.as_deref().unwrap_or_default();
        Some(crumb(outer, &address.path, &address.name))
    }

    /// An inner view's firings, `(inner, outer)`: its own net's firings
    /// (its runner's count, kept on from its events), and the firings of the
    /// net above that touched it since the view opened.
    pub fn inner_fired(&self, id: InnerViewId) -> Option<(u64, u64)> {
        let view = self.inner.get(&id)?;
        Some((view.net.mirror.progress.step_count, view.outer_fired))
    }

    /// The last touch of an inner view's net by a firing of the net above.
    pub fn outer_touch(&self, id: InnerViewId) -> Option<&OuterTouch> {
        self.inner.get(&id).and_then(|view| view.touch.as_ref())
    }

    /// A view of an inner view's net, once its state is in, for a
    /// presentation to read as it reads the canvas's.
    pub fn inner_net_view(&self, id: InnerViewId) -> Option<NetView<'_>> {
        let view = self.inner.get(&id).filter(|view| view.live)?;
        Some(NetView::of_inner(self, &view.net, view.sync))
    }

    /// Asks for a token of an inner view's net's full value with
    /// `get_token {nested_id}`, as [`fetch_token`](RemoteNet::fetch_token)
    /// does for the net shown; [`NetView`]'s token value reads it.
    pub fn fetch_inner_token(&mut self, id: InnerViewId, token: TokenId) {
        self.fetch_token_in(Scope::Inner(id), token);
    }

    /// The inner view of the net with this nested id, if one is open.
    pub(crate) fn view_of(&self, nested_id: &str) -> Option<InnerViewId> {
        self.inner
            .iter()
            .find(|(_, view)| view.address.nested_id == nested_id && !view.kept)
            .map(|(&id, _)| id)
    }

    /// The events an inner view's net applied in this frame, for a
    /// presentation that draws it: read, never drained, since several may
    /// draw one net; forgotten at the start of the next frame unless the
    /// canvas reads them.
    pub(crate) fn inner_events(&self, id: InnerViewId) -> &[petritype::Event] {
        self.inner
            .get(&id)
            .map_or(&[][..], |view| &view.net.mirror.events)
    }

    /// The tokens of an inner view's net whose counts changed in this frame
    /// with no event of their own.
    pub(crate) fn inner_touched(&self, id: InnerViewId) -> &[TokenId] {
        self.inner
            .get(&id)
            .map_or(&[][..], |view| &view.net.mirror.touched)
    }

    /// An inner view's net is gone: the view closes, and with it every view
    /// below it, whose nets went with it; the canvas goes back up past it
    /// if it showed it (saying why), and the holders find it
    /// [`Gone`](InnerStatus::Gone).
    pub(crate) fn inner_gone(&mut self, id: InnerViewId, reason: String) {
        let children: Vec<InnerViewId> = self
            .inner
            .iter()
            .filter(|(_, view)| view.parent == Some(id))
            .map(|(&child, _)| child)
            .collect();
        for child in children {
            self.inner_gone(child, reason.clone());
        }
        let before = self.canvas_net();
        let Some(view) = self.inner.remove(&id) else {
            return;
        };
        info!(
            "the inner view of {} closed: {reason}",
            path_text(&view.address.path)
        );
        let mut holds = view.holds;
        if let Some(at) = self.shown.iter().position(|shown| *shown == id) {
            // The canvas held this level, and the ones below it went first.
            for _ in self.shown.drain(at..) {
                holds = holds.saturating_sub(1);
            }
            self.notice = Some(reason.clone());
        }
        // Its net is gone, and the far end's filter with it.
        if self
            .projection
            .as_ref()
            .is_some_and(|projection| projection.scope == Scope::Inner(id))
        {
            self.projection = None;
        }
        // Its hold on the view above goes with it.
        if let Some(parent) = view.parent {
            self.close_inner(parent);
        }
        if self.canvas_net() != before {
            self.bump_canvas();
        }
        if holds > 0 {
            self.gone.insert(id, (reason, holds));
        }
        self.revision += 1;
    }

    /// Every inner net is gone: a reload of the loaded net (protocol
    /// §12.6). Every view closes, and every peek is forgotten.
    pub(crate) fn inner_nets_gone(&mut self, reason: String) {
        let views: Vec<InnerViewId> = self.inner.keys().copied().collect();
        for id in views {
            self.inner_gone(id, reason.clone());
        }
        if !self.peeks.is_empty() {
            self.peeks.clear();
            self.revision += 1;
        }
    }

    /// `get_state` of an inner view answered: if it is the most recent
    /// one, it replaces the view's mirror wholesale, and the canvas, if it
    /// shows it, is rebuilt from it; then what came for its net while it was
    /// read is applied (`held`), as for the loaded net. A busy net's refusal
    /// keeps the view as it was, drops what came meanwhile and asks again
    /// later. Any other error closes the view:
    /// `unknown_net` says its net is gone (the token holding it was
    /// consumed, or the outer net reloaded, protocol §12.6), any other that
    /// it cannot be read.
    pub(crate) fn on_inner_state(
        &mut self,
        id: InnerViewId,
        request: &str,
        outcome: Result<Value, wire::ErrorBody>,
    ) {
        let Some(view) = self.inner.get_mut(&id) else {
            debug!("discarded the state of an inner view that has closed");
            return;
        };
        if view.net.awaiting_state.as_deref() != Some(request) {
            debug!("discarded the answer to an earlier get_state of an inner net");
            return;
        }
        view.net.awaiting_state = None;
        let held = std::mem::take(&mut view.net.held);
        let result = match outcome {
            Ok(result) => result,
            // A busy net: the view stays as it was, and its state is asked
            // again.
            Err(error) if super::says_busy(&error) => {
                return self.owe_state(super::Scope::Inner(id));
            }
            Err(error) if error.code == "unknown_net" => {
                return self.inner_gone(id, GONE.to_string());
            }
            Err(error) => {
                return self.inner_gone(id, format!("could not read the inner net: {error}"));
            }
        };
        let mirror = wire::decode::<wire::State>("get_state", result).and_then(Mirror::from_state);
        let mirror = match mirror {
            Ok(mirror) => mirror,
            Err(error) => return self.inner_gone(id, error),
        };
        let before = self.canvas_net();
        let Some(view) = self.inner.get_mut(&id) else {
            return;
        };
        if let Some(path) = &mirror.path {
            view.address.path.clone_from(path);
        }
        if mirror.generation != view.net.mirror.generation {
            view.net.forget_values();
            view.net.forget_answers();
        }
        view.net.install(mirror);
        view.live = true;
        view.sync += 1;
        let version = view.net.mirror.marking_version;
        self.revision += 1;
        // The canvas reads it now, or reads it afresh.
        if self.canvas_net() == Some(id) || self.canvas_net() != before {
            self.bump_canvas();
        }
        // What came for its net while it was read.
        self.replay_held(super::Scope::Inner(id), held, version);
    }

    /// A `nested` notification (protocol §12.4), one wrapper whatever the
    /// depth, naming the innermost net by its nested id. It moves the count
    /// of the token holding that net, in the loaded net or in an inner
    /// view's (a level further down); it says a peek of that net is out of
    /// date; and if a view of that net is open, at any depth, it is
    /// unwrapped and applied to the view's mirror as if it were top-level,
    /// its version the inner net's, its path the view's address. A change
    /// of the inner net between a firing of the net above and its landing
    /// is that firing touching it.
    ///
    /// For the subnet of a subnet place (DESIGN §3.12) it also reaches the
    /// net around the subnet, whichever view or the loaded net that is: a
    /// change of a port goes into that net's mirror too, at the version the
    /// event gives for it, and the box flashes, there and in every net
    /// further up the path.
    pub(crate) fn on_nested(&mut self, path: Vec<PathStep>, nested_id: &str, event: Notification) {
        self.record_nested(&path, nested_id, &event);
        self.touch_holder(Scope::Outer, nested_id, &event);
        let views: Vec<InnerViewId> = self
            .inner
            .iter()
            .filter(|(_, view)| !view.kept)
            .map(|(&id, _)| id)
            .collect();
        for id in views {
            self.touch_holder(Scope::Inner(id), nested_id, &event);
        }
        self.note_peek(nested_id, &event);
        self.note_ancestors(&path, &event);
        // Told the net around a subnet after the subnet's own view, which
        // knows a token a failure put back in a port.
        let outward = self
            .subnet_parent(nested_id)
            .is_some()
            .then(|| event.clone());
        if let Some(id) = self.view_of(nested_id) {
            if let Some(view) = self.inner.get_mut(&id)
                && !path.is_empty()
                && view.address.path != path
            {
                view.address.path = path;
                self.revision += 1;
            }
            self.note_outer_touch(id, &event);
            self.on_inner_event(id, event);
        }
        if let Some(event) = outward {
            self.tell_outer(nested_id, &event);
        }
    }

    /// The net that holds the subnet place whose subnet is `nested_id`, if
    /// the connection follows it, and that place: the loaded net, or an
    /// inner view's net.
    pub(crate) fn subnet_parent(&self, nested_id: &str) -> Option<(Scope, PlaceId)> {
        if let Some(place) = self.outer.mirror.subnet_place_of(nested_id) {
            return Some((Scope::Outer, place));
        }
        self.inner
            .iter()
            .filter(|(_, view)| !view.kept)
            .find_map(|(&id, view)| {
                view.net
                    .mirror
                    .subnet_place_of(nested_id)
                    .map(|place| (Scope::Inner(id), place))
            })
    }

    /// An event of the subnet `nested_id`, told by the subnet, reaching the
    /// net around it (protocol §12.7): a change of one of the subnet's
    /// ports, named by its own name, is applied to the place that net has
    /// for the port, at the version the event gives for that net
    /// (`outer_marking_version`), and the event is the box's activity: a
    /// flash for a firing, the ports it took from and put into lit. A
    /// `reloaded` of the subnet, which replaced it wholesale, reads that net
    /// again.
    fn tell_outer(&mut self, nested_id: &str, event: &Notification) {
        let Some((scope, subnet)) = self.subnet_parent(nested_id) else {
            return;
        };
        if matches!(event, Notification::Reloaded { .. }) {
            if self.holds_state(scope) {
                self.resync(scope);
            }
            return;
        }
        if event.state_version().is_none() {
            return;
        }
        let Some(net) = self.followed(scope) else {
            return;
        };
        let mirror = &net.mirror;
        let inside = self
            .view_of(nested_id)
            .and_then(|id| self.inner.get(&id))
            .filter(|view| view.live)
            .map(|view| &view.net.mirror);
        let mut changes = Vec::new();
        let (mut taken, mut put) = (Vec::new(), Vec::new());
        for (place, id, change) in mirror::changes(event) {
            // A port of one of the subnet's own subnet places is that one's.
            if place.port.is_some() {
                continue;
            }
            let Some(window) = mirror.port_id(subnet, &place.place) else {
                continue;
            };
            let change = match change {
                mirror::Change::PutBack { .. } => mirror::Change::PutBack {
                    known: inside.and_then(|inside| {
                        let at = inside.place_id(&place.place).ok()?;
                        inside.known_token(at, wire_token(id.as_deref()?)?)
                    }),
                },
                other => other,
            };
            match change {
                mirror::Change::Took => taken.push(window),
                mirror::Change::Put { .. } | mirror::Change::PutBack { .. } => put.push(window),
                _ => {}
            }
            changes.push(mirror::Told {
                place: window,
                id,
                change,
            });
        }
        if let Some(version) = event.outer_version() {
            self.apply_told(scope, version, event.running(), &changes, false);
        }
        if self.holds_state(scope)
            && let Some(net) = self.followed_mut(scope)
        {
            net.mirror.subnet_activity.push(SubnetActivity {
                place: subnet,
                fired: event.fires(),
                taken,
                put,
            });
        }
    }

    /// An event deeper inside a subnet than the subnet's own: the box of
    /// every subnet place on its path, in each net the connection follows,
    /// is its activity, a flash for a firing (DESIGN §3.12). The net just
    /// around the event's own net is [`tell_outer`](RemoteNet::tell_outer)'s.
    fn note_ancestors(&mut self, path: &[PathStep], event: &Notification) {
        if event.state_version().is_none() {
            return;
        }
        let mut nets = vec![(Scope::Outer, Vec::new())];
        nets.extend(
            self.inner
                .iter()
                .filter(|(_, view)| view.live && !view.kept)
                .map(|(&id, view)| (Scope::Inner(id), view.address.path.clone())),
        );
        for (scope, at) in nets {
            if path.len() <= at.len() + 1 || !path.starts_with(&at) || !self.holds_state(scope) {
                continue;
            }
            let PathStep::Subnet { place } = &path[at.len()] else {
                continue;
            };
            let Some(net) = self.followed_mut(scope) else {
                continue;
            };
            let Ok(subnet) = net.mirror.place_id(place) else {
                continue;
            };
            if net
                .mirror
                .place(subnet)
                .is_some_and(|record| record.kind == PlaceKind::Subnet)
            {
                net.mirror.subnet_activity.push(SubnetActivity {
                    place: subnet,
                    fired: event.fires(),
                    taken: Vec::new(),
                    put: Vec::new(),
                });
            }
        }
    }

    /// A state notification of the net `scope` that changed ports of its
    /// subnet places (protocol §12.7): each subnet named in its
    /// `subnet_marking_versions` whose view is open takes the change of its
    /// port at the version given for it, as its own `Removed`, `Added` or
    /// `Mutated`, a touch from above by the firing of `scope`'s net under
    /// way, as a change made inside a token's net is. At the firing's
    /// landing, the views below a subnet's whose tokens it took are asked
    /// after.
    pub(crate) fn tell_subnets(&mut self, scope: Scope, told: &Notification, lands: bool) {
        let Some(versions) = told.subnet_versions() else {
            return;
        };
        let Some(net) = self.followed(scope) else {
            return;
        };
        let mirror = &net.mirror;
        let mut work = Vec::new();
        for (name, &version) in versions {
            let Ok(subnet) = mirror.place_id(name) else {
                continue;
            };
            let Some(view) = mirror
                .place(subnet)
                .and_then(|record| record.subnet.as_ref())
                .and_then(|inside| self.view_of(&inside.nested_id))
            else {
                continue;
            };
            let Some(inside) = self.inner.get(&view).map(|view| &view.net.mirror) else {
                continue;
            };
            let mut changes = Vec::new();
            let mut places = Vec::new();
            for (place, id, change) in mirror::changes(told) {
                let Some(port) = place.port.filter(|_| place.place == *name) else {
                    continue;
                };
                let Ok(at) = inside.place_id(&port) else {
                    continue;
                };
                let change = match change {
                    mirror::Change::PutBack { .. } => mirror::Change::PutBack {
                        known: mirror.port_id(subnet, &port).and_then(|window| {
                            mirror.known_token(window, wire_token(id.as_deref()?)?)
                        }),
                    },
                    other => other,
                };
                places.push(port);
                changes.push(mirror::Told {
                    place: at,
                    id,
                    change,
                });
            }
            work.push((view, version, changes, places));
        }
        let running = told.running();
        for (view, version, changes, places) in work {
            self.apply_told(Scope::Inner(view), version, running, &changes, true);
            self.follow_released_holders(Scope::Inner(view));
            for place in places {
                self.touch_view(view, Some(&place));
            }
            if lands {
                self.probe_orphans(Some(view));
            }
        }
    }

    /// An event of an inner view's net, unwrapped: applied as the loaded
    /// net's own are, its firings remembered from `launched` to landing for
    /// the views below it, and its tokens that leave followed up for them.
    fn on_inner_event(&mut self, id: InnerViewId, event: Notification) {
        let scope = Scope::Inner(id);
        match event {
            // Kept while a state of this net is on its way; until the first
            // arrives, there is nothing to set.
            Notification::Fireable {
                transitions,
                marking_version,
                ..
            } => {
                if self.awaits_state(scope) {
                    let held = super::Held::Fireable {
                        version: marking_version,
                        transitions,
                    };
                    self.hold(scope, held);
                } else if let Some(view) = self.inner.get_mut(&id)
                    && view.live
                {
                    view.net.mirror.set_fireable(&transitions);
                }
            }
            // Replaced wholesale: its state is read again, and the nets its
            // tokens held went with the old one.
            Notification::Reloaded { .. } => {
                let children: Vec<InnerViewId> = self
                    .inner
                    .iter()
                    .filter(|(_, view)| view.parent == Some(id))
                    .map(|(&child, _)| child)
                    .collect();
                for child in children {
                    self.inner_gone(child, format!("{GONE_BECAUSE} reloaded"));
                }
                self.resync(scope);
            }
            // Nothing a net process sends inside a `nested`.
            Notification::Nested { .. }
            | Notification::Idle { .. }
            | Notification::ExecutionStopped { .. }
            | Notification::Heartbeat { .. }
            | Notification::LoadProgress { .. }
            | Notification::StreamGap { .. }
            | Notification::Projection { .. } => {}
            state => {
                if let Notification::Launched { transition, .. }
                | Notification::Fired { transition, .. } = &state
                {
                    self.firing_serial += 1;
                    let serial = self.firing_serial;
                    if let Some(view) = self.inner.get_mut(&id) {
                        view.firing = Some((transition.clone(), serial));
                    }
                    self.claim_pending_touches(Some(id), transition, serial);
                }
                let lands = matches!(
                    state,
                    Notification::Fired { .. }
                        | Notification::Distributed { .. }
                        | Notification::Failed { .. }
                );
                let ports = state.subnet_versions().is_some().then(|| state.clone());
                self.apply_state(scope, state);
                self.follow_released_holders(scope);
                // Its subnets' views take the changes of their ports, while
                // its firing is still the one under way.
                if let Some(told) = ports {
                    self.tell_subnets(scope, &told, lands);
                }
                if lands {
                    if let Some(view) = self.inner.get_mut(&id) {
                        view.firing = None;
                    }
                    self.probe_orphans(Some(id));
                }
            }
        }
    }

    /// Notes a touch of an inner view's net from above: a change of it that
    /// is not one of its own firings, put down to the firing of the net
    /// above under way (the loaded net's, or the parent view's). An
    /// `added`, `removed` or `mutated` names the place it touched; a
    /// `param_changed` touches the net without one.
    fn note_outer_touch(&mut self, id: InnerViewId, event: &Notification) {
        let place = match event {
            Notification::Added { place, .. }
            | Notification::Removed { place, .. }
            | Notification::Mutated { place, .. } => Some(place.as_str()),
            Notification::ParamChanged { .. } => None,
            _ => return,
        };
        self.touch_view(id, place);
    }

    /// Notes a touch of an inner view's net from above at the place named
    /// `place` of that net, or at none: put down to the firing of the net
    /// above under way, or claimed by the next one (DESIGN §3.5).
    fn touch_view(&mut self, id: InnerViewId, place: Option<&str>) {
        self.touch_stamp += 1;
        let stamp = self.touch_stamp;
        let firing = match self.inner.get(&id).and_then(|view| view.parent) {
            None => self.outer_firing.clone(),
            Some(parent) => self.inner.get(&parent).and_then(|view| view.firing.clone()),
        };
        let Some(view) = self.inner.get_mut(&id) else {
            return;
        };
        let place = place.and_then(|name| view.net.mirror.place_id(name).ok());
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
            // No firing under way: a firing reported in one piece, whose
            // `fired` comes after what its body did inside, or a change
            // from outside any firing. Kept as one touch until either is
            // known.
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

    /// A firing of the net above the views whose parent is `parent` (the
    /// loaded net's for `None`) begins, a `launched` or a `fired` in one
    /// piece: the touches no firing was under way for are its, written
    /// before it.
    pub(crate) fn claim_pending_touches(
        &mut self,
        parent: Option<InnerViewId>,
        transition: &str,
        serial: u64,
    ) {
        for view in self
            .inner
            .values_mut()
            .filter(|view| view.pending && view.parent == parent)
        {
            view.pending = false;
            if view.touched_by != serial {
                view.touched_by = serial;
                view.outer_fired += 1;
            }
            if let Some(touch) = view.touch.as_mut() {
                self.touch_stamp += 1;
                touch.transition = Some(transition.to_string());
                touch.stamp = self.touch_stamp;
            }
            self.revision += 1;
        }
    }

    /// An answer came before any outer firing: the touches no firing was
    /// under way for were made from outside one (an `inject`), and stay so.
    pub(crate) fn settle_pending_touches(&mut self) {
        for view in self.inner.values_mut() {
            view.pending = false;
        }
    }

    /// After a state notification of one net: a token that held an open
    /// view's net and was removed from outside took the net with it (and
    /// the views below it); one a firing took is asked after when the
    /// firing lands.
    pub(crate) fn follow_released_holders(&mut self, scope: Scope) {
        let released = match self.followed_mut(scope) {
            Some(net) => std::mem::take(&mut net.mirror.released),
            None => return,
        };
        for (nested_id, removed) in released {
            let Some(id) = self.view_of(&nested_id) else {
                continue;
            };
            if removed {
                self.inner_gone(id, format!("{GONE_BECAUSE} its token was removed"));
            } else if let Some(view) = self.inner.get_mut(&id) {
                view.orphaned = true;
            }
        }
    }

    /// A firing of the net above the views whose parent is `parent` (the
    /// loaded net's for `None`) landed: every such view whose token it took
    /// and did not put back where that net's mirror can see it is asked
    /// after, with a `get_state {nested_id, token_limit: 0}`. A token put
    /// into a nested place is read for its nets anyway, but whether this
    /// net is among them is known only when that answer comes; the probe
    /// is the cheaper question.
    pub(crate) fn probe_orphans(&mut self, parent: Option<InnerViewId>) {
        let orphans: Vec<(InnerViewId, String)> = self
            .inner
            .iter_mut()
            .filter(|(_, view)| view.orphaned && view.parent == parent)
            .map(|(&id, view)| {
                view.orphaned = false;
                (id, view.address.nested_id.clone())
            })
            .collect();
        let scope = parent.map_or(Scope::Outer, Scope::Inner);
        for (id, nested_id) in orphans {
            let held = self
                .followed(scope)
                .is_some_and(|net| net.mirror.holder(&nested_id).is_some());
            if held {
                continue;
            }
            self.send_quietly(
                "get_state",
                json!({ "nested_id": nested_id, "token_limit": 0 }),
                Pending::Probe(id),
            );
        }
    }

    /// The probe answered: `unknown_net` closes the view; a state says the
    /// net lives on, and where it is now.
    pub(crate) fn on_probe(&mut self, id: InnerViewId, outcome: Result<Value, wire::ErrorBody>) {
        match outcome {
            Err(error) if error.code == "unknown_net" => self.inner_gone(id, GONE.to_string()),
            Err(error) => warn!("asking after an inner net failed: {error}"),
            Ok(result) => {
                let path = result
                    .get("path")
                    .and_then(|path| serde_json::from_value::<Vec<PathStep>>(path.clone()).ok());
                if let (Some(path), Some(view)) = (path, self.inner.get_mut(&id))
                    && view.address.path != path
                {
                    view.address.path = path;
                    self.revision += 1;
                }
            }
        }
    }

    /// Asks for a peek into the inner net with this nested id: its places'
    /// counts and its fireable transitions, with `get_state {nested_id,
    /// token_limit: 0}`, unless one is in the air, the answer is current
    /// (no `nested` of that net has moved its version past the answer's),
    /// the net is known to be gone, or the transport cannot name an inner
    /// net. The inspector asks every frame for the selected token; the
    /// answer is read by [`peek_answer`](RemoteNet::peek_answer). While the
    /// net is busy the first ask goes, a person having selected the token,
    /// and one a busy net refused is asked again no sooner than five
    /// seconds after, or once the busy time is over.
    pub fn peek(&mut self, nested_id: &str) {
        if !self.transport.addresses_inner_nets()
            || self.phase != Phase::Live
            || nested_id.is_empty()
        {
            return;
        }
        let (now, busy) = (self.now, self.busy);
        let entry = self.peeks.entry(nested_id.to_string()).or_default();
        let current = entry
            .answer
            .as_ref()
            .is_some_and(|answer| entry.seen <= answer.marking_version);
        if entry.asking
            || entry.gone
            || current
            || !busy::may_ask_for_a_person(entry.owed, now, busy)
        {
            return;
        }
        entry.asking = true;
        entry.owed = None;
        let sent = self.send_quietly(
            "get_state",
            json!({ "nested_id": nested_id, "token_limit": 0 }),
            Pending::Peek(nested_id.to_string()),
        );
        if sent.is_none()
            && let Some(entry) = self.peeks.get_mut(nested_id)
        {
            entry.asking = false;
        }
    }

    /// The last peek into the inner net with this nested id, current or
    /// not.
    pub fn peek_answer(&self, nested_id: &str) -> Option<&Peek> {
        self.peeks.get(nested_id)?.answer.as_ref()
    }

    /// Whether the last peek into that net is current: no `nested` of it
    /// has moved its version past the answer's.
    pub fn peek_is_current(&self, nested_id: &str) -> bool {
        self.peeks.get(nested_id).is_some_and(|entry| {
            entry
                .answer
                .as_ref()
                .is_some_and(|answer| entry.seen <= answer.marking_version)
        })
    }

    /// Whether a peek into that net was answered `unknown_net`.
    pub fn peek_gone(&self, nested_id: &str) -> bool {
        self.peeks.get(nested_id).is_some_and(|entry| entry.gone)
    }

    /// A `nested` of a peeked net: the version it says is the one the peek
    /// must reach to be current. A `reloaded` inside replaced the net
    /// wholesale, and any answer is out of date.
    fn note_peek(&mut self, nested_id: &str, event: &Notification) {
        let Some(entry) = self.peeks.get_mut(nested_id) else {
            return;
        };
        let version = match event {
            Notification::Reloaded { .. } => entry
                .answer
                .as_ref()
                .map_or(1, |answer| answer.marking_version + 1),
            other => match other.state_version() {
                Some(version) => version,
                None => return,
            },
        };
        entry.seen = entry.seen.max(version);
    }

    /// A peek answered: keep its counts and fireable transitions, or that
    /// the net is gone.
    pub(crate) fn on_peek(&mut self, nested_id: &str, outcome: Result<Value, wire::ErrorBody>) {
        let refused = self.refused_now();
        let Some(entry) = self.peeks.get_mut(nested_id) else {
            debug!("discarded a peek asked before a reload");
            return;
        };
        entry.asking = false;
        match outcome {
            // Asked again in five seconds, or once the busy time is over.
            Err(error) if super::says_busy(&error) => {
                entry.owed = Some(refused);
                return;
            }
            Err(error) if error.code == "unknown_net" => {
                entry.gone = true;
                entry.answer = None;
            }
            Err(error) => {
                warn!("peeking into {nested_id} failed: {error}");
                return;
            }
            Ok(result) => match wire::decode::<wire::State>("get_state", result) {
                Ok(state) => entry.answer = Some(peek_of(&state)),
                Err(error) => {
                    warn!("{error}");
                    return;
                }
            },
        }
        self.revision += 1;
    }
}

/// A wire token id as the core's, or `None` for one that is not a decimal
/// integer.
fn wire_token(id: &str) -> Option<TokenId> {
    id.parse::<u64>().ok().map(TokenId::new)
}

/// Why a token's net numbered `index` cannot be opened: it holds `count`,
/// `this token holds 1 net, not 2`.
pub(crate) fn holds_not(count: usize, index: usize) -> String {
    let noun = if count == 1 { "net" } else { "nets" };
    format!("this token holds {count} {noun}, not {}", index + 1)
}

/// A breadcrumb: the loaded net's name, then each step of the path, a
/// token's net as its place, token and net's name (`Depot/#17/cabin`), a
/// subnet as its place's name, joined with `>`; with no steps known, the
/// net's own name after the loaded net's. Display text, never read back.
pub(crate) fn crumb(outer: &str, path: &[PathStep], name: &str) -> String {
    let mut crumb = outer.to_string();
    if path.is_empty() {
        crumb.push_str(" > ");
        crumb.push_str(name);
        return crumb;
    }
    for step in path {
        crumb.push_str(" > ");
        crumb.push_str(&step.to_string());
    }
    crumb
}

/// A peek from an inner net's state: every place with its count, a subnet
/// place with the count inside its subnet, and the fireable transitions,
/// both in topology order, whether its topology says it is closed or
/// declared open, and whether it marks a port.
fn peek_of(state: &wire::State) -> Peek {
    let places = state
        .topology
        .places
        .iter()
        .map(|place| {
            let count = state.marking.places.get(&place.name).map_or(0, |marking| {
                marking
                    .subnet
                    .as_ref()
                    .map_or(marking.count, |subnet| subnet.count)
            });
            (place.name.clone(), count)
        })
        .collect();
    let fireable = state
        .topology
        .transitions
        .iter()
        .filter(|transition| {
            state
                .transitions
                .get(&transition.name)
                .is_some_and(|live| live.fireable)
        })
        .map(|transition| transition.name.clone())
        .collect();
    Peek::new(
        state.marking_version,
        places,
        fireable,
        (
            state.topology.is_closed(),
            state.topology.open,
            state.topology.marks_port(),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::testing::{CABIN, answer, cabin, city, live_on};

    #[test]
    fn a_place_named_with_a_slash_or_a_leading_hash_is_named_by_its_step_end_to_end() {
        // The bus stands in `#Depot/North`, a name version 1 could not spell.
        let name = "#Depot/North";
        let mut state = city(2);
        state["topology"]["places"][0]["name"] = json!(name);
        state["topology"]["edges"][1]["place"] = json!(name);
        let places = state["marking"]["places"]
            .as_object_mut()
            .expect("the places");
        let depot = places.remove("Depot").expect("the depot");
        places.insert(name.to_string(), depot);
        let path = json!([{"place": name, "token": "1", "net": "cabin"}]);
        state["marking"]["places"][name]["tokens"][0]["nets"][0]["path"] = path.clone();
        let (mut remote, handle) = live_on(state);

        assert!(remote.descend(PlaceId::new(0), TokenId::new(1)));
        let mut inner = cabin(1);
        inner["path"] = path.clone();
        answer(&handle, inner);
        remote.pump();
        assert_eq!(
            remote.address().map(|address| &address.path[..]),
            Some(&[PathStep::token(name, "1", "cabin")][..])
        );
        assert_eq!(
            remote.breadcrumb().as_deref(),
            Some("transit > #Depot/North/#1/cabin"),
            "breadcrumb text, built from the steps"
        );
        assert!(remote.names_shown(&json!({ "path": path })));

        // The bus moves on to `In/Transit`: the cabin's next event names it
        // there, and the view follows, its events applied.
        let moved = json!([{"place": "In/Transit", "token": "9", "net": "cabin"}]);
        handle.push(
            json!({"method": "nested", "params": {
                "path": moved, "nested_id": CABIN,
                "event": {"method": "added", "params": {"place": "Door", "id": "5", "label": "x",
                                                        "marking_version": 6, "running": false}},
                "marking_version": 3, "running": false}})
            .to_string(),
        );
        remote.pump();
        assert_eq!(remote.marking_version(), 6, "the cabin's event applied");
        assert_eq!(
            remote.breadcrumb().as_deref(),
            Some("transit > In/Transit/#9/cabin")
        );
        assert!(remote.names_shown(&json!({ "path": moved })));
        assert!(
            !remote.names_shown(&json!({ "path": path })),
            "its old place"
        );
        assert!(
            !remote.names_shown(&json!({"path": "transit/In/Transit/#9/cabin"})),
            "a path spelt as text names nothing"
        );
        assert!(
            !remote.names_shown(&json!({ "path": [] })),
            "the loaded net, not the net shown"
        );
    }

    #[test]
    fn a_subnets_step_is_shown_by_its_place_and_a_breadcrumb_with_no_steps_by_the_net() {
        assert_eq!(
            crumb(
                "world",
                &[
                    PathStep::subnet("Level 3"),
                    PathStep::token("Lobby", "4", "metabolism")
                ],
                "metabolism"
            ),
            "world > Level 3 > Lobby/#4/metabolism"
        );
        assert_eq!(crumb("transit", &[], "cabin"), "transit > cabin");
    }

    /// Where a remote view of a subnet comes in: the subnet's record beside
    /// its place, kept by the mirror as a token's nets are kept beside the
    /// token, names the view by its nested id. The test sets the record by
    /// hand on a place that is no subnet place; `tests/remote_subnets.rs`
    /// reads it from the protocol's `subnet` entry.
    #[test]
    fn a_places_subnet_record_opens_a_view_by_its_nested_id_and_its_lack_says_so() {
        let (mut remote, handle) = live_on(city(2));
        let (depot, platform) = (PlaceId::new(0), PlaceId::new(1));
        assert_eq!(
            remote.subnet_blocker(None, depot).as_deref(),
            Some(crate::local_views::NO_SUBNET)
        );
        assert!(!remote.descend_subnet(depot));
        assert_eq!(remote.notice(), Some(crate::local_views::NO_SUBNET));
        remote.outer.mirror.places[1].subnet = Some(wire::NetRef {
            name: "Platform@Depot".into(),
            nested_id: "s-5".into(),
            path: vec![PathStep::subnet("Platform@Depot")],
            template: None,
            count: 0,
        });
        handle.take_sent();
        assert_eq!(remote.subnet_blocker(None, platform), None);
        assert!(remote.descend_subnet(platform));
        remote.pump();
        let asked = handle.sent_requests();
        assert!(
            asked
                .iter()
                .any(|(_, method, params)| method == "get_state" && params["nested_id"] == "s-5"),
            "{asked:?}"
        );
        let id = remote.shown_inner().expect("descending");
        assert_eq!(
            remote.inner_address(id).map(|address| address.path.clone()),
            Some(vec![PathStep::subnet("Platform@Depot")])
        );
        assert_eq!(
            remote.inner_breadcrumb(id).as_deref(),
            Some("transit > Platform@Depot")
        );
    }

    /// A net shown from the history (DESIGN §3.14): a view built from the
    /// shape the history kept is on the canvas at once, named by the path
    /// it had then; nothing is asked of the net process about it however it
    /// is read; what needs the live net says why not; and its net lives
    /// while the loaded net's mirror holds it, so that the history going
    /// off shows it live.
    #[test]
    fn a_net_shown_from_the_history_asks_nothing_of_the_net_process() {
        let (mut remote, handle) = live_on(city(2));
        let state = wire::decode::<wire::State>("get_state", cabin(2)).expect("a state");
        let shape = Mirror::from_state(state).expect("a mirror").kept_shape();
        let address = Address {
            nested_id: CABIN.into(),
            path: vec![PathStep::token("Depot", "1", "cabin")],
            name: "cabin".into(),
        };
        handle.take_sent();
        let opened = remote.open_kept(None, address, shape);
        remote.show_opened(opened);
        let id = remote.canvas_net().expect("shown at once");
        assert_eq!(id, opened);
        assert!(remote.is_kept(id));
        assert_eq!(remote.net_name(), Some("cabin"));
        assert_eq!(
            remote.breadcrumb().as_deref(),
            Some("transit > Depot/#1/cabin")
        );
        // Every way the viewer reads the net shown: nothing is sent.
        remote.fetch_token(TokenId::new(1));
        remote.fetch_inner_token(id, TokenId::new(1));
        remote.fetch_distinct("class");
        let filter = petritype::Filter {
            places: Some(vec![PlaceId::new(0)]),
            ..petritype::Filter::default()
        };
        remote.query(&filter, 10);
        remote.project(Some(&filter));
        assert!(remote.request("get_state", json!({})).is_err());
        remote.pump();
        assert!(handle.sent().is_empty(), "{:?}", handle.sent());
        assert!(!remote.is_projected());
        // A token's net or the subnet of a place within it: why not.
        assert_eq!(
            remote
                .descend_net_blocker(PlaceId::new(0), TokenId::new(1), 0)
                .as_deref(),
            Some(crate::local_views::FROM_HISTORY)
        );
        assert_eq!(
            remote.subnet_blocker(Some(id), PlaceId::new(0)).as_deref(),
            Some(crate::local_views::FROM_HISTORY)
        );
        // No view of the cabin follows it live, and its net lives: the
        // bus holds it.
        assert_eq!(remote.view_of(CABIN), None);
        assert!(remote.kept_lives(id));
        // Up: the city again, and the kept view gone with it.
        assert!(remote.ascend());
        assert_eq!(remote.canvas_net(), None);
        assert!(!remote.is_kept(id));
        assert!(handle.sent().is_empty(), "{:?}", handle.sent());
    }
}
