//! A net inside a program that is already running: the program hosts it
//! with `petritype_runner::HostServer`, fires it from its own code, and the
//! view attaches over TCP with `RemoteNet::attach` and watches.
//!
//! The program here is the test itself: it holds the server, fires the net
//! between frames and serves the connection, as a game would on its tick.

mod common;

use std::time::Instant;

use common::*;
use petritype::{Nested, Stepping};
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
    b.transition("Burn", (TakeEdge(fuel),), (ash,), |n: u32| (n,));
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
    b.transition("Tick", (TakeEdge(ticks),), (done,), |n: u32| (n,));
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

    let fired = server.change(|net| net.step());
    assert!(fired.expect("the body does not fail").is_some());
    wait_for(&mut app, &mut server, "the first tick", move |app| {
        count_in(app, done) == 1
    });
    assert_eq!(count_in(&mut app, ticks), 1);
    assert_eq!(remote(&app).marking_version(), 1);
    assert_eq!(phase(&app), Phase::Live, "no gap, so no resync");
}

#[test]
fn a_view_attached_late_reads_the_state_as_it_is() {
    let mut server = program();
    for _ in 0..2 {
        server
            .change(|net| net.step())
            .expect("the body does not fail");
    }
    let mut app = attached(&server);
    wait_for(&mut app, &mut server, "the view to go live", |app| {
        phase(app) == Phase::Live
    });
    let done = place_named(&mut app, "Done");
    assert_eq!(count_in(&mut app, done), 2);
    assert_eq!(remote(&app).marking_version(), 2);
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
        let step = server.change(|net| net.step_deep());
        assert!(step.expect("the body does not fail").is_some());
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

/// A level: `Lobby -Walk In-> Arena -Win-> Exit Hall`, the lobby and the
/// exit hall its ports.
fn level() -> Net {
    let mut b = NetBuilder::new();
    let lobby = b.place::<u32>("Lobby");
    let arena = b.place::<u32>("Arena");
    let exit = b.place::<u32>("Exit Hall");
    b.port(lobby);
    b.port(exit);
    b.transition("Walk In", (TakeEdge(lobby),), (arena,), |n: u32| (n,));
    b.transition("Win", (TakeEdge(arena),), (exit,), |n: u32| (n,));
    b.build().expect("a level builds")
}

/// A world whose `Level 1` is a subnet place (DESIGN §3.12): two heroes at
/// the `Door` enter its lobby, and leave its exit hall for `Outside`.
fn levels() -> Net {
    let mut b = NetBuilder::new();
    let door = b.place::<u32>("Door");
    let level_1 = b.subnet_place("Level 1", level());
    let outside = b.place::<u32>("Outside");
    let lobby = b.port_of::<u32>(level_1, "Lobby");
    let exit = b.port_of::<u32>(level_1, "Exit Hall");
    b.seed(door, [1, 2]);
    b.transition("Enter", (TakeEdge(door),), (lobby,), |n: u32| (n,));
    b.transition("Leave", (TakeEdge(exit),), (outside,), |n: u32| (n,));
    b.build().expect("the world builds")
}

/// A program whose net has a subnet place, fired from its own code by deep
/// steps: the attached view draws the level as a box whose ports the
/// world's arrows end at, follows the heroes through it with a view of the
/// level open, and the two views of each port agree after every firing,
/// nothing read whole again.
#[test]
fn the_view_follows_a_hosted_net_through_its_subnet_place() {
    use petritype_bevy::PlaceKind;
    let mut server = HostServer::bind("127.0.0.1:0", "levels", levels()).expect("a free port");
    let mut app = attached(&server);
    wait_for(&mut app, &mut server, "the view to go live", |app| {
        phase(app) == Phase::Live
    });
    let level = place_named(&mut app, "Level 1");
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
            PlaceKind::Port(level),
            PlaceKind::Port(level),
            PlaceKind::Ordinary,
        ]
    );
    let view = app
        .world_mut()
        .resource_mut::<RemoteNet>()
        .open_subnet(None, level)
        .expect("a host addresses a subnet by its nested id");
    wait_for(&mut app, &mut server, "the level's view", move |app| {
        remote(app).inner_status(view) == Some(petritype_bevy::InnerStatus::Live)
    });
    let before = epochs(&app, &[view]);
    let (lobby, exit, outside) = (PlaceId::new(2), PlaceId::new(3), PlaceId::new(4));
    // Enter, Walk In, Win and Leave for each hero: eight firings, each of
    // which changes the world or one of the level's ports, and so moves the
    // world's version, the level's own told with the world's beside its own.
    for fired in 1..=8 {
        let was = remote(&app).marking_version();
        let step = server.change(|net| net.step_deep());
        assert!(step.expect("no body fails").is_some(), "firing {fired}");
        wait_for(&mut app, &mut server, "the firing", move |app| {
            remote(app).marking_version() > was
        });
        assert_eq!(assert_ports_agree(&mut app), 1, "after firing {fired}");
        assert_eq!(epochs(&app, &[view]), before, "nothing read whole again");
    }
    assert!(
        server
            .change(|net| net.step_deep())
            .expect("no body fails")
            .is_none(),
        "at rest"
    );
    wait_for(&mut app, &mut server, "both heroes outside", move |app| {
        count_in(app, outside) == 2
    });
    assert_eq!(
        (count_in(&mut app, lobby), count_in(&mut app, exit)),
        (0, 0)
    );
    assert_eq!(assert_ports_agree(&mut app), 1);
    let inside = app
        .world_mut()
        .run_system_once(move |net: NetReader| net.view().subnet(level).map(|net| net.count))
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
        let state = json!({"protocol_version": 1, "runtime": "rust", "net": "world",
                           "generation": 1, "marking_version": 0, "running": false});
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
            "the runtime speaks protocol version 1, and this viewer needs version 2".into()
        )
    );
    drop(app);
    host.join().expect("the host ends");
}

#[test]
fn attaching_where_nothing_listens_fails_at_once() {
    // A port the system just gave out and took back. A dropped `HostServer`
    // would not do: its listener thread closes the port a moment after the
    // drop returns, and a connection made in between is let in.
    let address = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("a free port")
        .local_addr()
        .expect("its address");
    assert!(RemoteNet::attach(address).is_err());
}
