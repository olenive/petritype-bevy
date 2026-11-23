//! The activity of the net shown, headless: [`ThumbnailPlugin`] beside the
//! mirror under `MinimalPlugins`, read through [`Activities`].
//!
//! Time is driven by hand, a frame exactly [`FRAME`] long; bodies run
//! inline, and token moves take no time unless a test sets a [`Pace`].

mod common;

use common::*;
use petritype::style::Rgb;
use petritype::{BuildError, Marking};
use petritype_activity::{Delta, Entry, EventLog, Grid, Record, Thumbnail};
use petritype_bevy::{
    Activities, Executor, Ghosting, Histories, History, HistoryMode, LastSave, Layout, LayoutNode,
    LayoutRes, NetActivity, NetFactory, NetRes, RecordSettings, ResetNet, RunMode, SaveRecord,
    StepPhase, Stepper, Theme, ThumbnailImage, ThumbnailPlugin,
};

/// `A -> Move -> B -> Pass -> C`, seeded into `A`, resettable.
fn chain() -> Result<Net, BuildError> {
    let mut b = NetBuilder::new();
    b.resettable();
    let a = b.place::<u32>("A");
    let b_place = b.place::<u32>("B");
    let c = b.place::<u32>("C");
    b.seed(a, [1]);
    b.transition("Move", (TakeEdge(a),), (b_place,), |n: u32| (n,));
    b.transition("Pass", (TakeEdge(b_place),), (c,), |n: u32| (n,));
    b.build()
}

const A: PlaceId = PlaceId::new(0);
const B: PlaceId = PlaceId::new(1);
const C: PlaceId = PlaceId::new(2);
const MOVE: TransitionId = TransitionId::new(0);
const PASS: TransitionId = TransitionId::new(1);

/// `Left` and `Right` join into `Out`: two places in a rank.
fn join() -> Net {
    let mut b = NetBuilder::new();
    let left = b.place::<u32>("Left");
    let right = b.place::<u32>("Right");
    let out = b.place::<u32>("Out");
    b.transition(
        "Join",
        (TakeEdge(left), TakeEdge(right)),
        (out,),
        |a: u32, _: u32| (a,),
    );
    b.build().expect("the net builds")
}

/// The mirror and the thumbnail's model on a net in process, and nothing
/// else.
fn local(net: Net) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins((MirrorPlugin, ThumbnailPlugin))
        .insert_resource(NetRes(net))
        .insert_resource(Executor::Inline)
        .insert_resource(Pace {
            step_tween: Duration::ZERO,
            activate_tween: Duration::ZERO,
        });
    app.update();
    app
}

/// Two groups and a hub: `In A -> Go A -> Out A` in the group `A`, `In B
/// -> Go B -> Mid B -> Next B -> Out B` in `B`, and `Hub`, in no group,
/// read by both `Go`s.
fn grouped() -> Net {
    let mut b = NetBuilder::new();
    let a = b.group("A");
    let group_b = b.group("B");
    let a_in = b.place::<u32>("In A");
    let a_out = b.place::<u32>("Out A");
    let b_in = b.place::<u32>("In B");
    let b_mid = b.place::<u32>("Mid B");
    let b_out = b.place::<u32>("Out B");
    let hub = b.place::<u32>("Hub");
    for place in [a_in, a_out] {
        b.in_group(a, place);
    }
    for place in [b_in, b_mid, b_out] {
        b.in_group(group_b, place);
    }
    b.transition(
        "Go A",
        (TakeEdge(a_in), TakeEdge(hub)),
        (a_out,),
        |n: u32, _: u32| (n,),
    )
    .group(a);
    b.transition(
        "Go B",
        (TakeEdge(b_in), TakeEdge(hub)),
        (b_mid,),
        |n: u32, _: u32| (n,),
    )
    .group(group_b);
    b.transition("Next B", (TakeEdge(b_mid),), (b_out,), |n: u32| (n,))
        .group(group_b);
    b.build().expect("the net builds")
}

#[test]
fn the_grid_packs_the_nodes_in_no_group_first_and_then_each_group_apart_all_open() {
    let net = grouped();
    let ghosted = || Layout::default().with_ghosting(Ghosting::named(["Hub"]));
    // The canvas's layout asks for `B` closed: the grid is the overview,
    // and packs every group open whatever a view closes.
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins((MirrorPlugin, ThumbnailPlugin))
        .insert_resource(NetRes(grouped()))
        .insert_resource(LayoutRes(ghosted().with_closed(["B"])));
    app.update();
    let grid = shown(&app).grid();
    let mut whole = ghosted();
    whole.compute(&net);
    assert_eq!(*grid, Grid::from_layout(&whole, &net.topology()));
    assert_eq!(
        grid.cells().len(),
        net.places().count() + net.transitions().count(),
        "a cell for every node"
    );
    // The hub, in no group, first, at the top left; each group's cells
    // apart from the others'.
    let hub = grid
        .cell_of(place(net.place_named("Hub").unwrap()))
        .unwrap();
    assert_eq!((hub.column, hub.row), (0, 0));
    let group_of = |name: &str| name.rsplit_once(' ').map(|(_, group)| group.to_owned());
    let mut boxes: std::collections::HashMap<Option<String>, (usize, usize, usize, usize)> =
        Default::default();
    for cell in grid.cells() {
        let group = if cell.name == "Hub" {
            None
        } else {
            group_of(&cell.name)
        };
        let b = boxes
            .entry(group)
            .or_insert((cell.column, cell.row, cell.column, cell.row));
        *b = (
            b.0.min(cell.column),
            b.1.min(cell.row),
            b.2.max(cell.column),
            b.3.max(cell.row),
        );
    }
    assert_eq!(boxes.len(), 3, "A, B and the nodes in none");
    let list: Vec<_> = boxes.values().collect();
    for (i, a) in list.iter().enumerate() {
        for b in &list[i + 1..] {
            assert!(
                a.2 < b.0 || b.2 < a.0 || a.3 < b.1 || b.3 < a.1,
                "{a:?} {b:?}"
            );
        }
    }
}

fn shown(app: &App) -> &NetActivity {
    app.world()
        .resource::<Activities>()
        .canvas()
        .expect("the canvas has an activity")
}

fn glow(app: &App, node: LayoutNode) -> f32 {
    shown(app).activity().glow(node)
}

fn place(id: PlaceId) -> LayoutNode {
    LayoutNode::Place(id)
}

fn transition(id: TransitionId) -> LayoutNode {
    LayoutNode::Transition(id)
}

/// The thumbnail's colour at a node's cell, and the icon's there: the cell
/// at rest.
fn cell(app: &App, node: LayoutNode) -> (Rgb, Rgb) {
    let shown = shown(app);
    let at = shown.grid().cell_of(node).expect("the node has a cell");
    let lit = shown.thumbnail(Theme::Dark);
    let rest = Thumbnail::icon(shown.grid(), &petritype_activity::Palette::DARK);
    (
        lit.colour_at(at.column, at.row).expect("in the grid"),
        rest.colour_at(at.column, at.row).expect("in the grid"),
    )
}

fn phase(app: &App) -> StepPhase {
    app.world().resource::<Stepper>().phase()
}

fn fired(app: &App) -> u64 {
    app.world().resource::<NetRes>().0.fired_count()
}

/// Asks for one step, and runs frames until it is over.
fn step(app: &mut App) {
    app.world_mut().resource_mut::<Stepper>().request_step();
    let before = fired(app);
    for _ in 0..20 {
        app.update();
        if fired(app) > before && phase(app) == StepPhase::Ready {
            return;
        }
    }
    panic!("the step did not finish");
}

#[test]
fn a_step_lights_the_fired_transitions_cell_and_the_places_it_touched() {
    let mut app = local(chain().expect("the net builds"));
    for node in [transition(MOVE), transition(PASS), place(B), place(C)] {
        assert_eq!(glow(&app, node), 0.0, "{node:?} at rest");
        let (lit, rest) = cell(&app, node);
        assert_eq!(lit, rest, "{node:?} draws as the icon");
    }
    assert_eq!(glow(&app, place(A)), 0.5, "A holds a token: half bright");

    step(&mut app);
    assert!(
        glow(&app, transition(MOVE)) > 0.7,
        "Move fired a few frames ago"
    );
    assert_eq!(glow(&app, transition(PASS)), 0.0, "Pass did not fire");
    let a = shown(&app).activity().place(A).expect("A is known");
    assert!(a.pulse > 0.7, "A lost its token: {a:?}");
    assert_eq!(a.count, 0);
    assert!(a.flow < 0.0, "and drains");
    let b = shown(&app).activity().place(B).expect("B is known");
    assert!(b.pulse > 0.7 && b.flow > 0.0, "B gained it: {b:?}");
    assert_eq!(glow(&app, place(C)), 0.0, "C is untouched");

    for node in [transition(MOVE), place(A), place(B)] {
        let (lit, rest) = cell(&app, node);
        assert_ne!(lit, rest, "{node:?} is lit");
    }
    for node in [transition(PASS), place(C)] {
        let (lit, rest) = cell(&app, node);
        assert_eq!(lit, rest, "{node:?} is not");
    }

    // It fades: two seconds on, Move's pulse has gone and its ember, a
    // launch's hit and half of one at the distribute, is what is left.
    for _ in 0..125 {
        app.update();
    }
    let t = shown(&app).activity().transition(MOVE).expect("Move");
    assert!(t.pulse < 0.01 && t.ember > 0.05, "{t:?}");
}

#[test]
fn a_launch_holds_the_transition_until_its_distribute() {
    let mut app = local(chain().expect("the net builds"));
    // A second a move: the step waits for its token to reach Move.
    app.insert_resource(Pace {
        step_tween: Duration::from_secs(1),
        activate_tween: Duration::from_secs(1),
    });
    app.world_mut().resource_mut::<Stepper>().request_step();
    for _ in 0..5 {
        app.update();
        if matches!(phase(&app), StepPhase::Absorbing(_)) {
            break;
        }
    }
    assert_eq!(phase(&app), StepPhase::Absorbing(MOVE), "launched");
    // Half a second: past the pulse's half-life, and held.
    for _ in 0..30 {
        app.update();
    }
    let t = shown(&app).activity().transition(MOVE).expect("Move");
    assert!(t.in_flight, "in flight");
    assert_eq!(t.pulse, 1.0, "held at full");
    assert_eq!(glow(&app, transition(MOVE)), 1.0);

    for _ in 0..60 {
        app.update();
        if fired(&app) == 1 {
            break;
        }
    }
    assert_eq!(fired(&app), 1, "distributed");
    let t = shown(&app).activity().transition(MOVE).expect("Move");
    assert!(!t.in_flight, "no longer in flight");
    for _ in 0..20 {
        app.update();
    }
    let t = shown(&app).activity().transition(MOVE).expect("Move");
    assert!(t.pulse < 0.6, "and decaying: {t:?}");
}

/// The texture's size, once the plugin has made it.
fn texture_size(app: &App) -> Option<UVec2> {
    let handle = app.world().resource::<ThumbnailImage>().handle()?;
    app.world()
        .resource::<Assets<Image>>()
        .get(handle)
        .map(Image::size)
}

#[test]
fn the_texture_is_a_pixel_per_cell_and_resizes_when_the_net_changes() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .init_resource::<Assets<Image>>()
        .add_plugins((MirrorPlugin, ThumbnailPlugin))
        .insert_resource(NetRes(chain().expect("the net builds")))
        .insert_resource(Executor::Inline);
    app.update();
    // Top-down: one column of five ranks.
    assert_eq!(texture_size(&app), Some(UVec2::new(1, 5)));
    let first = app
        .world()
        .resource::<ThumbnailImage>()
        .handle()
        .cloned()
        .expect("a texture");
    let pixels = |app: &App| {
        app.world()
            .resource::<Assets<Image>>()
            .get(&first)
            .and_then(|image| image.data.clone())
            .expect("pixels")
    };
    assert_eq!(pixels(&app).len(), 5 * 4);
    // Rewritten every frame: A, holding a token, is lit at the top.
    let rgb = |px: &[u8]| Rgb(px[0], px[1], px[2]);
    let (a, rest) = cell(&app, place(A));
    assert_ne!(a, rest);
    assert_eq!(rgb(&pixels(&app)[0..4]), a);

    app.insert_resource(NetRes(join()));
    app.update();
    assert_eq!(
        texture_size(&app),
        Some(UVec2::new(2, 3)),
        "two places in a rank above the join"
    );
    assert_eq!(
        app.world().resource::<ThumbnailImage>().handle(),
        Some(&first),
        "the same texture, resized"
    );
    assert_eq!(pixels(&app).len(), 2 * 3 * 4);
}

#[test]
fn a_reset_gives_a_fresh_activity() {
    let mut app = local(chain().expect("the net builds"));
    app.insert_resource(NetFactory::new(chain));
    step(&mut app);
    let before = shown(&app).epoch();
    assert_eq!(shown(&app).activity().firings(), 1);
    assert!(glow(&app, transition(MOVE)) > 0.5);

    app.world_mut().write_message(ResetNet);
    app.update();
    app.update();
    assert_ne!(shown(&app).epoch(), before, "another net");
    assert_eq!(shown(&app).activity().firings(), 0, "a fresh model");
    assert_eq!(glow(&app, transition(MOVE)), 0.0);
    assert_eq!(glow(&app, place(A)), 0.5, "its token back in A");
}

// ----- a remote net and the same net in process ------------------------------------

/// Every node's levels, flow and glow, places then transitions.
fn levels(app: &App) -> Vec<[f32; 4]> {
    let activity = shown(app).activity();
    let places = (0..activity.place_count()).map(|i| {
        let id = PlaceId::new(i as u32);
        let p = activity.place(id).expect("known");
        [p.pulse, p.ember, p.flow, activity.glow(place(id))]
    });
    let transitions = (0..activity.transition_count()).map(|i| {
        let id = TransitionId::new(i as u32);
        let t = activity.transition(id).expect("known");
        [t.pulse, t.ember, t.failure, activity.glow(transition(id))]
    });
    places.chain(transitions).collect()
}

#[track_caller]
fn same_picture(local: &App, remote: &App, when: &str) {
    assert_eq!(
        shown(local).grid(),
        shown(remote).grid(),
        "{when}: the grid"
    );
    let (here, there) = (levels(local), levels(remote));
    for (k, (a, b)) in here.iter().zip(&there).enumerate() {
        for (x, y) in a.iter().zip(b) {
            assert!((x - y).abs() < 1e-6, "{when}: node {k}: {a:?} and {b:?}");
        }
    }
    assert_eq!(
        shown(local).thumbnail(Theme::Dark),
        shown(remote).thumbnail(Theme::Dark),
        "{when}: the thumbnail"
    );
}

#[test]
fn a_remote_net_lights_the_cells_the_same_net_in_process_lights_for_the_same_events() {
    let mut here = local(parcel_distribution(&Params::new()).expect("the net builds"));
    let (transport, handle) = ScriptedTransport::new();
    let mut there = headless(RemoteNet::connect(
        transport,
        Some("parcel-distribution"),
        json!({}),
    ));
    there.add_plugins(ThumbnailPlugin);
    connect(
        &mut there,
        &handle,
        python_describe(),
        python_load(1),
        python_state(1),
    );
    same_picture(&here, &there, "at rest");
    assert_eq!(
        shown(&here).activity().place(RECEIVING).map(|p| p.count),
        Some(8)
    );

    // Sort fires in one piece, taking parcel 1.
    here.world_mut()
        .resource_mut::<NetRes>()
        .0
        .step()
        .expect("Sort fires");
    notify(&handle, "fired", sort_fired(1, 1, 9));
    here.update();
    there.update();
    same_picture(&here, &there, "Sort fired");
    assert!(glow(&here, transition(SORT)) > 0.9);

    // Stage launches, and distributes two frames later.
    let firing = here
        .world_mut()
        .resource_mut::<NetRes>()
        .0
        .launch(STAGE)
        .expect("Stage launches");
    notify(
        &handle,
        "launched",
        json!({"transition": "Stage", "consumed": [["Sorting", "9"]],
               "marking_version": 2, "running": true}),
    );
    here.update();
    there.update();
    same_picture(&here, &there, "Stage launched");
    assert!(
        shown(&there)
            .activity()
            .transition(STAGE)
            .expect("Stage")
            .in_flight
    );
    here.update();
    there.update();
    here.world_mut()
        .resource_mut::<NetRes>()
        .0
        .distribute(firing.run())
        .expect("Stage distributes");
    notify(
        &handle,
        "distributed",
        json!({"transition": "Stage", "produced": [["Staging Area", "10", parcel(1)]],
               "duration_ms": 0.5, "marking_version": 3, "running": false}),
    );
    here.update();
    there.update();
    same_picture(&here, &there, "Stage distributed");
    let staging = shown(&there).activity().place(STAGING).expect("Staging");
    assert_eq!(staging.count, 1);
    assert!(staging.flow > 0.0);
    for _ in 0..30 {
        here.update();
        there.update();
    }
    same_picture(&here, &there, "half a second on");
}

// ----- the record ------------------------------------------------------------------

fn record_settings(app: &mut App) -> Mut<'_, RecordSettings> {
    app.world_mut().resource_mut::<RecordSettings>()
}

fn record(app: &App) -> Record {
    shown(app).record().expect("recording is on")
}

#[test]
fn a_step_under_repeat_step_adds_a_bin_that_counts_it_and_the_ring_drops_the_oldest() {
    let mut app = local(chain().expect("the net builds"));
    // A ring of ten bins of 100 ms: a second.
    {
        let mut settings = record_settings(&mut app);
        settings.bin = Duration::from_millis(100);
        settings.length = Duration::from_secs(1);
        assert_eq!(settings.capacity(), 10);
    }
    app.update();
    let recorder = shown(&app).recorder().expect("recording by default");
    assert_eq!(
        (recorder.bin_width(), recorder.capacity()),
        (Duration::from_millis(100), Some(10)),
        "started afresh by the new settings"
    );
    *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatStep;
    for _ in 0..40 {
        app.update();
        if fired(&app) >= 2 {
            break;
        }
    }
    assert_eq!(fired(&app), 2, "Move and Pass");
    // Past the end of the bin the last firing landed in.
    for _ in 0..8 {
        app.update();
    }
    let kept = record(&app);
    let moved = kept
        .bins
        .iter()
        .position(|bin| {
            bin.delta
                .transitions
                .get(&MOVE)
                .is_some_and(|t| t.fires == 1)
        })
        .expect("a bin counts Move's launch");
    let bin = &kept.bins[moved].delta;
    assert!(bin.firings >= 1 && bin.lifted, "{bin:?}");
    assert!(
        bin.places
            .get(&A)
            .is_some_and(|a| a.pulse_hits == 1 && a.count == 0),
        "A gave its token: {bin:?}"
    );
    // The token lands in B at Move's distribute, in that bin or a later one.
    let mut after = Delta::default();
    for later in &kept.bins[moved..] {
        after.absorb(&later.delta);
    }
    assert_eq!(after.transitions[&MOVE].distributes, 1);
    assert!(after.places[&B].pulse_hits >= 1, "B took it: {after:?}");
    assert_eq!(after.transitions[&PASS].fires, 1);
    // Each bin marks the events the model took in it.
    let marked: Vec<(u64, u64)> = kept.bins.iter().filter_map(|bin| bin.log).collect();
    assert!(!marked.is_empty());
    assert!(marked.iter().all(|&(first, last)| first <= last));
    assert_eq!(
        marked.last().map(|&(_, last)| last + 1),
        Some(applied(&app))
    );
    let first_firing = shown(&app).recorder().map(|r| r.dropped()).unwrap() + moved as u64;

    // Ten bins and one more: the oldest is gone, the firing's with it.
    for _ in 0..70 {
        app.update();
    }
    let recorder = shown(&app).recorder().expect("still recording");
    assert_eq!(recorder.len(), 10, "the ring is full");
    assert!(
        recorder.dropped() > first_firing,
        "the firing's bin dropped: {} > {first_firing}",
        recorder.dropped()
    );
    // What stood was carried into the oldest kept: C holds the token.
    let oldest = &record(&app).bins[0].delta;
    assert_eq!(
        oldest.places.get(&C).map(|c| c.count),
        Some(1),
        "{oldest:?}"
    );
}

#[test]
fn the_record_flip_off_drops_the_recorders_and_a_new_bin_clears_them() {
    let mut app = local(chain().expect("the net builds"));
    step(&mut app);
    for _ in 0..20 {
        app.update();
    }
    assert!(shown(&app).recorder().is_some_and(|r| r.len() >= 3));

    record_settings(&mut app).on = false;
    app.update();
    assert!(shown(&app).recorder().is_none(), "off: dropped");
    assert!(shown(&app).record().is_none());
    assert!(
        app.world().resource::<Histories>().is_empty(),
        "and the logs with it"
    );

    record_settings(&mut app).on = true;
    app.update();
    let fresh = shown(&app).recorder().expect("on again: a fresh one");
    assert!(fresh.is_empty() && fresh.dropped() == 0);
    let fresh = log(&app);
    assert!(fresh.is_empty() && fresh.dropped() == 0);
    assert_eq!(fresh.base().count(B), 1, "on the model as it stands");
    // Started on the model as it stands: B holds the token.
    for _ in 0..7 {
        app.update();
    }
    let first = &record(&app).bins[0].delta;
    assert_eq!(first.places.get(&B).map(|b| b.count), Some(1), "{first:?}");

    for _ in 0..20 {
        app.update();
    }
    assert!(shown(&app).recorder().is_some_and(|r| r.len() >= 3));
    record_settings(&mut app).bin = Duration::from_millis(50);
    app.update();
    let cleared = shown(&app).recorder().expect("still recording");
    assert_eq!(cleared.bin_width(), Duration::from_millis(50));
    assert!(cleared.len() <= 1, "started afresh: {}", cleared.len());
    assert_eq!(
        cleared.capacity(),
        Some(12_000),
        "ten minutes of 50 ms bins"
    );
}

#[test]
fn save_writes_the_canvas_record_under_the_directory_named_by_the_net_and_its_start() {
    let directory = std::env::temp_dir().join(format!(
        "petritype-bevy-record-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let mut app = local(chain().expect("the net builds"));
    record_settings(&mut app).directory = directory.join("records");
    step(&mut app);
    // Over half a second: five bins and more.
    for _ in 0..40 {
        app.update();
    }
    app.world_mut().write_message(SaveRecord);
    app.update();
    let path = app
        .world()
        .resource::<LastSave>()
        .outcome()
        .cloned()
        .expect("a save was made")
        .expect("and it wrote a file");
    let kept = record(&app);
    assert_eq!(path, directory.join("records").join(kept.file_name("net")));
    let name = path.file_name().and_then(|n| n.to_str()).expect("a name");
    assert!(
        name.starts_with("net-") && name.ends_with(".record.json") && !name.contains("undated"),
        "{name}"
    );
    let file = std::fs::File::open(&path).expect("the file is there");
    let back = Record::read_json(file).expect("it reads back");
    assert_eq!(back, kept, "the same record");
    assert!(back.len() >= 5);

    // The event log beside it, under the same stem.
    let events = app
        .world()
        .resource::<LastSave>()
        .events()
        .map(std::path::Path::to_path_buf)
        .expect("the log was written too");
    let stem = name.strip_suffix(".record.json").expect("a record's name");
    assert_eq!(events, path.with_file_name(format!("{stem}.events.json")));
    let file = std::fs::File::open(&events).expect("the log's file is there");
    let back = EventLog::read_json(file).expect("it reads back");
    assert_eq!(&back, log(&app), "the same log");
    assert!(back.len() >= 2, "the step's launch and distribute");
    std::fs::remove_dir_all(&directory).expect("cleaned up");
}

// ----- the event log ---------------------------------------------------------------

fn log(app: &App) -> &EventLog {
    let name = app
        .world()
        .resource::<Activities>()
        .canvas_name()
        .expect("a net on the canvas");
    app.world()
        .resource::<Histories>()
        .log(name.as_deref())
        .expect("logging by default")
}

/// The next position on the session's sequence: one past every event
/// logged and every correction so far, the positions starting at 1.
fn applied(app: &App) -> u64 {
    app.world().resource::<Histories>().next_position()
}

fn history(app: &mut App) -> Mut<'_, History> {
    app.world_mut().resource_mut::<History>()
}

#[test]
fn a_repeat_step_logs_an_entry_per_event_each_inside_the_range_of_its_frames_bin() {
    let mut app = local(chain().expect("the net builds"));
    *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatStep;
    for _ in 0..40 {
        app.update();
        if fired(&app) >= 2 {
            break;
        }
    }
    assert_eq!(fired(&app), 2, "Move and Pass");
    // Past the end of the bin the last event landed in.
    for _ in 0..8 {
        app.update();
    }
    let log = log(&app);
    let kept = record(&app);
    // One entry per event, at the positions the bins mark, none skipped:
    // no correction, since the counts the view holds are the model's.
    assert_eq!(log.dropped(), 0);
    assert_eq!(log.len() as u64 + 1, applied(&app));
    assert_eq!(
        log.iter().map(|logged| logged.seq).collect::<Vec<_>>(),
        (1..=log.len() as u64).collect::<Vec<_>>()
    );
    let mut kinds = Vec::new();
    for logged in log.iter() {
        let holding: Vec<&Delta> = kept
            .bins
            .iter()
            .filter(|bin| {
                bin.log
                    .is_some_and(|(first, last)| first <= logged.seq && logged.seq <= last)
            })
            .map(|bin| &bin.delta)
            .collect();
        assert_eq!(holding.len(), 1, "one bin names {logged:?}");
        // The bin of the frame that took it counts it.
        let delta = holding[0];
        match &logged.entry {
            Entry::Launched { transition, .. } | Entry::Fired { transition, .. } => {
                kinds.push("fire");
                assert!(
                    delta
                        .transitions
                        .get(transition)
                        .is_some_and(|t| t.fires >= 1),
                    "{logged:?} in {delta:?}"
                );
            }
            Entry::Distributed { transition, .. } => {
                kinds.push("distribute");
                assert!(
                    delta
                        .transitions
                        .get(transition)
                        .is_some_and(|t| t.distributes >= 1),
                    "{logged:?} in {delta:?}"
                );
            }
            other => kinds.push(if matches!(other, Entry::Mutated { .. }) {
                "mutate"
            } else {
                "other"
            }),
        }
    }
    assert_eq!(
        kinds.iter().filter(|k| **k == "fire").count(),
        2,
        "{kinds:?}"
    );
    // The log began on A's token, and its entries bring it to C.
    assert_eq!(log.base().count(A), 1);
    let mut standing = log.base().clone();
    for logged in log.iter() {
        standing.advance(&logged.entry);
    }
    assert_eq!(standing, shown(&app).activity().standing_state());
    assert_eq!(standing.count(C), 1);
}

/// `A -> Move -> B`, both serializable, seeded into `A`: a net whose
/// marking can be replaced, which the model hears of only from the view.
fn serial() -> Net {
    let mut b = NetBuilder::new();
    let a = b.place::<u32>("A");
    let b_place = b.place::<u32>("B");
    b.serializable(a);
    b.serializable(b_place);
    b.seed(a, [1]);
    b.transition("Move", (TakeEdge(a),), (b_place,), |n: u32| (n,));
    b.build().expect("the net builds")
}

#[test]
fn a_count_from_the_view_is_logged_only_when_it_changes_the_model() {
    let mut app = local(serial());
    app.update();
    let before = log(&app).len();
    let applied = applied(&app);
    // A resync that moves the token and adds one: the counts change with no
    // event the model acts on.
    let mut marking = Marking::new();
    marking.insert("A", Vec::new());
    marking.insert("B", vec![json!(1), json!(2)]);
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .import_marking(&marking)
        .expect("it imports");
    app.update();
    let taken: Vec<(u64, Entry)> = log(&app)
        .iter()
        .skip(before)
        .map(|logged| (logged.seq, logged.entry.clone()))
        .collect();
    // The resync's own event takes a position and logs nothing; each count
    // that changed takes the next.
    assert_eq!(
        taken,
        [
            (applied + 1, Entry::Count { place: A, count: 0 }),
            (applied + 2, Entry::Count { place: B, count: 2 }),
        ]
    );
    assert_eq!(shown(&app).activity().place(B).map(|p| p.count), Some(2));
    // The same marking again: every count stands, and nothing is logged.
    let after = log(&app).len();
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .import_marking(&marking)
        .expect("it imports");
    app.update();
    assert_eq!(log(&app).len(), after, "a resync that changes nothing");
}

/// `Lamp -> Change -> Lamp`: one token that fires for ever.
fn blinker() -> Net {
    let mut b = NetBuilder::new();
    let lamp = b.place::<u32>("Lamp");
    b.seed(lamp, [0]);
    b.transition("Change", (TakeEdge(lamp),), (lamp,), |n: u32| (n + 1,));
    b.build().expect("the net builds")
}

#[test]
fn the_log_drops_past_its_events_and_the_history_position_holds_to_the_oldest_kept() {
    let mut app = local(blinker());
    record_settings(&mut app).events = 4;
    app.update();
    *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatStep;
    for _ in 0..200 {
        app.update();
        if log(&app).dropped() >= 2 {
            break;
        }
    }
    assert_eq!(log(&app).capacity(), Some(4));
    assert_eq!(log(&app).len(), 4, "the ring is full");
    assert!(log(&app).dropped() >= 2, "and drops");

    history(&mut app).toggle();
    app.update();
    assert_eq!(
        app.world().resource::<History>().mode(),
        HistoryMode::Events,
        "on by event"
    );
    app.update();
    let (first, last) = app
        .world()
        .resource::<History>()
        .range()
        .expect("entries to show");
    assert_eq!(
        (first, last),
        (log(&app).first(), log(&app).first() + 3),
        "the range is the log's"
    );
    // At the newest, the position holds still while the entries after it
    // come and it is kept.
    history(&mut app).seek(last);
    for _ in 0..200 {
        app.update();
        let log = log(&app);
        if log.first() + log.len() as u64 > last + 1 {
            break;
        }
    }
    assert!(log(&app).first() <= last, "still kept");
    assert_eq!(app.world().resource::<History>().position(), Some(last));
    // Once the ring drops past it, it is at the oldest kept.
    for _ in 0..200 {
        app.update();
        if log(&app).first() > last + 2 {
            break;
        }
    }
    let oldest = log(&app).first();
    assert!(oldest > last + 2);
    assert_eq!(app.world().resource::<History>().position(), Some(oldest));
    // A new count of events starts a fresh log, and the history at its
    // newest.
    record_settings(&mut app).events = 6;
    app.update();
    assert_eq!(log(&app).capacity(), Some(6));
    assert!(log(&app).len() <= 2, "afresh: {}", log(&app).len());
}

/// What the history stands at: on, with nothing to show, its position, its
/// range, and playing.
fn standing_of(app: &App) -> (bool, bool, Option<u64>, Option<(u64, u64)>, bool) {
    let history = app.world().resource::<History>();
    (
        history.is_on(),
        history.has_nothing_to_show(),
        history.position(),
        history.range(),
        history.is_playing(),
    )
}

#[test]
fn a_history_turned_on_with_nothing_recorded_names_no_position_moves_for_nothing_and_the_first_bin_or_entry_puts_it_at_the_newest()
 {
    for mode in [HistoryMode::Bins, HistoryMode::Events] {
        let mut app = local(chain().expect("the net builds"));
        // A bin of a second: no bin closes for some sixty frames; and no
        // step yet, so the log holds no entry.
        record_settings(&mut app).bin = Duration::from_secs(1);
        app.update();
        if mode == HistoryMode::Bins {
            history(&mut app).toggle_mode();
        }
        assert_eq!(app.world().resource::<History>().mode(), mode);
        history(&mut app).toggle();
        app.update();
        let nothing = (true, true, None, None, false);
        assert_eq!(standing_of(&app), nothing, "{mode:?}");
        let says = match mode {
            HistoryMode::Bins => "no bin recorded yet",
            HistoryMode::Events => "no event recorded yet",
        };
        assert_eq!(app.world().resource::<History>().time_text(), says);

        // Each move does nothing, at once and frames later: the steps, the
        // jump to the oldest, play and a seek anywhere.
        {
            let mut history = history(&mut app);
            history.step_back();
            history.step_forward();
            history.jump_oldest();
            history.toggle_play();
            history.seek(0);
            history.seek(23);
        }
        assert_eq!(standing_of(&app), nothing, "{mode:?}, at once");
        for _ in 0..10 {
            app.update();
        }
        assert_eq!(standing_of(&app), nothing, "{mode:?}, frames later");
        assert_eq!(app.world().resource::<History>().time_text(), says);

        // The first bin or entry kept: at the newest, as when turned on.
        if mode == HistoryMode::Events {
            app.world_mut().resource_mut::<Stepper>().request_step();
        }
        let mut frames = 0;
        while app.world().resource::<History>().range().is_none() {
            app.update();
            frames += 1;
            assert!(frames < 100, "{mode:?}: something is kept");
        }
        let (on, empty, position, range, playing) = standing_of(&app);
        let (_, last) = range.expect("a range");
        assert_eq!(
            (on, empty, position, playing),
            (true, false, Some(last), false),
            "{mode:?}"
        );
        let unit = match mode {
            HistoryMode::Bins => "bin",
            HistoryMode::Events => "net event",
        };
        let text = app.world().resource::<History>().time_text();
        assert!(text.starts_with(&format!("{unit} {last}, ")), "{text}");
    }
}

#[test]
fn the_history_turns_on_at_the_newest_at_once_jumps_to_the_oldest_and_the_newest_turns_it_off() {
    let mut app = local(blinker());
    *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatStep;
    for _ in 0..60 {
        app.update();
    }
    *app.world_mut().resource_mut::<RunMode>() = RunMode::Idle;
    app.update();
    // Off, the jumps do nothing and the mode flips alone.
    history(&mut app).jump_oldest();
    history(&mut app).jump_newest();
    assert!(!app.world().resource::<History>().is_on());
    assert_eq!(
        app.world().resource::<History>().mode(),
        HistoryMode::Events,
        "by event at first"
    );
    history(&mut app).toggle_mode();
    assert_eq!(app.world().resource::<History>().mode(), HistoryMode::Bins);
    history(&mut app).toggle_mode();
    assert_eq!(
        app.world().resource::<History>().mode(),
        HistoryMode::Events
    );
    // By time for what follows.
    history(&mut app).toggle_mode();
    assert_eq!(app.world().resource::<History>().mode(), HistoryMode::Bins);
    assert!(!app.world().resource::<History>().is_on());

    // On at the newest, with the range there at once, before a frame runs.
    let (activities, histories, settings) = {
        let world = app.world_mut();
        (
            world.remove_resource::<Activities>().expect("activities"),
            world.remove_resource::<Histories>().expect("histories"),
            world.remove_resource::<RecordSettings>().expect("settings"),
        )
    };
    {
        let mut history = history(&mut app);
        history.turn_on_at_newest(&activities, &histories, &settings);
        assert!(history.is_on());
        let (first, last) = history.range().expect("bins at once");
        assert!(last > first + 2, "a few bins: {first} to {last}");
        assert_eq!(history.position(), Some(last), "at the newest");
        history.step_back();
        assert_eq!(history.position(), Some(last - 1), "a step acts at once");
        // On already, it does nothing.
        history.turn_on_at_newest(&activities, &histories, &settings);
        assert_eq!(history.position(), Some(last - 1));
        history.jump_oldest();
        assert_eq!(history.position(), Some(first), "the oldest kept");
        history.toggle_play();
        assert!(history.is_playing());
        // The newest is the live thumbnail: the history off, playing
        // stopped.
        history.jump_newest();
        assert!(!history.is_on() && !history.is_playing());
        assert_eq!(history.range(), None, "the players dropped");
    }
    app.insert_resource(activities);
    app.insert_resource(histories);
    app.insert_resource(settings);
    app.update();
    assert!(!app.world().resource::<History>().is_on());
}
