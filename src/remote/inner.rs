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
//! rule, its own `marking_stamp` driving it; every read made of it names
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
//! taken by a firing of the net above holds the net, which is read at once
//! with a `get_state {nested_id, token_limit: 0}` for who holds it, and
//! asked after again at the landing unless the token is seen to come back;
//! an `unknown_net` closes the view too. Its status then says why
//! ([`InnerStatus::Gone`](InnerStatus::Gone)) until its holders let go.
//!
//! An inner `added`, `removed` or `mutated` that names the firing of the
//! net above whose transition function made it (protocol §12.4) is that
//! firing touching the inner net; one that names none, and a
//! `param_changed`, a change from outside. Each view keeps the last touch
//! ([`OuterTouch`]) and how many firings above touched it since it opened.
//!
//! A peek ([`RemoteNet::peek`]) is lighter than a view: the counts of an
//! inner net's places and its enabled transitions, read with one
//! `get_state {nested_id, token_limit: 0}`, again only when a `nested` of
//! that net has moved its marking stamp past the answer's, or a listing of
//! what holds the net gives it a higher one.

use bevy::prelude::*;
use petritype::{PlaceId, TokenId};
use petritype_layout::PlaceKind;
use serde_json::{Value, json};

use super::busy::{self, Owed};
use super::mirror;
use super::wire::{self, Notification, PlaceName};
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
/// counts, its enabled transitions and whether it is encapsulated, from one
/// `get_state {nested_id, token_limit: 0}`, or read straight off a net in
/// process (DESIGN §6, §3.17).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Peek {
    /// The inner net's version the answer reflects.
    pub marking_stamp: u64,
    /// Every place, in topology order, with how many tokens it holds.
    pub places: Vec<(String, usize)>,
    /// The transitions that could fire, in topology order.
    pub enabled: Vec<String>,
    /// Whether the net is encapsulated, so that from outside it tokens land
    /// only at its ports, as
    /// [`NetView::is_encapsulated`](crate::NetView::is_encapsulated) says of a
    /// net shown.
    pub encapsulated: bool,
    /// Whether its definition declares it exposed, as
    /// [`NetView::is_exposed`](crate::NetView::is_exposed) says of a net shown.
    pub exposed: bool,
    /// Whether it marks one of its own places a port, for the inspector to
    /// say of an encapsulated net that marks none that nothing from outside can
    /// be put into it.
    pub(crate) marks_port: bool,
}

impl Peek {
    /// A peek of a net read whole, `encapsulated` and `exposed` as
    /// [`NetView::is_encapsulated`](crate::NetView::is_encapsulated) and
    /// [`NetView::is_exposed`](crate::NetView::is_exposed) would say them, and
    /// whether it marks a port.
    pub(crate) fn new(
        marking_stamp: u64,
        places: Vec<(String, usize)>,
        enabled: Vec<String>,
        (encapsulated, exposed, marks_port): (bool, bool, bool),
    ) -> Self {
        Self {
            marking_stamp,
            places,
            enabled,
            encapsulated,
            exposed,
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
    /// The id of the firing above that last touched it, 0 for none.
    touched_by: u64,
    /// The last touch from above.
    touch: Option<OuterTouch>,
    /// The last touch came with no firing above under way: a change from
    /// outside any firing, which later ones join until an answer or a
    /// firing's touch ends it.
    pending: bool,
    /// Shown from the history rather than live (DESIGN §3.14): its mirror is
    /// the kept shape, nothing is asked of it, and no line reaches it.
    pub(crate) kept: bool,
    /// For a view opened with no view above it, deeper than the first
    /// level: the nets along its path above it, nearest the loaded net
    /// first, each with who holds it ([`AroundNet`]); empty for any other.
    around: Vec<AroundNet>,
}

/// A net above a view opened with no view above it (DESIGN §3.5): its path,
/// its nested id once known, and who holds it as of its version, read with
/// `get_state {path, token_limit: 0}` and kept fresh by its `held` lines,
/// the newest by version winning.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AroundNet {
    /// Its path, a beginning of the view's.
    path: Vec<PathStep>,
    /// Its nested id, from its state or a line of its own.
    nested_id: Option<String>,
    /// The firings that hold it.
    held_by: Vec<wire::Holder>,
    /// The version of the net that `held_by` is as of; 0 before any.
    version: u64,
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
                kept: false,
                around: Vec::new(),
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
                kept: true,
                around: Vec::new(),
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
            marking_stamp: 0,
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
    /// landed (its runner's count, kept on from its events), and the firings of the
    /// net above that touched it since the view opened.
    pub fn inner_fired(&self, id: InnerViewId) -> Option<(u64, u64)> {
        let view = self.inner.get(&id)?;
        Some((view.net.mirror.progress.counts.landed, view.outer_fired))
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
            // The canvas held this level, and any levels below it that do not
            // have it as their parent still hold their own views.
            let drained: Vec<InnerViewId> = self.shown.drain(at..).collect();
            for shown in drained.into_iter().rev() {
                if shown == id {
                    holds = holds.saturating_sub(1);
                } else {
                    self.close_inner(shown);
                }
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
        } else {
            self.values_unknown(super::Scope::Inner(id));
        }
        let Some(view) = self.inner.get_mut(&id) else {
            return;
        };
        view.net.install(mirror);
        view.live = true;
        view.sync += 1;
        let version = view.net.mirror.marking_stamp;
        self.revision += 1;
        // The canvas reads it now, or reads it afresh.
        if self.canvas_net() == Some(id) || self.canvas_net() != before {
            self.bump_canvas();
        }
        // What came for its net while it was read.
        self.replay_held(super::Scope::Inner(id), held, version);
        self.read_again_what_moved(super::Scope::Inner(id));
        self.read_around(id);
    }

    /// Reads the nets above the view `id` along its path, when no view
    /// above it follows them: a view opened by its nested id deeper than
    /// the first level, whose own state and lines do not say that a net
    /// around it is held (protocol §12.3). Each is read with `get_state
    /// {path, token_limit: 0}` whenever the view's state is, one at a path
    /// the view no longer has forgotten, and its `held` lines keep it fresh
    /// between reads ([`note_around`](RemoteNet::note_around)).
    fn read_around(&mut self, id: InnerViewId) {
        let Some(view) = self.inner.get_mut(&id) else {
            return;
        };
        if view.kept || view.parent.is_some() || view.address.path.len() < 2 {
            return;
        }
        let path = view.address.path.clone();
        let fresh: Vec<AroundNet> = (1..path.len())
            .map(|depth| {
                let above = path[..depth].to_vec();
                view.around
                    .iter()
                    .find(|net| net.path == above)
                    .cloned()
                    .unwrap_or(AroundNet {
                        path: above,
                        nested_id: None,
                        held_by: Vec::new(),
                        version: 0,
                    })
            })
            .collect();
        view.around = fresh;
        for depth in 1..path.len() {
            let steps: Vec<Value> = path[..depth].iter().map(PathStep::json).collect();
            self.send_quietly(
                "get_state",
                json!({ "path": steps, "token_limit": 0 }),
                Pending::Around(id, path[..depth].to_vec()),
            );
        }
    }

    /// A net above the view `id` read ([`read_around`](RemoteNet::read_around)):
    /// its nested id, and who holds it unless a newer line has said so. A
    /// refusal leaves it as it was; the view's own reads say whether it
    /// lives.
    pub(crate) fn on_around(
        &mut self,
        id: InnerViewId,
        path: &[PathStep],
        outcome: Result<Value, wire::ErrorBody>,
    ) {
        let result = match outcome {
            Ok(result) => result,
            Err(error) => {
                warn!("reading a net around an inner view failed: {error}");
                return;
            }
        };
        let read = |field: &str| result.get(field).cloned().unwrap_or(Value::Null);
        let nested_id = read("nested_id").as_str().map(str::to_string);
        let version = read("marking_stamp").as_u64().unwrap_or(0);
        let held_by: Vec<wire::Holder> =
            serde_json::from_value(read("held_by")).unwrap_or_default();
        let Some(net) = self
            .inner
            .get_mut(&id)
            .and_then(|view| view.around.iter_mut().find(|net| net.path == path))
        else {
            return;
        };
        if nested_id.is_some() {
            net.nested_id = nested_id;
        }
        if version >= net.version {
            net.version = version;
            if net.held_by != held_by {
                net.held_by = held_by;
                self.revision += 1;
            }
        }
    }

    /// A `held` line of the net `nested_id`, at `path`, for every view that
    /// reads that net as one around it: who holds it, when it is newer than
    /// what the view has. Before the net's state is in, the line is known
    /// by its path.
    fn note_around(&mut self, path: &[PathStep], nested_id: &str, event: &Notification) {
        let Notification::Held {
            held_by,
            marking_stamp,
            ..
        } = event
        else {
            return;
        };
        let mut changed = false;
        for net in self
            .inner
            .values_mut()
            .flat_map(|view| view.around.iter_mut())
        {
            let ours = match &net.nested_id {
                Some(known) => known == nested_id,
                None => net.path == path,
            };
            if ours && *marking_stamp > net.version {
                net.nested_id = Some(nested_id.to_string());
                net.version = *marking_stamp;
                changed |= net.held_by != *held_by;
                net.held_by.clone_from(held_by);
            }
        }
        if changed {
            self.revision += 1;
        }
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
        self.note_holders(Some(nested_id), &event);
        // What it means to a token that holds that net, at any depth.
        let line = mirror::InsideLine::of(&event);
        let views: Vec<InnerViewId> = self
            .inner
            .iter()
            .filter(|(_, view)| !view.kept)
            .map(|(&id, _)| id)
            .collect();
        if let Some(line) = &line {
            self.touch_holder(Scope::Outer, &path, nested_id, line);
            for id in views {
                self.touch_holder(Scope::Inner(id), &path, nested_id, line);
            }
        }
        self.note_peek(nested_id, &event);
        self.note_ancestors(&path, &event);
        self.note_around(&path, nested_id, &event);
        // Told the net around a subnet after the subnet's own view, which
        // knows a token a failure put back in a port.
        let outward = self
            .subnet_parent(nested_id)
            .is_some()
            .then(|| event.clone());
        if let Some(id) = self.view_of(nested_id) {
            if !path.is_empty() && self.move_view(id, path) {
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
    /// (`outer_marking_stamp`), and the event is the box's activity: a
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
        if event.state_stamp().is_none() {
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
            // Where a token put back or passed back stands, the subnet's
            // view knows.
            let known = |stood: bool| {
                let inside = inside?;
                let at = inside.place_id(&place.place).ok()?;
                let token = wire_token(id.as_deref()?)?;
                if stood {
                    inside.stood_token(at, token)
                } else {
                    inside.known_token(at, token)
                }
            };
            let change = match change {
                mirror::Change::PutBack { .. } => mirror::Change::PutBack {
                    known: known(false),
                },
                put @ mirror::Change::Put { .. } => match known(true) {
                    Some(known) => mirror::Change::PutBack { known: Some(known) },
                    None => put,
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
        if let Some(version) = event.outer_stamp() {
            self.apply_told(scope, version, &changes, false);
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
        if event.state_stamp().is_none() {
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
    /// `subnet_marking_stamps` whose view is open takes the change of its
    /// port at the version given for it, as its own `Removed`, `Added` or
    /// `Mutated`, a touch from above by the firing of `scope`'s net under
    /// way, as a change made inside a token's net is. At the firing's
    /// landing, the views below a subnet's whose tokens it took are asked
    /// after.
    pub(crate) fn tell_subnets(&mut self, scope: Scope, told: &Notification, lands: bool) {
        let Some(versions) = told.subnet_stamps() else {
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
                // Where a token put back or passed back stands, this net's
                // mirror knows.
                let known = |stood: bool| {
                    let window = mirror.port_id(subnet, &port)?;
                    let token = wire_token(id.as_deref()?)?;
                    if stood {
                        mirror.stood_token(window, token)
                    } else {
                        mirror.known_token(window, token)
                    }
                };
                let change = match change {
                    mirror::Change::PutBack { .. } => mirror::Change::PutBack {
                        known: known(false),
                    },
                    put @ mirror::Change::Put { .. } => match known(true) {
                        Some(known) => mirror::Change::PutBack { known: Some(known) },
                        None => put,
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
        let firing = own_firing(told);
        for (view, version, changes, places) in work {
            self.apply_told(Scope::Inner(view), version, &changes, true);
            self.follow_released_holders(Scope::Inner(view));
            for place in places {
                self.touch_view(view, Some(&place), firing.clone());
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
            Notification::Enabled {
                transitions,
                threads,
                marking_stamp,
                ..
            } => {
                if self.awaits_state(scope) {
                    let held = super::Held::Enabled {
                        version: marking_stamp,
                        transitions,
                        threads,
                    };
                    self.hold(scope, held);
                } else if let Some(view) = self.inner.get_mut(&id)
                    && view.live
                {
                    view.net
                        .mirror
                        .apply_enabled(&transitions, threads.as_ref());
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
            // Nothing a net process sends inside a `nested`: a `clock` is
            // the loaded net's, which every net inside goes by.
            Notification::Nested { .. }
            | Notification::Clock { .. }
            | Notification::Idle { .. }
            | Notification::ExecutionStopped { .. }
            | Notification::Heartbeat { .. }
            | Notification::LoadProgress { .. }
            | Notification::StreamGap { .. }
            | Notification::Projection { .. } => {}
            state => {
                let lands = landing(&state);
                let ports = state.subnet_stamps().is_some().then(|| state.clone());
                // Who holds the net, which the inspector says of it and of
                // every view below it, moves no version of the loaded net.
                if matches!(state, Notification::Held { .. }) {
                    self.revision += 1;
                }
                self.apply_state(scope, state);
                self.follow_released_holders(scope);
                // Its subnets' views take the changes of their ports.
                if let Some(told) = ports {
                    self.tell_subnets(scope, &told, lands.is_some());
                }
                if lands.is_some() {
                    self.probe_orphans(Some(id));
                }
            }
        }
    }

    /// Notes a touch of an inner view's net from above: a change of it that
    /// is not one of its own firings. An `added`, `removed` or `mutated`
    /// names the place it touched, and the firing of the net above (the
    /// loaded net, or the parent view's) whose transition function made it,
    /// or none for a change made from outside any firing; a
    /// `param_changed`, which no transition function makes, touches the net
    /// from outside, at no place.
    fn note_outer_touch(&mut self, id: InnerViewId, event: &Notification) {
        let (place, firing) = match event {
            Notification::Added { place, firing, .. }
            | Notification::Removed { place, firing, .. }
            | Notification::Mutated { place, firing, .. } => (Some(place.as_str()), *firing),
            Notification::ParamChanged { .. } => (None, None),
            _ => return,
        };
        let above = match self.inner.get(&id).map(|view| view.parent) {
            Some(None) => Scope::Outer,
            Some(Some(parent)) => Scope::Inner(parent),
            None => return,
        };
        let firing = firing.map(|firing| (self.transition_of(above, firing), firing));
        self.touch_view(id, place, firing);
    }

    /// The name of the transition of the firing `firing` in flight in the
    /// net of `scope`, as its mirror knows it; empty when it does not.
    fn transition_of(&self, scope: Scope, firing: u64) -> String {
        self.followed(scope)
            .and_then(|net| {
                let flight = net.mirror.flights.get(&petritype::FiringId::new(firing))?;
                net.mirror.transition(flight.transition)
            })
            .map(|record| record.name.clone())
            .unwrap_or_default()
    }

    /// Notes a touch of an inner view's net from above at the place named
    /// `place` of that net, or at none: put down to `firing`, the firing of
    /// the net above that made it, by its transition and id, or, for
    /// `None`, to no firing, a change from outside one (DESIGN §3.5).
    fn touch_view(&mut self, id: InnerViewId, place: Option<&str>, firing: Option<(String, u64)>) {
        self.touch_stamp += 1;
        let stamp = self.touch_stamp;
        let Some(view) = self.inner.get_mut(&id) else {
            return;
        };
        let place = place.and_then(|name| view.net.mirror.place_id(name).ok());
        match firing {
            Some((transition, id)) => {
                if view.touched_by != id {
                    view.touched_by = id;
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
            // No firing under way: a change from outside any firing, kept
            // as one touch with those that follow it until an answer or a
            // firing's touch ends it.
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

    /// An answer came: the touches no firing was under way for were made
    /// from outside one (an `inject`), and later ones are another touch.
    pub(crate) fn settle_pending_touches(&mut self) {
        for view in self.inner.values_mut() {
            view.pending = false;
        }
    }

    /// After a state notification of one net: a token that held an open
    /// view's net and was removed from outside took the net with it (and
    /// the views below it); one a firing took holds the net, which its own
    /// `held` lines say (protocol §12.3), and is asked after when the
    /// firing lands, unless the token comes back where the mirror sees it.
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
    /// after, with a `get_state {nested_id, token_limit: 0}`; one whose
    /// token it passed on under its id takes the path the token's nets now
    /// have. A token put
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
            let Some(net) = self.followed(scope) else {
                continue;
            };
            if net.mirror.holder(&nested_id).is_some() {
                // Passed on under its id, the token holds it still, perhaps
                // in another place, which its path now names.
                let path = net.mirror.held_path(&nested_id).map(<[_]>::to_vec);
                if let Some(path) = path
                    && self.move_view(id, path)
                {
                    self.revision += 1;
                }
                continue;
            }
            self.send_quietly(
                "get_state",
                json!({ "nested_id": nested_id, "token_limit": 0 }),
                Pending::Probe(id),
            );
        }
    }

    /// Gives the open inner view `id` the path `path`, where its net now
    /// is, and each view below it the same way down, its path beginning
    /// with it: a net inside a token's net, or a subnet of it, goes where
    /// that net goes, a reservation standing in it included, and is told
    /// nothing of the move. Whether the path changed.
    fn move_view(&mut self, id: InnerViewId, path: Vec<PathStep>) -> bool {
        let Some(view) = self.inner.get_mut(&id) else {
            return false;
        };
        if view.address.path == path {
            return false;
        }
        let was = std::mem::replace(&mut view.address.path, path.clone());
        let below: Vec<(InnerViewId, Vec<PathStep>)> = self
            .inner
            .iter()
            .filter(|(_, child)| child.parent == Some(id))
            .filter_map(|(&child, view)| {
                let rest = view.address.path.strip_prefix(was.as_slice())?;
                Some((child, [path.as_slice(), rest].concat()))
            })
            .collect();
        for (child, path) in below {
            self.move_view(child, path);
        }
        true
    }

    /// The probe answered: `unknown_net` closes the view; a state says the
    /// net lives on, and where it is now. Who holds it, its `held` lines
    /// say.
    pub(crate) fn on_probe(&mut self, id: InnerViewId, outcome: Result<Value, wire::ErrorBody>) {
        match outcome {
            Err(error) if error.code == "unknown_net" => self.inner_gone(id, GONE.to_string()),
            Err(error) => warn!("asking after an inner net failed: {error}"),
            Ok(result) => {
                let path = result
                    .get("path")
                    .and_then(|path| serde_json::from_value::<Vec<PathStep>>(path.clone()).ok());
                if let Some(path) = path
                    && self.move_view(id, path)
                {
                    self.revision += 1;
                }
            }
        }
    }

    /// The firings that hold the nets around the net of the live inner
    /// view whose mirror is `net`, along its path, as the views above it
    /// keep them, and above the highest of those as it reads them
    /// ([`read_around`](RemoteNet::read_around)): those of the net nearest
    /// the loaded net first. A net deeper inside a held net is held because
    /// a net around it is, which its own state and lines do not say
    /// (protocol §12.3). Empty for the loaded net, a view of a net the
    /// loaded net holds, and one shown from the history.
    pub(crate) fn held_around(&self, net: &Followed) -> Vec<wire::Holder> {
        let Some(mut top) = self
            .inner
            .values()
            .find(|view| !view.kept && std::ptr::eq(&view.net, net))
        else {
            return Vec::new();
        };
        let mut levels = Vec::new();
        // A view's chain is short; the bound only guards a cycle.
        for _ in 0..256 {
            let Some(view) = top.parent.and_then(|parent| self.inner.get(&parent)) else {
                break;
            };
            levels.push(&view.net.mirror.held_by);
            top = view;
        }
        levels.extend(top.around.iter().rev().map(|net| &net.held_by));
        levels.into_iter().rev().flatten().cloned().collect()
    }

    /// The marks a firing of the net `nested_id` (`None` the loaded net)
    /// sets or ends on the mirrors of other nets, as `event` tells them
    /// (protocol §7.1): a token it reads at a port, or an abandoned
    /// function keeps there, is held on the other side of the port too;
    /// and its landing, its failure with nothing left running, or its
    /// function's return, ends its hold on every token and every net the
    /// connection follows. Its own net's mirror keeps its own marks.
    pub(crate) fn note_holders(&mut self, nested_id: Option<&str>, event: &Notification) {
        let (firing, transition, tokens): (u64, &str, Vec<&PlaceName>) = match event {
            Notification::Reserved {
                firing,
                transition,
                tokens,
                ..
            }
            | Notification::Launched {
                firing,
                transition,
                tokens: Some(tokens),
                ..
            } => (
                *firing,
                transition,
                tokens
                    .iter()
                    .filter(|token| !token.taken())
                    .map(|token| &token.place)
                    .collect(),
            ),
            Notification::Failed {
                firing,
                transition,
                put_back,
                abandoned: true,
                ..
            } => (
                *firing,
                transition,
                put_back.iter().map(|token| &token.place).collect(),
            ),
            Notification::Landed { firing, .. } | Notification::Failed { firing, .. } => {
                self.release_elsewhere(*firing, nested_id);
                return;
            }
            // A try's function returned: its firing, between tries or on a
            // later try, holds on.
            Notification::FunctionReturned {
                firing,
                generation: None,
                ..
            } => {
                if !self.keeps(nested_id, *firing) {
                    self.release_elsewhere(*firing, nested_id);
                }
                return;
            }
            // Between tries, or on its next try: what it holds on the other
            // side of a port, it holds so.
            Notification::TryFailed { firing, .. } => {
                self.stage_elsewhere(*firing, nested_id, true);
                return;
            }
            Notification::TryLaunched { firing, .. } => {
                self.stage_elsewhere(*firing, nested_id, false);
                return;
            }
            // Launched from its reservation: what it holds on the other
            // side of a port, it holds in flight now.
            Notification::Launched {
                firing,
                tokens: None,
                ..
            } => {
                self.launch_elsewhere(*firing, nested_id);
                return;
            }
            _ => return,
        };
        let ids: Vec<&str> = match event {
            Notification::Reserved { tokens, .. }
            | Notification::Launched {
                tokens: Some(tokens),
                ..
            } => tokens
                .iter()
                .filter(|token| !token.taken())
                .map(|token| token.id.as_str())
                .collect(),
            Notification::Failed { put_back, .. } => {
                put_back.iter().map(|token| token.id.as_str()).collect()
            }
            _ => Vec::new(),
        };
        let holder = wire::Holder {
            firing,
            transition: transition.to_string(),
            nested_id: nested_id.map(str::to_string),
            reserved: matches!(event, Notification::Reserved { .. }),
            between_tries: false,
        };
        let own = match nested_id {
            None => Some(Scope::Outer),
            Some(nested_id) => self.view_of(nested_id).map(Scope::Inner),
        };
        let around = nested_id.and_then(|nested_id| self.subnet_parent(nested_id));
        let mut marks: Vec<(Scope, PlaceId, TokenId)> = Vec::new();
        for (place, id) in tokens.into_iter().zip(ids) {
            let Some(token) = wire_token(id) else {
                continue;
            };
            match &place.port {
                // At a port of one of its subnet places: the subnet's view.
                Some(port) => {
                    let Some(net) = own.and_then(|scope| self.followed(scope)) else {
                        continue;
                    };
                    let view = net
                        .mirror
                        .place_id(&place.place)
                        .ok()
                        .and_then(|subnet| net.mirror.place(subnet))
                        .and_then(|record| record.subnet.as_ref())
                        .and_then(|inside| self.view_of(&inside.nested_id));
                    let at = view
                        .and_then(|view| self.inner.get(&view))
                        .and_then(|view| view.net.mirror.place_id(port).ok());
                    if let (Some(view), Some(at)) = (view, at) {
                        marks.push((Scope::Inner(view), at, token));
                    }
                }
                // At one of its own ports, as a subnet: the net around it.
                None => {
                    let Some((scope, subnet)) = around else {
                        continue;
                    };
                    let window = self
                        .followed(scope)
                        .and_then(|net| net.mirror.port_id(subnet, &place.place));
                    if let Some(window) = window {
                        marks.push((scope, window, token));
                    }
                }
            }
        }
        for (scope, place, token) in marks {
            if let Some(net) = self.followed_mut(scope) {
                net.mirror.hold(place, token, holder.clone());
                self.revision += 1;
            }
        }
    }

    /// The firing `firing` of the net `nested_id`, launched from its
    /// reservation, holds what it holds on the mirror of every net but its
    /// own as a firing in flight.
    fn launch_elsewhere(&mut self, firing: u64, nested_id: Option<&str>) {
        let mut launched =
            nested_id.is_some() && self.outer.mirror.launch_holder(firing, nested_id);
        for view in self.inner.values_mut() {
            if Some(view.address.nested_id.as_str()) != nested_id {
                launched |= view.net.mirror.launch_holder(firing, nested_id);
            }
        }
        if launched {
            self.revision += 1;
        }
    }

    /// Marks the firing `firing` of the net `nested_id` between tries, or
    /// with `between_tries` false on its next try, on the mirror of every
    /// net but its own: the tokens it holds at their ports, and the nets
    /// it holds.
    fn stage_elsewhere(&mut self, firing: u64, nested_id: Option<&str>, between_tries: bool) {
        let mut staged = nested_id.is_some()
            && self
                .outer
                .mirror
                .stage_holder(firing, nested_id, between_tries);
        for view in self.inner.values_mut() {
            if Some(view.address.nested_id.as_str()) != nested_id {
                staged |= view
                    .net
                    .mirror
                    .stage_holder(firing, nested_id, between_tries);
            }
        }
        if staged {
            self.revision += 1;
        }
    }

    /// Whether the net `nested_id` (`None` the loaded net) keeps its firing
    /// `firing`, reserved, in flight or between tries, as its mirror knows.
    fn keeps(&self, nested_id: Option<&str>, firing: u64) -> bool {
        let mirror = match nested_id {
            None => Some(&self.outer.mirror),
            Some(nested_id) => self
                .view_of(nested_id)
                .and_then(|view| self.inner.get(&view))
                .map(|view| &view.net.mirror),
        };
        mirror.is_some_and(|mirror| {
            mirror
                .flights
                .contains_key(&petritype::FiringId::new(firing))
        })
    }

    /// Ends the hold of the firing `firing` of the net `nested_id` on the
    /// mirror of every net but its own: the tokens it held at their ports,
    /// and the nets it held.
    fn release_elsewhere(&mut self, firing: u64, nested_id: Option<&str>) {
        let mut released =
            nested_id.is_some() && self.outer.mirror.release_holder(firing, nested_id);
        for view in self.inner.values_mut() {
            if Some(view.address.nested_id.as_str()) != nested_id {
                released |= view.net.mirror.release_holder(firing, nested_id);
            }
        }
        if released {
            self.revision += 1;
        }
    }

    /// Asks for a peek into the inner net with this nested id: its places'
    /// counts and its enabled transitions, with `get_state {nested_id,
    /// token_limit: 0}`, unless one is in the air, the answer is current
    /// ([`peek_is_current`](RemoteNet::peek_is_current)), the net is known
    /// to be gone, or the transport cannot name an inner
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
        let current = self.peek_is_current(nested_id);
        let entry = self.peeks.entry(nested_id.to_string()).or_default();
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
    /// has moved its marking stamp past the answer's, and no listing of the
    /// token or the subnet place that holds it gives it a higher one.
    pub fn peek_is_current(&self, nested_id: &str) -> bool {
        let Some(entry) = self.peeks.get(nested_id) else {
            return false;
        };
        entry.answer.as_ref().is_some_and(|answer| {
            let listed = self.listed_stamp(nested_id).unwrap_or(0);
            entry.seen.max(listed) <= answer.marking_stamp
        })
    }

    /// The highest marking stamp of the inner net `nested_id` that a mirror
    /// the connection keeps live lists, on the token or the subnet place
    /// that holds it, counted on by its lines since.
    fn listed_stamp(&self, nested_id: &str) -> Option<u64> {
        std::iter::once(&self.outer)
            .chain(
                self.inner
                    .values()
                    .filter(|view| view.live && !view.kept)
                    .map(|view| &view.net),
            )
            .filter_map(|net| net.mirror.listed(nested_id))
            .map(|net| net.marking_stamp)
            .max()
    }

    /// Reads again each net inside that the state just installed for the net
    /// `scope` lists at a higher marking stamp than the connection has it
    /// at, its view and its record for the history, some of its lines not
    /// having been read. One listed as it is had is not read: it has not
    /// moved. Only where the lines come in the order they were written, so
    /// that every line the listing counts has come before it: over a relay
    /// a state may be ahead of the stream, which tells its losses by a gap
    /// (protocol §9.1).
    pub(crate) fn read_again_what_moved(&mut self, scope: Scope) {
        if !self.transport.keeps_order() {
            return;
        }
        let Some(mirror) = self.followed(scope).map(|net| &net.mirror) else {
            return;
        };
        let above = |nested_id: &str, held: u64| {
            mirror
                .listed(nested_id)
                .is_some_and(|net| net.marking_stamp > held)
        };
        let views: Vec<InnerViewId> = self
            .inner
            .iter()
            .filter(|(_, view)| view.live && !view.kept && !view.net.is_syncing())
            .filter(|(_, view)| above(&view.address.nested_id, view.net.mirror.marking_stamp))
            .map(|(&id, _)| id)
            .collect();
        let records = self.records_where(above);
        for id in views {
            debug!("an inner net has moved past its view: reading it again");
            self.resync_of_its_own(Scope::Inner(id));
        }
        for nested_id in records {
            self.reread_recorded(&nested_id);
        }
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
        match event {
            Notification::Reloaded { .. } => {
                if entry
                    .answer
                    .as_ref()
                    .is_some_and(|answer| answer.marking_stamp == u64::MAX)
                {
                    entry.answer = None;
                    entry.seen = 0;
                    return;
                }
                let version = entry
                    .answer
                    .as_ref()
                    .map_or(1, |answer| answer.marking_stamp.saturating_add(1));
                entry.seen = entry.seen.max(version);
            }
            other => {
                let Some(version) = other.state_stamp() else {
                    return;
                };
                entry.seen = entry.seen.max(version);
            }
        }
    }

    /// A peek answered: keep its counts and enabled transitions, or that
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
    format!(
        "this token holds {count} {noun}, not {}",
        index.saturating_add(1)
    )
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
/// place with the count inside its subnet, and the enabled transitions,
/// both in topology order, whether its topology says it is encapsulated or
/// declared exposed, and whether it marks a port.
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
    let enabled = state
        .topology
        .transitions
        .iter()
        .filter(|transition| {
            state
                .transitions
                .get(&transition.name)
                .is_some_and(|live| live.enabled)
        })
        .map(|transition| transition.name.clone())
        .collect();
    Peek::new(
        state.marking_stamp,
        places,
        enabled,
        (
            state.topology.is_encapsulated(),
            state.topology.exposed,
            state.topology.marks_port(),
        ),
    )
}

/// The id of the firing a `landed` or `failed` ends, or `None` for any
/// other notification.
pub(crate) fn landing(notification: &Notification) -> Option<u64> {
    match notification {
        Notification::Landed { firing, .. } | Notification::Failed { firing, .. } => Some(*firing),
        _ => None,
    }
}

/// The firing a notification of a net tells of, by its transition and id:
/// one launched, landed or failed; `None` for any other.
pub(crate) fn own_firing(notification: &Notification) -> Option<(String, u64)> {
    match notification {
        Notification::Launched {
            firing, transition, ..
        }
        | Notification::Landed {
            firing, transition, ..
        }
        | Notification::Failed {
            firing, transition, ..
        } => Some((transition.clone(), *firing)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::remote::testing::{CABIN, answer, cabin, cabin_path, city, live_on};

    #[test]
    fn a_place_named_with_a_slash_or_a_leading_hash_is_named_by_its_step_end_to_end() {
        // The bus stands in `#Depot/North`, a name version 1 could not spell.
        let name = "#Depot/North";
        let mut state = city(2);
        state["topology"]["places"][0]["name"] = json!(name);
        state["topology"]["arcs"][1]["place"] = json!(name);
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
                                                        "marking_stamp": 6,
                                                        "running": false, "running_stamp": 0}},
                "marking_stamp": 3, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        remote.pump();
        assert_eq!(remote.marking_stamp(), 6, "the cabin's event applied");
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
            marking_stamp: 0,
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
        let filter = petritype::Query::new().in_places([PlaceId::new(0)]);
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

    /// Pushes a notification of the loaded net.
    fn tell(handle: &crate::remote::ScriptedHandle, method: &str, params: Value) {
        handle.push(json!({"method": method, "params": params}).to_string());
    }

    /// Pushes a notification of the inner net `nested_id`, at `path`.
    fn tell_inside(
        handle: &crate::remote::ScriptedHandle,
        nested_id: &str,
        path: Value,
        method: &str,
        params: Value,
    ) {
        tell(
            handle,
            "nested",
            json!({"path": path, "nested_id": nested_id,
                   "event": {"method": method, "params": params},
                   "marking_stamp": 3, "running": false, "running_stamp": 0}),
        );
    }

    /// What a view's net says of who holds it, as the inspector says it.
    fn held(remote: &RemoteNet, view: InnerViewId) -> Vec<String> {
        remote
            .inner_net_view(view)
            .expect("the view")
            .held_by()
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    /// A view of a net whose token a firing took says which firing holds
    /// it, and the room that firing reserved in it, as the net's own `held`
    /// lines tell them (protocol §12.3), each moving its version by one,
    /// with nothing read: until the firing lands, when the room comes back;
    /// passed on back where the mirror sees it, the token is not asked
    /// after.
    #[test]
    fn a_view_of_a_net_a_firing_holds_says_who_holds_it_as_its_held_lines_tell() {
        let (mut remote, handle) = live_on(city(2));
        let view = remote
            .open_inner(PlaceId::new(0), TokenId::new(1))
            .expect("opens");
        let mut cabin = cabin(2);
        cabin["topology"]["places"][1]["capacity"] = json!(4);
        answer(&handle, cabin);
        remote.pump();
        assert!(held(&remote, view).is_empty(), "free");
        // The cabin's version, and what is coming to its seats.
        let seats = |remote: &RemoteNet| {
            let net = remote.inner_net_view(view).expect("the view");
            let coming = net.places()[1].holding.expect("a capacity").coming;
            (net.version(), coming)
        };
        assert_eq!(seats(&remote), (5, 0));
        tell(
            &handle,
            "launched",
            json!({"firing": 1, "transition": "Board Depot",
                   "launched_at": "2026-12-08T10:00:00.000Z",
                   "tokens": [{"arc": "passenger", "place": "Platform@Depot", "id": "2",
                               "does": "take"},
                              {"arc": "vehicle", "place": "Depot", "id": "1", "does": "take"}],
                   "room_reserved": [{"place": "Seats", "nested_id": CABIN, "room": 1}],
                   "marking_stamp": 4, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        let revision = remote.revision();
        tell_inside(
            &handle,
            CABIN,
            cabin_path(),
            "held",
            json!({"held_by": [{"firing": 1, "transition": "Board Depot"}],
                   "places": [{"place": "Seats", "coming": 1}],
                   "marking_stamp": 6, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert!(
            handle.sent_requests().is_empty(),
            "nothing read: {:?}",
            handle.sent_requests()
        );
        assert_eq!(
            held(&remote, view),
            ["firing 1 of Board Depot in the outer net"]
        );
        assert_eq!(seats(&remote), (6, 1));
        assert!(
            remote.revision() > revision,
            "what the inspector says changed"
        );
        tell(
            &handle,
            "landed",
            json!({"firing": 1, "transition": "Board Depot",
                   "produced": [{"arc": "vehicle", "place": "Depot", "id": "1", "label": "bus"}],
                   "duration_ms": 0.1, "marking_stamp": 5, "running": false, "running_stamp": 0}),
        );
        tell_inside(
            &handle,
            CABIN,
            cabin_path(),
            "held",
            json!({"held_by": [], "places": [{"place": "Seats", "coming": 0}],
                   "marking_stamp": 7, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert!(held(&remote, view).is_empty(), "landed: free");
        assert_eq!(seats(&remote), (7, 0));
        assert!(
            handle.sent_requests().is_empty(),
            "passed back: not asked after"
        );
        assert_eq!(remote.inner_status(view), Some(InnerStatus::Live));
        assert_eq!(
            remote.inner.get(&view).map(|view| view.sync),
            Some(1),
            "read once, at the open"
        );
    }

    /// The cabin, its bag in `Racks` carrying the luggage, net `9`.
    fn cabin_with_a_bag() -> Value {
        let mut cabin = cabin(0);
        cabin["topology"] = json!({
            "places": [{"name": "Racks", "type_name": null, "serializable": false,
                        "nested": true, "stepping": "inner_first"}],
            "transitions": [], "arcs": [], "tie_break": "first_declared",
        });
        cabin["marking"] = json!({"places": {"Racks": {"count": 1, "tokens": [{"id": "3",
            "label": "Bag", "nets": [{"name": "luggage", "nested_id": "9",
            "path": [{"place": "Depot", "token": "1", "net": "cabin"},
                     {"place": "Racks", "token": "3", "net": "luggage"}],
            "marking_stamp": 2, "count": 0}]}]}}});
        cabin
    }

    /// The luggage inside the cabin's bag.
    fn luggage_net() -> Value {
        let mut luggage = cabin(0);
        luggage["net"] = json!("luggage");
        luggage["nested_id"] = json!("9");
        luggage["marking_stamp"] = json!(2);
        luggage["path"] = json!([{"place": "Depot", "token": "1", "net": "cabin"},
                                 {"place": "Racks", "token": "3", "net": "luggage"}]);
        luggage
    }

    /// In a view of the cabin, the bag's value holds its luggage, and the
    /// luggage's tokens in their own JSON form, nets and all (protocol
    /// §12.5). A line about a wallet in the luggage, a net the view's
    /// mirror knows nothing of, names the bag at the cabin's level of its
    /// path, past the view's own address, and the bag's value from before
    /// it goes; so does the bus's in the loaded net.
    #[test]
    fn a_line_about_a_net_deep_inside_a_views_token_forgets_that_tokens_value() {
        let (mut remote, handle) = live_on(city(1));
        let view = remote
            .open_inner(PlaceId::new(0), TokenId::new(1))
            .expect("opens");
        answer(&handle, cabin_with_a_bag());
        remote.pump();
        let (bus, bag) = (TokenId::new(1), TokenId::new(3));
        remote.fetch_token(bus);
        answer(
            &handle,
            json!({"id": "1", "place": "Depot", "type_name": "Vehicle", "marking_stamp": 3,
                   "running": false, "running_stamp": 0, "kind": "text",
                   "text": "Vehicle { name: \"Bus 1\" }"}),
        );
        remote.pump();
        remote.fetch_inner_token(view, bag);
        answer(
            &handle,
            json!({"id": "3", "place": "Racks", "type_name": "Bag", "marking_stamp": 5,
                   "running": false, "running_stamp": 0, "kind": "text",
                   "text": "Bag", "path": cabin_path(), "nested_id": CABIN}),
        );
        remote.pump();
        assert!(remote.inner[&view].net.token_value(bag).is_some());
        assert!(remote.outer.token_value(bus).is_some());
        tell(
            &handle,
            "nested",
            json!({"path": [{"place": "Depot", "token": "1", "net": "cabin"},
                            {"place": "Racks", "token": "3", "net": "luggage"},
                            {"place": "Hold", "token": "1", "net": "wallet"}],
                   "nested_id": "11",
                   "event": {"method": "added", "params": {"place": "Coins", "id": "1",
                                                           "label": "\"a coin\"",
                                                           "marking_stamp": 2,
                                                           "running": false, "running_stamp": 0}},
                   "marking_stamp": 3, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert_eq!(remote.inner[&view].net.token_value(bag), None, "the bag");
        assert_eq!(remote.outer.token_value(bus), None, "the bus");
    }

    /// A view of a net deeper inside a held net is held as a net around it
    /// is (protocol §12.3): its own state and lines say nothing of that
    /// firing, the views above it do, and it says so as it did when its
    /// state named it. A view shown from the history takes nothing from the
    /// views that follow the net live.
    #[test]
    fn a_view_of_a_net_deeper_inside_a_held_net_says_who_holds_the_net_around_it() {
        let (mut remote, handle) = live_on(city(1));
        let cabin_view = remote
            .open_inner(PlaceId::new(0), TokenId::new(1))
            .expect("opens");
        answer(&handle, cabin_with_a_bag());
        remote.pump();
        let luggage = remote
            .open_inner_net(Some(cabin_view), PlaceId::new(0), TokenId::new(3), 0)
            .expect("opens");
        answer(&handle, luggage_net());
        remote.pump();
        assert!(held(&remote, luggage).is_empty(), "free");
        tell(
            &handle,
            "launched",
            json!({"firing": 1, "transition": "Board Depot",
                   "launched_at": "2026-12-08T10:00:00.000Z",
                   "tokens": [{"arc": "vehicle", "place": "Depot", "id": "1", "does": "take"}],
                   "marking_stamp": 4, "running": false, "running_stamp": 0}),
        );
        tell_inside(
            &handle,
            CABIN,
            cabin_path(),
            "held",
            json!({"held_by": [{"firing": 1, "transition": "Board Depot"}],
                   "marking_stamp": 6, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert!(handle.sent_requests().is_empty(), "nothing read");
        let words = ["firing 1 of Board Depot in the outer net"];
        assert_eq!(held(&remote, cabin_view), words);
        assert_eq!(held(&remote, luggage), words, "held as the cabin is");
        assert_eq!(remote.held_around(&remote.inner[&cabin_view].net), []);
        tell(
            &handle,
            "landed",
            json!({"firing": 1, "transition": "Board Depot",
                   "produced": [{"arc": "vehicle", "place": "Depot", "id": "1", "label": "bus"}],
                   "duration_ms": 0.1, "marking_stamp": 5, "running": false, "running_stamp": 0}),
        );
        tell_inside(
            &handle,
            CABIN,
            cabin_path(),
            "held",
            json!({"held_by": [], "marking_stamp": 7, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert!(held(&remote, luggage).is_empty(), "landed: free");
        assert_eq!(remote.inner_status(luggage), Some(InnerStatus::Live));
    }

    /// A view of a net deeper than the first level opened by its nested id,
    /// with no view above it, as a history pane brought back live is, reads
    /// the nets along its path above it, each by its path, and is held as
    /// one of them is (protocol §12.3); their `held` lines keep that fresh,
    /// an older one changing nothing. A view with the views above it open
    /// reads nothing around it.
    #[test]
    fn a_deeper_view_opened_on_its_own_reads_the_nets_around_it_and_who_holds_them() {
        let (mut remote, handle) = live_on(city(1));
        let luggage = remote.open_by_id("9", "luggage");
        answer(&handle, luggage_net());
        remote.pump();
        let sent = handle.sent_requests();
        assert_eq!(
            sent.iter()
                .map(|(_, method, params)| (method.as_str(), params.clone()))
                .collect::<Vec<_>>(),
            [("get_state", json!({"path": cabin_path(), "token_limit": 0}))],
            "the cabin read by its path"
        );
        let mut cabin = cabin_with_a_bag();
        cabin["marking_stamp"] = json!(6);
        cabin["held_by"] = json!([{"firing": 1, "transition": "Board Depot"}]);
        answer(&handle, cabin);
        remote.pump();
        let words = ["firing 1 of Board Depot in the outer net"];
        assert_eq!(held(&remote, luggage), words, "held as the cabin is");
        tell_inside(
            &handle,
            CABIN,
            cabin_path(),
            "held",
            json!({"held_by": [], "marking_stamp": 7, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert!(held(&remote, luggage).is_empty(), "let go");
        tell_inside(
            &handle,
            CABIN,
            cabin_path(),
            "held",
            json!({"held_by": [{"firing": 1, "transition": "Board Depot"}],
                   "marking_stamp": 6, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert!(held(&remote, luggage).is_empty(), "an older line");
        tell_inside(
            &handle,
            CABIN,
            cabin_path(),
            "held",
            json!({"held_by": [{"firing": 2, "transition": "Board Depot"}],
                   "marking_stamp": 8, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert_eq!(
            held(&remote, luggage),
            ["firing 2 of Board Depot in the outer net"]
        );
        assert!(handle.sent_requests().is_empty(), "nothing read again");
        assert_eq!(remote.inner_status(luggage), Some(InnerStatus::Live));

        // With the cabin's view open above it, the luggage's view reads
        // nothing around it.
        let (mut remote, handle) = live_on(city(1));
        let cabin_view = remote
            .open_inner(PlaceId::new(0), TokenId::new(1))
            .expect("opens");
        answer(&handle, cabin_with_a_bag());
        remote.pump();
        remote
            .open_inner_net(Some(cabin_view), PlaceId::new(0), TokenId::new(3), 0)
            .expect("opens");
        answer(&handle, luggage_net());
        remote.pump();
        assert!(handle.sent_requests().is_empty(), "nothing read around it");
    }

    /// A stop for the Rust runner: `Board`, waiting for its launch and run
    /// within the call that launches it, takes a rider from `Queue` and
    /// the bus from `Stop`, reserving a seat in the bus's `Seats` (room for
    /// two, one seated) for the rider it seats there. The bus's own
    /// `Squeeze` seats its spare rider; its `Racks` hold a bag, a net with
    /// one place, `Items`.
    fn stop_net() -> petritype::Net {
        use petritype::{Lent, Net, NetBuilder, NetError, PassOn, Reach, TakeArc};
        let mut b = NetBuilder::new();
        b.place::<String>("Items");
        let bag = b.build().expect("the bag builds");
        let mut b = NetBuilder::new();
        let seats = b.place::<String>("Seats");
        let spare = b.place::<String>("Spare");
        let racks = b.place_nested::<Net>("Racks");
        b.port(seats);
        b.capacity(seats, 2);
        b.seed(seats, ["Cy".to_owned()]);
        b.seed(spare, ["Di".to_owned()]);
        b.seed(racks, [bag]);
        b.transition(
            "Squeeze",
            (TakeArc::new(spare).named("rider"),),
            (seats.named("seat").passing_on("rider"),),
            |rider: Lent<String>| (rider.pass_on(),),
        );
        let bus = b.build().expect("the bus builds");
        let mut b = NetBuilder::new();
        let queue = b.place::<String>("Queue");
        let stop = b.place_nested::<Net>("Stop");
        b.exposed();
        b.seed(queue, ["Ada".to_owned()]);
        b.seed(stop, [bus]);
        b.transition(
            "Board",
            (
                TakeArc::new(queue).named("rider"),
                TakeArc::new(stop)
                    .reaching([Reach::new("Seats").passing_on("rider")])
                    .named("bus"),
            ),
            (stop.named("bus").passing_on("bus"),),
            |rider: Lent<String>, bus: Lent<Net>| -> Result<(PassOn<Net>,), NetError> {
                let seats = bus.place_ref::<String>("Seats").expect("seats");
                bus.net().put_lent(seats, rider)?;
                Ok((bus.pass_on(),))
            },
        )
        .waits_for_launch()
        .inline();
        b.build().expect("the stop builds")
    }

    /// On the Rust runner, a view of the bus follows `Board` taking it and
    /// landing from the bus's own lines alone: who holds it, the seat
    /// coming and its `Squeeze` held back while `Board` is reserved, free
    /// again at a cancel and at the landing, each view's version moving
    /// with no gap, nothing read again. The bag's net inside the bus is
    /// held as the bus is, though its own lines say nothing of it.
    #[test]
    fn on_the_rust_runner_a_carried_net_follows_a_take_and_a_landing_with_no_resync() {
        use crate::remote::testing::RunnerTransport;
        let entry =
            petritype_runner::NetEntry::new("stop", |_: &petritype_runner::Params| Ok(stop_net()));
        let mut remote = RemoteNet::connect(
            RunnerTransport::carrying(vec![entry]),
            Some("stop"),
            json!({}),
        );
        let pump = |remote: &mut RemoteNet| {
            for _ in 0..4 {
                remote.pump();
            }
        };
        pump(&mut remote);
        assert!(remote.is_live(), "{}", remote.status());
        let named = |net: &NetView, name: &str| {
            net.places()
                .into_iter()
                .find(|place| place.name == name)
                .map(|place| place.id)
                .expect("the place")
        };
        let outer = NetView::of_remote(&remote);
        let stop = named(&outer, "Stop");
        let bus = outer.tokens(stop)[0];
        let bus_view = remote.open_inner(stop, bus).expect("the bus opens");
        pump(&mut remote);
        let net = remote.inner_net_view(bus_view).expect("live");
        let racks = named(&net, "Racks");
        let bag = net.tokens(racks)[0];
        let bag_view = remote
            .open_inner_net(Some(bus_view), racks, bag, 0)
            .expect("the bag opens");
        pump(&mut remote);
        assert_eq!(remote.inner_status(bag_view), Some(InnerStatus::Live));
        // What the bus's view says, and what the bag's says of who holds it.
        let seen = |remote: &RemoteNet| {
            let net = remote.inner_net_view(bus_view).expect("live");
            let seats = net
                .places()
                .into_iter()
                .find(|place| place.name == "Seats")
                .expect("seats");
            let squeeze = net.transitions()[0].id;
            (
                held(remote, bus_view),
                seats.holding.expect("a capacity").coming,
                net.enabled().contains(&squeeze),
                held(remote, bag_view),
            )
        };
        let syncs = |remote: &RemoteNet| {
            [bus_view, bag_view].map(|id| remote.inner.get(&id).map(|view| view.sync))
        };
        let versions = |remote: &RemoteNet| {
            [bus_view, bag_view].map(|id| remote.inner_net_view(id).map(|net| net.version()))
        };
        let (read, before) = (syncs(&remote), versions(&remote));
        assert_eq!(seen(&remote), (vec![], 0, true, vec![]), "free");

        let holds = |firing: u64| vec![format!("firing {firing} of Board in the outer net")];
        remote
            .request("fire", json!({"transition": "Board"}))
            .expect("sent");
        pump(&mut remote);
        assert_eq!(
            seen(&remote),
            (holds(1), 1, false, holds(1)),
            "reserved: the bus held, a seat coming, the bag held as the bus is"
        );
        assert_eq!(
            versions(&remote)[0],
            before[0].map(|version| version + 1),
            "one held line"
        );
        remote
            .request("cancel", json!({"transition": "Board"}))
            .expect("sent");
        pump(&mut remote);
        assert_eq!(seen(&remote), (vec![], 0, true, vec![]), "cancelled");
        remote
            .request("fire", json!({"transition": "Board"}))
            .expect("sent");
        pump(&mut remote);
        assert_eq!(
            seen(&remote),
            (holds(2), 1, false, holds(2)),
            "reserved again"
        );
        remote
            .request("launch", json!({"transition": "Board"}))
            .expect("sent");
        pump(&mut remote);
        assert_eq!(
            seen(&remote),
            (vec![], 0, false, vec![]),
            "landed: the seat taken, the bus full and free"
        );
        assert_eq!(remote.inner_status(bus_view), Some(InnerStatus::Live));
        assert_eq!(syncs(&remote), read, "each view read once, at its open");
        assert_eq!(versions(&remote)[1], before[1], "the bag's own lines: none");
    }

    /// A write a transition function made inside a net its token carries is
    /// put down to the firing it names, whichever firing of the net above
    /// launched last; one that names none was made from outside any firing.
    #[test]
    fn a_write_inside_is_put_down_to_the_firing_it_names() {
        let mut state = city(2);
        state["topology"]["transitions"] = json!([
            crate::remote::testing::transition("Board Depot"),
            crate::remote::testing::transition("Wave")
        ]);
        state["topology"]["arcs"] = json!([
            {"name": "vehicle", "place": "Depot", "transition": "Board Depot",
             "direction": "in", "does": "take"},
            {"name": "vehicle", "place": "Depot", "transition": "Board Depot",
             "direction": "out", "count": 1},
            {"name": "passenger", "place": "Platform@Depot", "transition": "Wave",
             "direction": "in", "does": "take"},
        ]);
        let (mut remote, handle) = live_on(state);
        let view = remote
            .open_inner(PlaceId::new(0), TokenId::new(1))
            .expect("opens");
        answer(&handle, cabin(2));
        remote.pump();
        tell(
            &handle,
            "launched",
            json!({"firing": 1, "transition": "Board Depot",
                   "launched_at": "2026-12-08T10:00:00.000Z",
                   "tokens": [{"arc": "vehicle", "place": "Depot", "id": "1", "does": "take"}],
                   "marking_stamp": 4, "running": false, "running_stamp": 0}),
        );
        tell(
            &handle,
            "launched",
            json!({"firing": 2, "transition": "Wave",
                   "launched_at": "2026-12-08T10:00:00.000Z",
                   "tokens": [{"arc": "passenger", "place": "Platform@Depot", "id": "2",
                               "does": "take"}],
                   "marking_stamp": 5, "running": false, "running_stamp": 0}),
        );
        tell_inside(
            &handle,
            CABIN,
            crate::remote::testing::cabin_path(),
            "added",
            json!({"place": "Door", "id": "50", "label": "x", "firing": 1,
                   "marking_stamp": 6, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        let touch = remote.outer_touch(view).expect("touched").clone();
        assert_eq!(
            touch.transition.as_deref(),
            Some("Board Depot"),
            "the firing named, not the last launched"
        );
        tell_inside(
            &handle,
            CABIN,
            crate::remote::testing::cabin_path(),
            "added",
            json!({"place": "Door", "id": "51", "label": "y",
                   "marking_stamp": 7, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        let touch = remote.outer_touch(view).expect("touched").clone();
        assert_eq!(touch.transition, None, "from outside any firing");
    }

    /// The kitchen, live, the canvas descended into its oven: `Peek`
    /// reads the oven's port `Tray` from around it, and the oven's `Bake`
    /// takes its `Heat` and reads the tray. With the tray's window in the
    /// kitchen and the oven's view.
    fn kitchen_with_its_oven() -> (
        RemoteNet,
        crate::remote::ScriptedHandle,
        PlaceId,
        InnerViewId,
    ) {
        let tray = json!({"name": "Tray", "type_name": "u32", "serializable": true});
        let kitchen = json!({
            "protocol_version": 4, "runtime": "rust", "net": "kitchen", "generation": 1,
            "marking_stamp": 3, "running": false, "running_stamp": 0,
            "topology": {
                "places": [{"name": "Oven", "type_name": "Oven", "subnet": true,
                            "stepping": "inner_first", "ports": [tray]}],
                "transitions": [crate::remote::testing::transition("Peek")],
                "arcs": [{"name": "tray", "place": "Oven", "port": "Tray", "transition": "Peek",
                          "direction": "in", "does": "read"}],
                "tie_break": "first_declared",
            },
            "transitions": {"Peek": crate::remote::testing::transition_state(1)},
            "marking": {"places": {"Oven": {
                "subnet": {"nested_id": "5", "path": [{"place": "Oven"}],
                           "marking_stamp": 10, "count": 2},
                "ports": {"Tray": {"count": 1, "tokens": [{"id": "1", "label": "7"}]}}}}},
            "progress": crate::remote::testing::no_progress(),
            "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        });
        let mut port = tray.clone();
        port["port"] = json!(true);
        let oven = json!({
            "protocol_version": 4, "runtime": "rust", "net": "Oven", "generation": 1,
            "marking_stamp": 10, "running": false, "running_stamp": 0,
            "path": [{"place": "Oven"}], "nested_id": "5",
            "topology": {
                "places": [port, {"name": "Heat", "type_name": "u32", "serializable": true}],
                "transitions": [crate::remote::testing::transition("Bake")],
                "arcs": [{"name": "heat", "place": "Heat", "transition": "Bake",
                          "direction": "in", "does": "take"},
                         {"name": "tray", "place": "Tray", "transition": "Bake",
                          "direction": "in", "does": "read"}],
                "tie_break": "first_declared",
            },
            "transitions": {},
            "marking": {"places": {"Tray": {"count": 1, "tokens": [{"id": "1", "label": "7"}]},
                                   "Heat": {"count": 1, "tokens": [{"id": "2", "label": "1"}]}}},
            "progress": crate::remote::testing::no_progress(),
            "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        });
        let (mut remote, handle) = live_on(kitchen);
        let window = remote
            .outer
            .mirror
            .port_id(PlaceId::new(0), "Tray")
            .expect("the tray's window");
        assert!(remote.descend_subnet(PlaceId::new(0)));
        answer(&handle, oven);
        remote.pump();
        let view = remote.shown_inner().expect("the oven's view");
        (remote, handle, window, view)
    }

    /// A token at a port is held from either side, and each side's mirror
    /// says so, naming the other net: a firing of the subnet reading its
    /// port, seen from the net around it, and a firing of the net around
    /// reading the port, seen from the subnet's view; each lets go when its
    /// firing lands.
    #[test]
    fn a_token_at_a_port_is_held_from_the_other_side_too() {
        let (mut remote, handle, window, view) = kitchen_with_its_oven();
        let token = TokenId::new(1);
        let around = |remote: &RemoteNet| -> Vec<String> {
            NetView::of_outer(remote)
                .token_holders(window, token)
                .iter()
                .map(ToString::to_string)
                .collect()
        };
        let inside = |remote: &RemoteNet| -> Vec<String> {
            remote
                .inner_net_view(view)
                .expect("the oven")
                .token_holders(PlaceId::new(0), token)
                .iter()
                .map(ToString::to_string)
                .collect()
        };

        // Bake, inside, reads the tray.
        tell_inside(
            &handle,
            "5",
            json!([{"place": "Oven"}]),
            "launched",
            json!({"firing": 1, "transition": "Bake", "launched_at": "2026-12-08T10:00:00.000Z",
                   "tokens": [{"arc": "heat", "place": "Heat", "id": "2", "does": "take"},
                              {"arc": "tray", "place": "Tray", "id": "1", "does": "read"}],
                   "marking_stamp": 11, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert_eq!(around(&remote), ["firing 1 of Bake in the subnet Oven"]);
        assert_eq!(inside(&remote), ["firing 1 of Bake"]);
        tell_inside(
            &handle,
            "5",
            json!([{"place": "Oven"}]),
            "landed",
            json!({"firing": 1, "transition": "Bake", "produced": [], "duration_ms": 0.1,
                   "marking_stamp": 12, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert!(around(&remote).is_empty() && inside(&remote).is_empty());

        // Peek, around it, reads the tray through its port.
        tell(
            &handle,
            "launched",
            json!({"firing": 3, "transition": "Peek", "launched_at": "2026-12-08T10:00:00.000Z",
                   "tokens": [{"arc": "tray", "place": "Oven", "port": "Tray", "id": "1",
                               "does": "read"}],
                   "marking_stamp": 4, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert_eq!(around(&remote), ["firing 3 of Peek"]);
        assert_eq!(inside(&remote), ["firing 3 of Peek in the outer net"]);
        tell(
            &handle,
            "landed",
            json!({"firing": 3, "transition": "Peek", "produced": [], "duration_ms": 0.1,
                   "marking_stamp": 5, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert!(around(&remote).is_empty() && inside(&remote).is_empty());
    }

    /// A holder on the other side of a port says whether its firing is
    /// reserved, as the wire tells it: a reservation of the net around
    /// that reads the port, seen from the subnet's view, and one of the
    /// subnet's, seen from the net around it, are reserved, and running
    /// once launched; each lets go when its firing lands.
    #[test]
    fn a_holder_on_the_other_side_of_a_port_says_whether_it_is_reserved() {
        let (mut remote, handle, window, view) = kitchen_with_its_oven();
        let token = TokenId::new(1);
        // The tray's holders, at its window in the kitchen and at the
        // oven's port, its first place.
        let said = |net: NetView, place: PlaceId| -> Vec<(String, bool)> {
            net.token_holders(place, token)
                .iter()
                .map(|holder| (holder.to_string(), holder.reserved))
                .collect()
        };
        let around = |remote: &RemoteNet| said(NetView::of_outer(remote), window);
        let inside = |remote: &RemoteNet| {
            said(
                remote.inner_net_view(view).expect("the oven"),
                PlaceId::new(0),
            )
        };

        // Peek, around it, reserved: it reads the tray through its port.
        tell(
            &handle,
            "reserved",
            json!({"firing": 3, "transition": "Peek", "reserved_at": "2026-12-08T10:00:00.000Z",
                   "tokens": [{"arc": "tray", "place": "Oven", "port": "Tray", "id": "1",
                               "does": "read"}],
                   "marking_stamp": 4, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert_eq!(around(&remote), [("firing 3 of Peek".to_string(), true)]);
        assert_eq!(
            inside(&remote),
            [("firing 3 of Peek in the outer net".to_string(), true)]
        );
        // Launched from its reservation, which tells no tokens.
        tell(
            &handle,
            "launched",
            json!({"firing": 3, "transition": "Peek", "launched_at": "2026-12-08T10:00:01.000Z",
                   "marking_stamp": 5, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert_eq!(around(&remote), [("firing 3 of Peek".to_string(), false)]);
        assert_eq!(
            inside(&remote),
            [("firing 3 of Peek in the outer net".to_string(), false)]
        );
        tell(
            &handle,
            "landed",
            json!({"firing": 3, "transition": "Peek", "produced": [], "duration_ms": 0.1,
                   "marking_stamp": 6, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert!(around(&remote).is_empty() && inside(&remote).is_empty());

        // Bake, inside, reserved: it reads the tray, seen from around it.
        tell_inside(
            &handle,
            "5",
            json!([{"place": "Oven"}]),
            "reserved",
            json!({"firing": 1, "transition": "Bake", "reserved_at": "2026-12-08T10:00:02.000Z",
                   "tokens": [{"arc": "heat", "place": "Heat", "id": "2", "does": "take"},
                              {"arc": "tray", "place": "Tray", "id": "1", "does": "read"}],
                   "marking_stamp": 11, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert_eq!(
            around(&remote),
            [("firing 1 of Bake in the subnet Oven".to_string(), true)]
        );
        assert_eq!(inside(&remote), [("firing 1 of Bake".to_string(), true)]);
        tell_inside(
            &handle,
            "5",
            json!([{"place": "Oven"}]),
            "launched",
            json!({"firing": 1, "transition": "Bake", "launched_at": "2026-12-08T10:00:03.000Z",
                   "marking_stamp": 12, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert_eq!(
            around(&remote),
            [("firing 1 of Bake in the subnet Oven".to_string(), false)]
        );
        assert_eq!(inside(&remote), [("firing 1 of Bake".to_string(), false)]);
    }

    fn depot_with_oven(generation: u64) -> Value {
        json!({
            "protocol_version": 4, "runtime": "rust", "net": "transit", "generation": generation,
            "marking_stamp": 3, "running": false, "running_stamp": 0,
            "topology": {
                "places": [
                    {"name": "Depot", "type_name": "Vehicle", "serializable": true, "nested": true,
                     "stepping": "inner_first"},
                    {"name": "Oven", "type_name": "Oven", "subnet": true,
                     "stepping": "inner_first", "ports": []},
                ],
                "transitions": [],
                "arcs": [],
                "tie_break": "first_declared",
            },
            "transitions": {},
            "marking": {"places": {
                "Depot": {"count": 1, "tokens": [{"id": "1", "label": "Bus 1", "nets": [
                    {"name": "cabin", "nested_id": CABIN, "path": cabin_path(),
                     "template": "Cabin", "marking_stamp": 5, "count": 1},
                    {"name": "hold", "nested_id": "12",
                     "path": [{"place": "Depot", "token": "1", "net": "hold"}],
                     "template": "Hold", "marking_stamp": 5, "count": 0},
                ]}]},
                "Oven": {"subnet": {"nested_id": "5", "path": [{"place": "Oven"}],
                                    "marking_stamp": 5, "count": 0},
                         "ports": {}},
            }},
            "progress": crate::remote::testing::no_progress(),
            "abandoned": [], "threads": {"limit": 4, "in_use": []},
            "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        })
    }

    fn hold_net() -> Value {
        let mut hold = cabin(0);
        hold["net"] = json!("hold");
        hold["nested_id"] = json!("12");
        hold["path"] = json!([{"place": "Depot", "token": "1", "net": "hold"}]);
        hold
    }

    fn oven_net() -> Value {
        let mut oven = cabin(0);
        oven["net"] = json!("Oven");
        oven["nested_id"] = json!("5");
        oven["path"] = json!([{"place": "Oven"}]);
        oven
    }

    #[derive(Debug, Clone)]
    enum TreeOp {
        OpenCabin,
        OpenHold,
        OpenSubnet,
        OpenLuggage,
        OpenById(usize),
        OpenKept { under_shown: bool, show: bool },
        DescendCabin,
        DescendSubnet,
        DescendLuggage,
        DescendById(usize),
        Ascend,
        CloseOne(usize),
        AnswerAll,
        InnerGone(usize),
        OuterReloaded,
        MoveView { pick: usize, tag: u8 },
    }

    fn tree_op_strategy() -> impl Strategy<Value = TreeOp> {
        prop_oneof![
            2 => Just(TreeOp::OpenCabin),
            2 => Just(TreeOp::OpenHold),
            2 => Just(TreeOp::OpenSubnet),
            2 => Just(TreeOp::OpenLuggage),
            2 => (0usize..4).prop_map(TreeOp::OpenById),
            3 => (any::<bool>(), any::<bool>())
                .prop_map(|(under_shown, show)| TreeOp::OpenKept { under_shown, show }),
            2 => Just(TreeOp::DescendCabin),
            2 => Just(TreeOp::DescendSubnet),
            2 => Just(TreeOp::DescendLuggage),
            2 => (0usize..4).prop_map(TreeOp::DescendById),
            3 => Just(TreeOp::Ascend),
            3 => any::<usize>().prop_map(TreeOp::CloseOne),
            3 => Just(TreeOp::AnswerAll),
            3 => any::<usize>().prop_map(TreeOp::InnerGone),
            1 => Just(TreeOp::OuterReloaded),
            2 => (any::<usize>(), 0u8..4).prop_map(|(pick, tag)| TreeOp::MoveView { pick, tag }),
        ]
    }

    fn check_tree_invariants(
        remote: &RemoteNet,
        held_ids: &[InnerViewId],
    ) -> Result<(), proptest::test_runner::TestCaseError> {
        // `inner` and `gone` are strictly disjoint.
        for id in remote.inner.keys() {
            prop_assert!(!remote.gone.contains_key(id));
        }
        // Every level on the canvas stack exists in `inner`.
        for id in &remote.shown {
            prop_assert!(remote.inner.contains_key(id));
        }
        // Every open view's parent exists in `inner`, and holds match exact owners.
        for (&id, view) in &remote.inner {
            if let Some(parent) = view.parent {
                prop_assert!(remote.inner.contains_key(&parent));
            }
            let external = held_ids.iter().filter(|&&h| h == id).count();
            let canvas = remote.shown.iter().filter(|&&s| s == id).count();
            let children = remote
                .inner
                .values()
                .filter(|v| v.parent == Some(id))
                .count();
            prop_assert!(view.holds > 0);
            prop_assert_eq!(view.holds, external + canvas + children);
        }
        // Every gone view's holds match exact remaining external holds.
        for (&id, (_, holds)) in &remote.gone {
            let external = held_ids.iter().filter(|&&h| h == id).count();
            prop_assert!(*holds > 0);
            prop_assert_eq!(*holds, external);
        }
        Ok(())
    }

    #[derive(Debug, Clone)]
    enum PeekOp {
        Peek,
        NoteEvent(u64),
        NoteReloaded(u64),
        AnswerOk(u64),
        AnswerBusy,
        EndBusy,
        AnswerUnknownNet,
        OuterReload,
    }

    fn peek_version_strategy() -> impl Strategy<Value = u64> {
        prop_oneof![0u64..=5, Just(u64::MAX - 1), Just(u64::MAX)]
    }

    fn peek_op_strategy() -> impl Strategy<Value = PeekOp> {
        prop_oneof![
            4 => Just(PeekOp::Peek),
            3 => peek_version_strategy().prop_map(PeekOp::NoteEvent),
            3 => peek_version_strategy().prop_map(PeekOp::NoteReloaded),
            4 => peek_version_strategy().prop_map(PeekOp::AnswerOk),
            2 => Just(PeekOp::AnswerBusy),
            2 => Just(PeekOp::EndBusy),
            1 => Just(PeekOp::AnswerUnknownNet),
            1 => Just(PeekOp::OuterReload),
        ]
    }

    proptest! {
        #![proptest_config(crate::prop::config(64))]

        #[test]
        fn inner_view_tree_lifecycle_invariants(
            ops in prop::collection::vec(tree_op_strategy(), 1..=40),
        ) {
            let (mut remote, handle) = live_on(depot_with_oven(1));
            handle.take_sent();
            let kept_shape = Mirror::from_state(
                wire::decode::<wire::State>("get_state", cabin(1)).expect("state"),
            )
            .expect("mirror")
            .kept_shape();
            let ids = [CABIN, "12", "9", "5"];
            let names = ["cabin", "hold", "luggage", "Oven"];
            let mut generation: u64 = 1;
            let mut held_ids: Vec<InnerViewId> = Vec::new();
            let mut pending: Vec<(String, Value)> = Vec::new();

            let collect_pending = |handle: &crate::remote::ScriptedHandle,
                                   pending: &mut Vec<(String, Value)>| {
                for (req_id, method, params) in handle.sent_requests() {
                    if method == "get_state" {
                        pending.push((req_id, params));
                    }
                }
                handle.take_sent();
            };

            for op in ops {
                match op {
                    TreeOp::OpenCabin => {
                        if let Ok(id) = remote.open_inner(PlaceId::new(0), TokenId::new(1)) {
                            held_ids.push(id);
                        }
                    }
                    TreeOp::OpenHold => {
                        if let Ok(id) = remote.open_inner_net(None, PlaceId::new(0), TokenId::new(1), 1) {
                            held_ids.push(id);
                        }
                    }
                    TreeOp::OpenSubnet => {
                        if let Ok(id) = remote.open_subnet(None, PlaceId::new(1)) {
                            held_ids.push(id);
                        }
                    }
                    TreeOp::OpenLuggage => {
                        if let Some(cabin_view) = remote.view_of(CABIN)
                            && let Ok(id) = remote.open_inner_net(
                                Some(cabin_view),
                                PlaceId::new(0),
                                TokenId::new(3),
                                0,
                            )
                        {
                            held_ids.push(id);
                        }
                    }
                    TreeOp::OpenById(idx) => {
                        let id = remote.open_by_id(ids[idx], names[idx]);
                        held_ids.push(id);
                    }
                    TreeOp::OpenKept { under_shown, show } => {
                        let within = if under_shown {
                            remote.shown_inner()
                        } else {
                            None
                        };
                        let address = Address {
                            nested_id: CABIN.to_string(),
                            path: vec![PathStep::token("Depot", "1", "cabin")],
                            name: "cabin".to_string(),
                        };
                        let id = remote.open_kept(within, address, kept_shape.clone());
                        if show {
                            remote.show_opened(id);
                        } else {
                            held_ids.push(id);
                        }
                    }
                    TreeOp::DescendCabin => {
                        if remote.canvas_net().is_none() {
                            remote.descend(PlaceId::new(0), TokenId::new(1));
                        }
                    }
                    TreeOp::DescendSubnet => {
                        if remote.canvas_net().is_none() {
                            remote.descend_subnet(PlaceId::new(1));
                        }
                    }
                    TreeOp::DescendLuggage => {
                        if let Some(cabin_view) = remote.view_of(CABIN)
                            && remote.canvas_net() == Some(cabin_view)
                        {
                            remote.descend(PlaceId::new(0), TokenId::new(3));
                        }
                    }
                    TreeOp::DescendById(idx) => {
                        remote.descend_by_id(ids[idx], names[idx]);
                    }
                    TreeOp::Ascend => {
                        remote.ascend();
                    }
                    TreeOp::CloseOne(pick) => {
                        if !held_ids.is_empty() {
                            let id = held_ids.remove(pick % held_ids.len());
                            remote.close_inner(id);
                        }
                    }
                    TreeOp::AnswerAll => {
                        collect_pending(&handle, &mut pending);
                        for (req_id, params) in pending.drain(..) {
                            let state = match params.get("nested_id").and_then(Value::as_str) {
                                Some(CABIN) => cabin_with_a_bag(),
                                Some("9") => luggage_net(),
                                Some("12") => hold_net(),
                                Some("5") => oven_net(),
                                Some(_) => cabin(0),
                                None if params.get("path").is_some() => cabin_with_a_bag(),
                                None => depot_with_oven(generation),
                            };
                            handle.push(json!({ "id": req_id, "result": state }).to_string());
                        }
                        remote.pump();
                    }
                    TreeOp::InnerGone(pick) => {
                        let keys: Vec<InnerViewId> = remote.inner.keys().copied().collect();
                        if !keys.is_empty() {
                            let id = keys[pick % keys.len()];
                            remote.inner_gone(id, "gone".to_string());
                        }
                    }
                    TreeOp::OuterReloaded => {
                        generation += 1;
                        tell(
                            &handle,
                            "reloaded",
                            json!({"generation": generation, "reason": "reset",
                                   "marking_stamp": 3, "running": false, "running_stamp": 0}),
                        );
                        remote.pump();
                        collect_pending(&handle, &mut pending);
                        if let Some(pos) = pending
                            .iter()
                            .rposition(|(_, p)| p.get("nested_id").is_none() && p.get("path").is_none())
                        {
                            let (req_id, _) = pending.remove(pos);
                            handle.push(
                                json!({ "id": req_id, "result": depot_with_oven(generation) })
                                    .to_string(),
                            );
                            remote.pump();
                        }
                    }
                    TreeOp::MoveView { pick, tag } => {
                        let keys: Vec<InnerViewId> = remote.inner.keys().copied().collect();
                        if !keys.is_empty() {
                            let id = keys[pick % keys.len()];
                            let old_path = remote.inner[&id].address.path.clone();
                            let children: Vec<(InnerViewId, Vec<PathStep>)> = remote
                                .inner
                                .iter()
                                .filter(|(_, child)| child.parent == Some(id))
                                .filter_map(|(&cid, child)| {
                                    let rest = child.address.path.strip_prefix(old_path.as_slice())?;
                                    Some((cid, rest.to_vec()))
                                })
                                .collect();
                            let new_path = vec![PathStep::token(
                                format!("Depot{tag}"),
                                "1",
                                "cabin",
                            )];
                            let changed = remote.move_view(id, new_path.clone());
                            prop_assert_eq!(changed, old_path != new_path);
                            prop_assert_eq!(&remote.inner[&id].address.path, &new_path);
                            for (cid, rest) in children {
                                let expected = [new_path.as_slice(), rest.as_slice()].concat();
                                prop_assert_eq!(&remote.inner[&cid].address.path, &expected);
                            }
                        }
                    }
                }
                collect_pending(&handle, &mut pending);
                check_tree_invariants(&remote, &held_ids)?;
            }

            // Balanced release of every canvas level and every external hold empties all maps.
            while remote.ascend() {}
            for id in held_ids.drain(..) {
                remote.close_inner(id);
            }
            prop_assert!(remote.inner.is_empty());
            prop_assert!(remote.gone.is_empty());
            prop_assert!(remote.shown.is_empty());
            prop_assert!(remote.canvas_net().is_none());
        }
    }

    proptest! {
        #![proptest_config(crate::prop::config(128))]

        #[test]
        fn holds_not_never_overflows_and_pluralises(
            count in prop_oneof![0usize..=3, Just(usize::MAX)],
            index in prop_oneof![0usize..=3, Just(usize::MAX - 1), Just(usize::MAX)],
        ) {
            let text = holds_not(count, index);
            if count == 1 {
                prop_assert!(text.contains("1 net,"));
            } else {
                let expected = format!("{count} nets,");
                prop_assert!(text.contains(&expected));
            }
            prop_assert!(text.ends_with(&index.saturating_add(1).to_string()));
        }

        #[test]
        fn peek_lifecycle_handles_reloaded_and_u64_max(
            ops in prop::collection::vec(peek_op_strategy(), 1..=35),
        ) {
            let (mut remote, handle) = live_on(city(1));
            handle.take_sent();
            let mut in_flight: Option<String> = None;
            let mut generation: u64 = 1;
            // What the bus's entry lists the cabin at: as the state did, and
            // on with its lines.
            let mut listed: u64 = 5;

            for op in ops {
                match op {
                    PeekOp::Peek => {
                        let was_current = remote.peek_is_current(CABIN);
                        let was_gone = remote.peek_gone(CABIN);
                        let had_in_flight = in_flight.is_some();
                        remote.peek(CABIN);
                        let sent = handle.sent_requests();
                        handle.take_sent();
                        prop_assert!(sent.len() <= 1);
                        if was_current || was_gone || had_in_flight {
                            prop_assert!(sent.is_empty());
                        }
                        if let Some((req_id, method, _)) = sent.into_iter().next() {
                            prop_assert_eq!(method, "get_state");
                            prop_assert!(in_flight.is_none());
                            in_flight = Some(req_id);
                        }
                    }
                    PeekOp::NoteEvent(ver) => {
                        listed = listed.max(ver);
                        tell_inside(
                            &handle,
                            CABIN,
                            cabin_path(),
                            "added",
                            json!({"place": "Door", "id": "99", "label": "\"x\"",
                                   "marking_stamp": ver, "running": false, "running_stamp": 0}),
                        );
                        remote.pump();
                        handle.take_sent();
                    }
                    PeekOp::NoteReloaded(ver) => {
                        tell_inside(
                            &handle,
                            CABIN,
                            cabin_path(),
                            "reloaded",
                            json!({"generation": 2, "reason": "reset",
                                   "marking_stamp": ver, "running": false, "running_stamp": 0}),
                        );
                        remote.pump();
                        handle.take_sent();
                        prop_assert!(!remote.peek_is_current(CABIN));
                    }
                    PeekOp::AnswerOk(ver) => {
                        if let Some(req_id) = in_flight.take() {
                            let mut state = cabin(1);
                            state["marking_stamp"] = json!(ver);
                            handle.push(json!({ "id": req_id, "result": state }).to_string());
                            remote.pump();
                            handle.take_sent();
                            if let Some(entry) = remote.peeks.get(CABIN) {
                                prop_assert!(!entry.asking);
                                prop_assert_eq!(
                                    remote.peek_answer(CABIN).map(|p| p.marking_stamp),
                                    Some(ver)
                                );
                                prop_assert_eq!(remote.peek_is_current(CABIN), entry.seen.max(listed) <= ver);
                            }
                        }
                    }
                    PeekOp::AnswerBusy => {
                        if let Some(req_id) = in_flight.take() {
                            handle.push(
                                json!({ "id": req_id, "error": {"code": "net_busy", "message": "busy"} })
                                    .to_string(),
                            );
                            remote.pump();
                            handle.take_sent();
                            prop_assert!(!remote.peek_gone(CABIN));
                        }
                    }
                    PeekOp::EndBusy => {
                        tell(
                            &handle,
                            "enabled",
                            json!({"transitions": {}, "marking_stamp": 3,
                                   "running": false, "running_stamp": 0}),
                        );
                        remote.pump();
                        handle.take_sent();
                    }
                    PeekOp::AnswerUnknownNet => {
                        if let Some(req_id) = in_flight.take() {
                            handle.push(
                                json!({ "id": req_id, "error": {"code": "unknown_net", "message": "gone"} })
                                    .to_string(),
                            );
                            remote.pump();
                            handle.take_sent();
                            prop_assert!(remote.peek_gone(CABIN));
                            prop_assert!(remote.peek_answer(CABIN).is_none());
                            prop_assert!(!remote.peek_is_current(CABIN));
                        }
                    }
                    PeekOp::OuterReload => {
                        generation += 1;
                        listed = 5;
                        tell(
                            &handle,
                            "reloaded",
                            json!({"generation": generation, "reason": "reset",
                                   "marking_stamp": 3, "running": false, "running_stamp": 0}),
                        );
                        remote.pump();
                        let mut outer_req = None;
                        for (req_id, method, _) in handle.sent_requests() {
                            if method == "get_state" {
                                outer_req = Some(req_id);
                            }
                        }
                        handle.take_sent();
                        in_flight = None;
                        prop_assert!(remote.peeks.is_empty());
                        if let Some(req_id) = outer_req {
                            let mut state = city(1);
                            state["generation"] = json!(generation);
                            handle.push(json!({ "id": req_id, "result": state }).to_string());
                            remote.pump();
                            handle.take_sent();
                        }
                    }
                }
            }
        }
    }
}
