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
use crate::remote::{InnerStatus, InnerViewId, OuterTouch, Peek, RemoteNet};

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
    /// Its places' counts and fireable transitions.
    Found(Peek),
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
                .unwrap_or_else(|| NetView::of_local(net)),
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

    /// The tokens of a view's net whose badges changed in this frame with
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
