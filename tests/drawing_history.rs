//! The canvas's drawing following the history, headless: [`ThumbnailPlugin`]
//! beside the mirror under `MinimalPlugins`, its [`HistoryDisc`]s in place
//! of the live tokens, which it hides with their entities kept.
//!
//! Time is driven by hand, a frame exactly [`FRAME`] long; each frame waits
//! for its transition functions. The colours, the count texts, the frame
//! and its caption, and the panes' veils are drawn by `RenderPlugin`'s
//! systems and are tested in the crate, beside them, as are the journey
//! each kind of entry plans and the fades in place. Here, the discs moving
//! over a step by event.

mod common;

use std::collections::BTreeMap;

use common::*;
use petritype::style::Rgb;
use petritype_activity::{Activity, Entry, Thumbnail};
use petritype_bevy::{
    Activities, CanvasClick, Executor, History, HistoryDisc, HistoryMode, InFlightDisc, LayoutRes,
    Motion, NetRes, RecordSettings, RunMode, STEP_MOTION, Stepper, ThumbnailImage, ThumbnailPlugin,
    ToBevy,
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
    b.transition(
        "Move",
        (TakeArc::new(a).named("n"),),
        (b_place.named("b_place").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    );
    b.transition(
        "Pass",
        (TakeArc::new(b_place).named("n"),),
        (c.named("c").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    );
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
        .insert_resource(Executor::Blocking)
        .insert_resource(Pace {
            step_tween: tween,
            activate_tween: tween,
        });
    app.update();
    app
}

fn fired(app: &App) -> u64 {
    app.world().resource::<NetRes>().0.counts().landed
}

fn history(app: &mut App) -> Mut<'_, History> {
    app.world_mut().resource_mut::<History>()
}

/// Runs Repeat Step until `firings` more have completed and the step
/// machine is ready, then goes idle.
fn repeat_steps(app: &mut App, firings: u64) {
    let target = fired(app) + firings;
    *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatFire;
    for _ in 0..400 {
        update(app);
        if fired(app) >= target
            && FirePhase::of(app.world().resource::<Stepper>()) == FirePhase::Ready
        {
            *app.world_mut().resource_mut::<RunMode>() = RunMode::Idle;
            update(app);
            return;
        }
    }
    panic!("the steps did not finish: {} of {target}", fired(app));
}

/// The history on, by event, at the newest entry: by event is where it
/// turns on.
fn by_event(app: &mut App) {
    history(app).toggle();
    update(app);
    assert_eq!(
        app.world().resource::<History>().mode(),
        HistoryMode::Events
    );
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
fn stepping_forward_over_a_launch_and_then_its_landing_moves_a_disc_from_the_place_taken_from_to_the_place_put_to()
 {
    let mut app = local(chain(), Duration::ZERO);
    // Two firings, each launched and landed in one call, as `fire` makes
    // them when it waits.
    for _ in 0..2 {
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .fire_with(None, petritype::Launch::WAIT)
            .expect("it fires");
        update(&mut app);
    }
    by_event(&mut app);
    let (launched, landed, _, taken, put) = a_firing(&app);
    history(&mut app).seek(launched - 1);
    update(&mut app);
    let before = disc_counts(&mut app);
    assert_eq!(before, fold_counts(&mut app));

    history(&mut app).step_forward();
    update(&mut app);
    let between = disc_counts(&mut app);
    assert_eq!(between, fold_counts(&mut app));
    assert_eq!(
        between[&taken],
        before[&taken] - 1,
        "{taken:?} gave its token"
    );
    assert_eq!(between[&put], before[&put], "{put:?} has nothing yet");

    step_up_to(&mut app, landed);
    history(&mut app).step_forward();
    update(&mut app);
    let after = disc_counts(&mut app);
    assert_eq!(after, fold_counts(&mut app));
    assert_eq!(after[&taken], before[&taken] - 1);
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
    assert_eq!(app.world().resource::<History>().position(), Some(first));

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
        app.world().resource::<Selection>().clone()
    };

    by_event(&mut app);
    let before = fired(&app);
    assert_eq!(click(&mut app, on_move), Selection::Transition(MOVE));
    assert_eq!(fired(&app), before, "the click fires nothing");
    assert!(app.world().resource::<NetRes>().0.in_flight().is_empty());
    // The live tokens are hidden, and the disc there stands for the token
    // the history names at the moment shown: it is picked as that token.
    assert!(
        matches!(click(&mut app, on_a), Selection::Token { place: A, .. }),
        "the history's token is picked"
    );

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

// ----- the discs moving over a step by event ---------------------------------

/// The app's clock, as the systems of the last frame read it.
fn now(app: &App) -> Duration {
    app.world().resource::<Time>().elapsed()
}

/// Every disc in motion: its entity, its motion and where it is drawn.
fn moving(app: &mut App) -> Vec<(Entity, Motion, Vec2)> {
    let mut query = app.world_mut().query::<(Entity, &Motion, &Transform)>();
    query
        .iter(app.world())
        .map(|(entity, motion, at)| (entity, *motion, at.translation.truncate()))
        .collect()
}

/// Every disc on a transition, as its entity, the transition and where it
/// is drawn.
fn held(app: &mut App) -> Vec<(Entity, TransitionId, Vec2)> {
    let mut query = app
        .world_mut()
        .query_filtered::<(Entity, &InFlightDisc, &Transform), Without<Motion>>();
    query
        .iter(app.world())
        .map(|(entity, disc, at)| (entity, disc.transition, at.translation.truncate()))
        .collect()
}

/// Runs frames until no disc is in motion, and checks the discs then: each
/// place's at its slots, as many as the fold counts.
fn settle(app: &mut App) {
    for _ in 0..200 {
        if moving(app).is_empty() {
            break;
        }
        update(app);
    }
    assert!(moving(app).is_empty(), "the motion ends");
    assert_eq!(disc_counts(app), fold_counts(app), "at rest, the fold's");
    let layout = app.world().resource::<LayoutRes>().0.clone();
    for (place, slot, at) in discs(app) {
        let slot_at = layout
            .position_of_token(place, slot)
            .expect("a slot")
            .to_bevy();
        assert!(
            at.distance(slot_at) < 1e-3,
            "{place:?} {slot} rests at its slot"
        );
    }
}

/// Runs frames until `share` of a motion that started at `started` and
/// takes `duration` has gone.
fn run_to(app: &mut App, started: Duration, duration: Duration, share: f32) {
    while now(app) < started + duration.mul_f32(share) {
        update(app);
    }
}

/// How far `at` lies along the line from `from` to `to`, from 0 at `from`
/// to 1 at `to`, and how far off it.
fn along(at: Vec2, from: Vec2, to: Vec2) -> (f32, f32) {
    let line = to - from;
    let share = (at - from).dot(line) / line.length_squared();
    (share, at.distance(from + line * share))
}

/// Three firings on the chain, each launched and landed in one call, as
/// `fire` makes them when it waits, and the history by event at the newest.
fn fired_three_times() -> App {
    let mut app = local(chain(), Duration::ZERO);
    for _ in 0..3 {
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .fire_with(None, petritype::Launch::WAIT)
            .expect("it fires");
        update(&mut app);
    }
    by_event(&mut app);
    app
}

/// The first firing launched after the oldest entry kept: its `Launched`
/// entry, the `Landed` entry with its firing, its transition, the place it
/// took from and the place it put to.
fn a_firing(app: &App) -> (u64, u64, TransitionId, PlaceId, PlaceId) {
    let history = app.world().resource::<History>();
    let events = history.events().expect("the log's player");
    let (first, last) = history.range().expect("a range");
    let (launched, firing, transition, taken) = (first + 1..=last)
        .find_map(|entry| match &events.get(entry)?.entry {
            Entry::Launched {
                firing,
                transition,
                tokens: Some(tokens),
                ..
            } => Some((entry, *firing, *transition, tokens[0].place)),
            _ => None,
        })
        .expect("a launch after the first entry");
    let (landed, put) = (launched + 1..=last)
        .find_map(|entry| match &events.get(entry)?.entry {
            Entry::Landed {
                firing: f,
                produced,
                ..
            } if *f == firing => Some((entry, produced[0].place)),
            _ => None,
        })
        .expect("its landing");
    (launched, landed, transition, taken, put)
}

/// Steps the history forward, one entry at a time and each motion run to
/// its end, until the next step is the one over `entry`.
fn step_up_to(app: &mut App, entry: u64) {
    while app
        .world()
        .resource::<History>()
        .position()
        .is_some_and(|at| at + 1 < entry)
    {
        history(app).step_forward();
        update(app);
        settle(app);
    }
}

#[test]
fn a_step_over_a_launch_moves_its_disc_along_the_input_arc_onto_the_transition_and_a_step_over_its_landing_pauses_there_and_rests_it_in_the_place_put_to()
 {
    let mut app = fired_three_times();
    assert!(RecordSettings::default().motion, "on by default");
    let (launched, landed, transition, taken, put) = a_firing(&app);
    history(&mut app).seek(launched - 1);
    update(&mut app);
    settle(&mut app);
    let layout = app.world().resource::<LayoutRes>().0.clone();
    let (from, centre) = (
        layout.position_of_place(taken).expect("drawn").to_bevy(),
        layout
            .position_of_transition(transition)
            .expect("drawn")
            .to_bevy(),
    );

    // The launch: in along the input arc, to stay on the transition.
    history(&mut app).step_forward();
    update(&mut app);
    let journeys = moving(&mut app);
    assert_eq!(journeys.len(), 1, "one token moves: {journeys:?}");
    let (disc, motion, _) = journeys[0];
    assert_eq!(motion.via, Some(centre), "to the transition");
    assert_eq!(motion.to, centre, "and stays there");
    assert_eq!(motion.duration, STEP_MOTION);
    assert_eq!(motion.started, now(&app));
    assert_eq!(
        app.world().get::<InFlightDisc>(disc).map(|d| d.transition),
        Some(transition),
        "bound for the transition"
    );

    // Halfway along its leg in, a fifth of the motion: between its place
    // and the transition, on the arrow.
    run_to(&mut app, motion.started, STEP_MOTION, 0.2);
    let at = moving(&mut app)[0].2;
    let (share, off) = along(at, from, centre);
    assert!(0.05 < share && share < 0.95, "between: {share}");
    assert!(off < layout.place_radius, "on the arrow: {off} off it");

    // At the end it rests on the transition.
    run_to(&mut app, motion.started, STEP_MOTION, 1.0);
    assert!(moving(&mut app).is_empty(), "over after {STEP_MOTION:?}");
    let on = held(&mut app);
    assert!(
        matches!(on.as_slice(), [(d, t, at)] if *d == disc && *t == transition && at.distance(centre) < 1e-3),
        "on the transition's centre: {on:?}"
    );

    // The landing: a pause on the transition, then out to the place put to.
    step_up_to(&mut app, landed);
    history(&mut app).step_forward();
    update(&mut app);
    let journeys = moving(&mut app);
    assert_eq!(journeys.len(), 1, "one token moves: {journeys:?}");
    let (out, motion, _) = journeys[0];
    assert_eq!(out, disc, "the disc on the transition goes on");
    assert_eq!((motion.from, motion.via), (centre, Some(centre)));
    assert_eq!(motion.duration, STEP_MOTION);
    assert_eq!(motion.started, now(&app));
    let rest = app
        .world()
        .get::<HistoryDisc>(disc)
        .copied()
        .expect("a slot to go to");
    assert_eq!(rest.place, put, "bound for the place put to");
    assert_eq!(
        motion.to,
        layout
            .position_of_token(put, rest.slot)
            .expect("a slot")
            .to_bevy()
    );

    // Half way: the pause on the transition.
    run_to(&mut app, motion.started, STEP_MOTION, 0.5);
    assert!(
        moving(&mut app)[0].2.distance(centre) < 1e-3,
        "on the transition"
    );

    // At the end every disc is at rest, the counts the fold's.
    run_to(&mut app, motion.started, STEP_MOTION, 1.0);
    assert!(moving(&mut app).is_empty(), "over after {STEP_MOTION:?}");
    assert_eq!(app.world().get::<HistoryDisc>(disc), Some(&rest));
    assert!(held(&mut app).is_empty(), "none left on the transition");
    settle(&mut app);
}

#[test]
fn a_step_back_over_a_landing_and_then_its_launch_plays_their_journeys_the_other_way() {
    let mut app = fired_three_times();
    let (launched, landed, transition, taken, put) = a_firing(&app);
    history(&mut app).seek(launched - 1);
    update(&mut app);
    settle(&mut app);
    // Forward over the launch and over its landing, each motion kept.
    history(&mut app).step_forward();
    update(&mut app);
    let (_, launch, _) = moving(&mut app)[0];
    settle(&mut app);
    step_up_to(&mut app, landed);
    history(&mut app).step_forward();
    update(&mut app);
    let (_, landing, _) = moving(&mut app)[0];
    settle(&mut app);
    let layout = app.world().resource::<LayoutRes>().0.clone();
    let (to, centre) = (
        layout.position_of_place(put).expect("drawn").to_bevy(),
        layout
            .position_of_transition(transition)
            .expect("drawn")
            .to_bevy(),
    );

    // Back over the landing: from the slot it came to, back onto the
    // transition.
    history(&mut app).step_back();
    update(&mut app);
    let journeys = moving(&mut app);
    assert_eq!(journeys.len(), 1, "{journeys:?}");
    let (disc, back, _) = journeys[0];
    assert_eq!(
        (back.from, back.via, back.to),
        (landing.to, landing.via, landing.from),
        "from the slot it came to, back onto the transition"
    );
    assert_eq!(
        app.world().get::<InFlightDisc>(disc).map(|d| d.transition),
        Some(transition),
        "in flight again"
    );
    // Halfway along its leg in: on the output side, heading back.
    run_to(&mut app, back.started, STEP_MOTION, 0.2);
    let at = moving(&mut app)[0].2;
    let (share, off) = along(at, to, centre);
    assert!(0.05 < share && share < 0.95, "on the output arc: {share}");
    assert!(off < layout.place_radius, "on the arrow: {off} off it");
    update(&mut app);
    let next = moving(&mut app)[0].2;
    assert!(next.distance(centre) < at.distance(centre), "heading back");
    settle(&mut app);

    // Back over the launch: from the transition to the slot it left.
    while app
        .world()
        .resource::<History>()
        .position()
        .is_some_and(|at| at > launched)
    {
        history(&mut app).step_back();
        update(&mut app);
        settle(&mut app);
    }
    history(&mut app).step_back();
    update(&mut app);
    let journeys = moving(&mut app);
    assert_eq!(journeys.len(), 1, "{journeys:?}");
    let (disc, undone, _) = journeys[0];
    assert_eq!(
        (undone.from, undone.via, undone.to),
        (launch.to, launch.via, launch.from),
        "from the transition, through it, to the slot it left"
    );
    let rest = app
        .world()
        .get::<HistoryDisc>(disc)
        .copied()
        .expect("a slot");
    assert_eq!(rest.place, taken, "back to the place taken from");
    settle(&mut app);
    assert!(held(&mut app).is_empty(), "none left on the transition");
}

#[test]
fn a_jump_of_several_entries_moves_nothing_and_draws_the_fold_at_once() {
    let mut app = fired_three_times();
    let (first, last) = app.world().resource::<History>().range().expect("a range");
    assert!(last - first >= 2, "a jump of more than one entry");
    history(&mut app).seek(first);
    update(&mut app);
    assert!(moving(&mut app).is_empty(), "no motion");
    settle(&mut app);
    // And by the slider's step, the oldest and back to the newest.
    history(&mut app).seek(last);
    update(&mut app);
    assert!(moving(&mut app).is_empty(), "no motion");
    settle(&mut app);
}

#[test]
fn under_play_by_event_each_motion_takes_the_dwell() {
    let mut app = fired_three_times();
    let (first, _) = app.world().resource::<History>().range().expect("a range");
    history(&mut app).seek(first);
    update(&mut app);
    settle(&mut app);
    let dwell = app.world().resource::<RecordSettings>().dwell;
    assert_ne!(dwell, STEP_MOTION);
    history(&mut app).toggle_play();
    let mut seen = 0;
    for _ in 0..200 {
        let before = app.world().resource::<History>().position();
        update(&mut app);
        if app.world().resource::<History>().position() == before {
            continue;
        }
        let journeys = moving(&mut app);
        assert!(!journeys.is_empty(), "a step of play moves its discs");
        for (_, motion, _) in journeys {
            assert_eq!(motion.duration, dwell, "a dwell, not a step's");
            assert_eq!(motion.started, now(&app), "the step's own motion");
        }
        seen += 1;
        if !app.world().resource::<History>().is_playing() {
            break;
        }
    }
    assert!(seen >= 2, "play stepped {seen} times");
    settle(&mut app);
}

#[test]
fn a_second_step_during_a_motion_finishes_the_first_at_once() {
    let mut app = fired_three_times();
    let (first, _) = app.world().resource::<History>().range().expect("a range");
    history(&mut app).seek(first);
    update(&mut app);
    settle(&mut app);
    history(&mut app).step_forward();
    update(&mut app);
    let started = now(&app);
    run_to(&mut app, started, STEP_MOTION, 0.2);
    assert!(!moving(&mut app).is_empty(), "the first still moving");

    history(&mut app).step_forward();
    update(&mut app);
    let layout = app.world().resource::<LayoutRes>().0.clone();
    for (_, motion, _) in moving(&mut app) {
        assert_eq!(motion.started, now(&app), "only the second's motions");
        // Each starts where a disc rests: a slot, never part way.
        let from_a_slot = [A, B, C].into_iter().any(|place| {
            (0..3).any(|slot| {
                layout
                    .position_of_token(place, slot)
                    .is_some_and(|at| at.to_bevy().distance(motion.from) < 1e-3)
            })
        });
        assert!(from_a_slot, "{motion:?}");
    }
    let layout = app.world().resource::<LayoutRes>().0.clone();
    let mut resting = app
        .world_mut()
        .query_filtered::<(&HistoryDisc, &Transform), Without<Motion>>();
    for (disc, at) in resting.iter(app.world()) {
        let slot = layout
            .position_of_token(disc.place, disc.slot)
            .expect("a slot")
            .to_bevy();
        assert!(
            at.translation.truncate().distance(slot) < 1e-3,
            "the first's discs snapped to rest: {disc:?}"
        );
    }
    settle(&mut app);
}

#[test]
fn a_launch_leaves_its_discs_on_the_transition_and_its_landing_takes_them_on() {
    let mut app = local(chain(), Duration::ZERO);
    repeat_steps(&mut app, 2);
    by_event(&mut app);
    let (launched, landed, transition, taken, put) = a_firing(&app);
    let centre = app
        .world()
        .resource::<LayoutRes>()
        .position_of_transition(transition)
        .expect("drawn")
        .to_bevy();
    history(&mut app).seek(launched - 1);
    update(&mut app);
    settle(&mut app);
    assert!(held(&mut app).is_empty());
    let before = disc_counts(&mut app);

    history(&mut app).step_forward();
    update(&mut app);
    settle(&mut app);
    let gathered = held(&mut app);
    assert_eq!(gathered.len(), 1, "the token the launch took: {gathered:?}");
    let (disc, on, at) = gathered[0];
    assert_eq!(on, transition);
    assert!(at.distance(centre) < 1e-3, "on the transition's centre");
    assert_eq!(disc_counts(&mut app)[&taken], before[&taken] - 1);

    // It stays while the transition is in flight.
    while app
        .world()
        .resource::<History>()
        .position()
        .is_some_and(|at| at + 1 < landed)
    {
        history(&mut app).step_forward();
        update(&mut app);
        settle(&mut app);
        assert_eq!(held(&mut app), gathered, "held while in flight");
    }

    // The landing takes it on, out of the transition to the place.
    history(&mut app).step_forward();
    update(&mut app);
    let journeys = moving(&mut app);
    let (_, motion, _) = journeys
        .iter()
        .find(|(entity, ..)| *entity == disc)
        .copied()
        .expect("the disc on the transition moves on");
    assert_eq!((motion.from, motion.via), (centre, Some(centre)));
    assert_eq!(
        app.world().get::<HistoryDisc>(disc).map(|d| d.place),
        Some(put),
        "bound for the place put to"
    );
    settle(&mut app);
    assert!(held(&mut app).is_empty(), "none left on the transition");
    assert!(app.world().get::<InFlightDisc>(disc).is_none());

    // A jump draws the fold as it stands, with no disc on a transition.
    history(&mut app).seek(launched);
    update(&mut app);
    assert!(held(&mut app).is_empty(), "none after a jump");
    settle(&mut app);
}

#[test]
fn with_motion_off_a_step_changes_the_counts_at_once_and_nothing_moves() {
    let mut app = fired_three_times();
    app.world_mut().resource_mut::<RecordSettings>().motion = false;
    let (first, last) = app.world().resource::<History>().range().expect("a range");
    history(&mut app).seek(first);
    update(&mut app);
    let check = |app: &mut App| {
        assert!(moving(app).is_empty(), "no motion is ever added");
        let mut all = app.world_mut().query::<&Motion>();
        assert_eq!(all.iter(app.world()).count(), 0);
        assert_eq!(disc_counts(app), fold_counts(app), "the fold's at once");
    };
    check(&mut app);
    for _ in first..last {
        history(&mut app).step_forward();
        update(&mut app);
        check(&mut app);
    }
    for _ in first..last {
        history(&mut app).step_back();
        update(&mut app);
        check(&mut app);
    }
}
