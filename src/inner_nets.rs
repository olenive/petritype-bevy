//! Inner views from whichever source is present, as the presentations ask
//! for them (DESIGN §3.5).
//!
//! A remote connection keeps its inner views in [`RemoteNet`], a net in
//! process in [`LocalViews`]; the canvas, the side panel, the windows, the
//! peek, the controls and the inspector ask either through [`InnerNets`]
//! (reading) or [`InnerNetsMut`] (opening, closing, descending), so that an
//! inner view of a net in process works exactly as a remote one does, with
//! the same [`InnerViewId`]s and the same panes.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use petritype::{Event, Net, PlaceId, TokenId};

use crate::local_views::LocalViews;
use crate::mirror::NetRes;
use crate::reader::NetView;
use crate::remote::{InnerStatus, InnerViewId, OuterTouch, PathStep, Peek, RemoteNet};

/// The inner views of whichever source is present, read-only.
#[derive(SystemParam, Debug)]
pub(crate) struct InnerNets<'w> {
    remote: Option<Res<'w, RemoteNet>>,
    local: Option<Res<'w, NetRes>>,
    views: Option<Res<'w, LocalViews>>,
}

impl InnerNets<'_> {
    /// The source's inner views, or `None` while there is no source.
    pub(crate) fn get(&self) -> Option<Inners<'_>> {
        match (&self.remote, &self.local, &self.views) {
            (Some(remote), _, _) => Some(Inners::Remote(remote)),
            (None, Some(local), Some(views)) => Some(Inners::Local {
                views,
                net: &local.0,
            }),
            _ => None,
        }
    }
}

/// The inner views of whichever source is present, to open, close and
/// descend into.
#[derive(SystemParam, Debug)]
pub(crate) struct InnerNetsMut<'w> {
    remote: Option<ResMut<'w, RemoteNet>>,
    local: Option<Res<'w, NetRes>>,
    views: Option<ResMut<'w, LocalViews>>,
}

impl InnerNetsMut<'_> {
    /// The source's inner views, or `None` while there is no source.
    pub(crate) fn get(&mut self) -> Option<InnersMut<'_>> {
        match (&mut self.remote, &self.local, &mut self.views) {
            (Some(remote), _, _) => Some(InnersMut::Remote(remote)),
            (None, Some(local), Some(views)) => Some(InnersMut::Local {
                views,
                net: &local.0,
            }),
            _ => None,
        }
    }

    /// The source's inner views, read-only: what a system that changes
    /// them only now and then asks first, so that a frame it changes
    /// nothing in marks nothing changed.
    pub(crate) fn get_ref(&self) -> Option<Inners<'_>> {
        match (&self.remote, &self.local, &self.views) {
            (Some(remote), _, _) => Some(Inners::Remote(remote)),
            (None, Some(local), Some(views)) => Some(Inners::Local {
                views,
                net: &local.0,
            }),
            _ => None,
        }
    }
}

/// What holds an inner net in a place of the net that holds it (DESIGN
/// §3.5, §3.12): one of a token's nets, by its number in the token's own
/// order, or the subnet of a subnet place, which the place holds alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Holder {
    /// The net numbered `net` of `token`.
    Token {
        /// The token.
        token: TokenId,
        /// Which of its nets, from 0.
        net: usize,
    },
    /// The place's subnet.
    Subnet,
}

/// What a peek into a token's net has found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Peeked {
    /// Nothing yet: a remote peek is in the air.
    Asking,
    /// The net is gone.
    Gone,
    /// Its places' counts and enabled transitions.
    Found(Peek),
}

/// Whether an encapsulated net around a net shields it, as the library's rule
/// has it (DESIGN §3.17): from outside the nearest encapsulated net around it,
/// the program, its drivers and the runner write nothing into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Shield {
    /// Every net around it is declared exposed, or none is around it.
    None,
    /// The nearest encapsulated net around it, by the name the viewer gives it.
    By(String),
    /// A net around it is one the views have not read, or cannot place.
    Unknown,
}

/// The inner views of one source.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Inners<'a> {
    /// A remote connection's.
    Remote(&'a RemoteNet),
    /// A net in process's.
    Local { views: &'a LocalViews, net: &'a Net },
}

impl<'a> Inners<'a> {
    /// Whether these are the views of a net in process.
    pub(crate) fn is_local(self) -> bool {
        matches!(self, Inners::Local { .. })
    }

    /// Whether the controls about inner nets are offered: always for a
    /// remote net, which learns of its nested places only once loaded; for a
    /// net in process, when it has a nested place or a subnet place, or the
    /// canvas shows an inner net.
    pub(crate) fn offers_views(self) -> bool {
        match self {
            Inners::Remote(_) => true,
            Inners::Local { views, net } => {
                views.canvas_view().is_some()
                    || net.places().any(|(_, info)| info.nested || info.subnet)
            }
        }
    }

    /// The connection, for a remote source.
    pub(crate) fn remote(self) -> Option<&'a RemoteNet> {
        match self {
            Inners::Remote(remote) => Some(remote),
            Inners::Local { .. } => None,
        }
    }

    /// How a view is, or `None` for one closed and forgotten.
    pub(crate) fn status(self, id: InnerViewId) -> Option<InnerStatus> {
        match self {
            Inners::Remote(remote) => remote.inner_status(id),
            Inners::Local { views, .. } => views.status(id),
        }
    }

    /// A view of a view's net, once there is one to draw.
    pub(crate) fn net_view(self, id: InnerViewId) -> Option<NetView<'a>> {
        match self {
            Inners::Remote(remote) => remote.inner_net_view(id),
            Inners::Local { views, net } => views.net_view(net, id),
        }
    }

    /// The net the canvas shows: the loaded net or the net in process, or
    /// the inner net it descended into.
    pub(crate) fn canvas(self) -> NetView<'a> {
        match self {
            Inners::Remote(remote) => NetView::of_remote(remote),
            Inners::Local { views, net } => views
                .canvas_net_view(net)
                .unwrap_or_else(|| views.outer_view(net)),
        }
    }

    /// The events a view's net applied in this frame, read and never
    /// drained.
    pub(crate) fn events(self, id: InnerViewId) -> &'a [Event] {
        match self {
            Inners::Remote(remote) => remote.inner_events(id),
            Inners::Local { views, .. } => views.events(id),
        }
    }

    /// The tokens of a view's net whose counts changed in this frame with
    /// no event of their own; a net in process says so with an event.
    pub(crate) fn touched(self, id: InnerViewId) -> &'a [TokenId] {
        match self {
            Inners::Remote(remote) => remote.inner_touched(id),
            Inners::Local { .. } => &[],
        }
    }

    /// A view's net's name within its token, `cabin`: `""` for a token
    /// that is itself a net; `None` for a view closed.
    pub(crate) fn name(self, id: InnerViewId) -> Option<&'a str> {
        match self {
            Inners::Remote(remote) => remote
                .inner_address(id)
                .map(|address| address.name.as_str()),
            Inners::Local { views, .. } => views.name(id),
        }
    }

    /// Where a view is: `transit > Depot/#17/cabin > Door/#3/luggage`.
    pub(crate) fn breadcrumb(self, id: InnerViewId) -> Option<String> {
        match self {
            Inners::Remote(remote) => remote.inner_breadcrumb(id),
            Inners::Local { views, net } => views.breadcrumb(net, id),
        }
    }

    /// A view's firings, its net's own and those of the net above that
    /// touched it.
    pub(crate) fn fired(self, id: InnerViewId) -> Option<(u64, u64)> {
        match self {
            Inners::Remote(remote) => remote.inner_fired(id),
            Inners::Local { views, .. } => views.fired(id),
        }
    }

    /// The last touch of a view's net from above.
    pub(crate) fn outer_touch(self, id: InnerViewId) -> Option<&'a OuterTouch> {
        match self {
            Inners::Remote(remote) => remote.outer_touch(id),
            Inners::Local { views, .. } => views.outer_touch(id),
        }
    }

    /// Every view open, and every gone one still held.
    pub(crate) fn views(self) -> Vec<InnerViewId> {
        match self {
            Inners::Remote(remote) => remote.inner_views(),
            Inners::Local { views, .. } => views.views(),
        }
    }

    /// Whether a view shows its net from the history rather than live
    /// (DESIGN §3.14).
    pub(crate) fn is_kept(self, id: InnerViewId) -> bool {
        match self {
            Inners::Remote(remote) => remote.is_kept(id),
            Inners::Local { views, .. } => views.is_kept(id),
        }
    }

    /// Whether the canvas shows a net from the history rather than live.
    pub(crate) fn canvas_is_kept(self) -> bool {
        self.canvas_view().is_some_and(|id| self.is_kept(id))
    }

    /// The net of `within`, as a view reads it: an inner view's, or for
    /// `None` the loaded net's or the net in process's, whatever the canvas
    /// shows.
    pub(crate) fn view_net(self, within: Option<InnerViewId>) -> Option<NetView<'a>> {
        match (within, self) {
            (Some(id), _) => self.net_view(id),
            (None, Inners::Remote(remote)) => Some(NetView::of_outer(remote)),
            (None, Inners::Local { views, net }) => Some(views.outer_view(net)),
        }
    }

    /// What shields the net of view `id` (DESIGN §3.17): the nearest
    /// encapsulated net among the nets around it, from the one holding it
    /// outward.
    pub(crate) fn shield_of(self, id: InnerViewId) -> Shield {
        match self.holder(id) {
            Some(holder) => self.shield_within(holder),
            None => Shield::Unknown,
        }
    }

    /// What shields a net that the net of `within` holds (the loaded net
    /// or the net in process for `None`), in a token or as a subnet: that
    /// net if it is encapsulated, else the nearest encapsulated net around it,
    /// as the library finds it when the program reaches in through
    /// `nested_scope` and `subnet_scope`.
    pub(crate) fn shield_within(self, within: Option<InnerViewId>) -> Shield {
        let mut at = within;
        // A view's chain is short; the bound only guards a cycle.
        for _ in 0..256 {
            let Some(level) = at else {
                return match self.view_net(None) {
                    Some(net) if net.is_encapsulated() => Shield::By(self.loaded_name()),
                    Some(_) => Shield::None,
                    None => Shield::Unknown,
                };
            };
            let Some(net) = self.net_view(level) else {
                return Shield::Unknown;
            };
            if net.is_encapsulated() {
                return Shield::By(
                    self.level_name(level)
                        .unwrap_or_else(|| "the net around it".to_string()),
                );
            }
            match self.holder(level) {
                Some(holder) => at = holder,
                None => return Shield::Unknown,
            }
        }
        Shield::Unknown
    }

    /// The net that holds the net of view `id`, `Some(None)` for the loaded
    /// net or the net in process, `None` when the views cannot say.
    fn holder(self, id: InnerViewId) -> Option<Option<InnerViewId>> {
        match self {
            Inners::Remote(remote) => remote.inner_holder(id),
            Inners::Local { views, .. } => views.holder(id),
        }
    }

    /// What the breadcrumb calls the level of view `id`.
    fn level_name(self, id: InnerViewId) -> Option<String> {
        match self {
            Inners::Remote(remote) => remote.inner_level_name(id),
            Inners::Local { views, net } => views.level_name(net, id),
        }
    }

    /// The loaded net's name: a remote net's, the template that built a
    /// net in process, or what it is when it has neither.
    fn loaded_name(self) -> String {
        match self {
            Inners::Remote(remote) => remote
                .outer_net_name()
                .map_or_else(|| "the loaded net".to_string(), str::to_string),
            Inners::Local { net, .. } => crate::reader::local_template(net)
                .unwrap_or_else(|| "the net in process".to_string()),
        }
    }

    /// The levels the canvas descended through, outermost first, the one
    /// it shows or is about to last.
    pub(crate) fn shown_levels(self) -> Vec<InnerViewId> {
        match self {
            Inners::Remote(remote) => remote.shown_levels().to_vec(),
            Inners::Local { views, .. } => views.shown_levels().to_vec(),
        }
    }

    /// The key a view's net has in the [`Histories`](crate::Histories):
    /// its nested id, or for a net in process its own net id.
    pub(crate) fn nested_id(self, id: InnerViewId) -> Option<String> {
        match self {
            Inners::Remote(remote) => remote
                .inner_address(id)
                .map(|address| address.nested_id.clone()),
            Inners::Local { views, .. } => views.net_id(id).map(|net| net.to_string()),
        }
    }

    /// Whether a view's net lives now: a live view's does, and one shown
    /// from the history (DESIGN §3.14) does when it can be found now,
    /// anywhere in the net in process, or held by a token a mirror the
    /// connection follows knows (a subnet while the net around it lives).
    pub(crate) fn lives(self, id: InnerViewId) -> bool {
        match self {
            Inners::Remote(remote) => remote.kept_lives(id),
            Inners::Local { views, net } => {
                !views.is_kept(id)
                    || views
                        .net_id(id)
                        .is_some_and(|inner| crate::local_views::path_to(net, inner).is_some())
            }
        }
    }

    /// The view the canvas reads, if it reads one.
    pub(crate) fn canvas_view(self) -> Option<InnerViewId> {
        match self {
            Inners::Remote(remote) => remote.canvas_net(),
            Inners::Local { views, .. } => views.canvas_view(),
        }
    }

    /// The view the canvas shows or is about to, after a descend.
    pub(crate) fn shown(self) -> Option<InnerViewId> {
        match self {
            Inners::Remote(remote) => remote.shown_inner(),
            Inners::Local { views, .. } => views.canvas_view(),
        }
    }

    /// What the canvas's status line says about the last descend or ascend.
    pub(crate) fn notice(self) -> Option<&'a str> {
        match self {
            Inners::Remote(remote) => remote.notice(),
            Inners::Local { views, .. } => views.notice(),
        }
    }

    /// Moves whenever something about the views changes that no version
    /// says.
    pub(crate) fn revision(self) -> u64 {
        match self {
            Inners::Remote(remote) => remote.revision(),
            Inners::Local { views, .. } => views.revision(),
        }
    }

    /// Why a descend into the net numbered `net` of `token`, in `place` of
    /// the net the canvas shows, would do nothing; what a window and the
    /// side panel ask too.
    pub(crate) fn descend_blocker(
        self,
        place: PlaceId,
        token: TokenId,
        net: usize,
    ) -> Option<String> {
        match self {
            Inners::Remote(remote) => remote.descend_net_blocker(place, token, net),
            Inners::Local { views, net: outer } => views.descend_blocker(outer, place, token, net),
        }
    }

    /// Why a descend into the subnet of `place`, a place of the net the
    /// canvas shows, would do nothing; what a window and the side panel ask
    /// too (DESIGN §3.12).
    pub(crate) fn subnet_blocker(self, place: PlaceId) -> Option<String> {
        match self {
            Inners::Remote(remote) => remote.descend_subnet_blocker(place),
            Inners::Local { views, net } => views.descend_subnet_blocker(net, place),
        }
    }

    /// Why a descend into the net `holder` names in `place` of the net the
    /// canvas shows would do nothing, whichever kind of holder it is.
    pub(crate) fn blocker(self, place: PlaceId, holder: Holder) -> Option<String> {
        match holder {
            Holder::Token { token, net } => self.descend_blocker(place, token, net),
            Holder::Subnet => self.subnet_blocker(place),
        }
    }

    /// What a peek into the net `nested_id` of `token`, in `place` of the
    /// net the canvas shows, has found: a remote peek's last answer, or a
    /// net in process read now.
    pub(crate) fn peek(self, place: PlaceId, token: TokenId, nested_id: &str) -> Peeked {
        match self {
            Inners::Remote(remote) => {
                if remote.peek_gone(nested_id) {
                    Peeked::Gone
                } else {
                    remote
                        .peek_answer(nested_id)
                        .cloned()
                        .map_or(Peeked::Asking, Peeked::Found)
                }
            }
            Inners::Local { views, net } => views
                .peek(net, views.canvas_view(), place, token, nested_id)
                .map_or(Peeked::Gone, Peeked::Found),
        }
    }

    /// Whether a peek is current: a remote answer that no event of its net
    /// has outdated, or any read of a net in process.
    pub(crate) fn peek_is_current(self, nested_id: &str) -> bool {
        match self {
            Inners::Remote(remote) => remote.peek_is_current(nested_id),
            Inners::Local { .. } => true,
        }
    }
}

/// The inner views of one source, to change.
#[derive(Debug)]
pub(crate) enum InnersMut<'a> {
    /// A remote connection's.
    Remote(&'a mut RemoteNet),
    /// A net in process's.
    Local {
        views: &'a mut LocalViews,
        net: &'a Net,
    },
}

impl InnersMut<'_> {
    /// The same views, read-only.
    pub(crate) fn as_ref(&self) -> Inners<'_> {
        match self {
            InnersMut::Remote(remote) => Inners::Remote(remote),
            InnersMut::Local { views, net } => Inners::Local { views, net },
        }
    }

    /// Shows the net numbered `net` of `token`, in `place` of the net the
    /// canvas shows, on the canvas, one level down; whether it will.
    pub(crate) fn descend(&mut self, place: PlaceId, token: TokenId, net: usize) -> bool {
        match self {
            InnersMut::Remote(remote) => remote.descend_net(place, token, net),
            InnersMut::Local { views, net: outer } => views.descend(outer, place, token, net),
        }
    }

    /// Shows the subnet of the subnet place `place` of the net the canvas
    /// shows on the canvas, one level down; whether it will (DESIGN §3.12).
    pub(crate) fn descend_subnet(&mut self, place: PlaceId) -> bool {
        match self {
            InnersMut::Remote(remote) => remote.descend_subnet(place),
            InnersMut::Local { views, net } => views.descend_subnet(net, place),
        }
    }

    /// Shows the net `holder` names in `place` of the net the canvas shows,
    /// one level down, whichever kind of holder it is.
    pub(crate) fn descend_to(&mut self, place: PlaceId, holder: Holder) -> bool {
        match holder {
            Holder::Token { token, net } => self.descend(place, token, net),
            Holder::Subnet => self.descend_subnet(place),
        }
    }

    /// Shows on the canvas, one level down, the inner net `nested_id` as the
    /// history kept it, `shape` ([`open_kept`](InnersMut::open_kept));
    /// whether it will.
    pub(crate) fn descend_kept(
        &mut self,
        place: PlaceId,
        token: Option<TokenId>,
        nested_id: &str,
        shape: &crate::histories::Shape,
    ) -> bool {
        let within = self.as_ref().canvas_view();
        let Some(id) = self.open_kept(within, place, token, nested_id, shape) else {
            return false;
        };
        match self {
            InnersMut::Remote(remote) => remote.show_opened(id),
            InnersMut::Local { views, .. } => views.show_opened(id),
        }
        true
    }

    /// Opens and holds a view of the inner net `nested_id` as the history
    /// kept it, `shape` (DESIGN §3.14): held in `place` of the net of
    /// `within` (the loaded net or the net in process for `None`) by `token`
    /// at the moment shown, or as the subnet of `place` for `None`, one
    /// level below `within`, which it holds. Its path is the one it had
    /// then: `within`'s, and that place and token. `None` for a shape that
    /// cannot stand for a net of this source.
    pub(crate) fn open_kept(
        &mut self,
        within: Option<InnerViewId>,
        place: PlaceId,
        token: Option<TokenId>,
        nested_id: &str,
        shape: &crate::histories::Shape,
    ) -> Option<InnerViewId> {
        let place_name = self
            .as_ref()
            .view_net(within)
            .and_then(|net| net.place(place))
            .map(|info| info.name)
            .unwrap_or_default();
        match self {
            InnersMut::Remote(remote) => {
                let above: Vec<PathStep> = within
                    .and_then(|id| remote.inner_address(id))
                    .map(|address| address.path.clone())
                    .unwrap_or_default();
                let step = match token {
                    Some(token) => {
                        PathStep::token(place_name, token.get().to_string(), &shape.name)
                    }
                    None => PathStep::subnet(place_name),
                };
                let mut path = above;
                path.push(step);
                let address = crate::remote::Address {
                    nested_id: nested_id.to_string(),
                    path,
                    name: shape.name.clone(),
                };
                Some(remote.open_kept(within, address, shape.mirror.clone()))
            }
            InnersMut::Local { views, .. } => {
                let (Ok(id), Some(epoch)) = (nested_id.parse::<u64>(), shape.epoch) else {
                    return None;
                };
                Some(views.open_kept(
                    within,
                    (place, token),
                    &shape.name,
                    id,
                    shape.mirror.clone(),
                    epoch,
                ))
            }
        }
    }

    /// Opens, or holds, a live view of the net `holder` names in `place` of
    /// the net of `within` (the loaded net or the net in process for
    /// `None`), whatever the canvas shows: what a pane drilling down from
    /// its own net opens (DESIGN §3.5).
    pub(crate) fn open_within(
        &mut self,
        within: Option<InnerViewId>,
        place: PlaceId,
        holder: Holder,
    ) -> Result<InnerViewId, String> {
        match (self, holder) {
            (InnersMut::Remote(remote), Holder::Token { token, net }) => {
                remote.open_inner_net(within, place, token, net)
            }
            (InnersMut::Remote(remote), Holder::Subnet) => remote.open_subnet(within, place),
            (InnersMut::Local { views, net: outer }, Holder::Token { token, net }) => {
                views.open(outer, within, place, token, net)
            }
            (InnersMut::Local { views, net: outer }, Holder::Subnet) => {
                views.open_subnet(outer, within, place)
            }
        }
    }

    /// The view a pane holds, as it is to be once the history goes off
    /// (DESIGN §3.14): a live view as it is; one shown from the history,
    /// released for a live view of its net where it lives now, or released
    /// with why not when it lives no more ([`GONE`](crate::remote::GONE)).
    pub(crate) fn relive(&mut self, view: InnerViewId) -> Result<InnerViewId, String> {
        let inner = self.as_ref();
        if !inner.is_kept(view) {
            return Ok(view);
        }
        let living = inner.lives(view);
        let nested_id = inner.nested_id(view);
        let name = inner.name(view).unwrap_or_default().to_string();
        let opened = match (living, nested_id, &mut *self) {
            (true, Some(nested_id), InnersMut::Local { views, net }) => nested_id
                .parse::<u64>()
                .ok()
                .and_then(|id| views.open_live(net, id)),
            (true, Some(nested_id), InnersMut::Remote(remote)) => {
                Some(remote.open_by_id(&nested_id, &name))
            }
            _ => None,
        };
        self.close(view);
        opened.ok_or_else(|| crate::remote::GONE.to_string())
    }

    /// Takes the canvas off the levels it shows from the history (DESIGN
    /// §3.14), as the history going off does: back up to the level below
    /// the outermost of them, which lives; then the deepest of them whose
    /// net lives is shown live, where it is now ([`show_live`]), and when
    /// none does the status line says the canvas went up to the nearest net
    /// that lives ([`UP_TO_LIVE`]). Whether the canvas showed one.
    ///
    /// [`show_live`]: InnersMut::show_live
    /// [`UP_TO_LIVE`]: crate::histories::UP_TO_LIVE
    pub(crate) fn leave_kept(&mut self) -> bool {
        let inner = self.as_ref();
        let shown = inner.shown_levels();
        let Some(first) = shown.iter().position(|&id| inner.is_kept(id)) else {
            return false;
        };
        let living = shown[first..]
            .iter()
            .rev()
            .find(|&&id| inner.lives(id))
            .and_then(|&id| {
                Some((
                    inner.nested_id(id)?,
                    inner.name(id).unwrap_or_default().to_string(),
                ))
            });
        for _ in first..shown.len() {
            self.ascend();
        }
        match living {
            Some((nested_id, name)) => {
                self.show_live(&nested_id, &name);
            }
            None => self.set_notice(crate::histories::UP_TO_LIVE.to_string()),
        }
        true
    }

    /// Shows the inner net `nested_id`, called `name`, live on the canvas
    /// where it is now: one level down when a token or a subnet place of the
    /// net the canvas shows holds it; else, in process, down its whole path
    /// from the net in process, and remotely as a view of its own, read by
    /// its nested id, its path the one its state gives, from the loaded
    /// net. Whether it will.
    fn show_live(&mut self, nested_id: &str, name: &str) -> bool {
        if let Some((place, token, at)) = crate::histories::live_holder(self.as_ref(), nested_id) {
            return self.descend(place, token, at);
        }
        let canvas = self.as_ref().canvas();
        let subnet_place = canvas
            .places()
            .into_iter()
            .find(|place| {
                canvas
                    .subnet(place.id)
                    .is_some_and(|subnet| subnet.nested_id == nested_id)
            })
            .map(|place| place.id);
        if let Some(place) = subnet_place {
            return self.descend_subnet(place);
        }
        match self {
            InnersMut::Local { views, net } => nested_id
                .parse::<u64>()
                .is_ok_and(|id| views.show_live(net, id)),
            InnersMut::Remote(remote) => {
                while remote.ascend() {}
                remote.descend_by_id(nested_id, name)
            }
        }
    }

    /// Goes one level back up; whether the canvas showed an inner net.
    pub(crate) fn ascend(&mut self) -> bool {
        match self {
            InnersMut::Remote(remote) => remote.ascend(),
            InnersMut::Local { views, .. } => views.ascend(),
        }
    }

    /// Opens, or holds, a view of the net numbered `net` of `token`, in
    /// `place` of the net the canvas shows: what the side panel and a
    /// window hold.
    pub(crate) fn open(
        &mut self,
        place: PlaceId,
        token: TokenId,
        net: usize,
    ) -> Result<InnerViewId, String> {
        if let Some(reason) = self.as_ref().descend_blocker(place, token, net) {
            return Err(reason);
        }
        match self {
            InnersMut::Remote(remote) => {
                let within = remote.canvas_net();
                remote.open_inner_net(within, place, token, net)
            }
            InnersMut::Local { views, net: outer } => {
                let within = views.canvas_view();
                views.open(outer, within, place, token, net)
            }
        }
    }

    /// Opens, or holds, a view of the subnet of the subnet place `place` of
    /// the net the canvas shows: what the side panel and a window hold for
    /// a selected subnet place (DESIGN §3.12).
    pub(crate) fn open_subnet(&mut self, place: PlaceId) -> Result<InnerViewId, String> {
        if let Some(reason) = self.as_ref().subnet_blocker(place) {
            return Err(reason);
        }
        match self {
            InnersMut::Remote(remote) => {
                let within = remote.canvas_net();
                remote.open_subnet(within, place)
            }
            InnersMut::Local { views, net: outer } => {
                let within = views.canvas_view();
                views.open_subnet(outer, within, place)
            }
        }
    }

    /// Opens, or holds, a view of the net `holder` names in `place` of the
    /// net the canvas shows, whichever kind of holder it is.
    pub(crate) fn open_at(
        &mut self,
        place: PlaceId,
        holder: Holder,
    ) -> Result<InnerViewId, String> {
        match holder {
            Holder::Token { token, net } => self.open(place, token, net),
            Holder::Subnet => self.open_subnet(place),
        }
    }

    /// Opens, or holds, a view of the subnet of the subnet place `place` of
    /// the loaded net, or the net in process, whatever the canvas shows:
    /// what an [`OpenSubnetWindow`](crate::OpenSubnetWindow) asks.
    pub(crate) fn open_outer_subnet(&mut self, place: PlaceId) -> Result<InnerViewId, String> {
        match self {
            InnersMut::Remote(remote) => remote.open_subnet(None, place),
            InnersMut::Local { views, net: outer } => views.open_subnet(outer, None, place),
        }
    }

    /// Opens, or holds, a view of the net numbered `net` of `token`, in
    /// `place` of the loaded net, or the net in process, whatever the canvas
    /// shows: what an [`OpenInnerWindow`](crate::OpenInnerWindow) asks.
    pub(crate) fn open_outer(
        &mut self,
        place: PlaceId,
        token: TokenId,
        net: usize,
    ) -> Result<InnerViewId, String> {
        match self {
            InnersMut::Remote(remote) => remote.open_inner_net(None, place, token, net),
            InnersMut::Local { views, net: outer } => views.open(outer, None, place, token, net),
        }
    }

    /// Releases one hold of a view.
    pub(crate) fn close(&mut self, id: InnerViewId) {
        match self {
            InnersMut::Remote(remote) => remote.close_inner(id),
            InnersMut::Local { views, .. } => views.close(id),
        }
    }

    /// Puts something on the canvas's status line.
    pub(crate) fn set_notice(&mut self, notice: String) {
        match self {
            InnersMut::Remote(remote) => remote.set_notice(notice),
            InnersMut::Local { views, .. } => views.set_notice(notice),
        }
    }
}
