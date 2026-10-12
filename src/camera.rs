//! The camera: framing the net, and panning and zooming it with the mouse.
//!
//! [`ViewCamera`] says whether the camera follows the net by itself. While
//! [`auto_fit`](ViewCamera::auto_fit) is on, the camera frames the whole
//! drawing in the free part of the window (below the control bar, left of
//! the inspector and right of the filter bar when they are open) and
//! reframes whenever the layout, the window size, the inspector, the filter
//! bar or the [`FitMargin`] changes. The first pan or zoom turns it off;
//! `F`, the Fit button and Reset turn it back on.
//!
//! An app that draws its own UI over the window (a toolbar under the control
//! bar, say) sets [`FitMargin`] to the room that UI takes, and the fit
//! avoids it too.
//!
//! The maths is in plain functions ([`zoom_about`], [`fit_room`],
//! [`fit_view`], [`FitMargin::shrink`], [`screen_to_world`]) so that it can be tested without a
//! window. [`CameraPlugin`] itself needs a primary `Window`, a `Camera2d`
//! with an orthographic projection, and the mouse and keyboard input
//! resources; under `DefaultPlugins` all of those are there, and a test can
//! provide them by hand.

use bevy::input::gestures::PinchGesture;
use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use crate::controls::BAR_HEIGHT;
use crate::filter::FilterBar;
use crate::filter_bar::FILTER_BAR_WIDTH;
use crate::inner_views::SidePanel;
use crate::layout::{Direction, Layout};
use crate::mirror::MirrorSystems;
use crate::pane_render::SIDE_PANEL_WIDTH;
use crate::remote::RemoteNet;
use crate::render::ViewCameraFilter;
use crate::reset::ResetNet;
use crate::selection::{CanvasClick, Inspector};
use crate::view::ViewFilter;

/// The width of the inspector panel, in logical pixels.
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
/// [`fit`](ViewCamera::fit) to put the camera back on the whole net.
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
}

/// Where the pointer is, as far as the canvas is concerned: over a piece of
/// UI (the control bar, a button, the inspector), which takes the wheel and
/// the clicks for itself, or over the drawing.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UiPointer {
    /// Over any UI node that has an `Interaction`.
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
    if !new_scale.is_finite() || new_scale <= 0.0 || scale <= 0.0 {
        return (camera, scale);
    }
    let camera = anchor + (camera - anchor) * (new_scale / scale);
    (camera, new_scale)
}

/// Room the fit keeps clear on each side of the window, in logical pixels,
/// on top of what [`fit_room`] already keeps clear (the control bar and the
/// open inspector).
///
/// Insert it when the app puts its own UI over the window, so that the
/// fitted net is never covered: `top` is measured from the bottom of the
/// control bar, `right` from the left edge of the inspector when it is open
/// and from the window's edge when it is not. The default is zero on every
/// side, which leaves the fit as it was. Auto-fit, `F`, the Fit button and
/// Reset all use it, and changing it reframes the camera (while
/// [`auto_fit`](ViewCamera::auto_fit) is on). It does not move the camera by
/// itself, and does not stop a pan or a zoom going under the app's UI.
/// Negative amounts count as zero, and the margins never leave the drawing
/// less than one pixel of room.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq)]
pub struct FitMargin {
    /// Room kept clear below the control bar.
    pub top: f32,
    /// Room kept clear at the right: of the window, or of the inspector.
    pub right: f32,
    /// Room kept clear at the bottom of the window.
    pub bottom: f32,
    /// Room kept clear at the left of the window.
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

/// The part of a window of size `window` the drawing may use, in logical
/// pixels with the origin top left: below the control bar, and left of the
/// inspector when it is open. An app's own [`FitMargin`] comes off this.
pub fn fit_room(window: Vec2, inspector_open: bool) -> Rect {
    let right = if inspector_open {
        window.x - INSPECTOR_WIDTH
    } else {
        window.x
    };
    let min = Vec2::new(0.0, BAR_HEIGHT);
    let max = Vec2::new(right.max(1.0), window.y.max(BAR_HEIGHT + 1.0));
    Rect::from_corners(min, max)
}

/// The camera position and scale that show `bounds` (world coordinates)
/// as large as possible, centred in `room` (window coordinates, from
/// [`fit_room`]) of a window of size `window`.
pub fn fit_view(bounds: Rect, window: Vec2, room: Rect) -> (Vec2, f32) {
    let size = room.size().max(Vec2::ONE);
    let scale = (bounds.width() / size.x)
        .max(bounds.height() / size.y)
        .max(f32::EPSILON);
    // The camera's position is the world point at the window's centre; put
    // the bounds' centre at the room's centre instead.
    let offset = Vec2::new(
        room.center().x - window.x / 2.0,
        window.y / 2.0 - room.center().y,
    );
    (bounds.center() - offset * scale, scale)
}

/// Keeps [`UiPointer`] up to date from the UI's `Interaction`s: anything
/// hovered or pressed means the pointer belongs to the UI.
fn track_ui_pointer(
    nodes: Query<(&Interaction, Has<InspectorRoot>)>,
    mut pointer: ResMut<UiPointer>,
) {
    let mut now = UiPointer::default();
    for (interaction, panel) in &nodes {
        if *interaction != Interaction::None {
            now.over_ui = true;
            now.over_panel |= panel;
        }
    }
    pointer.set_if_neq(now);
}

/// `F` and [`ResetNet`] frame the net again.
fn fit_requests(
    keys: Res<ButtonInput<KeyCode>>,
    mut resets: MessageReader<ResetNet>,
    mut camera: ResMut<ViewCamera>,
) {
    let reset = resets.read().count() > 0;
    if keys.just_pressed(KeyCode::KeyF) || reset {
        camera.fit();
    }
}

/// The scale factor a wheel event asks for: below one zooms in.
fn wheel_factor(unit: MouseScrollUnit, y: f32) -> f32 {
    let per = match unit {
        MouseScrollUnit::Line => ZOOM_PER_LINE,
        MouseScrollUnit::Pixel => ZOOM_PER_PIXEL,
    };
    (-y * per).exp()
}

/// The wheel and the pinch zoom about the pointer, unless it is over UI.
fn zoom(
    mut wheel: MessageReader<MouseWheel>,
    mut pinch: MessageReader<PinchGesture>,
    pointer: Res<UiPointer>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut view: ResMut<ViewCamera>,
    mut cameras: Query<(&mut Transform, &mut Projection), ViewCameraFilter>,
) {
    let mut factor: f32 = wheel.read().map(|e| wheel_factor(e.unit, e.y)).product();
    // A pinch outward is positive and means closer.
    factor *= pinch.read().map(|p| (-p.0).exp()).product::<f32>();
    if (factor - 1.0).abs() < 1e-6 || pointer.over_ui {
        return;
    }
    let Ok(window) = windows.single() else {
        return;
    };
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
/// click on the canvas.
fn drag(
    buttons: Res<ButtonInput<MouseButton>>,
    pointer: Res<UiPointer>,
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

    if press.is_none() && !pointer.over_ui {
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
/// the place names, and the back-edges curving out to one side.
pub(crate) fn framed_bounds(layout: &Layout) -> Option<Rect> {
    // A clustered layout's frames already hold the labels and the curves.
    let frames = layout
        .cluster_names()
        .filter_map(|name| layout.cluster_bounds(name))
        .reduce(|a, b| a.union(b));
    if let Some(frames) = frames {
        return Some(frames.inflate(FRAME_MARGIN));
    }
    let mut bounds = layout.bounds()?;
    let curves = layout.back_edges().next().is_some();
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
    Some(bounds.inflate(FRAME_MARGIN))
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

/// Frames the net again when a remote net descends into an inner net or
/// ascends from one (DESIGN §3.5): what is shown is a different net. The
/// fit lands when its state arrives and the view is laid out again, since
/// the camera keeps framing until the next pan or zoom.
fn refit_on_address(
    remote: Option<Res<RemoteNet>>,
    mut view: ResMut<ViewCamera>,
    mut seen: Local<Option<Option<String>>>,
) {
    let Some(remote) = remote else {
        return;
    };
    let shown = remote.address().map(|address| address.nested_id.clone());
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
/// the window size, the inspector, the filter bar, the side panel or the
/// [`FitMargin`] changes, or a fit was asked for — but only moves the
/// camera while [`ViewCamera::auto_fit`] is on. The fitting scale is kept
/// up to date either way, because the zoom limits hang off it. The open
/// filter bar comes off the left of the room, as the app's own left margin
/// does, and the unfolded side panel off the right.
#[allow(clippy::too_many_arguments)]
fn fit_camera(
    layout: Res<Layout>,
    inspector: Res<Inspector>,
    bar: Option<Res<FilterBar>>,
    panel: Option<Res<SidePanel>>,
    margin: Res<FitMargin>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut view: ResMut<ViewCamera>,
    mut cameras: Query<(&mut Transform, &mut Projection), ViewCameraFilter>,
    mut framed: Local<Option<(Rect, Vec2, bool, FitMargin)>>,
) {
    let Ok(window) = windows.single() else {
        return;
    };
    let Some(bounds) = framed_bounds(&layout) else {
        return;
    };
    let size = Vec2::new(window.width(), window.height());
    let mut margin = *margin;
    if bar.is_some_and(|bar| bar.open) {
        margin.left = margin.left.max(0.0) + FILTER_BAR_WIDTH;
    }
    // The side panel is to the right of the canvas, left of the inspector.
    if panel.is_some_and(|panel| panel.open) {
        margin.right = margin.right.max(0.0) + SIDE_PANEL_WIDTH;
    }
    let key = (bounds, size, inspector.open, margin);
    if *framed == Some(key) && !view.refit {
        return;
    }
    *framed = Some(key);

    let (centre, scale) = fit_view(bounds, size, margin.shrink(fit_room(size, inspector.open)));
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
