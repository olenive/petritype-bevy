//! A firing reserved, then launched on request (DESIGN §3.19), headless:
//! its token stays drawn in its place, held and ringed, until the launch
//! sends it in; a cancel leaves it free with no flash; a remote mirror
//! keeps the runner's counts and lists through a reservation, a launch, a
//! landing and a reset; and the runner's launch and cancel controls are
//! read and pressed, the conformance net `kiln`'s among them.

mod common;

use common::*;
use petritype::control::Value as LaunchValue;
use petritype::{Counts, ReadArc};
use petritype_bevy::{
    Executor, Flash, HeldMark, LayoutRes, NetEvents, NetRes, PressAnswer, PressStatus,
};

/// The Rust runner's example nets, the conformance net `kiln` among them
/// ([`nets::kiln_registry`]), included as the runner's own transcript
/// tests include them. It belongs to petritype-rs, so `cargo fmt` here
/// leaves it alone.
#[path = "../../petritype-rs/petritype-runner/examples/parcel_runner/nets.rs"]
#[allow(dead_code, unreachable_pub, unused_imports, clippy::all)]
#[rustfmt::skip]
mod nets;

const INBOX: PlaceId = PlaceId::new(0);
const RULES: PlaceId = PlaceId::new(1);
const DONE: PlaceId = PlaceId::new(2);
const APPROVE: TransitionId = TransitionId::new(0);
const CHECK: TransitionId = TransitionId::new(1);
const RECHECK: TransitionId = TransitionId::new(2);

/// The desk: `Approve` waits for its launch, two firings at most, taking
/// an order from `Inbox` and reading the rule in `Rules`; `Check` and
/// `Recheck` read the rule. Every transition function waits at `gate`.
fn desk(gate: &Gate) -> Net {
    let mut b = NetBuilder::new();
    let inbox = b.place::<u32>("Inbox");
    let rules = b.place::<u32>("Rules");
    let done = b.place::<u32>("Done");
    b.seed(inbox, [7, 8]);
    b.seed(rules, [1]);
    b.transition(
        "Approve",
        (
            TakeArc::new(inbox).named("order"),
            ReadArc::new(rules).named("rule"),
        ),
        (done.named("done").passing_on("order"),),
        {
            let approving = gate.clone();
            move |order: Lent<u32>, _: &u32| {
                approving.wait();
                (order.pass_on(),)
            }
        },
    )
    .auto_concurrency(2)
    .waits_for_launch();
    b.control(petritype::control::Control::launch("ok", "OK", APPROVE));
    for name in ["Check", "Recheck"] {
        let checking = gate.clone();
        b.transition(
            name,
            (ReadArc::new(rules).named("rule"),),
            (),
            move |_: &u32| checking.wait(),
        );
    }
    b.build().expect("the desk builds")
}

/// An app drawing `net` in process, a move taking a second, so that a
/// token on its way in is seen departing.
fn local(net: Net) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins(MirrorPlugin)
        .insert_resource(NetRes(net))
        .insert_resource(Executor::Blocking)
        .insert_resource(Pace {
            step_tween: Duration::from_secs(1),
            activate_tween: Duration::from_secs(1),
        });
    app.update();
    app
}

fn net(app: &mut App) -> Mut<'_, NetRes> {
    app.world_mut().resource_mut::<NetRes>()
}

/// The token entity of `token` on the canvas, with where it stands, its
/// mark and whether it is on its way in to a transition.
fn disc(app: &mut App, token: TokenId) -> Option<(Vec2, Option<HeldMark>, bool)> {
    let mut query = app.world_mut().query_filtered::<(
        &TokenView,
        &Transform,
        Option<&HeldMark>,
        Option<&Departing>,
    ), Without<InPane>>();
    query
        .iter(app.world())
        .find(|(view, ..)| view.id == token)
        .map(|(_, at, mark, departing)| {
            (
                at.translation.truncate(),
                mark.cloned(),
                departing.is_some(),
            )
        })
}

/// Whether a disc of `token` is on its way in to a transition.
fn departing(app: &mut App, token: TokenId) -> bool {
    let mut query = app
        .world_mut()
        .query_filtered::<&Departing, Without<InPane>>();
    query.iter(app.world()).any(|each| each.token == token)
}

/// Where the `k`th token of `place` stands.
fn slot(app: &App, place: PlaceId, k: usize) -> Vec2 {
    let layout = app.world().resource::<LayoutRes>();
    let at = layout.position_of_token(place, k).expect("a slot");
    Vec2::new(at.x, at.y)
}

/// The two tokens of the inbox and the rule, by id.
fn tokens(app: &mut App) -> (TokenId, TokenId, TokenId) {
    let inbox = read(app, |view| view.tokens(INBOX));
    let rule = read(app, |view| view.tokens(RULES))[0];
    (inbox[0], inbox[1], rule)
}

/// A reserved token stays drawn where it stood, its disc unmoved, ringed as
/// a reservation's, and the rule its firing reads is held and ringed too,
/// while the library has taken the token from its place; the transition is
/// drawn reserved. Its launch sends the token in, as a launched firing's
/// tokens go.
#[test]
fn a_reserved_token_stays_in_its_place_ringed_and_goes_in_at_its_launch() {
    let gate = Gate::default();
    let mut app = local(desk(&gate));
    let (first, second, rule) = tokens(&mut app);
    let reserved = net(&mut app)
        .0
        .fire(APPROVE)
        .expect("Approve reserves")
        .expect("named");
    assert!(reserved.is_reserved());
    update(&mut app);
    assert_eq!(read(&mut app, |view| view.count(INBOX)), 1, "taken");
    assert_eq!(
        read(&mut app, |view| view.drawn_tokens(INBOX)),
        [first, second],
        "drawn where it stood"
    );
    let held = HeldMark {
        reserved: true,
        holders: 1,
        transitions: vec![APPROVE],
    };
    let (at, mark, going) = disc(&mut app, first).expect("still drawn");
    assert_eq!(
        (at, mark, going),
        (slot(&app, INBOX, 0), Some(held.clone()), false)
    );
    let (_, mark, _) = disc(&mut app, second).expect("drawn");
    assert_eq!(mark, None, "a token free has no mark");
    let (_, mark, _) = disc(&mut app, rule).expect("drawn");
    assert_eq!(mark, Some(held), "read by the reservation");
    assert_eq!(
        transition_state(&mut app, APPROVE),
        TransitionState::Reserved
    );
    assert!(read(&mut app, |view| view.is_reserved(APPROVE)));

    net(&mut app)
        .0
        .launch(APPROVE, LaunchValue::None)
        .expect("Approve launches");
    app.update();
    // Its transition function waits at the gate: the token is on its way in
    // to Approve, not on to Done.
    assert!(departing(&mut app, first), "on its way in");
    assert_eq!(read(&mut app, |view| view.reserved_count()), 0);
    assert_eq!(read(&mut app, |view| view.drawn_tokens(INBOX)), [second]);
    gate.open();
}

/// A transition with a reservation is drawn reserved over its switch, and
/// running while a firing of it is in flight beside the reservation; its
/// box says it waits for its launch.
#[test]
fn a_reservation_is_drawn_below_a_firing_in_flight_and_above_the_switch() {
    let gate = Gate::default();
    let mut app = local(desk(&gate));
    assert!(read(&mut app, |view| view
        .transition(APPROVE)
        .expect("Approve")
        .waits_for_launch));
    net(&mut app).0.fire(APPROVE).expect("reserves");
    net(&mut app).0.switch_off(APPROVE).expect("switched off");
    update(&mut app);
    assert_eq!(
        transition_state(&mut app, APPROVE),
        TransitionState::Reserved
    );
    net(&mut app).0.switch_on(APPROVE).expect("switched on");
    net(&mut app).0.fire(APPROVE).expect("reserves a second");
    net(&mut app)
        .0
        .launch(APPROVE, LaunchValue::None)
        .expect("launches the oldest");
    update(&mut app);
    assert_eq!(read(&mut app, |view| view.reserved_count()), 1);
    assert_eq!(
        transition_state(&mut app, APPROVE),
        TransitionState::Running
    );
    gate.open();
    let started = std::time::Instant::now();
    while read(&mut app, |view| view.counts().landed) < 1 {
        assert!(started.elapsed() < Duration::from_secs(10), "it lands");
        app.update();
    }
    app.update();
    assert_eq!(
        transition_state(&mut app, APPROVE),
        TransitionState::Reserved
    );
}

/// A reservation a cancel ends leaves its token where it is drawn, free
/// and unmarked, and flashes no failure.
#[test]
fn a_reservation_a_cancel_ends_leaves_its_token_free_with_no_flash() {
    let mut app = local(desk(&Gate::opened()));
    let (first, _, rule) = tokens(&mut app);
    net(&mut app).0.fire(APPROVE).expect("reserves");
    update(&mut app);
    let cancelled = net(&mut app).0.cancel_in_flight();
    assert_eq!(cancelled.len(), 1);
    for _ in 0..3 {
        update(&mut app);
    }
    let (at, mark, going) = disc(&mut app, first).expect("still drawn");
    assert_eq!((at, mark, going), (slot(&app, INBOX, 0), None, false));
    assert!(!departing(&mut app, first));
    assert_eq!(disc(&mut app, rule).expect("drawn").1, None, "free");
    assert_eq!(read(&mut app, |view| view.count(INBOX)), 2, "back");
    let mut flashes = app.world_mut().query::<(&TransitionView, &Flash)>();
    assert_eq!(flashes.iter(app.world()).count(), 0, "no failure flash");
    assert_ne!(
        transition_state(&mut app, APPROVE),
        TransitionState::Reserved
    );
    assert_ne!(transition_state(&mut app, APPROVE), TransitionState::Failed);
}

/// A token read by two firings in flight is ringed as running, counts its
/// two holders and names both transitions; once they land it is free.
#[test]
fn a_token_two_running_firings_read_is_ringed_as_running_and_counts_them() {
    let gate = Gate::default();
    let mut app = local(desk(&gate));
    let (_, _, rule) = tokens(&mut app);
    for transition in [CHECK, RECHECK] {
        net(&mut app).0.fire(transition).expect("launches");
    }
    update(&mut app);
    let (_, mark, _) = disc(&mut app, rule).expect("drawn");
    assert_eq!(
        mark,
        Some(HeldMark {
            reserved: false,
            holders: 2,
            transitions: vec![CHECK, RECHECK],
        })
    );
    gate.open();
    let started = std::time::Instant::now();
    while read(&mut app, |view| view.counts().landed) < 2 {
        assert!(started.elapsed() < Duration::from_secs(10), "both land");
        app.update();
    }
    app.update();
    assert_eq!(disc(&mut app, rule).expect("drawn").1, None);
}

// ----- on the Rust runner ----------------------------------------------------

/// [`desk`] as the runner loads it, its readers' transition functions free.
fn desk_entry() -> NetEntry {
    NetEntry::new("desk", |_: &Params| Ok(desk(&Gate::opened())))
}

/// An app live on the desk on the Rust runner, and a hold of the runner.
fn live_desk() -> (App, SharedOwner) {
    let owner = SharedOwner(Arc::new(Mutex::new(OwnerTransport::carrying(vec![
        desk_entry(),
    ]))));
    let mut app = headless(RemoteNet::connect(owner.clone(), Some("desk"), json!({})));
    for _ in 0..4 {
        update(&mut app);
    }
    assert_eq!(phase(&app), Phase::Live);
    (app, owner)
}

fn ask(app: &mut App, method: &str, params: Value) {
    app.world_mut()
        .resource_mut::<RemoteNet>()
        .request(method, params)
        .expect("sent");
    for _ in 0..3 {
        update(app);
    }
}

fn counts_of(told: &Value) -> Counts {
    let count = |key: &str| told[key].as_u64().expect("a count");
    Counts {
        reserved: count("reserved"),
        launched: count("launched"),
        landed: count("landed"),
        failed: count("failed"),
    }
}

/// The mirror's counts and lists against the runner's state now: the net's
/// four counts and each transition's, each transition's reservations by
/// firing and its firings in flight.
#[track_caller]
fn assert_agrees(app: &mut App, owner: &SharedOwner, when: &str) {
    let state = owner.0.lock().expect("not poisoned").state_now();
    assert_eq!(
        read(app, |view| view.counts()),
        counts_of(&state["progress"]["counts"]),
        "the net's counts {when}"
    );
    let transitions = read(app, |view| view.transitions());
    let reserved = read(app, |view| view.firings_reserved());
    let mut in_flight = 0;
    for summary in transitions {
        let told = &state["transitions"][&summary.name];
        let counts = read_counts(app, summary.id);
        assert_eq!(
            counts,
            counts_of(&told["counts"]),
            "{} {when}",
            summary.name
        );
        let listed: Vec<u64> = told["reserved"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|each| each["firing"].as_u64().expect("an id"))
            .collect();
        let mirrored: Vec<u64> = reserved
            .iter()
            .filter(|(_, t, _)| *t == summary.id)
            .map(|(firing, ..)| firing.get())
            .collect();
        assert_eq!(mirrored, listed, "{} reserved {when}", summary.name);
        in_flight += told["in_flight"].as_array().expect("a list").len();
    }
    assert_eq!(
        read(app, |view| view.in_flight_count()),
        in_flight,
        "in flight {when}"
    );
}

fn read_counts(app: &mut App, transition: TransitionId) -> Counts {
    app.world_mut()
        .run_system_once(move |net: NetReader| net.view().transition_counts(transition))
        .expect("the reader runs")
}

/// On the runner, a reserved token is drawn in its place, held and ringed,
/// the transition reserved; the launch sends it in; and the mirror's counts
/// and lists equal the runner's state after the reservation, the launch
/// and its landing, and a reset that ends a reservation.
#[test]
fn on_the_runner_the_mirror_keeps_the_states_counts_and_lists_through_a_reservation() {
    let (mut app, owner) = live_desk();
    let (first, second, rule) = tokens(&mut app);
    assert!(read(&mut app, |view| view
        .transition(APPROVE)
        .expect("Approve")
        .waits_for_launch));
    ask(&mut app, "fire", json!({"transition": "Approve"}));
    assert_agrees(&mut app, &owner, "after the reservation");
    assert_eq!(read(&mut app, |view| view.reserved_count()), 1);
    assert_eq!(read(&mut app, |view| view.count(INBOX)), 1, "taken");
    assert_eq!(
        read(&mut app, |view| view.drawn_tokens(INBOX)),
        [first, second],
        "drawn where it stood"
    );
    let held = HeldMark {
        reserved: true,
        holders: 1,
        transitions: vec![APPROVE],
    };
    assert_eq!(disc(&mut app, first).expect("drawn").1, Some(held.clone()));
    assert_eq!(disc(&mut app, rule).expect("drawn").1, Some(held));
    assert_eq!(
        transition_state(&mut app, APPROVE),
        TransitionState::Reserved
    );

    ask(&mut app, "launch", json!({"transition": "Approve"}));
    assert_agrees(&mut app, &owner, "after the launch and its landing");
    assert_eq!(
        read(&mut app, |view| view.tokens(DONE)),
        [first],
        "passed on to Done"
    );
    assert_eq!(read(&mut app, |view| view.counts().landed), 1);

    ask(&mut app, "fire", json!({"transition": "Approve"}));
    assert_agrees(&mut app, &owner, "after a second reservation");
    ask(&mut app, "reset", json!({}));
    for _ in 0..3 {
        update(&mut app);
    }
    assert_agrees(&mut app, &owner, "after a reset that ended it");
    assert_eq!(read(&mut app, |view| view.reserved_count()), 0);
}

/// A reader that joins the runner's loaded net without loading it, as one
/// over HTTP does.
struct Joined(SharedOwner);

impl Transport for Joined {
    fn send(&mut self, line: &str) -> Result<(), TransportError> {
        self.0.send(line)
    }

    fn receive(&mut self) -> Result<Vec<String>, TransportError> {
        self.0.receive()
    }

    fn skips_handshake(&self) -> bool {
        true
    }
}

/// The runner's launch control is read as one, on its transition, and
/// its press over the wire launches the reservation.
#[test]
fn on_the_runner_a_launch_control_is_read_and_its_press_launches() {
    use petritype::control::{Action, Node};

    let (mut app, owner) = live_desk();
    let controls = read(&mut app, |view| view.controls());
    let ok = controls
        .iter()
        .find(|control| control.name == "ok")
        .expect("the control is read");
    assert_eq!(
        (ok.action, ok.node),
        (Some(Action::Launch), Some(Node::Transition(APPROVE)))
    );
    ask(&mut app, "fire", json!({"transition": "Approve"}));
    ask(&mut app, "press", json!({"control": "ok"}));
    assert_agrees(&mut app, &owner, "after the press");
    assert_eq!(read(&mut app, |view| view.counts().launched), 1);
    assert_eq!(read(&mut app, |view| view.reserved_count()), 0);
}

/// Presses `control` with `value` over the wire, as the legend does, and
/// returns the runner's answer.
#[track_caller]
fn press(app: &mut App, control: &'static str, value: LaunchValue) -> PressAnswer {
    let at_once = app
        .world_mut()
        .run_system_once(move |mut net: NetEvents| net.press(control, value.clone()))
        .expect("the press runs");
    assert_eq!(at_once, None, "a remote net answers later");
    for _ in 0..3 {
        update(app);
    }
    let mut answers = app
        .world_mut()
        .run_system_once(|mut net: NetEvents| net.press_answers())
        .expect("the reader runs");
    assert_eq!(answers.len(), 1, "one answer: {answers:?}");
    answers.remove(0)
}

/// On the runner, the conformance net `kiln`'s controls are read as it
/// declares them: `break_one` and `glaze_one` on `Shelf`, each with code of
/// its own and so no action, and `Load`'s switch, launch and cancel on
/// `Load`. On the empty shelf `glaze_one` gives no command and is answered
/// `nothing`, in the runner's words. With two pots
/// in `Greenware` and `Load` reserved and switched off by its switch,
/// `launch_load` is refused `not_enabled`, the reservation standing;
/// `cancel_load` cancels it, the pots back and the firing failed, and
/// pressed again with nothing reserved is refused `not_reserved`.
#[test]
fn on_the_runner_the_kilns_load_controls_are_read_and_its_cancel_control_cancels() {
    use petritype::control::{Action, Node};
    const GREENWARE: PlaceId = PlaceId::new(0);
    const SHELF: PlaceId = PlaceId::new(2);
    const LOAD: TransitionId = TransitionId::new(0);

    let owner = SharedOwner(Arc::new(Mutex::new(OwnerTransport::carrying(
        nets::kiln_registry(),
    ))));
    let mut app = headless(RemoteNet::connect(owner.clone(), Some("kiln"), json!({})));
    for _ in 0..4 {
        update(&mut app);
    }
    assert_eq!(phase(&app), Phase::Live);
    let controls = read(&mut app, |view| view.controls());
    let read_as: Vec<(&str, Option<Action>, Option<Node>)> = controls
        .iter()
        .map(|control| (control.name.as_str(), control.action, control.node))
        .collect();
    let load = Some(Node::Transition(LOAD));
    assert_eq!(
        read_as,
        [
            ("break_one", None, Some(Node::Place(SHELF))),
            ("glaze_one", None, Some(Node::Place(SHELF))),
            ("load_switch", Some(Action::Switch), load),
            ("launch_load", Some(Action::Launch), load),
            ("cancel_load", Some(Action::Cancel), load),
        ]
    );
    let answer = press(&mut app, "glaze_one", LaunchValue::None);
    assert_eq!(
        (answer.status, answer.reason.as_deref()),
        (PressStatus::Nothing, Some("glaze_one has nothing to do"))
    );

    for pot in ["g1", "g2"] {
        ask(
            &mut app,
            "inject",
            json!({"place": "Greenware", "token": {"id": pot}}),
        );
    }
    ask(&mut app, "fire", json!({"transition": "Load"}));
    assert_eq!(read(&mut app, |view| view.reserved_count()), 1);
    assert_eq!(read(&mut app, |view| view.count(GREENWARE)), 0, "taken");
    let answer = press(&mut app, "load_switch", LaunchValue::Bool(false));
    assert_eq!(answer.status, PressStatus::Pressed);
    assert!(!read(&mut app, |view| view.is_switched_on(LOAD)));

    let answer = press(&mut app, "launch_load", LaunchValue::None);
    assert_eq!(
        answer.status,
        PressStatus::Error("not_enabled".into()),
        "{:?}",
        answer.reason
    );
    assert_agrees(&mut app, &owner, "after a launch refused");
    assert_eq!(read(&mut app, |view| view.reserved_count()), 1, "it stands");

    let answer = press(&mut app, "cancel_load", LaunchValue::None);
    assert_eq!((answer.status, answer.reason), (PressStatus::Pressed, None));
    assert_agrees(&mut app, &owner, "after the cancel");
    assert_eq!(read(&mut app, |view| view.reserved_count()), 0);
    assert_eq!(read(&mut app, |view| view.counts().failed), 1);
    assert_eq!(read(&mut app, |view| view.count(GREENWARE)), 2, "back");

    let answer = press(&mut app, "cancel_load", LaunchValue::None);
    assert_eq!(answer.status, PressStatus::Error("not_reserved".into()));
}

/// A late reader has every reservation from the state: the token drawn in
/// its place, held, and the transition reserved.
#[test]
fn a_reader_that_joins_late_has_every_reservation_from_the_state() {
    let owner = SharedOwner(Arc::new(Mutex::new(OwnerTransport::carrying(vec![
        desk_entry(),
    ]))));
    let mut first = headless(RemoteNet::connect(owner.clone(), Some("desk"), json!({})));
    for _ in 0..4 {
        update(&mut first);
    }
    let (inbox, _, _) = tokens(&mut first);
    ask(&mut first, "fire", json!({"transition": "Approve"}));
    // A second reader of the same runner, joining now without a load: it
    // reads the state, with the reservation in it.
    let mut late = headless(RemoteNet::connect(Joined(owner.clone()), None, json!({})));
    for _ in 0..6 {
        update(&mut late);
    }
    assert_eq!(phase(&late), Phase::Live);
    assert_agrees(&mut late, &owner, "on joining");
    assert_eq!(read(&mut late, |view| view.drawn_tokens(INBOX))[0], inbox);
    assert_eq!(
        disc(&mut late, inbox)
            .expect("drawn")
            .1
            .map(|mark| mark.reserved),
        Some(true)
    );
    assert_eq!(
        transition_state(&mut late, APPROVE),
        TransitionState::Reserved
    );
}

/// On the runner, the conformance net `cellar`: `Inspect` reads the bottle
/// in the cellar's port `Rack`, reserved, then launched and landed. Each of
/// those lines moves the cellar's version too, a change of the port with
/// nothing taken from it (protocol §12.7): the view of the cellar follows
/// at the version given, and neither net is read again.
#[test]
fn on_the_runner_a_read_at_a_port_moves_the_subnet_at_each_moment_with_no_resync() {
    let owner = SharedOwner(Arc::new(Mutex::new(OwnerTransport::carrying(
        nets::cellar_registry(),
    ))));
    let mut app = headless(RemoteNet::connect(owner.clone(), Some("cellar"), json!({})));
    for _ in 0..4 {
        update(&mut app);
    }
    assert_eq!(phase(&app), Phase::Live);
    let cellar = read(&mut app, |view| {
        view.places()
            .into_iter()
            .find(|place| place.name == "Cellar")
            .map(|place| place.id)
    })
    .expect("the cellar's place");
    let view = app
        .world_mut()
        .resource_mut::<RemoteNet>()
        .open_subnet(None, cellar)
        .expect("the cellar opens");
    for _ in 0..3 {
        update(&mut app);
    }
    let version = |app: &App| {
        app.world()
            .resource::<RemoteNet>()
            .inner_net_view(view)
            .map(|net| net.version())
            .expect("the cellar is live")
    };
    let (read_at, before) = (epochs(&app, &[view]), version(&app));

    ask(&mut app, "fire", json!({"transition": "Inspect"}));
    assert_eq!(read(&mut app, |view| view.reserved_count()), 1);
    assert_eq!(version(&app), before + 1, "the reservation");
    ask(&mut app, "launch", json!({"transition": "Inspect"}));
    assert_eq!(read(&mut app, |view| view.counts().landed), 1);
    assert_eq!(version(&app), before + 3, "its launch and its landing");
    assert_eq!(epochs(&app, &[view]), read_at, "neither net read again");
    assert_agrees(&mut app, &owner, "after the landing");
}
