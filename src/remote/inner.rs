//! Inner views: inner nets the connection follows beside the loaded one
//! (DESIGN §3.5).
//!
//! An inner view is opened for a token that holds nets, on the first of
//! them ([`RemoteNet::open_inner`]). Its state is read once with
//! `get_state {nested_id}` and kept from then on by the `nested`
//! notifications of that net, applied to a mirror of its own by the version
//! rule, its own `marking_version` driving it; every read made of it names
//! it by its nested id, which survives the token's moves. Any number may be
//! open at once, one per inner net: a second open of the same net holds the
//! view already open, and it closes when the last hold is released
//! ([`RemoteNet::close_inner`]). The canvas holds one while it is descended
//! ([`RemoteNet::descend`]), the side panel one for the token it follows,
//! and each inner window one.
//!
//! A view closes by itself when its net is gone: an answer `unknown_net` to
//! a read of it, an outer `reloaded` (a reset or a load), or an outer
//! `removed` of the token holding it. A token taken by an outer firing that
//! is not seen to come back by the landing is asked after with a
//! `get_state {nested_id, token_limit: 0}`, whose `unknown_net` closes the
//! view too. Its status then says why
//! ([`InnerStatus::Gone`](InnerStatus::Gone)) until its holders let go.
//!
//! The runner tells what an outer firing does inside the tokens it holds
//! between that firing's `launched` and its landing (protocol §12.4): an
//! inner `added`, `removed`, `mutated` or `param_changed` read in between is
//! the outer firing touching the inner net, and each view keeps the last
//! such touch ([`OuterTouch`]) and how many outer firings touched it since
//! it opened.
//!
//! A peek ([`RemoteNet::peek`]) is lighter than a view: the counts of an
//! inner net's places and its fireable transitions, read with one
//! `get_state {nested_id, token_limit: 0}`, again only when a `nested` of
//! that net has moved its version past the answer's.

use bevy::prelude::*;
use petritype::{PlaceId, TokenId};
use serde_json::{Value, json};

use super::wire::{self, Notification};
use super::{Address, Followed, Mirror, Pending, Phase, RemoteNet, Scope};
use crate::reader::NetView;

/// Why a transport that cannot name an inner net refuses every inner view.
pub(crate) const NEEDS_A_DIRECT_RUNNER: &str = "descend needs a direct runner";
/// Why an inner net of an inner net is not opened.
pub(crate) const ONE_LEVEL: &str = "descend goes one level down for now";
/// What a view whose net went says.
pub(crate) const GONE: &str = "inner net gone";
/// The same, before a reason.
pub(crate) const GONE_BECAUSE: &str = "inner net gone:";

/// One inner view of a [`RemoteNet`]: an inner net the connection follows
/// beside the loaded one, opened for a token that holds it (DESIGN §3.5).
/// Ids are never reused within a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InnerViewId(u64);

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

/// A look inside an inner net without opening a view of it: its places'
/// counts and its fireable transitions, from one `get_state {nested_id,
/// token_limit: 0}` (DESIGN §6).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Peek {
    /// The inner net's version the answer reflects.
    pub marking_version: u64,
    /// Every place, in topology order, with how many tokens it holds.
    pub places: Vec<(String, usize)>,
    /// The transitions that could fire, in topology order.
    pub fireable: Vec<String>,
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
    /// How many presentations hold it open.
    holds: usize,
    /// Whole states installed, for a presentation's epoch.
    pub(crate) sync: u64,
    /// The token holding it was taken by an outer firing: asked after at
    /// the landing unless it came back.
    orphaned: bool,
    /// Outer firings that touched it since it opened.
    outer_fired: u64,
    /// The serial of the outer firing that last touched it.
    touched_by: u64,
    /// The last outer touch.
    touch: Option<OuterTouch>,
    /// The last touch came with no outer firing under way, and is put down
    /// to the next one if it comes before the next answer: a runtime that
    /// reports a firing in one piece writes what its body did inside first.
    pending: bool,
}

impl RemoteNet {
    /// Why [`open_inner`](RemoteNet::open_inner) for `token`, in `place`
    /// of the loaded net, would fail, or `None` if it would open (or hold)
    /// a view.
    pub fn inner_blocker(&self, place: PlaceId, token: TokenId) -> Option<String> {
        if !self.transport.addresses_inner_nets() {
            return Some(NEEDS_A_DIRECT_RUNNER.to_string());
        }
        if self.phase != Phase::Live {
            return Some("descend waits for the connection to be live".to_string());
        }
        match self
            .outer
            .mirror
            .inner_nets(place, token)
            .and_then(<[_]>::first)
        {
            Some(net) if !net.nested_id.is_empty() => None,
            Some(_) => Some("this token's net has no nested id".to_string()),
            None if self.nets_unknown(place, token) => {
                Some("this token's nets are not known yet".to_string())
            }
            None => Some("this token holds no nets".to_string()),
        }
    }

    /// Whether `token` sits in a nested place of the loaded net and its
    /// nets have not been read yet.
    fn nets_unknown(&self, place: PlaceId, token: TokenId) -> bool {
        let mirror = &self.outer.mirror;
        mirror.place(place).is_some_and(|p| p.nested)
            && mirror.label(place, token).is_some()
            && mirror.inner_nets(place, token).is_none()
            && (mirror.landed_nested.contains(&token) || self.outer.fetching.contains(&token))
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
    /// transport that cannot name an inner net (`descend needs a direct
    /// runner`), a connection not live, a token that holds no nets or whose
    /// nets are not known yet.
    pub fn open_inner(&mut self, place: PlaceId, token: TokenId) -> Result<InnerViewId, String> {
        if let Some(reason) = self.inner_blocker(place, token) {
            return Err(reason);
        }
        // The first: a token holding several is one choice a later version
        // may offer.
        let net = self
            .outer
            .mirror
            .inner_nets(place, token)
            .and_then(<[_]>::first)
            .cloned()
            .ok_or_else(|| "this token holds no nets".to_string())?;
        if let Some(id) = self.view_of(&net.nested_id)
            && let Some(view) = self.inner.get_mut(&id)
        {
            view.holds += 1;
            return Ok(id);
        }
        let id = InnerViewId(self.next_view);
        self.next_view += 1;
        info!("opening an inner view of {} ({})", net.path, net.nested_id);
        self.inner.insert(
            id,
            Inner {
                address: Address {
                    nested_id: net.nested_id,
                    path: net.path,
                    name: net.name,
                },
                net: Followed::default(),
                live: false,
                holds: 1,
                sync: 0,
                orphaned: false,
                outer_fired: 0,
                touched_by: 0,
                touch: None,
                pending: false,
            },
        );
        self.revision += 1;
        self.fetch_state(Scope::Inner(id));
        Ok(id)
    }

    /// Releases one hold of an inner view. The view closes with the last,
    /// and answers asked of it are discarded when they come. A view whose
    /// net is gone is forgotten with its last hold.
    pub fn close_inner(&mut self, id: InnerViewId) {
        if let Some(view) = self.inner.get_mut(&id) {
            view.holds = view.holds.saturating_sub(1);
            if view.holds == 0 {
                debug!("closing the inner view of {}", view.address.path);
                self.inner.remove(&id);
                self.revision += 1;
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

    /// The inner view the canvas shows, after
    /// [`descend`](RemoteNet::descend): set as soon as the descend is
    /// asked.
    pub fn shown_inner(&self) -> Option<InnerViewId> {
        self.shown
    }

    /// Where an inner view is, for a status line or a window's title: the
    /// outer net's name, then the inner net's path after it, `transit >
    /// Depot/#17/cabin`.
    pub fn inner_breadcrumb(&self, id: InnerViewId) -> Option<String> {
        let address = self.inner_address(id)?;
        let (first, rest) = address
            .path
            .split_once('/')
            .unwrap_or((address.path.as_str(), ""));
        let outer = self.outer.mirror.net_name.as_deref().unwrap_or(first);
        let rest = if rest.is_empty() {
            address.name.as_str()
        } else {
            rest
        };
        Some(format!("{outer} > {rest}"))
    }

    /// An inner view's firings, `(inner, outer)`: its own net's firings
    /// (its runner's count, kept on from its events), and the outer firings
    /// that touched it since the view opened.
    pub fn inner_fired(&self, id: InnerViewId) -> Option<(u64, u64)> {
        let view = self.inner.get(&id)?;
        Some((view.net.mirror.progress.step_count, view.outer_fired))
    }

    /// The last outer touch of an inner view's net.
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
            .find(|(_, view)| view.address.nested_id == nested_id)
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

    /// The tokens of an inner view's net whose badges changed in this frame
    /// with no event of their own.
    pub(crate) fn inner_touched(&self, id: InnerViewId) -> &[TokenId] {
        self.inner
            .get(&id)
            .map_or(&[][..], |view| &view.net.mirror.touched)
    }

    /// An inner view's net is gone: the view closes, the canvas goes back
    /// up if it showed it (saying why), and the holders find it
    /// [`Gone`](InnerStatus::Gone).
    pub(crate) fn inner_gone(&mut self, id: InnerViewId, reason: String) {
        let Some(view) = self.inner.remove(&id) else {
            return;
        };
        info!("the inner view of {} closed: {reason}", view.address.path);
        let mut holds = view.holds;
        if self.shown == Some(id) {
            self.shown = None;
            holds = holds.saturating_sub(1);
            self.notice = Some(reason.clone());
            if view.live {
                self.bump_canvas();
            }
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
    /// shows it, is rebuilt from it. An error closes the view: `unknown_net`
    /// says its net is gone (the token holding it was consumed, or the
    /// outer net reloaded, protocol §12.6), any other that it cannot be
    /// read.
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
        let result = match outcome {
            Ok(result) => result,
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
        if let Some(path) = &mirror.path {
            view.address.path.clone_from(path);
        }
        if mirror.generation != view.net.mirror.generation {
            view.net.forget_values();
            view.net.forget_answers();
        }
        view.net.mirror = mirror;
        view.net.paging.clear();
        view.live = true;
        view.sync += 1;
        self.revision += 1;
        if self.shown == Some(id) {
            self.bump_canvas();
        }
    }

    /// A `nested` notification (protocol §12.4). It moves the badge of the
    /// token holding that net, in the loaded net or in an inner view's (a
    /// second level); it says a peek of that net is out of date; and if a
    /// view of that net is open, it is unwrapped and applied to the view's
    /// mirror as if it were top-level, its version the inner net's, its
    /// path the view's address. A change of the inner net between an outer
    /// firing's `launched` and its landing is that firing touching it.
    pub(crate) fn on_nested(&mut self, path: String, nested_id: &str, event: Notification) {
        self.touch_holder(Scope::Outer, nested_id, &event);
        let views: Vec<InnerViewId> = self.inner.keys().copied().collect();
        for id in views {
            self.touch_holder(Scope::Inner(id), nested_id, &event);
        }
        self.note_peek(nested_id, &event);
        let Some(id) = self.view_of(nested_id) else {
            return;
        };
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

    /// An event of an inner view's net, unwrapped: applied as the loaded
    /// net's own are.
    fn on_inner_event(&mut self, id: InnerViewId, event: Notification) {
        let scope = Scope::Inner(id);
        match event {
            // Until the state of this net arrives, there is nothing to set.
            Notification::Fireable { transitions, .. } => {
                if let Some(view) = self.inner.get_mut(&id)
                    && view.live
                {
                    view.net.mirror.set_fireable(&transitions);
                }
            }
            // Replaced wholesale: its state is read again.
            Notification::Reloaded { .. } => self.resync(scope),
            // Nothing a net process sends inside a `nested`.
            Notification::Nested { .. }
            | Notification::Idle { .. }
            | Notification::ExecutionStopped { .. }
            | Notification::Heartbeat { .. }
            | Notification::LoadProgress { .. }
            | Notification::StreamGap { .. } => {}
            state => {
                self.apply_state(scope, state);
                // A token of the inner net leaving holds nothing a view is
                // open on: one level only.
                if let Some(view) = self.inner.get_mut(&id) {
                    view.net.mirror.released.clear();
                }
            }
        }
    }

    /// Notes an outer touch of an inner view's net: a change of it that is
    /// not one of its own firings, put down to the outer firing under way.
    /// An `added`, `removed` or `mutated` names the place it touched; a
    /// `param_changed` touches the net without one.
    fn note_outer_touch(&mut self, id: InnerViewId, event: &Notification) {
        let place = match event {
            Notification::Added { place, .. }
            | Notification::Removed { place, .. }
            | Notification::Mutated { place, .. } => Some(place.as_str()),
            Notification::ParamChanged { .. } => None,
            _ => return,
        };
        self.touch_stamp += 1;
        let stamp = self.touch_stamp;
        let firing = self.outer_firing.clone();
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
                let touch = view.touch.get_or_insert_with(|| OuterTouch {
                    transition: Some(transition),
                    places: Vec::new(),
                    stamp,
                });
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
                let touch = view.touch.get_or_insert_with(|| OuterTouch {
                    transition: None,
                    places: Vec::new(),
                    stamp,
                });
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

    /// An outer firing begins (a `launched`, or a `fired` in one piece):
    /// the touches no firing was under way for are its, written before it.
    pub(crate) fn claim_pending_touches(&mut self, transition: &str, serial: u64) {
        for view in self.inner.values_mut().filter(|view| view.pending) {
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

    /// After a state notification of the loaded net: a token that held an
    /// open view's net and was removed from outside took the net with it;
    /// one a firing took is asked after when the firing lands.
    pub(crate) fn follow_released_holders(&mut self) {
        for (nested_id, removed) in std::mem::take(&mut self.outer.mirror.released) {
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

    /// An outer firing landed: every open view whose token it took and did
    /// not put back where the mirror can see it is asked after, with a
    /// `get_state {nested_id, token_limit: 0}`. A token put into a nested
    /// place is read for its nets anyway, but whether this net is among
    /// them is known only when that answer comes; the probe is the cheaper
    /// question.
    pub(crate) fn probe_orphans(&mut self) {
        let orphans: Vec<(InnerViewId, String)> = self
            .inner
            .iter_mut()
            .filter(|(_, view)| view.orphaned)
            .map(|(&id, view)| {
                view.orphaned = false;
                (id, view.address.nested_id.clone())
            })
            .collect();
        for (id, nested_id) in orphans {
            if self.outer.mirror.holder(&nested_id).is_some() {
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
                if let (Some(path), Some(view)) = (
                    result.get("path").and_then(Value::as_str),
                    self.inner.get_mut(&id),
                ) && view.address.path != path
                {
                    view.address.path = path.to_string();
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
    /// answer is read by [`peek_answer`](RemoteNet::peek_answer).
    pub fn peek(&mut self, nested_id: &str) {
        if !self.transport.addresses_inner_nets()
            || self.phase != Phase::Live
            || nested_id.is_empty()
        {
            return;
        }
        let entry = self.peeks.entry(nested_id.to_string()).or_default();
        let current = entry
            .answer
            .as_ref()
            .is_some_and(|answer| entry.seen <= answer.marking_version);
        if entry.asking || entry.gone || current {
            return;
        }
        entry.asking = true;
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
        let Some(entry) = self.peeks.get_mut(nested_id) else {
            debug!("discarded a peek asked before a reload");
            return;
        };
        entry.asking = false;
        match outcome {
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

/// A peek from an inner net's state: every place with its count, and the
/// fireable transitions, both in topology order.
fn peek_of(state: &wire::State) -> Peek {
    let places = state
        .topology
        .places
        .iter()
        .map(|place| {
            let count = state
                .marking
                .places
                .get(&place.name)
                .map_or(0, |marking| marking.count);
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
    Peek {
        marking_version: state.marking_version,
        places,
        fireable,
    }
}
