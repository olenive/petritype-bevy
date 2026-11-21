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
//! remote one is.
//!
//! The inner net is found by its id, the core's [`NetId`], which stays the
//! same while its token moves and changes id: where the token was last seen
//! is tried first, and the nested places of the net above are searched when
//! it is not there. A view whose net cannot be found while no firing is in
//! flight above it is gone, and every view below it with it; a reset (a new
//! net in process) takes every view.

use std::collections::BTreeMap;

use bevy::prelude::*;
use petritype::{Event, Net, NetId, PlaceId, TokenId, TransitionId};

use crate::reader::{Epoch, NetView};
use crate::remote::{Followed, GONE, InnerStatus, InnerViewId, Mirror, OuterTouch, PathStep, Peek};

/// What a view of a net in process says about a token whose body is
/// running, which nothing can read inside until it lands.
pub(crate) const IN_A_BODY: &str = "its token is in a body's hands";

/// One inner view of a net in process.
#[derive(Debug)]
struct LocalView {
    /// The inner net's id.
    net_id: u32,
    /// Its name within its token.
    name: String,
    /// The view whose net holds this one's in a token; `None` for a token
    /// of the net in process.
    parent: Option<InnerViewId>,
    /// Where its token was last seen, in the net above.
    place: PlaceId,
    token: TokenId,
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
    /// Counts the firings, at every level.
    serial: u64,
    /// Counts the touches, for their stamps.
    stamp: u64,
}

/// The net `nested_id` among the nets of `token` in `place` of `net`.
fn net_of(net: &Net, place: PlaceId, token: TokenId, id: u32) -> Option<&Net> {
    net.nested(place, token)?
        .into_iter()
        .find(|(_, inner)| inner.id().get() == id)
        .map(|(_, inner)| inner)
}

/// Where the net `id` is in `net`: where it was last seen if it is still
/// there, otherwise the first token of a nested place that holds it.
fn find(net: &Net, id: u32, seen: (PlaceId, TokenId)) -> Option<(PlaceId, TokenId, &Net)> {
    if let Some(inner) = net_of(net, seen.0, seen.1, id) {
        return Some((seen.0, seen.1, inner));
    }
    net.places()
        .filter(|(_, info)| info.nested)
        .find_map(|(place, _)| {
            net.tokens(place).find_map(|(token, _)| {
                net_of(net, place, token, id).map(|inner| (place, token, inner))
            })
        })
}

/// The name of a transition of a net in process.
fn transition_name(net: &Net, transition: TransitionId) -> Option<String> {
    net.transitions()
        .find(|(id, _)| *id == transition)
        .map(|(_, info)| info.name.to_string())
}

/// A peek into a net in process: every place with its count, and the
/// fireable transitions, read straight off it.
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
            let view = self.views.get(&level)?;
            net = find(net, view.net_id, (view.place, view.token))?.2;
        }
        Some(net)
    }

    /// As [`resolve`](LocalViews::resolve), noting where each token is now.
    fn locate<'n>(&mut self, outer: &'n Net, id: InnerViewId) -> Option<&'n Net> {
        let mut net = outer;
        for level in self.chain(id) {
            let view = self.views.get(&level)?;
            let (place, token, inner) = find(net, view.net_id, (view.place, view.token))?;
            if let Some(view) = self.views.get_mut(&level) {
                view.place = place;
                view.token = token;
            }
            net = inner;
        }
        Some(net)
    }

    /// The view of the inner net with this id, if one is open.
    fn view_of(&self, net_id: u32) -> Option<InnerViewId> {
        self.views
            .iter()
            .find(|(_, view)| view.net_id == net_id)
            .map(|(&id, _)| id)
    }

    /// The view the canvas shows, after a descend.
    pub(crate) fn canvas_view(&self) -> Option<InnerViewId> {
        self.shown.last().copied()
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
    /// its place, token and net's name, `Depot/#17/cabin > Door/#3/luggage`;
    /// a net in process has no name of its own to begin with.
    pub(crate) fn breadcrumb(&self, outer: &Net, id: InnerViewId) -> Option<String> {
        let mut levels = Vec::new();
        for level in self.chain(id) {
            let view = self.views.get(&level)?;
            // The place's name, from the net above: the net in process, or
            // the view above's mirror.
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
            levels.push(
                PathStep::token(place, view.token.to_string(), view.name.clone()).to_string(),
            );
        }
        Some(levels.join(" > "))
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
        let net_id = inner.id().get();
        if let Some(id) = self.view_of(net_id)
            && let Some(view) = self.views.get_mut(&id)
        {
            view.holds += 1;
            return Ok(id);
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
                token,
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
            },
        );
        self.revision += 1;
        Ok(id)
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
        match self.open(outer, self.canvas_view(), place, token, index) {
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

    /// Forgets the events routed in the last frame: the start of a frame.
    pub(crate) fn new_frame(&mut self) {
        for view in self.views.values_mut() {
            view.net.mirror.events.clear();
        }
    }

    /// Routes events the net in process logged to the views of the nets
    /// they happened in, at any depth, and returns the ones of the net the
    /// canvas shows, when it shows an inner one, its mirror read again.
    /// Every event an outer firing lifted from inside a token is a touch of
    /// that net when it is not one of the net's own firings.
    pub(crate) fn route(&mut self, outer: &Net, events: &[Event]) -> Option<Vec<Event>> {
        if self.outer != Some(outer.id()) {
            // A new net in process: a reset, which takes every view.
            if self.outer.is_some() {
                self.all_gone(&format!("{} reset", crate::remote::GONE_BECAUSE));
            }
            self.outer = Some(outer.id());
        }
        let canvas = self.canvas_view();
        let before = canvas.map(|id| self.events(id).len());
        if !self.views.is_empty() {
            for event in events {
                self.walk(outer, None, event);
            }
            self.claim_pending(None, None);
        }
        let canvas = canvas?;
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
            Event::Nested {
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
            // What the subnet of a subnet place logged. Routed to nothing:
            // no view is opened on a subnet yet, and this is where one would
            // get its events, by its nested id, as a token's net gets them
            // above.
            Event::Subnet { .. } => {}
            _ => {}
        }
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
        if view.read_at != inner.state_counter() || view.epoch != epoch {
            let events = std::mem::take(&mut view.net.mirror.events);
            view.net.mirror = Mirror::from_local(inner, &view.name);
            view.net.mirror.events = events;
            view.read_at = inner.state_counter();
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
        let id = nested_id.parse::<u32>().ok()?;
        net_of(above, place, token, id).map(peek_of)
    }
}

/// Starts a frame: forgets the events routed to the views in the last.
pub(crate) fn new_frame(mut views: ResMut<LocalViews>) {
    if !views.views.is_empty() {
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

    /// A desk holding a net with `Todo` 1 and 2, and `Ship` moving it to
    /// `Shipped`, both nested places.
    fn office() -> (Net, PlaceId, PlaceId) {
        let mut inner = NetBuilder::new();
        let todo = inner.place::<u32>("Todo");
        inner.seed(todo, [1, 2]);
        let inner = inner.build().expect("the inner net builds");
        let mut b = NetBuilder::new();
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
}
