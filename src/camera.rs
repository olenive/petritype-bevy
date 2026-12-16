//! The camera: framing the net, and panning and zooming it with the mouse.
//!
//! [`ViewCamera`] says whether the camera follows the net by itself. While
//! [`auto_fit`](ViewCamera::auto_fit) is on, the camera frames the whole
//! drawing in the free part of the window (below the control bar, left of
//! the inspector and the side panel and right of the filter bar while they
//! are open) and reframes whenever the layout, the window size, the
//! inspector, the side panel, their widths ([`PanelWidths`]), the filter
//! bar or the [`FitMargin`] changes.
//! The first pan or zoom turns it off; `F`, the Fit button and Reset turn
//! it back on.
//!
//! An app that draws its own UI over the window (a toolbar under the control
//! bar, say) sets [`FitMargin`] to the room that UI takes, and the fit
//! avoids it too.
//!
//! The maths is in plain functions ([`zoom_about`], [`fit_room`],
//! [`fit_view`], [`centre_in_room`], [`FitMargin::shrink`],
//! [`screen_to_world`]) so that it can be tested without a window.
//! [`CameraPlugin`] itself needs a primary `Window`, a `Camera2d`
//! with an orthographic projection, and the mouse and keyboard input
//! resources; under `DefaultPlugins` all of those are there, and a test can
//! provide them by hand.

use bevy::ecs::system::SystemParam;
use bevy::input::gestures::PinchGesture;
use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use petritype::PlaceId;
use petritype_layout::{Direction, Layout};

use crate::controls::{BAR_HEIGHT, ControlButton, key_pressed};
use crate::convert::ToBevy;
use crate::dividers::{DividerDrag, PanelWidths};
use crate::filter::FilterBar;
use crate::filter_bar::FILTER_BAR_WIDTH;
use crate::inner_nets::InnerNets;
use crate::inner_views::SidePanel;
use crate::legend::LegendDraft;
use crate::mirror::{LayoutRes, MirrorSystems};
use crate::remote::InnerViewId;
use crate::render::ViewCameraFilter;
use crate::reset::ResetNet;
use crate::selection::{CanvasClick, Inspector};
use crate::speed::SpeedDraft;
use crate::view::{ViewFilter, ViewIndex};

/// The inspector panel's width by default, in logical pixels: the line at
/// its left edge drags it wider or narrower ([`PanelWidths`]).
pub const INSPECTOR_WIDTH: f32 = 300.0;
/// Room left of a top-down drawing for the place names.
const LABEL_ROOM: f32 = 140.0;
/// Room around the drawing when the camera frames it.
const FRAME_MARGIN: f32 = 30.0;
/// How far the pointer may move between press and release, in logical
/// pixels, for the press to count as a click rather than a drag.
pub const CLICK_SLOP: f32 = 4.0;
/// How far in or out the view may be zoomed, as a multiple of the scale
/// that fits the whole net: from 20 times closer to 20 times further.
pub const ZOOM_RANGE: f32 = 20.0;
/// How much one line of a mouse wheel zooms: 10% per notch.
const ZOOM_PER_LINE: f32 = 0.1;
/// How much one pixel of a trackpad scroll zooms.
const ZOOM_PER_PIXEL: f32 = 0.0025;

/// Whether the camera frames the net by itself, and the scale that frames
/// it.
///
/// Read it to know whether the user has moved the view; call
/// [`fit`](ViewCamera::fit) to put the camera back on the whole net. Each
/// pane's camera (the side panel's, an inner window's) keeps one of its
/// own, which its pans and zooms turn off and `F` over the pane turns back
/// on (DESIGN §3.5).
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct ViewCamera {
    /// While true, the camera frames the whole net and reframes whenever
    /// the layout, the window size or the inspector changes. A pan or a
    /// zoom turns it off.
    pub auto_fit: bool,
    /// The orthographic scale that frames the whole net in the window as it
    /// is now; zooming is clamped relative to it.
    fit_scale: f32,
    /// Set by [`fit`](ViewCamera::fit): reframe on the next frame even if
    /// nothing else changed.
    refit: bool,
}

impl Default for ViewCamera {
    fn default() -> Self {
        Self {
            auto_fit: true,
            fit_scale: 1.0,
            refit: true,
        }
    }
}

impl ViewCamera {
    /// Frames the whole net now, and keeps doing so until the next pan or
    /// zoom: what `F`, the Fit button and Reset do.
    pub fn fit(&mut self) {
        self.auto_fit = true;
        self.refit = true;
    }

    /// The scale that frames the whole net in the window as it is now. One
    /// before the first frame is framed.
    pub fn fit_scale(&self) -> f32 {
        self.fit_scale
    }

    /// The smallest and largest scale a zoom may reach.
    pub fn scale_limits(&self) -> (f32, f32) {
        (self.fit_scale / ZOOM_RANGE, self.fit_scale * ZOOM_RANGE)
    }

    /// Records the scale that frames the drawing now, which the zoom
    /// limits hang off.
    pub(crate) fn set_fit_scale(&mut self, scale: f32) {
        if self.fit_scale != scale {
            self.fit_scale = scale;
        }
    }

    /// Takes a fit asked for since the last frame.
    pub(crate) fn take_refit(&mut self) -> bool {
        std::mem::take(&mut self.refit)
    }
}

/// Which drawing the wheel, a drag and `F` are for: the canvas, the side
/// panel's drawing, or an inner window's (DESIGN §3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Aim {
    /// The canvas, or nothing in particular.
    #[default]
    Canvas,
    /// The side panel's drawing.
    Panel,
    /// The inner window with this `Window` entity.
    Window(Entity),
}

/// Where the pointer is, and which window has the keys, as the panes see
/// them: kept by `RenderPlugin`'s panes each frame, read by the canvas's
/// camera, which leaves a wheel, a drag or an `F` aimed at a pane alone.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct PaneAim {
    /// What the pointer is over.
    pub(crate) pointer: Aim,
    /// Which drawing a key is for: an inner window that has the focus, or
    /// whatever the pointer is over.
    pub(crate) keys: Aim,
}

/// What the pointer is over: the side panel's drawing (`panel`, its
/// viewport, when unfolded) or the canvas when it is in the main window
/// at `primary`; otherwise the first inner window it is in.
pub(crate) fn aim(
    primary: Option<Vec2>,
    panel: Option<Rect>,
    windows: impl IntoIterator<Item = (Entity, bool)>,
) -> Aim {
    if let Some(cursor) = primary {
        return if panel.is_some_and(|rect| rect.contains(cursor)) {
            Aim::Panel
        } else {
            Aim::Canvas
        };
    }
    windows
        .into_iter()
        .find_map(|(window, has_cursor)| has_cursor.then_some(Aim::Window(window)))
        .unwrap_or_default()
}

/// Zooms a pane's camera, at `camera` with scale `scale`, by `factor`
/// about the pointer at `cursor` in a viewport of size `size` (both in
/// logical pixels, the viewport's own, origin top left), within `limits`:
/// the canvas's [`zoom_about`], in the pane's viewport.
pub(crate) fn zoom_pane(
    camera: Vec2,
    scale: f32,
    cursor: Vec2,
    size: Vec2,
    factor: f32,
    limits: (f32, f32),
) -> (Vec2, f32) {
    let anchor = screen_to_world(cursor, size, camera, scale);
    zoom_about(camera, scale, anchor, factor, limits)
}

/// Where a camera at `camera` with scale `scale` goes when the pointer
/// drags the drawing by `delta` logical pixels: the drawing follows the
/// pointer, so the camera goes the other way (screen y grows downward,
/// world y upward).
pub(crate) fn pan(camera: Vec2, scale: f32, delta: Vec2) -> Vec2 {
    camera + Vec2::new(-delta.x, delta.y) * scale
}

/// Where the pointer is, as far as the canvas is concerned: over a piece of
/// UI (the control bar, a button, the inspector, a line beside a panel),
/// which takes the wheel and the clicks for itself, or over the drawing.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UiPointer {
    /// Over any UI node that has an `Interaction`, or holding a line
    /// beside a panel wherever it has gone since the press.
    pub over_ui: bool,
    /// Over the inspector panel in particular, whose content the wheel
    /// scrolls.
    pub over_panel: bool,
}

/// Marks the inspector panel's root, so the pointer tracking can tell it
/// from the control bar.
#[derive(Component, Debug, Clone, Copy, Default)]
pub(crate) struct InspectorRoot;

/// A press of the left or middle button on the canvas, until its release.
#[derive(Debug, Clone, Copy)]
struct Press {
    button: MouseButton,
    start: Vec2,
    last: Vec2,
    dragging: bool,
}

/// Framing, panning and zooming. Added by
/// [`RenderPlugin`](crate::RenderPlugin).
///
/// - The wheel (lines or pixels) and the trackpad pinch zoom about the
///   pointer: the point of the drawing under it stays under it.
/// - A left or middle drag pans. A left press and release that moved less
///   than [`CLICK_SLOP`] is a click instead, sent as a [`CanvasClick`].
/// - Neither starts over UI: a wheel over the inspector scrolls the
///   inspector.
/// - `F` (or [`ViewCamera::fit`]) and every [`ResetNet`] frame the net
///   again.
#[derive(Debug, Default, Clone, Copy)]
pub struct CameraPlugin;

impl Plugin for CameraPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ViewCamera>()
            .init_resource::<FitMargin>()
            .init_resource::<UiPointer>()
            .init_resource::<PaneAim>()
            .add_message::<CanvasClick>()
            .add_message::<ResetNet>()
            .add_message::<MouseWheel>()
            .add_message::<PinchGesture>()
            .add_systems(
                Update,
                (
                    (
                        track_ui_pointer,
                        fit_requests,
                        refit_on_filter,
                        refit_on_address,
                        zoom,
                        drag,
                    )
                        .chain()
                        .before(MirrorSystems::Refresh),
                    fit_camera.after(MirrorSystems::Refresh),
                ),
            );
    }
}

/// The world point under a pointer at `cursor` (logical pixels, origin top
/// left, y down) in a window of size `window`, for a 2D camera at `camera`
/// with orthographic scale `scale`.
///
/// This is what `Camera::viewport_to_world_2d` computes for the camera this
/// crate sets up (the whole window, unrotated, scaled by window size);
/// written out so that it needs no render state.
pub fn screen_to_world(cursor: Vec2, window: Vec2, camera: Vec2, scale: f32) -> Vec2 {
    camera + Vec2::new(cursor.x - window.x / 2.0, window.y / 2.0 - cursor.y) * scale
}

/// Zooms a camera at `camera` with scale `scale` by `factor` (below one
/// zooms in), keeping the world point `anchor` where it is on screen. The
/// new scale is clamped to `limits`; returns the new camera position and
/// scale.
///
/// Every world point `p` is drawn at `(p - camera) / scale` from the
/// window's centre, so `anchor` stays put exactly when
/// `(anchor - camera') / scale' == (anchor - camera) / scale`.
pub fn zoom_about(
    camera: Vec2,
    scale: f32,
    anchor: Vec2,
    factor: f32,
    limits: (f32, f32),
) -> (Vec2, f32) {
    let (low, high) = limits;
    let wanted = scale * factor;
    let new_scale = if low <= high {
        wanted.clamp(low, high)
    } else {
        wanted
    };
    if !new_scale.is_finite() || new_scale <= 0.0 || !scale.is_finite() || scale <= 0.0 {
        return (camera, scale);
    }
    let camera = anchor + (camera - anchor) * (new_scale / scale);
    (camera, new_scale)
}

/// Room the fit keeps clear on each side of the canvas, in logical pixels,
/// on top of what the canvas already leaves out of the window: the control
/// bar, and the inspector, the side panel and the filter bar while they are
/// open.
///
/// Insert it when the app puts its own UI over the window, so that the
/// fitted net is never covered: `top` is measured from the bottom of the
/// control bar, and `right` and `left` from the canvas's edges. The default
/// is zero on every side, which leaves the fit as it was. Auto-fit, `F`, the
/// Fit button and Reset all use it, and changing it reframes the camera
/// (while [`auto_fit`](ViewCamera::auto_fit) is on). It does not move the
/// camera by itself, and does not stop a pan or a zoom going under the
/// app's UI.
/// Negative amounts count as zero, and the margins never leave the drawing
/// less than one pixel of room.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq)]
pub struct FitMargin {
    /// Room kept clear below the control bar.
    pub top: f32,
    /// Room kept clear at the canvas's right edge, which stands in from the
    /// window's by the inspector and the side panel while they are open.
    pub right: f32,
    /// Room kept clear at the bottom of the window.
    pub bottom: f32,
    /// Room kept clear at the canvas's left edge, which stands in from the
    /// window's by the filter bar while it is open.
    pub left: f32,
}

impl FitMargin {
    /// The same `amount` on every side.
    pub fn all(amount: f32) -> Self {
        Self {
            top: amount,
            right: amount,
            bottom: amount,
            left: amount,
        }
    }

    /// `room` (from [`fit_room`]) with the margins taken off its edges.
    pub fn shrink(self, room: Rect) -> Rect {
        let min = room.min + Vec2::new(self.left.max(0.0), self.top.max(0.0));
        let max = room.max - Vec2::new(self.right.max(0.0), self.bottom.max(0.0));
        // Margins cannot take all of the room: keep a pixel, on the near
        // side of where the room started.
        let max = max.max(min + Vec2::ONE);
        Rect::from_corners(min, max)
    }
}

/// The part of a window of size `window` the drawing may use while the
/// filter bar and the side panel are closed, in logical pixels with the
/// origin top left: below the control bar, and left of the inspector when
/// it is open, at its default width, [`INSPECTOR_WIDTH`], or narrower
/// where the window leaves the canvas less than
/// [`LEAST_CANVAS_WIDTH`](crate::LEAST_CANVAS_WIDTH) beside it. An app's
/// own [`FitMargin`] comes off this.
pub fn fit_room(window: Vec2, inspector_open: bool) -> Rect {
    canvas_room(
        window,
        Edges::new(
            PanelWidths::default(),
            Some(window.x),
            false,
            inspector_open,
            false,
        ),
    )
}

/// The canvas's part of a window of size `window`, in logical pixels with
/// the origin top left: below the control bar, and between the edges
/// `edges` puts it at, right of the filter bar while it is open and left of
/// the inspector and the side panel while they are open. It keeps at least
/// a pixel each way. An app's own [`FitMargin`] comes off this.
pub(crate) fn canvas_room(window: Vec2, edges: Edges) -> Rect {
    let left = edges.left;
    let right = window.x - edges.right();
    let min = Vec2::new(left, BAR_HEIGHT);
    let max = Vec2::new(right.max(left + 1.0), window.y.max(BAR_HEIGHT + 1.0));
    Rect::from_corners(min, max)
}

/// How far the canvas's left edge stands in from the window's, in logical
/// pixels: the filter bar's width while it is open.
pub(crate) fn canvas_left_inset(filter_bar_open: bool) -> f32 {
    if filter_bar_open {
        FILTER_BAR_WIDTH
    } else {
        0.0
    }
}

/// Where the canvas's edges stand in the main window, and how wide the
/// panels beside it are drawn, in logical pixels: the one place the
/// panels' widths become the canvas's insets. Everything placed from the
/// canvas's edges reads them from here, through [`CanvasEdges`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Edges {
    /// How far the canvas's left edge stands in from the window's
    /// ([`canvas_left_inset`]).
    pub(crate) left: f32,
    /// The side panel's width as drawn while it is unfolded, and as it
    /// would be drawn while it is folded.
    pub(crate) side: f32,
    /// Whether the side panel is unfolded.
    pub(crate) side_open: bool,
    /// The inspector's width as drawn while it is open, and as it would be
    /// drawn while it is closed.
    pub(crate) inspector: f32,
    /// Whether the inspector is open.
    pub(crate) inspector_open: bool,
}

impl Edges {
    /// The edges in a window `window` wide, `None` without one, for the
    /// panels set to `widths` ([`PanelWidths::fitted`]), with the filter
    /// bar, the inspector and the side panel open or not. Without a window
    /// the panels are drawn at the widths they are set to.
    pub(crate) fn new(
        widths: PanelWidths,
        window: Option<f32>,
        filter_bar_open: bool,
        inspector_open: bool,
        side_open: bool,
    ) -> Self {
        let left = canvas_left_inset(filter_bar_open);
        let room = window.map_or(f32::INFINITY, |width| width - left);
        let fitted = widths.fitted(room, inspector_open, side_open);
        Self {
            left,
            side: fitted.side,
            side_open,
            inspector: fitted.inspector,
            inspector_open,
        }
    }

    /// How far the canvas's right edge stands in from the window's: the
    /// inspector's width while it is open, and the side panel's, left of
    /// it, while that is unfolded.
    pub(crate) fn right(self) -> f32 {
        self.side_right() + if self.side_open { self.side } else { 0.0 }
    }

    /// How far the side panel's right edge stands in from the window's:
    /// the inspector's width while it is open, and none while it is closed.
    /// It is the canvas's right edge while the panel is folded.
    pub(crate) fn side_right(self) -> f32 {
        if self.inspector_open {
            self.inspector
        } else {
            0.0
        }
    }
}

/// What [`Edges`] are made from: the primary window's width, the
/// [`PanelWidths`], and whether the filter bar, the inspector and the side
/// panel are open, each counting as absent, or closed, where the app has
/// none.
#[derive(SystemParam)]
pub(crate) struct CanvasEdges<'w, 's> {
    windows: Query<'w, 's, &'static Window, With<PrimaryWindow>>,
    widths: Option<Res<'w, PanelWidths>>,
    filter_bar: Option<Res<'w, FilterBar>>,
    inspector: Option<Res<'w, Inspector>>,
    side: Option<Res<'w, SidePanel>>,
}

impl CanvasEdges<'_, '_> {
    /// The edges as things stand this frame.
    pub(crate) fn get(&self) -> Edges {
        Edges::new(
            self.widths.as_deref().copied().unwrap_or_default(),
            self.windows.single().ok().map(Window::width),
            self.filter_bar.as_deref().is_some_and(|bar| bar.open),
            self.inspector
                .as_deref()
                .is_some_and(|inspector| inspector.open),
            self.side.as_deref().is_some_and(|side| side.open),
        )
    }
}

/// The camera position and scale that show `bounds` (world coordinates)
/// as large as possible, centred in `room` (window coordinates, from
/// [`fit_room`]) of a window of size `window`.
pub fn fit_view(bounds: Rect, window: Vec2, room: Rect) -> (Vec2, f32) {
    let size = room.size().max(Vec2::ONE);
    let scale = (bounds.width() / size.x)
        .max(bounds.height() / size.y)
        .max(f32::EPSILON);
    (centre_in_room(bounds.center(), room, window, scale), scale)
}

/// Where a camera stands for `target`, a point in the world, to be drawn at
/// the centre of `room`, a part of a view `size` big, both in logical
/// pixels with the origin top left, at `scale` world units a pixel. The
/// camera's position is the world point at the view's centre, so it stands
/// off `target` by the room's centre's offset from the view's, scaled, with
/// the screen's y down and the world's up.
pub(crate) fn centre_in_room(target: Vec2, room: Rect, size: Vec2, scale: f32) -> Vec2 {
    let offset = Vec2::new(
        room.center().x - size.x / 2.0,
        size.y / 2.0 - room.center().y,
    );
    target - offset * scale
}

/// Keeps [`UiPointer`] up to date from the UI's `Interaction`s: anything
/// hovered or pressed means the pointer belongs to the UI, and so does a
/// line beside a panel held since a press on it, wherever the pointer has
/// gone.
pub(crate) fn track_ui_pointer(
    nodes: Query<(&Interaction, Has<InspectorRoot>)>,
    lines: Option<Res<DividerDrag>>,
    mut pointer: ResMut<UiPointer>,
) {
    let mut now = UiPointer {
        over_ui: lines.is_some_and(|lines| lines.takes_pointer()),
        over_panel: false,
    };
    for (interaction, panel) in &nodes {
        if *interaction != Interaction::None {
            now.over_ui = true;
            now.over_panel |= panel;
        }
    }
    pointer.set_if_neq(now);
}

/// `F` and [`ResetNet`] frame the net again; an `F` for a pane (pressed in
/// an inner window, or with the pointer over the side panel) is the pane's,
/// and one typed into the speed control's box or a legend row's is
/// nobody's.
fn fit_requests(
    keys: Res<ButtonInput<KeyCode>>,
    aim: Res<PaneAim>,
    draft: Option<Res<SpeedDraft>>,
    legend: Option<Res<LegendDraft>>,
    mut resets: MessageReader<ResetNet>,
    mut camera: ResMut<ViewCamera>,
) {
    let reset = resets.read().count() > 0;
    let typing =
        draft.is_some_and(|draft| draft.editing()) || legend.is_some_and(|draft| draft.editing());
    let fit = key_pressed(&keys, ControlButton::Fit) && aim.keys == Aim::Canvas && !typing;
    if fit || reset {
        camera.fit();
    }
}

/// The scale factor a wheel event asks for: below one zooms in.
pub(crate) fn wheel_factor(unit: MouseScrollUnit, y: f32) -> f32 {
    let per = match unit {
        MouseScrollUnit::Line => ZOOM_PER_LINE,
        MouseScrollUnit::Pixel => ZOOM_PER_PIXEL,
    };
    (-y * per).exp()
}

/// The wheel and the pinch zoom about the pointer, unless it is over UI,
/// a pane, or in another window.
fn zoom(
    mut wheel: MessageReader<MouseWheel>,
    mut pinch: MessageReader<PinchGesture>,
    pointer: Res<UiPointer>,
    aim: Res<PaneAim>,
    windows: Query<(Entity, &Window), With<PrimaryWindow>>,
    mut view: ResMut<ViewCamera>,
    mut cameras: Query<(&mut Transform, &mut Projection), ViewCameraFilter>,
) {
    let Ok((primary, window)) = windows.single() else {
        wheel.clear();
        pinch.clear();
        return;
    };
    let mut factor: f32 = wheel
        .read()
        .filter(|e| e.window == primary)
        .map(|e| wheel_factor(e.unit, e.y))
        .product();
    // A pinch outward is positive and means closer.
    factor *= pinch.read().map(|p| (-p.0).exp()).product::<f32>();
    if (factor - 1.0).abs() < 1e-6 || pointer.over_ui || aim.pointer != Aim::Canvas {
        return;
    }
    let Some(cursor) = window.cursor_position() else {
        return;
    };
    let size = Vec2::new(window.width(), window.height());
    let limits = view.scale_limits();
    for (mut transform, mut projection) in &mut cameras {
        let Projection::Orthographic(ortho) = &mut *projection else {
            continue;
        };
        let at = transform.translation.truncate();
        let anchor = screen_to_world(cursor, size, at, ortho.scale);
        let (moved, scale) = zoom_about(at, ortho.scale, anchor, factor, limits);
        ortho.scale = scale;
        transform.translation.x = moved.x;
        transform.translation.y = moved.y;
    }
    view.auto_fit = false;
}

/// A left or middle drag pans; a left press and release in place is a
/// click on the canvas. A press over a pane is the pane's.
#[allow(clippy::too_many_arguments)]
fn drag(
    buttons: Res<ButtonInput<MouseButton>>,
    pointer: Res<UiPointer>,
    aim: Res<PaneAim>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut view: ResMut<ViewCamera>,
    mut cameras: Query<(&mut Transform, &Projection), ViewCameraFilter>,
    mut clicks: MessageWriter<CanvasClick>,
    mut press: Local<Option<Press>>,
) {
    let Ok(window) = windows.single() else {
        return;
    };
    let size = Vec2::new(window.width(), window.height());
    let cursor = window.cursor_position();

    if press.is_none() && !pointer.over_ui && aim.pointer == Aim::Canvas {
        for button in [MouseButton::Left, MouseButton::Middle] {
            if buttons.just_pressed(button)
                && let Some(at) = cursor
            {
                *press = Some(Press {
                    button,
                    start: at,
                    last: at,
                    dragging: false,
                });
                break;
            }
        }
    }
    let Some(mut held) = *press else {
        return;
    };

    // Off the window the pointer has no position; carry on from where it
    // was last seen.
    let now = cursor.unwrap_or(held.last);
    if !held.dragging && now.distance(held.start) > CLICK_SLOP {
        held.dragging = true;
        view.auto_fit = false;
    }
    if held.dragging {
        let delta = now - held.last;
        if delta != Vec2::ZERO {
            for (mut transform, projection) in &mut cameras {
                let Projection::Orthographic(ortho) = projection else {
                    continue;
                };
                // The drawing follows the pointer: the camera goes the
                // other way. Screen y grows downward, world y upward.
                transform.translation.x -= delta.x * ortho.scale;
                transform.translation.y += delta.y * ortho.scale;
            }
        }
    }
    held.last = now;

    if buttons.just_released(held.button) || !buttons.pressed(held.button) {
        if !held.dragging
            && held.button == MouseButton::Left
            && let Some((transform, Projection::Orthographic(ortho))) = cameras.iter().next()
        {
            let world = screen_to_world(now, size, transform.translation.truncate(), ortho.scale);
            clicks.write(CanvasClick { world });
        }
        *press = None;
    } else {
        *press = Some(held);
    }
}

/// The drawing's extent with room for what is drawn outside the nodes:
/// the place names, the back-arcs curving out to one side, the frame of
/// every open group, which holds its own labels, curves and title, and the
/// names of the cells of `places` (DESIGN §3.16), which a cell beside its
/// place can put past the nodes.
pub(crate) fn framed_bounds(
    layout: &Layout,
    places: impl IntoIterator<Item = PlaceId>,
) -> Option<Rect> {
    let mut bounds = layout.bounds()?.to_bevy();
    let curves = layout.back_arcs().next().is_some();
    match layout.direction {
        Direction::TopDown => {
            bounds.min.x -= LABEL_ROOM;
            if curves {
                bounds.max.x += 0.5 * layout.node_sep;
            }
        }
        Direction::LeftRight => {
            bounds.max.y += 30.0;
            bounds.min.y -= 30.0;
            if curves {
                bounds.min.y -= 0.5 * layout.node_sep;
            }
        }
    }
    // The nodes in no group have no frame, and so need the room above.
    let frames = layout
        .group_names()
        .filter_map(|name| layout.group_bounds(name))
        .map(ToBevy::to_bevy)
        .fold(bounds, |all, frame| all.union(frame));
    let names = places
        .into_iter()
        .flat_map(|place| layout.reach_cells(place))
        .filter_map(|cell| cell.label)
        .map(ToBevy::to_bevy)
        .fold(frames, |all, name| all.union(name));
    Some(names.inflate(FRAME_MARGIN))
}

/// Frames the net again when the [`ViewFilter`] changes: what is shown is
/// a different drawing.
///
/// Compares values, not change ticks: writing an equal filter every frame
/// leaves the camera alone, and the filter the app starts with is not a
/// change.
fn refit_on_filter(
    filter: Option<Res<ViewFilter>>,
    mut view: ResMut<ViewCamera>,
    mut seen: Local<Option<ViewFilter>>,
) {
    let Some(filter) = filter else {
        return;
    };
    match &*seen {
        None => *seen = Some(filter.clone()),
        Some(old) if *old != *filter => {
            *seen = Some(filter.clone());
            view.fit();
        }
        Some(_) => {}
    }
}

/// Frames the net again when the canvas descends into an inner net or
/// ascends from one (DESIGN §3.5): what is shown is a different net. The
/// fit lands when its state arrives and the view is laid out again, since
/// the camera keeps framing until the next pan or zoom.
fn refit_on_address(
    inner: InnerNets,
    mut view: ResMut<ViewCamera>,
    mut seen: Local<Option<Option<InnerViewId>>>,
) {
    let Some(inner) = inner.get() else {
        return;
    };
    let shown = inner.shown();
    match &*seen {
        None => *seen = Some(shown),
        Some(old) if *old != shown => {
            *seen = Some(shown);
            view.fit();
        }
        Some(_) => {}
    }
}

/// Frames the layout in the free part of the window whenever the layout,
/// the window size, the inspector, the filter bar, the side panel, the
/// panels' widths or the [`FitMargin`] changes, or a fit was asked for,
/// and moves the camera only while [`ViewCamera::auto_fit`] is on. The
/// fitting scale is kept up to date either way, because the zoom limits
/// hang off it. The open filter bar comes off the left of the room, as the
/// app's own left margin does, and the unfolded side panel off the right.
fn fit_camera(
    (layout, index): (Res<LayoutRes>, Res<ViewIndex>),
    edges: CanvasEdges,
    margin: Res<FitMargin>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut view: ResMut<ViewCamera>,
    mut cameras: Query<(&mut Transform, &mut Projection), ViewCameraFilter>,
    mut framed: Local<Option<(Rect, Vec2, Rect, FitMargin)>>,
) {
    let Ok(window) = windows.single() else {
        return;
    };
    let Some(bounds) = framed_bounds(&layout, index.place_order.iter().copied()) else {
        return;
    };
    let size = Vec2::new(window.width(), window.height());
    let room = canvas_room(size, edges.get());
    let key = (bounds, size, room, *margin);
    if *framed == Some(key) && !view.refit {
        return;
    }
    *framed = Some(key);

    let (centre, scale) = fit_view(bounds, size, margin.shrink(room));
    if view.fit_scale != scale {
        view.fit_scale = scale;
    }
    if view.refit {
        view.refit = false;
    }
    if !view.auto_fit {
        return;
    }
    for (mut transform, mut projection) in &mut cameras {
        if let Projection::Orthographic(ortho) = &mut *projection {
            ortho.scale = scale;
        }
        transform.translation.x = centre.x;
        transform.translation.y = centre.y;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_picks_the_panel_the_canvas_or_the_window_it_is_in() {
        let panel = Rect::new(800.0, 84.0, 1220.0, 720.0);
        let window = Entity::from_raw_u32(7).expect("an entity");
        let other = Entity::from_raw_u32(8).expect("an entity");
        // In the main window: the panel's drawing or the canvas.
        assert_eq!(
            aim(Some(Vec2::new(900.0, 300.0)), Some(panel), []),
            Aim::Panel
        );
        assert_eq!(
            aim(Some(Vec2::new(300.0, 300.0)), Some(panel), []),
            Aim::Canvas
        );
        assert_eq!(
            aim(Some(Vec2::new(900.0, 300.0)), None, []),
            Aim::Canvas,
            "a folded panel takes nothing"
        );
        // Elsewhere: the inner window it is in, or nothing in particular.
        assert_eq!(
            aim(None, Some(panel), [(other, false), (window, true)]),
            Aim::Window(window)
        );
        assert_eq!(aim(None, Some(panel), [(window, false)]), Aim::Canvas);
    }

    #[test]
    fn a_pane_zooms_about_the_pointer_within_its_limits_and_pans_with_the_drag() {
        let size = Vec2::new(420.0, 600.0);
        let camera = Vec2::new(100_000.0, -100_000.0);
        let cursor = Vec2::new(300.0, 120.0);
        let before = screen_to_world(cursor, size, camera, 2.0);
        let (moved, scale) = zoom_pane(camera, 2.0, cursor, size, 0.5, (0.1, 40.0));
        assert_eq!(scale, 1.0);
        let after = screen_to_world(cursor, size, moved, scale);
        assert!(
            before.distance(after) < 1e-3,
            "the point under the pointer stays there: {before} {after}"
        );
        // The canvas's limits: no closer than the lower one.
        let (_, scale) = zoom_pane(camera, 2.0, cursor, size, 0.001, (0.1, 40.0));
        assert_eq!(scale, 0.1);
        // The drawing follows a drag: right and down move the camera left
        // and up, at the scale.
        assert_eq!(
            pan(camera, 2.0, Vec2::new(10.0, 5.0)),
            camera + Vec2::new(-20.0, 10.0)
        );
    }

    #[test]
    fn the_camera_centring_a_node_in_a_room_draws_it_at_the_rooms_centre() {
        let target = Vec2::new(100_120.0, -99_940.0);
        let size = Vec2::new(1280.0, 720.0);
        for (room, scale) in [
            (Rect::from_corners(Vec2::ZERO, size), 1.0),
            (Rect::new(300.0, 52.0, 860.0, 720.0), 0.5),
            (Rect::new(12.0, 44.0, 708.0, 528.0), 3.0),
        ] {
            let camera = centre_in_room(target, room, size, scale);
            let drawn = screen_to_world(room.center(), size, camera, scale);
            assert!(
                drawn.distance(target) < 1e-2,
                "{room:?} at {scale}: the room's centre shows {drawn}"
            );
        }
        assert_eq!(
            centre_in_room(target, Rect::from_corners(Vec2::ZERO, size), size, 2.0),
            target,
            "a room the whole view: the camera on the node"
        );
    }

    #[test]
    fn an_f_typed_into_the_speed_box_frames_nothing() {
        use bevy::ecs::message::Messages;
        use bevy::ecs::system::RunSystemOnce;
        let fits = |typing: bool| {
            let mut world = World::new();
            let mut keys = ButtonInput::<KeyCode>::default();
            keys.press(KeyCode::KeyF);
            let mut draft = SpeedDraft::default();
            if typing {
                draft.begin(crate::run::Pace::DEFAULT_STEP_TWEEN);
            }
            world.insert_resource(keys);
            world.insert_resource(draft);
            world.init_resource::<PaneAim>();
            world.init_resource::<Messages<ResetNet>>();
            world.insert_resource(ViewCamera {
                auto_fit: false,
                fit_scale: 1.0,
                refit: false,
            });
            world.run_system_once(fit_requests).expect("it runs");
            world.resource_mut::<ViewCamera>().take_refit()
        };
        assert!(fits(false), "F frames the net");
        assert!(!fits(true), "not while the speed box is typed in");
    }

    /// The frame holds the name of every cell of the places given, though
    /// the layout's bounds leave names out (DESIGN §3.16): here a cell
    /// named from both sides of `Lot`, the only node of its rank, sits
    /// beside its circle and its long name to its right, past the nodes
    /// and the margin, top down; left to right it is under the count.
    #[test]
    fn the_frame_holds_the_cells_names() {
        use petritype::{Lent, Net, NetBuilder, TakeArc};

        let mut b = NetBuilder::new();
        let orders = b.place::<u32>("Orders");
        let lot = b.place_nested::<Net>("Lot");
        let done = b.place::<u32>("Done");
        let tank = "The Tank With A Long Name Indeed";
        b.transition(
            "Fill",
            (
                TakeArc::new(orders).named("n"),
                TakeArc::new(lot).reaching([tank]).named("bus"),
            ),
            (lot.named("bus").passing_on("bus"),),
            |_: Lent<u32>, bus: Lent<Net>| (bus.pass_on(),),
        );
        b.transition(
            "Drain",
            (TakeArc::new(lot).reaching([tank]).named("bus"),),
            (
                lot.named("bus").passing_on("bus"),
                done.named("done").at_most_any(),
            ),
            |bus: Lent<Net>| (bus.pass_on(), Vec::<u32>::new()),
        );
        let net = b.build().expect("the net builds");
        for direction in [Direction::TopDown, Direction::LeftRight] {
            let mut layout = Layout::default().with_direction(direction);
            layout.compute(&net);
            let cell = layout.reach_cell(lot.id(), tank).expect("a cell");
            let name = cell.label.expect("room for its name").to_bevy();
            let framed = framed_bounds(&layout, [lot.id()]).expect("laid out");
            assert!(
                framed.contains(name.min) && framed.contains(name.max),
                "{direction:?}: {name:?} in {framed:?}"
            );
            if direction == Direction::TopDown {
                let nodes = framed_bounds(&layout, []).expect("laid out");
                assert!(!nodes.contains(name.max), "past the nodes: {nodes:?}");
            }
        }
    }

    mod prop_tests {
        use proptest::prelude::*;

        use super::*;

        fn vec2_in(lo: f32, hi: f32) -> impl Strategy<Value = Vec2> {
            (lo..=hi, lo..=hi).prop_map(|(x, y)| Vec2::new(x, y))
        }

        fn rect_in(lo: f32, hi: f32, min_span: f32, max_span: f32) -> impl Strategy<Value = Rect> {
            (lo..=hi, lo..=hi, min_span..=max_span, min_span..=max_span)
                .prop_map(|(x, y, w, h)| Rect::new(x, y, x + w, y + h))
        }

        fn wild_f32() -> impl Strategy<Value = f32> {
            prop_oneof![
                any::<f32>(),
                Just(f32::NAN),
                Just(f32::INFINITY),
                Just(f32::NEG_INFINITY),
                Just(0.0),
                Just(-0.0),
            ]
        }

        proptest! {
            #![proptest_config(crate::prop::config(256))]

            #[test]
            fn screen_to_world_maps_viewport_centre_and_is_affine(
                window in vec2_in(1.0, 4000.0),
                camera in vec2_in(-5000.0, 5000.0),
                cursor in vec2_in(-2000.0, 6000.0),
                delta in vec2_in(-1000.0, 1000.0),
                shift in vec2_in(-1000.0, 1000.0),
                scale in 0.05f32..=50.0,
            ) {
                let at_centre = screen_to_world(window / 2.0, window, camera, scale);
                prop_assert!(
                    at_centre.distance(camera) <= 1e-3,
                    "centre {at_centre:?} != camera {camera:?}"
                );

                let p0 = screen_to_world(cursor, window, camera, scale);
                let p1 = screen_to_world(cursor + delta, window, camera, scale);
                let expected_step = Vec2::new(delta.x, -delta.y) * scale;
                let step_tol =
                    5e-4 * (1.0 + p0.length() + p1.length() + expected_step.length()) + 1e-3;
                let step_err = (p1 - p0).distance(expected_step);
                prop_assert!(step_err <= step_tol, "step error {step_err} > {step_tol}");

                let shifted = screen_to_world(cursor, window, camera + shift, scale);
                let shift_tol =
                    5e-4 * (1.0 + p0.length() + shifted.length() + shift.length()) + 1e-3;
                let shift_err = (shifted - p0).distance(shift);
                prop_assert!(shift_err <= shift_tol, "shift error {shift_err} > {shift_tol}");
            }

            #[test]
            fn zoom_about_and_zoom_pane_fix_cursor_world_and_clamp_scale(
                camera in vec2_in(-5000.0, 5000.0),
                cursor in vec2_in(0.0, 2000.0),
                size in vec2_in(10.0, 2000.0),
                scale in 0.05f32..=20.0,
                factor in 0.05f32..=20.0,
                (low, span) in (0.01f32..=5.0, 0.0f32..=50.0),
            ) {
                let high = low + span;
                let limits = (low, high);
                let before = screen_to_world(cursor, size, camera, scale);
                let (new_cam, new_scale) = zoom_pane(camera, scale, cursor, size, factor, limits);

                prop_assert!(new_cam.is_finite());
                prop_assert!(new_scale.is_finite());
                prop_assert!((low..=high).contains(&new_scale));

                let wanted = scale * factor;
                if (low..=high).contains(&wanted) {
                    prop_assert!((new_scale - wanted).abs() <= 1e-4 * wanted + 1e-5);
                }

                let after = screen_to_world(cursor, size, new_cam, new_scale);
                let tol =
                    5e-4 * (1.0 + before.length() + after.length() + new_cam.length()) + 1e-2;
                let drift = before.distance(after);
                prop_assert!(drift <= tol, "fixed point drifted by {drift} > {tol}");

                let direct = zoom_about(camera, scale, before, factor, limits);
                prop_assert_eq!(direct.0.x.to_bits(), new_cam.x.to_bits());
                prop_assert_eq!(direct.0.y.to_bits(), new_cam.y.to_bits());
                prop_assert_eq!(direct.1.to_bits(), new_scale.to_bits());
            }

            #[test]
            fn zoom_about_never_panics_on_edge_inputs(
                camera in (wild_f32(), wild_f32()).prop_map(|(x, y)| Vec2::new(x, y)),
                anchor in (wild_f32(), wild_f32()).prop_map(|(x, y)| Vec2::new(x, y)),
                scale in wild_f32(),
                factor in wild_f32(),
                low in wild_f32(),
                high in wild_f32(),
            ) {
                let (out_cam, out_scale) = zoom_about(camera, scale, anchor, factor, (low, high));
                if !scale.is_finite() || scale <= 0.0 {
                    prop_assert_eq!(out_cam.x.to_bits(), camera.x.to_bits());
                    prop_assert_eq!(out_cam.y.to_bits(), camera.y.to_bits());
                    prop_assert_eq!(out_scale.to_bits(), scale.to_bits());
                } else if out_scale.to_bits() != scale.to_bits() {
                    prop_assert!(out_scale.is_finite() && out_scale > 0.0);
                }
            }

            #[test]
            fn pan_is_additive_and_tracks_the_pointer(
                camera in vec2_in(-5000.0, 5000.0),
                window in vec2_in(10.0, 2000.0),
                pointer in vec2_in(0.0, 2000.0),
                a in vec2_in(-500.0, 500.0),
                b in vec2_in(-500.0, 500.0),
                scale in 0.05f32..=20.0,
            ) {
                let unchanged = pan(camera, scale, Vec2::ZERO);
                prop_assert_eq!(unchanged.x.to_bits(), camera.x.to_bits());
                prop_assert_eq!(unchanged.y.to_bits(), camera.y.to_bits());

                let seq = pan(pan(camera, scale, a), scale, b);
                let combined = pan(camera, scale, a + b);
                let add_tol = 5e-4 * (1.0 + seq.length() + combined.length()) + 1e-3;
                prop_assert!(seq.distance(combined) <= add_tol);

                let before = screen_to_world(pointer, window, camera, scale);
                let moved = pan(camera, scale, a);
                let after = screen_to_world(pointer + a, window, moved, scale);
                let ptr_tol = 5e-4 * (1.0 + before.length() + after.length()) + 1e-2;
                prop_assert!(before.distance(after) <= ptr_tol);
            }

            #[test]
            fn wheel_factor_is_positive_finite_and_reciprocal(
                unit in prop_oneof![Just(MouseScrollUnit::Line), Just(MouseScrollUnit::Pixel)],
                unit_y in -1.0f32..=1.0,
            ) {
                let y = match unit {
                    MouseScrollUnit::Line => unit_y * 200.0,
                    MouseScrollUnit::Pixel => unit_y * 8000.0,
                };
                let f_pos = wheel_factor(unit, y);
                let f_neg = wheel_factor(unit, -y);
                prop_assert!(f_pos.is_finite() && f_pos > 0.0);
                prop_assert!(f_neg.is_finite() && f_neg > 0.0);
                prop_assert!((f_pos * f_neg - 1.0).abs() <= 1e-4);
                if y > 0.0 {
                    prop_assert!(f_pos <= 1.0 && f_neg >= 1.0);
                }
                if unit_y > 1e-3 {
                    prop_assert!(f_pos < 1.0 && f_neg > 1.0);
                }
                let at_zero = wheel_factor(unit, 0.0);
                prop_assert!((at_zero - 1.0).abs() <= 1e-6);
            }

            #[test]
            fn fit_margin_shrink_always_leaves_at_least_one_pixel(
                room in rect_in(-1000.0, 1000.0, 0.0, 2000.0),
                top in -500.0f32..=3000.0,
                right in -500.0f32..=3000.0,
                bottom in -500.0f32..=3000.0,
                left in -500.0f32..=3000.0,
            ) {
                let margin = FitMargin {
                    top,
                    right,
                    bottom,
                    left,
                };
                let shrunk = margin.shrink(room);
                prop_assert!(shrunk.min.is_finite() && shrunk.max.is_finite());
                prop_assert!(shrunk.width() >= 1.0 - 1e-3);
                prop_assert!(shrunk.height() >= 1.0 - 1e-3);

                let non_negative = FitMargin {
                    top: top.max(0.0),
                    right: right.max(0.0),
                    bottom: bottom.max(0.0),
                    left: left.max(0.0),
                };
                prop_assert_eq!(shrunk, non_negative.shrink(room));

                if non_negative.left + non_negative.right + 1.0 <= room.width()
                    && non_negative.top + non_negative.bottom + 1.0 <= room.height()
                {
                    prop_assert!(shrunk.min.x >= room.min.x - 1e-3);
                    prop_assert!(shrunk.max.x <= room.max.x + 1e-3);
                    prop_assert!(shrunk.min.y >= room.min.y - 1e-3);
                    prop_assert!(shrunk.max.y <= room.max.y + 1e-3);
                }
            }

            #[test]
            fn fit_view_and_centre_in_room_frame_all_four_corners(
                bounds in rect_in(-2000.0, 2000.0, 1.0, 4000.0),
                window in vec2_in(10.0, 3000.0),
                room in rect_in(0.0, 1500.0, 1.0, 2000.0),
            ) {
                let (camera, scale) = fit_view(bounds, window, room);
                prop_assert!(camera.is_finite());
                prop_assert!(scale.is_finite() && scale > 0.0);

                let at_centre = screen_to_world(room.center(), window, camera, scale);
                let centre_tol =
                    5e-4 * (1.0 + bounds.center().length() + at_centre.length()) + 1e-2;
                prop_assert!(at_centre.distance(bounds.center()) <= centre_tol);

                let screen_tol = 5e-4 * (1.0 + window.length() + room.max.length())
                    + 1e-6 * (bounds.min.length() + bounds.max.length()) / scale
                    + 1e-2;
                let corners = [
                    Vec2::new(bounds.min.x, bounds.min.y),
                    Vec2::new(bounds.min.x, bounds.max.y),
                    Vec2::new(bounds.max.x, bounds.min.y),
                    Vec2::new(bounds.max.x, bounds.max.y),
                ];
                for corner in corners {
                    let screen = Vec2::new(
                        window.x / 2.0 + (corner.x - camera.x) / scale,
                        window.y / 2.0 - (corner.y - camera.y) / scale,
                    );
                    let in_x =
                        ((room.min.x - screen_tol)..=(room.max.x + screen_tol)).contains(&screen.x);
                    let in_y =
                        ((room.min.y - screen_tol)..=(room.max.y + screen_tol)).contains(&screen.y);
                    prop_assert!(in_x, "corner x {screen:?} outside {room:?}");
                    prop_assert!(in_y, "corner y {screen:?} outside {room:?}");
                }

                let fill_x = bounds.width() / (scale * room.width());
                let fill_y = bounds.height() / (scale * room.height());
                let fill = fill_x.max(fill_y);
                prop_assert!((fill - 1.0).abs() <= 1e-3, "fit fill {fill} != 1");
            }

            #[test]
            fn centre_in_room_and_degenerate_fit_view_stay_finite(
                target in vec2_in(-5000.0, 5000.0),
                window in vec2_in(0.0, 3000.0),
                room in rect_in(0.0, 1500.0, 0.0, 2000.0),
                scale in 0.05f32..=20.0,
            ) {
                let cam = centre_in_room(target, room, window, scale);
                let shown = screen_to_world(room.center(), window, cam, scale);
                let tol = 5e-4 * (1.0 + target.length() + shown.length()) + 1e-2;
                prop_assert!(shown.distance(target) <= tol);

                let point = Rect::from_corners(target, target);
                let (fit_cam, fit_scale) = fit_view(point, window, room);
                prop_assert!(fit_cam.is_finite());
                prop_assert!(fit_scale.is_finite() && fit_scale > 0.0);
            }
        }
    }
}
