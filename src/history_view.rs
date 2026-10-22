//! The canvas's drawing while it follows the [`History`]: the history
//! discs in place of the live tokens, the frame round the canvas with the
//! history's position captioned under the bar, and the panes veiled to
//! half opacity.
//!
//! Whether the drawing follows is [`DrawingSource`]'s to say, the one place
//! that decides: while the history shows a fold and
//! [`RecordSettings::drawing`](crate::RecordSettings::drawing) is on. The
//! colours of the places and transitions are `render.rs`'s, from the same
//! source.
//!
//! The discs are headless, as the mirror's view entities are, and
//! [`ThumbnailPlugin`](crate::ThumbnailPlugin) keeps them: while the drawing
//! follows, every live token of the canvas is hidden (`Visibility::Hidden`)
//! with its entity, its tween and its `Departing` state kept, so that the
//! step machine, which waits on tweens, goes on as before; and each place
//! shown holds a [`HistoryDisc`] per token the fold counts there, at the
//! slots the live tokens take at rest, as many as a place has room to draw
//! ([`TOKEN_CAPACITY`](crate::TOKEN_CAPACITY)), with no label, badge or
//! tween. When it stops, the discs go and the live tokens show where they
//! are. [`RenderPlugin`](crate::RenderPlugin) gives each disc the theme's
//! plain token disc.
//!
//! The frame and the veils are Bevy UI, added by `RenderPlugin`. The frame
//! shows while the history is on and `RecordSettings::drawing` is on,
//! before the history's first fold too, so that it comes in the same frame
//! as the thumbnail panel's outline; the drawing follows once there is a
//! fold. It is a node over the canvas that takes no pointer, from the
//! window's left, top and bottom edges to the canvas's right edge, left of
//! the inspector and the side panel while they are open, a 2 pixel inset
//! border in the theme's active colour, with a caption centred under the
//! bar (the legend has the top-left and the inspector the right): the
//! history's time text, `bin 1234, 0:12.3` or `event 5678, 0:12.3`, as the
//! thumbnail's controls say it, and by event a second line
//! saying what the entry at the position is, with the net's names:
//! `fired dispatch: inbox -2, queue +1`. Each pane camera gets a veil, a node
//! over its drawing in the colour the drawing is cleared to at half alpha,
//! under the camera's other UI: shown, the pane reads at half opacity, so
//! that the live panes and the canvas's past are told apart.

use std::collections::HashMap;

use bevy::prelude::*;
use bevy::ui::FocusPolicy;
use petritype::PlaceId;
use petritype_activity::{Activity, Entry};

use crate::camera::INSPECTOR_WIDTH;
use crate::controls::{BAR_FONT_SIZE, BAR_HEIGHT, TOOLTIP_CHARS, truncate};
use crate::convert::ToBevy;
use crate::inner_views::SidePanel;
use crate::mirror::{LayoutRes, TOKEN_Z};
use crate::pane_render::{PaneCamera, SIDE_PANEL_WIDTH};
use crate::selection::Inspector;
use crate::theme::{Paint, Theme};
use crate::thumbnail::{Activities, DrawingSource, History, HistoryMode, RecordSettings};
use crate::view::{Departing, InPane, TokenView, ViewIndex};

/// How thick the frame's border is, in logical pixels.
const FRAME_BORDER: f32 = 2.0;
/// How far the caption stands below the bar, in logical pixels.
const CAPTION_GAP: f32 = 4.0;
/// How opaque a pane's veil is: the pane drawn at half opacity.
const VEIL_ALPHA: f32 = 0.5;

/// A disc the canvas draws in a place while its drawing follows the
/// [`History`]: one per token the history's fold counts in the place, at
/// the slot the `slot`th token takes at rest, up to the
/// [`TOKEN_CAPACITY`](crate::TOKEN_CAPACITY) a place has room for. The log
/// keeps ids and counts and no values, so a disc carries no label and no
/// badge, has no tooltip, and is never picked; it never moves.
///
/// Spawned and despawned by [`ThumbnailPlugin`](crate::ThumbnailPlugin) to
/// match the fold's counts, headless, like the mirror's view entities;
/// [`RenderPlugin`](crate::RenderPlugin) draws it as a plain token.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryDisc {
    /// The place it is drawn in.
    pub place: PlaceId,
    /// Which of the place's token slots it takes, from 0.
    pub slot: usize,
}

/// On a live token of the canvas hidden while the drawing follows the
/// history, so that it shows again when the drawing stops following, and
/// the render systems, the hover and the click leave it alone meanwhile.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct HiddenForHistory;

/// While the drawing follows the history, hides every live token of the
/// canvas and keeps a [`HistoryDisc`] per token the fold counts in each
/// place shown, at the slots the layout gives tokens at rest; otherwise
/// drops the discs and shows the live tokens again where they are, for the
/// render systems to judge as ever.
#[allow(clippy::type_complexity)]
pub(crate) fn follow_tokens(
    mut commands: Commands,
    source: DrawingSource,
    layout: Res<LayoutRes>,
    index: Res<ViewIndex>,
    live: Query<
        Entity,
        (
            Or<(With<TokenView>, With<Departing>)>,
            Without<InPane>,
            Without<HiddenForHistory>,
        ),
    >,
    hidden: Query<(Entity, Option<&Visibility>), With<HiddenForHistory>>,
    mut discs: Query<(Entity, &HistoryDisc, &mut Transform)>,
) {
    let Some(fold) = source.history() else {
        for (entity, _, _) in &discs {
            commands.entity(entity).despawn();
        }
        for (entity, visibility) in &hidden {
            let mut token = commands.entity(entity);
            token.remove::<HiddenForHistory>();
            if visibility == Some(&Visibility::Hidden) {
                token.insert(Visibility::Inherited);
            }
        }
        return;
    };
    for entity in &live {
        commands
            .entity(entity)
            .insert((HiddenForHistory, Visibility::Hidden));
    }
    // Where each disc wanted goes: the fold's count in every place shown,
    // as far as the place has slots.
    let mut wanted: HashMap<(PlaceId, usize), Vec2> = HashMap::new();
    for &place in index.places.keys() {
        let count = fold.place(place).map_or(0, |p| p.count);
        for slot in 0..count {
            let Some(at) = layout.position_of_token(place, slot) else {
                break;
            };
            wanted.insert((place, slot), at.to_bevy());
        }
    }
    for (entity, disc, mut transform) in &mut discs {
        match wanted.remove(&(disc.place, disc.slot)) {
            Some(at) => {
                let at = at.extend(TOKEN_Z);
                if transform.translation != at {
                    transform.translation = at;
                }
            }
            None => commands.entity(entity).despawn(),
        }
    }
    for ((place, slot), at) in wanted {
        commands.spawn((
            HistoryDisc { place, slot },
            Transform::from_translation(at.extend(TOKEN_Z)),
            Visibility::Inherited,
            Name::new("history disc"),
        ));
    }
}

/// The frame round the canvas while the history is on and the drawing set
/// to follow it: along the window's edge, and left of the inspector and the
/// side panel while they are open.
#[derive(Component, Debug)]
struct HistoryFrame;

/// The caption centred under the bar: where the history is, and by event
/// what the entry there is.
#[derive(Component, Debug)]
struct HistoryCaption;

/// A veil over a pane camera's drawing, which it names, shown while the
/// canvas's drawing follows the history.
#[derive(Component, Debug)]
struct PaneVeil(Entity);

/// The frame, the caption's text and the panes' veils. Added by
/// [`RenderPlugin`](crate::RenderPlugin).
pub(crate) fn build(app: &mut App) {
    app.add_systems(Startup, spawn_frame).add_systems(
        Update,
        (show_frame, veil_panes).after(crate::thumbnail::ThumbnailSystems),
    );
}

/// Spawns the frame, not displayed, and the caption's text in it.
fn spawn_frame(mut commands: Commands, theme: Res<Theme>) {
    let palette = theme.palette();
    commands
        .spawn((
            HistoryFrame,
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(0.0),
                left: Val::Px(0.0),
                // The canvas's right edge, which `show_frame` keeps.
                right: Val::Px(0.0),
                bottom: Val::Px(0.0),
                border: UiRect::all(Val::Px(FRAME_BORDER)),
                display: Display::None,
                ..default()
            },
            BorderColor::all(palette.button_active),
            // Over the bar and the panels, under the tooltip; and no
            // pointer stops at it, so everything under it works as ever.
            GlobalZIndex(9),
            FocusPolicy::Pass,
            Pickable::IGNORE,
            Name::new("petritype history frame"),
        ))
        .with_children(|frame| {
            frame.spawn((
                HistoryCaption,
                Text::new(String::new()),
                TextFont::from_font_size(BAR_FONT_SIZE),
                TextLayout::new(Justify::Center, LineBreak::NoWrap),
                TextColor(palette.text),
                Paint::Text,
                Node {
                    position_type: PositionType::Absolute,
                    // Centred: the legend has the top-left and the
                    // inspector the right.
                    top: Val::Px(BAR_HEIGHT - FRAME_BORDER + CAPTION_GAP),
                    left: Val::Px(0.0),
                    right: Val::Px(0.0),
                    ..default()
                },
                FocusPolicy::Pass,
                Pickable::IGNORE,
            ));
        });
}

/// Shows the frame while the history is on and [`RecordSettings::drawing`]
/// is on, before the history's first fold too, as the thumbnail panel's
/// outline shows, in the theme's active colour with its right edge at the
/// canvas's; and writes the caption's text: the history's time text, and by
/// event a second line for the entry at the position.
fn show_frame(
    record: Option<Res<RecordSettings>>,
    history: Option<Res<History>>,
    activities: Option<Res<Activities>>,
    theme: Res<Theme>,
    (inspector, side): (Res<Inspector>, Res<SidePanel>),
    mut frames: Query<(&mut Node, &mut BorderColor), With<HistoryFrame>>,
    mut captions: Query<&mut Text, With<HistoryCaption>>,
) {
    let history = history
        .as_deref()
        .filter(|history| history.is_on())
        .filter(|_| record.as_deref().is_none_or(|record| record.drawing));
    let display = if history.is_some() {
        Display::Flex
    } else {
        Display::None
    };
    let colour = BorderColor::all(theme.palette().button_active);
    // The canvas's right edge, as the thumbnail's stack takes it: left of
    // the inspector and the side panel while they are open, the side
    // panel's drawing being rendered by its own camera over this UI.
    let right = Val::Px(
        if inspector.open { INSPECTOR_WIDTH } else { 0.0 }
            + if side.open { SIDE_PANEL_WIDTH } else { 0.0 },
    );
    for (mut node, mut border) in &mut frames {
        if node.display != display {
            node.display = display;
        }
        if node.right != right {
            node.right = right;
        }
        if *border != colour {
            *border = colour;
        }
    }
    let Some(history) = history else {
        return;
    };
    let names = activities.as_deref().and_then(Activities::canvas);
    let text = caption_text(history, names.map(|shown| shown.activity()));
    for mut caption in &mut captions {
        if caption.0 != text {
            caption.0.clone_from(&text);
        }
    }
}

/// What the caption says of `history`: its time text, and by event a second
/// line for the entry at its position, named by `names`, cut as a tooltip
/// is.
fn caption_text(history: &History, names: Option<&Activity>) -> String {
    let time = history.time_text();
    if history.mode() != HistoryMode::Events {
        return time;
    }
    let entry = history
        .events()
        .and_then(|events| events.get(history.position()));
    match (entry, names) {
        (Some(logged), Some(names)) => format!(
            "{time}\n{}",
            truncate(&entry_text(&logged.entry, names), TOOLTIP_CHARS)
        ),
        _ => time,
    }
}

/// What an entry of the log is, with the places and transitions named as
/// `names` names them: `fired dispatch: inbox -2, queue +1` (the places
/// taken from with their counts negative, then the places put to, in the
/// entry's order), `launched dispatch: inbox -1`, `distributed dispatch:
/// queue +1`, `failed dispatch, restored` or `failed dispatch, lost: inbox
/// -1`, `added inbox +1`, `removed inbox -1`, `mutated inbox`, `count inbox
/// = 3`, `in flight dispatch on` or `off`.
pub(crate) fn entry_text(entry: &Entry, names: &Activity) -> String {
    let place = |id: PlaceId| {
        names
            .place_name(id)
            .map_or_else(|| format!("place {}", id.index()), str::to_owned)
    };
    let transition = |id: petritype::TransitionId| {
        names
            .transition_name(id)
            .map_or_else(|| format!("transition {}", id.index()), str::to_owned)
    };
    // `inbox -2, queue +1`: each place once, in the order it first comes,
    // with how many tokens it gave or took.
    let moved = |taken: &[(PlaceId, petritype::TokenId)], put: &[(PlaceId, petritype::TokenId)]| {
        let mut parts: Vec<String> = Vec::new();
        for (tokens, sign) in [(taken, '-'), (put, '+')] {
            let mut counts: Vec<(PlaceId, usize)> = Vec::new();
            for (id, _) in tokens {
                match counts.iter_mut().find(|(seen, _)| seen == id) {
                    Some((_, n)) => *n += 1,
                    None => counts.push((*id, 1)),
                }
            }
            parts.extend(
                counts
                    .into_iter()
                    .map(|(id, n)| format!("{} {sign}{n}", place(id))),
            );
        }
        parts.join(", ")
    };
    let with_moves = |head: String, moves: String| {
        if moves.is_empty() {
            head
        } else {
            format!("{head}: {moves}")
        }
    };
    match entry {
        Entry::Fired {
            transition: t,
            consumed,
            produced,
        } => with_moves(
            format!("fired {}", transition(*t)),
            moved(consumed, produced),
        ),
        Entry::Launched {
            transition: t,
            consumed,
        } => with_moves(format!("launched {}", transition(*t)), moved(consumed, &[])),
        Entry::Distributed {
            transition: t,
            produced,
        } => with_moves(
            format!("distributed {}", transition(*t)),
            moved(&[], produced),
        ),
        Entry::Failed {
            transition: t,
            restored: true,
            ..
        } => format!("failed {}, restored", transition(*t)),
        Entry::Failed {
            transition: t,
            consumed,
            restored: false,
            ..
        } => with_moves(
            format!("failed {}, lost", transition(*t)),
            moved(consumed, &[]),
        ),
        Entry::Added { place: p, .. } => format!("added {} +1", place(*p)),
        Entry::Removed { place: p, .. } => format!("removed {} -1", place(*p)),
        Entry::Mutated { place: p, .. } => format!("mutated {}", place(*p)),
        Entry::Count { place: p, count } => format!("count {} = {count}", place(*p)),
        Entry::InFlight { transition: t, on } => format!(
            "in flight {} {}",
            transition(*t),
            if *on { "on" } else { "off" }
        ),
    }
}

/// Gives every pane camera a veil, shows it while the canvas's drawing
/// follows the history, in the page colour the pane's drawing is cleared to
/// at half alpha, and drops the veils of cameras gone.
fn veil_panes(
    mut commands: Commands,
    source: DrawingSource,
    theme: Res<Theme>,
    cameras: Query<Entity, With<PaneCamera>>,
    mut veils: Query<(Entity, &PaneVeil, &mut Node, &mut BackgroundColor)>,
) {
    let display = if source.follows_history() {
        Display::Flex
    } else {
        Display::None
    };
    let colour = veil_colour(*theme);
    let mut veiled = Vec::new();
    for (entity, veil, mut node, mut background) in &mut veils {
        if !cameras.contains(veil.0) {
            commands.entity(entity).despawn();
            continue;
        }
        veiled.push(veil.0);
        if node.display != display {
            node.display = display;
        }
        if background.0 != colour {
            background.0 = colour;
        }
    }
    for camera in &cameras {
        if veiled.contains(&camera) {
            continue;
        }
        commands.spawn((
            PaneVeil(camera),
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(0.0),
                left: Val::Px(0.0),
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                display,
                ..default()
            },
            BackgroundColor(colour),
            UiTargetCamera(camera),
            // Under the camera's other UI, an inner window's status line.
            GlobalZIndex(-1),
            FocusPolicy::Pass,
            Pickable::IGNORE,
            Name::new("petritype pane veil"),
        ));
    }
}

/// A veil's colour in `theme`: the page, which a pane's drawing is cleared
/// to, at half alpha, so that the drawing under it reads at half opacity.
fn veil_colour(theme: Theme) -> Color {
    theme.palette().page.with_alpha(VEIL_ALPHA)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::time::TimeUpdateStrategy;
    use petritype::{NetBuilder, TakeEdge, TokenId, TransitionId};
    use petritype_activity::ActivitySettings;

    use super::*;
    use crate::mirror::{MirrorPlugin, NetRes};
    use crate::run::{Executor, Pace};
    use crate::thumbnail::ThumbnailPlugin;

    /// The mirror, the thumbnail's model, the frame and the veils, headless,
    /// on `A -> Move -> B -> Pass -> C` with two tokens in `A`, after two
    /// firings in one piece and a few bins of the record.
    fn framed() -> App {
        let mut b = NetBuilder::new();
        let a = b.place::<u32>("A");
        let b_place = b.place::<u32>("B");
        let c = b.place::<u32>("C");
        b.seed(a, [1, 2]);
        b.transition("Move", (TakeEdge(a),), (b_place,), |n: u32| (n,));
        b.transition("Pass", (TakeEdge(b_place),), (c,), |n: u32| (n,));
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                16,
            )))
            .add_plugins((MirrorPlugin, ThumbnailPlugin))
            .insert_resource(NetRes(b.build().expect("the net builds")))
            .insert_resource(Executor::Inline)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            })
            .init_resource::<Theme>();
        build(&mut app);
        app.update();
        for _ in 0..2 {
            app.world_mut()
                .resource_mut::<NetRes>()
                .0
                .step()
                .expect("it fires");
            app.update();
        }
        for _ in 0..20 {
            app.update();
        }
        app
    }

    fn history(app: &mut App) -> Mut<'_, History> {
        app.world_mut().resource_mut::<History>()
    }

    /// Whether the frame shows, and the caption's lines.
    fn frame(app: &mut App) -> (bool, Vec<String>) {
        let mut frames = app
            .world_mut()
            .query_filtered::<(&Node, &BorderColor), With<HistoryFrame>>();
        let (node, border) = frames.single(app.world()).expect("one frame");
        let shown = node.display != Display::None;
        assert_eq!(node.border, UiRect::all(Val::Px(FRAME_BORDER)));
        assert_eq!(
            *border,
            BorderColor::all(Theme::default().palette().button_active)
        );
        let mut captions = app
            .world_mut()
            .query_filtered::<&Text, With<HistoryCaption>>();
        let text = captions.single(app.world()).expect("one caption");
        (shown, text.0.lines().map(str::to_owned).collect())
    }

    #[test]
    fn the_frame_and_its_caption_show_with_the_history_one_line_by_bin_two_by_event() {
        let mut app = framed();
        assert!(!frame(&mut app).0, "not while the history is off");

        // By bin: the time text alone.
        history(&mut app).toggle();
        app.update();
        let (shown, lines) = frame(&mut app);
        assert!(shown);
        assert_eq!(lines, [app.world().resource::<History>().time_text()]);
        assert!(lines[0].starts_with("bin "), "{lines:?}");

        // By event: the entry at the position on a second line.
        history(&mut app).toggle_mode();
        app.update();
        let (first, last) = app.world().resource::<History>().range().expect("a range");
        assert_eq!(app.world().resource::<History>().position(), last);
        let (shown, lines) = frame(&mut app);
        assert!(shown);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines[0].starts_with(&format!("event {last}, ")),
            "{lines:?}"
        );
        history(&mut app).seek(first);
        app.update();
        assert_eq!(
            frame(&mut app).1,
            [
                app.world().resource::<History>().time_text(),
                "fired Move: A -1, B +1".to_owned()
            ]
        );

        // The setting off: the thumbnail shows the history, and no frame.
        app.world_mut().resource_mut::<RecordSettings>().drawing = false;
        app.update();
        assert!(app.world().resource::<History>().is_on());
        assert!(!frame(&mut app).0, "not with the setting off");
        app.world_mut().resource_mut::<RecordSettings>().drawing = true;
        app.update();
        assert!(frame(&mut app).0);
        history(&mut app).toggle();
        app.update();
        assert!(!frame(&mut app).0, "nor with the history off");
    }

    #[test]
    fn the_frame_and_its_caption_show_as_the_history_turns_on_before_its_first_fold() {
        let mut app = framed();
        // A bin of a second: the record starts anew and holds no bin for
        // some sixty frames, so there is nothing to fold.
        app.world_mut().resource_mut::<RecordSettings>().bin = Duration::from_secs(1);
        app.update();
        history(&mut app).toggle();
        app.update();
        assert!(history(&mut app).fold().is_none(), "no fold yet");
        let (shown, lines) = frame(&mut app);
        assert!(shown, "the frame comes with the history");
        assert_eq!(lines, [app.world().resource::<History>().time_text()]);
        let mut discs = app.world_mut().query::<&HistoryDisc>();
        assert_eq!(
            discs.iter(app.world()).count(),
            0,
            "the drawing waits for a fold"
        );

        // A bin recorded: the drawing follows the fold, the frame still up.
        for _ in 0..80 {
            app.update();
        }
        let tokens: usize = (0..3)
            .map(|place| {
                history(&mut app)
                    .fold()
                    .expect("a fold")
                    .place(PlaceId::new(place))
                    .map_or(0, |p| p.count)
            })
            .sum();
        assert_eq!(tokens, 2);
        assert_eq!(discs.iter(app.world()).count(), tokens, "a disc a token");
        assert!(frame(&mut app).0);
    }

    #[test]
    fn the_frame_runs_left_of_the_inspector_and_the_side_panel_while_they_are_open() {
        let mut app = framed();
        history(&mut app).toggle();
        app.update();
        assert!(frame(&mut app).0);
        let right = |app: &mut App| {
            let mut frames = app
                .world_mut()
                .query_filtered::<&Node, With<HistoryFrame>>();
            let node = frames.single(app.world()).expect("one frame");
            assert_eq!(
                (node.left, node.top, node.bottom, node.width, node.height),
                (Val::ZERO, Val::ZERO, Val::ZERO, Val::Auto, Val::Auto),
                "along the window's other edges"
            );
            node.right
        };
        assert_eq!(right(&mut app), Val::ZERO, "at the window's edge");

        app.world_mut().resource_mut::<Inspector>().open = true;
        app.update();
        assert_eq!(right(&mut app), Val::Px(INSPECTOR_WIDTH));
        app.world_mut().resource_mut::<SidePanel>().open = true;
        app.update();
        assert_eq!(
            right(&mut app),
            Val::Px(INSPECTOR_WIDTH + SIDE_PANEL_WIDTH),
            "left of both"
        );
        app.world_mut().resource_mut::<Inspector>().open = false;
        app.update();
        assert_eq!(right(&mut app), Val::Px(SIDE_PANEL_WIDTH));
        app.world_mut().resource_mut::<SidePanel>().open = false;
        app.update();
        assert_eq!(right(&mut app), Val::ZERO, "back at the window's edge");
        assert!(frame(&mut app).0, "shown throughout");
    }

    #[test]
    fn the_caption_names_what_each_kind_of_entry_did() {
        let (inbox, queue) = (PlaceId::new(0), PlaceId::new(1));
        let dispatch = TransitionId::new(0);
        let names = Activity::named(
            [(inbox, "inbox".to_owned()), (queue, "queue".to_owned())],
            [(dispatch, "dispatch".to_owned())],
            ActivitySettings::default(),
        );
        let t = TokenId::new;
        let cases = [
            (
                Entry::Fired {
                    transition: dispatch,
                    consumed: vec![(inbox, t(1)), (inbox, t(2))],
                    produced: vec![(queue, t(3))],
                },
                "fired dispatch: inbox -2, queue +1",
            ),
            (
                Entry::Launched {
                    transition: dispatch,
                    consumed: vec![(inbox, t(1))],
                },
                "launched dispatch: inbox -1",
            ),
            (
                Entry::Distributed {
                    transition: dispatch,
                    produced: vec![(queue, t(3))],
                },
                "distributed dispatch: queue +1",
            ),
            (
                Entry::Failed {
                    transition: dispatch,
                    consumed: vec![(inbox, t(1))],
                    restored: true,
                    error: "boom".to_owned(),
                },
                "failed dispatch, restored",
            ),
            (
                Entry::Failed {
                    transition: dispatch,
                    consumed: vec![(inbox, t(1))],
                    restored: false,
                    error: "boom".to_owned(),
                },
                "failed dispatch, lost: inbox -1",
            ),
            (
                Entry::Added {
                    place: inbox,
                    token: t(4),
                },
                "added inbox +1",
            ),
            (
                Entry::Removed {
                    place: inbox,
                    token: t(4),
                },
                "removed inbox -1",
            ),
            (
                Entry::Mutated {
                    place: inbox,
                    token: t(4),
                },
                "mutated inbox",
            ),
            (
                Entry::Count {
                    place: inbox,
                    count: 3,
                },
                "count inbox = 3",
            ),
            (
                Entry::InFlight {
                    transition: dispatch,
                    on: true,
                },
                "in flight dispatch on",
            ),
            (
                Entry::InFlight {
                    transition: dispatch,
                    on: false,
                },
                "in flight dispatch off",
            ),
        ];
        for (entry, expected) in cases {
            assert_eq!(entry_text(&entry, &names), expected, "{entry:?}");
        }
        // A place taken from and put to is named on each side, in order.
        let looped = Entry::Fired {
            transition: dispatch,
            consumed: vec![(queue, t(1)), (inbox, t(2))],
            produced: vec![(inbox, t(5))],
        };
        assert_eq!(
            entry_text(&looped, &names),
            "fired dispatch: queue -1, inbox -1, inbox +1"
        );
    }

    #[test]
    fn a_pane_is_veiled_to_half_opacity_while_the_drawing_follows_and_clear_after() {
        let mut app = framed();
        let camera = app.world_mut().spawn(PaneCamera(Entity::PLACEHOLDER)).id();
        app.update();
        let veil = |app: &mut App| {
            let mut veils = app
                .world_mut()
                .query::<(&PaneVeil, &Node, &BackgroundColor, &UiTargetCamera)>();
            veils
                .iter(app.world())
                .map(|(veil, node, colour, target)| {
                    assert_eq!(target.entity(), veil.0, "on its camera");
                    (veil.0, node.display, colour.0)
                })
                .collect::<Vec<_>>()
        };
        let page = Theme::default().palette().page;
        assert_eq!(
            veil(&mut app),
            [(camera, Display::None, page.with_alpha(0.5))]
        );

        history(&mut app).toggle();
        app.update();
        let shown = veil(&mut app);
        assert_eq!(shown, [(camera, Display::Flex, page.with_alpha(0.5))]);
        assert_eq!(shown[0].2.alpha(), 0.5, "half opacity");

        history(&mut app).toggle();
        app.update();
        assert_eq!(veil(&mut app)[0].1, Display::None, "full opacity after");

        app.world_mut().despawn(camera);
        app.update();
        app.update();
        assert!(veil(&mut app).is_empty(), "gone with its camera");
    }
}
