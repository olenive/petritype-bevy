//! A net inside a program that is already running: the program hosts it
//! with `petritype_runner::HostServer`, fires it from its own code, and the
//! view attaches over TCP with `RemoteNet::attach` and watches.
//!
//! The program here is the test itself: it holds the server, fires the net
//! between frames and serves the connection, as a game would on its tick.

mod common;

use std::time::Instant;

use common::*;
use petritype::{Firing, Launch, Lent, Nested, Outcome, Stepping};
use petritype_bevy::ViewMode;
use petritype_runner::HostServer;

/// How long any one wait may take before the test fails.
const PATIENCE: Duration = Duration::from_secs(30);
/// How long a wait sleeps between frames.
const NAP: Duration = Duration::from_millis(2);

// ----- the program's net ------------------------------------------------------

/// What a machine runs by: a net of its own.
struct Machine {
    rules: Net,
}

impl std::fmt::Debug for Machine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Machine")
    }
}

impl Nested for Machine {
    fn nets(&self) -> Vec<(&str, &Net)> {
        vec![("rules", &self.rules)]
    }

    fn nets_mut(&mut self) -> Vec<(&str, &mut Net)> {
        vec![("rules", &mut self.rules)]
    }
}

/// `Fuel -Burn-> Ash`, holding three units of fuel.
fn rules() -> Net {
    let mut b = NetBuilder::new();
    let fuel = b.place::<u32>("Fuel");
    let ash = b.place::<u32>("Ash");
    b.seed(fuel, [1, 2, 3]);
    b.transition(
        "Burn",
        (TakeArc::new(fuel).named("n"),),
        (ash.named("ash").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    );
    b.build().expect("the rules build")
}

/// `world`: `Ticks -Tick-> Done`, two ticks waiting, and `Machines` holding
/// one machine, which burns fuel by its own rules once the world has
/// nothing of its own to fire: the place steps outer first.
fn world() -> Net {
    let mut b = NetBuilder::new();
    let ticks = b.place::<u32>("Ticks");
    let done = b.place::<u32>("Done");
    let machines = b.place_nested::<Machine>("Machines");
    b.seed(ticks, [1, 2]);
    b.seed(machines, [Machine { rules: rules() }]);
    b.stepping(machines, Stepping::OuterFirst);
    b.transition(
        "Tick",
        (TakeArc::new(ticks).named("n"),),
        (done.named("done").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    );
    b.build().expect("the world builds")
}

// ----- the harness ------------------------------------------------------------

/// The program's side, listening on a free loopback port.
fn program() -> HostServer {
    HostServer::bind("127.0.0.1:0", "world", world()).expect("a free port")
}

/// A read-only view attached to `server`.
fn attached(server: &HostServer) -> App {
    let remote = RemoteNet::attach(server.local_addr()).expect("the program is listening");
    let mut app = headless(remote);
    app.insert_resource(ViewMode::ReadOnly);
    app
}

/// Runs frames, serving the program's connection between them, until
/// `done`.
#[track_caller]
fn wait_for(app: &mut App, server: &mut HostServer, what: &str, done: impl Fn(&mut App) -> bool) {
    let started = Instant::now();
    loop {
        server.serve();
        update(app);
        if done(app) {
            return;
        }
        let closed = matches!(phase(app), Phase::Closed(_));
        assert!(
            !closed && started.elapsed() < PATIENCE,
            "{} waiting for {what}: phase {:?}",
            if closed { "closed" } else { "timed out" },
            phase(app),
        );
        std::thread::sleep(NAP);
    }
}

/// Whether a firing was made and landed, the call having waited for it.
fn landed(fired: Option<Firing>) -> bool {
    fired.is_some_and(|firing| firing.outcome().is_some_and(Outcome::landed))
}

fn place_named(app: &mut App, name: &'static str) -> PlaceId {
    app.world_mut()
        .run_system_once(move |net: NetReader| {
            net.view()
                .places()
                .into_iter()
                .find(|place| place.name == name)
                .map(|place| place.id)
        })
        .expect("the reader runs")
        .unwrap_or_else(|| panic!("no place named {name}"))
}

fn count_in(app: &mut App, place: PlaceId) -> usize {
    app.world_mut()
        .run_system_once(move |net: NetReader| net.view().count(place))
        .expect("the reader runs")
}

// ----- the tests --------------------------------------------------------------

#[test]
fn attaching_shows_the_net_as_the_program_holds_it() {
    let mut server = program();
    let mut app = attached(&server);
    wait_for(&mut app, &mut server, "the view to go live", |app| {
        phase(app) == Phase::Live
    });
    assert_eq!(remote(&app).net_name(), Some("world"));
    assert_eq!(remote(&app).runtime(), Some("rust"));
    assert!(remote(&app).running(), "the program fires it");
    assert!(!remote(&app).can_project(), "a host takes no set_filter");

    let (ticks, done) = (
        place_named(&mut app, "Ticks"),
        place_named(&mut app, "Done"),
    );
    assert_eq!(
        (count_in(&mut app, ticks), count_in(&mut app, done)),
        (2, 0)
    );
    assert_mirror_exact(&mut app);
    assert_eq!(server.viewers(), 1);
}

#[test]
fn the_view_follows_what_the_program_fires() {
    let mut server = program();
    let mut app = attached(&server);
    wait_for(&mut app, &mut server, "the view to go live", |app| {
        phase(app) == Phase::Live
    });
    let (ticks, done) = (
        place_named(&mut app, "Ticks"),
        place_named(&mut app, "Done"),
    );

    let fired = server.change(|net| net.fire_with(None, Launch::WAIT));
    assert!(
        landed(fired.expect("it launches")),
        "the transition function does not fail"
    );
    wait_for(&mut app, &mut server, "the first tick", move |app| {
        count_in(app, done) == 1
    });
    assert_eq!(count_in(&mut app, ticks), 1);
    // Its launch and its landing, each a version.
    assert_eq!(remote(&app).marking_stamp(), 2);
    assert_eq!(phase(&app), Phase::Live, "no gap, so no resync");
}

#[test]
fn a_view_attached_late_reads_the_state_as_it_is() {
    let mut server = program();
    for _ in 0..2 {
        let fired = server.change(|net| net.fire_with(None, Launch::WAIT));
        assert!(
            landed(fired.expect("it launches")),
            "the transition function does not fail"
        );
    }
    let mut app = attached(&server);
    wait_for(&mut app, &mut server, "the view to go live", |app| {
        phase(app) == Phase::Live
    });
    let done = place_named(&mut app, "Done");
    assert_eq!(count_in(&mut app, done), 2);
    assert_eq!(remote(&app).marking_stamp(), 4, "two versions a firing");
}

#[test]
fn the_view_descends_into_a_net_a_token_holds_and_follows_it() {
    let mut server = program();
    let mut app = attached(&server);
    wait_for(&mut app, &mut server, "the view to go live", |app| {
        phase(app) == Phase::Live
    });
    let machines = place_named(&mut app, "Machines");
    let machine = tokens_in(&mut app, machines)[0];
    assert!(
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .descend(machines, machine),
        "a host addresses inner nets"
    );
    wait_for(&mut app, &mut server, "the machine's rules", |app| {
        phase(app) == Phase::Live && remote(app).net_name() == Some("rules")
    });
    let (fuel, ash) = (place_named(&mut app, "Fuel"), place_named(&mut app, "Ash"));
    assert_eq!((count_in(&mut app, fuel), count_in(&mut app, ash)), (3, 0));

    // The world's own ticks first, then one firing inside the machine.
    for _ in 0..3 {
        let step = server.change(|net| net.fire_with(None, Launch::WAIT));
        assert!(
            landed(step.expect("it launches")),
            "the transition function does not fail"
        );
    }
    wait_for(&mut app, &mut server, "the first burn", move |app| {
        count_in(app, ash) == 1
    });
    assert_eq!(count_in(&mut app, fuel), 2);
    assert_mirror_exact(&mut app);

    assert!(app.world_mut().resource_mut::<RemoteNet>().ascend());
    wait_for(&mut app, &mut server, "the world again", |app| {
        phase(app) == Phase::Live && remote(app).net_name() == Some("world")
    });
    let done = place_named(&mut app, "Done");
    assert_eq!(count_in(&mut app, done), 2);
}

/// The firings the view has been told of: the world's own and each open
/// level's own.
fn told(app: &mut App, views: [petritype_bevy::InnerViewId; 2]) -> u64 {
    let world = app
        .world_mut()
        .run_system_once(|net: NetReader| net.view().counts().landed)
        .expect("the reader runs");
    let remote = remote(app);
    world
        + views
            .iter()
            .map(|&view| remote.inner_fired(view).expect("a view").0)
            .sum::<u64>()
}

/// A program whose net has subnet places, the conformance net `levels`,
/// fired from its own code by deep steps: the attached view draws each
/// level as a box whose ports the world's arrows end at, follows the heroes
/// through both with a view of each level open, and after every firing the
/// heroes are where the stated run says, the two views of each port agree,
/// and nothing is read whole again.
#[test]
fn the_view_follows_a_hosted_net_through_its_subnet_places() {
    use petritype_bevy::PlaceKind;
    let (net, w) = levels();
    let mut server = HostServer::bind("127.0.0.1:0", "levels", net).expect("a free port");
    let mut app = attached(&server);
    wait_for(&mut app, &mut server, "the view to go live", |app| {
        phase(app) == Phase::Live
    });
    assert_eq!(place_named(&mut app, "Level 1"), w.level_1);
    let kinds: Vec<PlaceKind> = app
        .world_mut()
        .run_system_once(|net: NetReader| {
            net.view()
                .places()
                .into_iter()
                .map(|place| place.kind)
                .collect::<Vec<_>>()
        })
        .expect("the reader runs");
    assert_eq!(
        kinds,
        [
            PlaceKind::Ordinary,
            PlaceKind::Subnet,
            PlaceKind::Port(w.level_1),
            PlaceKind::Port(w.level_1),
            PlaceKind::Subnet,
            PlaceKind::Port(w.level_2),
            PlaceKind::Port(w.level_2),
            PlaceKind::Ordinary,
        ]
    );
    let views = [w.level_1, w.level_2].map(|level| {
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .open_subnet(None, level)
            .expect("a host addresses a subnet by its nested id")
    });
    wait_for(&mut app, &mut server, "both levels' views", move |app| {
        views
            .iter()
            .all(|&view| remote(app).inner_status(view) == Some(petritype_bevy::InnerStatus::Live))
    });
    assert_eq!(whereabouts(&mut app, views), levels_seeded());
    let before = epochs(&app, &views);
    // The stated run, 27 firings: each changes the world or a level, and
    // the net it changes tells it, a port's change told once for both views.
    for (fired, (firing, expected)) in (1..).zip(levels_story()) {
        let step = server.change(|net| net.fire_with(None, Launch::WAIT));
        assert!(
            landed(step.expect("it launches")),
            "no transition function fails: {firing}, firing {fired}"
        );
        wait_for(&mut app, &mut server, "the firing", move |app| {
            told(app, views) == fired
        });
        assert_eq!(
            whereabouts(&mut app, views),
            expected,
            "after {firing}, firing {fired}"
        );
        assert_eq!(assert_ports_agree(&mut app), 2, "after firing {fired}");
        assert_eq!(epochs(&app, &views), before, "nothing read whole again");
    }
    assert!(
        server
            .change(|net| net.fire_with(None, Launch::WAIT))
            .expect("nothing refused")
            .is_none(),
        "at rest"
    );
    assert_eq!(whereabouts(&mut app, views), levels_done());
    assert_eq!(count_in(&mut app, w.outside), 3, "every hero outside");
    let inside = app
        .world_mut()
        .run_system_once(move |net: NetReader| net.view().subnet(w.level_1).map(|net| net.count))
        .expect("the reader runs");
    assert_eq!(inside, Some(0));
}

#[test]
fn the_program_going_away_closes_the_view() {
    let mut server = program();
    let mut app = attached(&server);
    wait_for(&mut app, &mut server, "the view to go live", |app| {
        phase(app) == Phase::Live
    });
    drop(server);
    let started = Instant::now();
    while !matches!(phase(&app), Phase::Closed(_)) {
        assert!(started.elapsed() < PATIENCE, "the view never closed");
        update(&mut app);
        std::thread::sleep(NAP);
    }
}

#[test]
fn a_host_of_another_protocol_version_is_refused() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    // A program whose host speaks version 1: it answers the first request,
    // `get_state`, with a state that says so.
    let listener = TcpListener::bind("127.0.0.1:0").expect("a free port");
    let address = listener.local_addr().expect("an address");
    let host = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("the view attaches");
        let mut reader = BufReader::new(stream.try_clone().expect("a second handle"));
        let mut line = String::new();
        reader.read_line(&mut line).expect("a request");
        let request: Value = serde_json::from_str(&line).expect("JSON");
        assert_eq!(request["method"], json!("get_state"));
        let state = json!({"protocol_version": 2, "runtime": "rust", "net": "world",
                           "generation": 1, "marking_stamp": 0, "running": false, "running_stamp": 0,
                           "topology": {"places": [], "transitions": [], "arcs": [],
                                        "tie_break": "first_declared"},
                           "transitions": {}, "marking": {"places": {}},
                           "progress": {"counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0},
                                        "last_landed": null, "last_progress_at": null},
                           "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"}});
        writeln!(stream, "{}", json!({"id": request["id"], "result": state}))
            .expect("the answer is written");
        // Held open until the view lets go.
        let _ = reader.read_line(&mut line);
    });
    let remote = RemoteNet::attach(address).expect("the program is listening");
    let mut app = headless(remote);
    app.insert_resource(ViewMode::ReadOnly);
    let started = Instant::now();
    while !matches!(phase(&app), Phase::Closed(_)) {
        assert!(
            started.elapsed() < PATIENCE,
            "never closed: {:?}",
            phase(&app)
        );
        update(&mut app);
        std::thread::sleep(NAP);
    }
    assert_eq!(
        phase(&app),
        Phase::Closed(
            "the runtime speaks protocol version 2, and this viewer needs version 4".into()
        )
    );
    drop(app);
    host.join().expect("the host ends");
}

#[test]
fn attaching_where_nothing_listens_fails_at_once() {
    let address = program().local_addr();
    // The program above is gone by now, and its port with it: a dropped
    // `HostServer` has closed its port when the drop returns (petritype-rs,
    // since 2026-11-29).
    assert!(RemoteNet::attach(address).is_err());
}
