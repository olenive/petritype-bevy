//! The canvas's drawing following the history, headless: [`ThumbnailPlugin`]
//! beside the mirror under `MinimalPlugins`, its [`HistoryDisc`]s in place
//! of the live tokens, which it hides with their entities kept.
//!
//! Time is driven by hand, a frame exactly [`FRAME`] long; bodies run
//! inline. The colours, the count texts, the frame and its caption, and the
//! panes' veils are drawn by `RenderPlugin`'s systems and are tested in the
//! crate, beside them.

mod common;

use std::collections::BTreeMap;

use common::*;
use petritype::style::Rgb;
use petritype_activity::{Activity, Entry, Thumbnail};
use petritype_bevy::{
    Activities, CanvasClick, Executor, History, HistoryDisc, LayoutRes, NetRes, RecordSettings,
    RunMode, StepPhase, Stepper, ThumbnailImage, ThumbnailPlugin, ToBevy,
};

const A: PlaceId = PlaceId::new(0);
const B: PlaceId = PlaceId::new(1);
const C: PlaceId = PlaceId::new(2);
const MOVE: TransitionId = TransitionId::new(0);

/// `A -> Move -> B -> Pass -> C`, three tokens seeded into `A`.
fn chain() -> Net {
    let mut b = NetBuilder::new();
    let a = b.place::<u32>("A");
    let b_place = b.place::<u32>("B");
    let c = b.place::<u32>("C");
    b.seed(a, [1, 2, 3]);
    b.transition("Move", (TakeEdge(a),), (b_place,), |n: u32| (n,));
    b.transition("Pass", (TakeEdge(b_place),), (c,), |n: u32| (n,));
    b.build().expect("the net builds")
}

/// The mirror and the thumbnail's model on a net in process, moves taking
/// `tween` each, and an `Assets<Image>` for the thumbnail's texture.
fn local(net: Net, tween: Duration) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .init_resource::<Assets<Image>>()
        .add_plugins((MirrorPlugin, ThumbnailPlugin))
        .insert_resource(NetRes(net))
        .insert_resource(Executor::Inline)
        .insert_resource(Pace {
            step_tween: tween,
            activate_tween: tween,
        });
    app.update();
    app
}

fn fired(app: &App) -> u64 {
    app.world().resource::<NetRes>().0.fired_count()
}

fn history(app: &mut App) -> Mut<'_, History> {
    app.world_mut().resource_mut::<History>()
}

/// Runs Repeat Step until `firings` more have completed and the step
/// machine is ready, then goes idle.
fn repeat_steps(app: &mut App, firings: u64) {
    let target = fired(app) + firings;
    *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatStep;
    for _ in 0..400 {
        update(app);
        if fired(app) >= target && app.world().resource::<Stepper>().phase() == StepPhase::Ready {
            *app.world_mut().resource_mut::<RunMode>() = RunMode::Idle;
            update(app);
            return;
        }
    }
    panic!("the steps did not finish: {} of {target}", fired(app));
}

/// The history on, by event, at the newest entry.
fn by_event(app: &mut App) {
    history(app).toggle();
    update(app);
    history(app).toggle_mode();
    update(app);
    assert!(app.world().resource::<History>().range().is_some());
}

/// The fold's count of each place, as the history's fold has it now.
fn fold_counts(app: &mut App) -> BTreeMap<PlaceId, usize> {
    let mut history = history(app);
    let fold: &Activity = history.fold().expect("the history shows a fold");
    [A, B, C]
        .into_iter()
        .map(|place| (place, fold.place(place).map_or(0, |p| p.count)))
        .collect()
}

/// How many history discs each place holds.
fn disc_counts(app: &mut App) -> BTreeMap<PlaceId, usize> {
    let mut counts: BTreeMap<PlaceId, usize> = [A, B, C].into_iter().map(|p| (p, 0)).collect();
    let mut query = app.world_mut().query::<&HistoryDisc>();
    for disc in query.iter(app.world()) {
        *counts.entry(disc.place).or_default() += 1;
    }
    counts
}

/// Every history disc, as its place and slot.
fn discs(app: &mut App) -> Vec<(PlaceId, usize, Vec2)> {
    let mut query = app.world_mut().query::<(&HistoryDisc, &Transform)>();
    let mut all: Vec<(PlaceId, usize, Vec2)> = query
        .iter(app.world())
        .map(|(disc, at)| (disc.place, disc.slot, at.translation.truncate()))
        .collect();
    all.sort_by_key(|(place, slot, _)| (*place, *slot));
    all
}

/// The live counts, as the mirror reads them.
fn live_counts(app: &mut App) -> BTreeMap<PlaceId, usize> {
    read(app, |view| {
        [A, B, C]
            .into_iter()
            .map(|place| (place, view.count(place)))
            .collect()
    })
}

/// The visibility of each of the canvas's live token entities.
fn live_visibility(app: &mut App) -> Vec<Option<Visibility>> {
    let mut query = app
        .world_mut()
        .query_filtered::<Option<&Visibility>, (With<TokenView>, Without<InPane>)>();
    query.iter(app.world()).map(|v| v.copied()).collect()
}

#[test]
fn at_an_entry_each_place_draws_the_folds_count_in_discs_and_the_live_tokens_hide() {
    let mut app = local(chain(), Duration::ZERO);
    repeat_steps(&mut app, 4);
    by_event(&mut app);
    // Back to an entry where the tokens stood elsewhere than they do now.
    let (first, last) = app.world().resource::<History>().range().expect("a range");
    let live = live_counts(&mut app);
    let at = (first..=last)
        .rev()
        .find(|&entry| {
            history(&mut app).seek(entry);
            fold_counts(&mut app) != live
        })
        .expect("an entry before the last moves");
    history(&mut app).seek(at);
    update(&mut app);

    let fold = fold_counts(&mut app);
    assert_ne!(fold, live, "the drawing shows another moment");
    assert_eq!(
        disc_counts(&mut app),
        fold,
        "a disc per token the fold counts"
    );
    // At the slots the live tokens take at rest, the first at the centre.
    let layout = app.world().resource::<LayoutRes>().0.clone();
    for (place, slot, at) in discs(&mut app) {
        let slot_at = layout
            .position_of_token(place, slot)
            .expect("a slot")
            .to_bevy();
        assert!(
            at.distance(slot_at) < 1e-3,
            "{place:?} {slot}: {at} at {slot_at}"
        );
    }
    let hidden = live_visibility(&mut app);
    assert_eq!(hidden.len(), 3, "every live token keeps its entity");
    assert!(
        hidden.iter().all(|v| *v == Some(Visibility::Hidden)),
        "{hidden:?}"
    );

    // Off: the live tokens show where they are, and the discs go.
    history(&mut app).toggle();
    update(&mut app);
    assert!(discs(&mut app).is_empty(), "no disc remains");
    let shown = live_visibility(&mut app);
    assert!(
        shown.iter().all(|v| *v != Some(Visibility::Hidden)),
        "{shown:?}"
    );
    assert_mirror_exact(&mut app);
}

#[test]
fn stepping_forward_over_a_fired_entry_moves_a_disc_from_the_place_taken_from_to_the_place_put_to()
{
    let mut app = local(chain(), Duration::ZERO);
    // Two firings in one piece, as `step` makes them: each a `Fired`.
    for _ in 0..2 {
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .step()
            .expect("it fires");
        update(&mut app);
    }
    by_event(&mut app);
    let events = app
        .world()
        .resource::<History>()
        .events()
        .expect("the log's player")
        .clone();
    let (first, last) = app.world().resource::<History>().range().expect("a range");
    let (at, taken, put) = (first..=last)
        .find_map(|entry| match &events.get(entry)?.entry {
            Entry::Fired {
                consumed, produced, ..
            } if entry > first => Some((entry, consumed[0].0, produced[0].0)),
            _ => None,
        })
        .expect("a fired entry after the first");
    history(&mut app).seek(at - 1);
    update(&mut app);
    let before = disc_counts(&mut app);
    assert_eq!(before, fold_counts(&mut app));

    history(&mut app).step_forward();
    update(&mut app);
    let after = disc_counts(&mut app);
    assert_eq!(after, fold_counts(&mut app));
    assert_eq!(
        after[&taken],
        before[&taken] - 1,
        "{taken:?} gave its token"
    );
    assert_eq!(after[&put], before[&put] + 1, "{put:?} took it");
}

#[test]
fn a_live_step_under_repeat_step_finishes_while_the_drawing_follows_and_the_discs_hold_until_the_history_moves()
 {
    // Moves take time, so the hidden tokens tween while the step waits.
    let mut app = local(chain(), Duration::from_millis(64));
    repeat_steps(&mut app, 1);
    by_event(&mut app);
    let (first, _) = app.world().resource::<History>().range().expect("a range");
    history(&mut app).seek(first);
    update(&mut app);
    let held = discs(&mut app);
    assert!(!held.is_empty());

    // Two live firings, each waiting out its tokens' moves.
    repeat_steps(&mut app, 2);
    assert_eq!(fired(&app), 3);
    assert_eq!(discs(&mut app), held, "the drawing holds still");
    let hidden = live_visibility(&mut app);
    assert!(
        hidden.iter().all(|v| *v == Some(Visibility::Hidden)),
        "the tokens the steps made are hidden too: {hidden:?}"
    );
    assert_eq!(app.world().resource::<History>().position(), first);

    // The history moves, and the drawing with it.
    let (_, last) = app.world().resource::<History>().range().expect("a range");
    history(&mut app).seek(last);
    update(&mut app);
    assert_ne!(discs(&mut app), held);
    assert_eq!(disc_counts(&mut app), fold_counts(&mut app));
}

#[test]
fn a_click_on_a_transition_selects_it_and_fires_nothing_with_the_drawing_following_or_not() {
    let mut app = local(chain(), Duration::ZERO);
    repeat_steps(&mut app, 1);
    let layout = app.world().resource::<LayoutRes>().0.clone();
    let on_move = layout
        .position_of_transition(MOVE)
        .expect("Move is drawn")
        .to_bevy();
    // A's first token sits at its centre.
    let on_a = layout.position_of_place(A).expect("A is drawn").to_bevy();
    let click = |app: &mut App, world: Vec2| {
        app.world_mut().write_message(CanvasClick { world });
        update(app);
        update(app);
        *app.world().resource::<Selection>()
    };

    by_event(&mut app);
    let before = fired(&app);
    assert_eq!(click(&mut app, on_move), Selection::Transition(MOVE));
    assert_eq!(fired(&app), before, "the click fires nothing");
    assert!(app.world().resource::<NetRes>().0.in_flight().is_empty());
    // The hidden tokens are not there to pick: the place is.
    assert_eq!(click(&mut app, on_a), Selection::Place(A));

    history(&mut app).toggle();
    update(&mut app);
    assert_eq!(click(&mut app, on_move), Selection::Transition(MOVE));
    assert_eq!(fired(&app), before, "nor with the history off, as ever");
    assert!(app.world().resource::<NetRes>().0.in_flight().is_empty());
    assert!(
        matches!(click(&mut app, on_a), Selection::Token { place: A, .. }),
        "a live token is picked again"
    );
}

/// The thumbnail's texture, as its cells' colours.
fn texture(app: &App) -> Vec<Rgb> {
    let handle = app
        .world()
        .resource::<ThumbnailImage>()
        .handle()
        .expect("a texture");
    let image = app
        .world()
        .resource::<Assets<Image>>()
        .get(handle)
        .expect("the image");
    image
        .data
        .as_ref()
        .expect("pixels")
        .chunks(4)
        .map(|px| Rgb(px[0], px[1], px[2]))
        .collect()
}

#[test]
fn with_the_setting_off_the_thumbnail_shows_the_history_and_the_drawing_stays_live() {
    let mut app = local(chain(), Duration::ZERO);
    assert!(RecordSettings::default().drawing, "on by default");
    app.world_mut().resource_mut::<RecordSettings>().drawing = false;
    repeat_steps(&mut app, 4);
    by_event(&mut app);
    let (first, _) = app.world().resource::<History>().range().expect("a range");
    history(&mut app).seek(first);
    update(&mut app);

    // The thumbnail is the fold's.
    let expected = {
        let fold = history(&mut app).fold().expect("a fold").clone();
        let activities = app.world().resource::<Activities>();
        let shown = activities.canvas().expect("the canvas's activity");
        let thumbnail = Thumbnail::new(
            &fold,
            shown.grid(),
            fold.settings().hue,
            &petritype_activity::Palette::DARK,
        );
        let columns = thumbnail.columns();
        let mut cells = vec![petritype_activity::Palette::DARK.page; columns * thumbnail.rows()];
        for (column, row, colour) in thumbnail.cells() {
            cells[row * columns + column] = colour;
        }
        cells
    };
    assert_eq!(texture(&app), expected, "the thumbnail shows the history");
    assert_ne!(fold_counts(&mut app), live_counts(&mut app));
    // The drawing is live: no disc, and the live tokens shown.
    assert!(discs(&mut app).is_empty());
    let shown = live_visibility(&mut app);
    assert!(
        shown.iter().all(|v| *v != Some(Visibility::Hidden)),
        "{shown:?}"
    );

    // On again, the drawing follows at once.
    app.world_mut().resource_mut::<RecordSettings>().drawing = true;
    update(&mut app);
    assert_eq!(disc_counts(&mut app), fold_counts(&mut app));
}
