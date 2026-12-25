//! A remote net in a real child process: the conformance net under the
//! Rust runner's example binary and under the Python runner, spawned with
//! `RemoteNet::spawn` and driven from the controls in real time.
//!
//! Each test runs once per runner, sharing one body, and skips with a
//! message when its runner is not there. The Rust runner is found at
//! `PETRITYPE_RUNNER_BIN`, or at
//! `../petritype-rs/target/debug/examples/parcel_runner` when that has been
//! built; the Python runner only from `PETRITYPE_PYTHON_RUNNER`, a whole
//! command line, for example
//! `uv run --directory ../petritype python -m petritype.runner --module tests.protocol_nets.parcel_distribution`.
//! One test runs only under the Python runner, on the `slow-function` net:
//! its command line is `PETRITYPE_PYTHON_RUNNER` with the module after
//! `--module` swapped for `tests.protocol_nets.slow_function`. One runs only
//! under the Rust runner, on the conformance net `transit` its example
//! binary carries: a bus's count, and descending into its cabin and back;
//! four more there: a descent by double-click, the side panel showing the
//! cabin while the city steps, a peek into the bus, and a window on the
//! ferry while the canvas shows the bus; and one more, the city's history
//! kept through a trip inside the bus and going on from there.
//! Another runs only under the Rust runner too, on `wildlife`: the token
//! filter's `Mammal` tab, and a migration while it stands; a second one
//! projects the connection through that tab, through the same migration;
//! both skip with a message when the example binary predates the keys and
//! has no `wildlife`. One more looks for a token of a cabin that holds a
//! net, to descend a second level, and says there is none in `transit`.
//! Two more run under both runners on the conformance nets of the arcs
//! that accept an empty place (protocol §11): one loads `shop`, whose one
//! transition surveys a place that may be empty, and the other
//! `traffic-light`, whose `Go` drains the cars waiting and reads the light;
//! each drives its transcript's script through `inject` and Step. Under the
//! Python runner their command line is `PETRITYPE_PYTHON_RUNNER` with the
//! module swapped for `tests.protocol_nets.shop` or
//! `tests.protocol_nets.traffic_light`. Each skips with a message when its
//! runner predates its net: an example binary or a Python checkout with no
//! `traffic-light`, or one whose `shop` is not yet the priced shop.
//! Two more, under both runners, press the traffic light's controls
//! over the pipe (protocol §6.6): `change` and `car`, the marking and the
//! light's colour read through the view, and refusals answered with their
//! codes; each skips with a message under a runner whose traffic light
//! declares no controls.
//! One more runs under both runners on the conformance net of subnet
//! places, `levels` (protocol §11, §12.7): three heroes through both levels
//! and out, both levels' views open, the two views of each port agreeing
//! after every step. Under the Python runner its command line is
//! `PETRITYPE_PYTHON_RUNNER` with the module swapped for
//! `tests.protocol_nets.levels`; under the Rust runner the example binary
//! carries the net.
//! One more runs under both runners on the conformance net of groups,
//! `groups` (protocol §11, §5.1): the canvas starts with the net's two
//! groups closed, each a box where a net in process built by the Rust
//! runner's example nets has it, counts a step's letter in its box, and
//! opened frames them where the net in process does; the side panel does
//! the same with the box's own group. Under the Python runner its command
//! line is `PETRITYPE_PYTHON_RUNNER` with the module swapped for
//! `tests.protocol_nets.groups`. A second on the same net, under both
//! runners, steps the letter into the box and seals it there: `Packing`'s
//! box flashes for the firing inside the box it hides, and with every group
//! open the box's own outline flashes instead.
//! One more runs under both runners on the conformance net `harbour`
//! (protocol §11, §12.7), whose ship is scrapped: the ship and its hold
//! opened from the history after both are gone, and the history turned off
//! inside them taking the canvas up to the harbour. Another follows
//! transcript 14's second voyage (§12.6): a reservation in the hold goes
//! to sea with the ship, and `Scrap` cancels it. Under the Python runner
//! its command line is `PETRITYPE_PYTHON_RUNNER` with the module swapped for
//! `tests.protocol_nets.harbour`.
//! One more runs only under the Rust runner, on the conformance net
//! `couriers` (protocol §11, §13.5): its keyed arcs, which choose their
//! courier by the order or the call the same firing takes, read with their
//! filters as the net in process has them.
//! One more runs only under the Rust runner, on the conformance net
//! `roll-call` (protocol §11, §5.1): its three read arcs, which lend the
//! squads in `Barracks` to look at, read and drawn with their kinds as the
//! net in process has them, and a roll called over the pipe that names no
//! squad.
//! One more runs under both runners on the conformance net `trays`
//! (protocol §11, §5.1): its three arcs that take the unit and name the
//! port of its net each reaches, with what each transition function puts and
//! removes there, read and drawn with them as the net in process has them;
//! the unit's net, on the canvas and in the side panel,
//! with its two ports dotted; and an order handed over, shot inside the unit
//! and collected over the pipe.
//! One more runs under both runners on the conformance net `post-office`
//! (protocol §11, §5.1, §6.4): an encapsulated post and an exposed one, each
//! shown encapsulated or exposed on the canvas, in a peek and in the side panel
//! as the net in process has them; a host's `inject` by path landing at the
//! encapsulated post's port, refused at its other place and landing there in
//! the exposed post; and a forgery that fails. Under the Python runner its
//! command line is `PETRITYPE_PYTHON_RUNNER` with the module swapped for
//! `tests.protocol_nets.post_office`.
//! One more runs under both runners on the conformance net `ballroom`
//! (protocol §11, §5.1): `Dance`'s two keyed arcs on one place become two
//! arrows in their order, and each dancer a dance takes flies along the
//! arrow of the arc that took them. Under the Python runner the module is
//! `tests.protocol_nets.ballroom`.
//! One more runs under both runners on the conformance net `depot`
//! (protocol §11, §13): every arc's filter read as the net in process
//! declares it, a designer's filter and a filter over all by their names;
//! the keys with their kinds, one that may be absent; a parcel with no
//! courier, whose keys leave it off, judged, queried and projected through
//! `absent` and `present`. Under the Python runner the module is
//! `tests.protocol_nets.depot`.
//! One more runs under both runners on the conformance net `workshop`
//! loaded on a clock standing still (protocol §5.1, §6.3): `Polish`'s tries
//! read off the topology, a bowl held between tries until the clock moves
//! and a step launches its second try, and a cracked bowl's last try
//! switching `Polish` off. Under the Python runner the module is
//! `tests.protocol_nets.workshop`.
//! One more runs under both runners on the conformance net `transit`
//! (protocol §12.5): a pod whose cabin was built otherwise than its
//! parameters stand now, shown whole and sent back as it is shown. Under
//! the Python runner the module is `tests.protocol_nets.transit`.
//! The tests at the end need no runner.

mod common;

use std::process::Command;
use std::time::Instant;

use common::*;
use petritype::Runs;
use petritype::control::{Action, ControlKind, Node as ControlNode, Value as ControlValue};
use petritype::style::PlaceStyle;
use petritype_activity::{Entry, Logged, Standing};
use petritype_bevy::{
    Activities, ArcViewKind, CanvasClick, ChildTransport, ClosedGroups, Fan, FilteredOut,
    FiringStats, GroupFlash, GroupView, GroupsAtStart, HeldMark, HiddenTokens, Histories, History,
    HistoryDisc, HistoryMode, HistoryToken, InPane, InnerStatus, InnerViewId, InnerWindows, Layout,
    LayoutNode, LayoutRes, NetEvents, OpenInnerWindow, OuterNotes, Pane, PathStep, PressAnswer,
    PressStatus, RecordSettings, ResetNet, RunMode, SidePanel, Stepper, SubnetFlash,
    ThumbnailPlugin, ToBevy, TokenFilter, TokenValue,
};

const DISPATCHED: PlaceId = PlaceId::new(3);
/// How long any one wait may take before the test fails.
const PATIENCE: Duration = Duration::from_secs(60);
/// The sleep between two updates: the process runs while the app waits.
const NAP: Duration = Duration::from_millis(5);
/// Where the Rust runner's example binary is when it has been built.
const RUST_RUNNER: &str = "../petritype-rs/target/debug/examples/parcel_runner";
/// The net both runners carry.
const NET: &str = "parcel-distribution";
/// The Python module carrying the `slow-function` net, and its transition
/// function's sleep.
const SLOW_MODULE: &str = "tests.protocol_nets.slow_function";
const SLOW_DELAY: Duration = Duration::from_secs(1);
/// The Python modules carrying the conformance nets `shop` and
/// `traffic-light`, each alone.
const SHOP_MODULE: &str = "tests.protocol_nets.shop";
const TRAFFIC_LIGHT_MODULE: &str = "tests.protocol_nets.traffic_light";
/// The Python module carrying the conformance net `levels` alone.
const LEVELS_MODULE: &str = "tests.protocol_nets.levels";
/// The Python module carrying the conformance net `groups` alone.
const GROUPS_MODULE: &str = "tests.protocol_nets.groups";
/// The Python module carrying the conformance net `harbour` alone.
const HARBOUR_MODULE: &str = "tests.protocol_nets.harbour";
/// The Python module carrying the conformance net `post-office` alone.
const POST_OFFICE_MODULE: &str = "tests.protocol_nets.post_office";
/// The Python module carrying the conformance net `trays` alone.
const TRAYS_MODULE: &str = "tests.protocol_nets.trays";
/// The Python module carrying the conformance net `ballroom` alone.
const BALLROOM_MODULE: &str = "tests.protocol_nets.ballroom";
/// The Python module carrying the conformance net `kitchen` alone.
const KITCHEN_MODULE: &str = "tests.protocol_nets.kitchen";
/// The Python module carrying the conformance net `kiln` alone.
const KILN_MODULE: &str = "tests.protocol_nets.kiln";
/// The Python module carrying the conformance net `depot` alone.
const DEPOT_MODULE: &str = "tests.protocol_nets.depot";
/// The Python module carrying the conformance net `workshop` alone.
const WORKSHOP_MODULE: &str = "tests.protocol_nets.workshop";
/// The Python module carrying the net of vehicles that hold cabins.
const TRANSIT_MODULE: &str = "tests.protocol_nets.transit";

/// The Rust runner's example nets, the conformance net `groups` among them,
/// included by path to build the net in process and lay it out, as the
/// viewer lays out a net in process. It belongs to petritype-rs, so `cargo
/// fmt` here leaves it alone.
#[path = "../../petritype-rs/petritype-runner/examples/parcel_runner/nets.rs"]
#[allow(dead_code, unreachable_pub, unused_imports, clippy::all)]
#[rustfmt::skip]
mod nets;

// ----- the runners -----------------------------------------------------------------

/// A runner's command line and the runtime it reports.
#[derive(Debug, Clone)]
struct Runner {
    runtime: &'static str,
    argv: Vec<String>,
    /// Extra environment for the process.
    env: Vec<(&'static str, String)>,
}

impl Runner {
    fn command(&self) -> Command {
        let mut command = Command::new(&self.argv[0]);
        command.args(&self.argv[1..]);
        command.envs(self.env.iter().map(|(key, value)| (key, value)));
        command
    }
}

/// The Rust runner, or what to set to get it.
fn rust_runner() -> Result<Runner, &'static str> {
    let program = match std::env::var("PETRITYPE_RUNNER_BIN") {
        Ok(program) if !program.is_empty() => program,
        _ if std::path::Path::new(RUST_RUNNER).is_file() => RUST_RUNNER.to_string(),
        _ => {
            return Err(
                "set PETRITYPE_RUNNER_BIN to the Rust runner's example binary, or build \
                        it with `cargo build --manifest-path ../petritype-rs/Cargo.toml -p \
                        petritype-runner --example parcel_runner`",
            );
        }
    };
    Ok(Runner {
        runtime: "rust",
        argv: vec![program],
        env: Vec::new(),
    })
}

/// The Python runner, or what to set to get it.
fn python_runner() -> Result<Runner, &'static str> {
    let line = std::env::var("PETRITYPE_PYTHON_RUNNER").unwrap_or_default();
    let argv: Vec<String> = line.split_whitespace().map(str::to_string).collect();
    if argv.is_empty() {
        return Err(
            "set PETRITYPE_PYTHON_RUNNER to the Python runner's command line, for \
                    example `uv run --directory ../petritype python -m petritype.runner \
                    --module tests.protocol_nets.parcel_distribution`",
        );
    }
    Ok(Runner {
        runtime: "python",
        argv,
        env: Vec::new(),
    })
}

/// The Python runner on another module: `PETRITYPE_PYTHON_RUNNER` with the
/// value after `--module` replaced, beating every 100 ms. Panics when that
/// command line has no `--module`.
fn python_runner_for(module: &str) -> Result<Runner, &'static str> {
    let mut runner = python_runner()?;
    let at = runner
        .argv
        .iter()
        .position(|arg| arg == "--module")
        .filter(|at| at + 1 < runner.argv.len())
        .unwrap_or_else(|| {
            panic!(
                "PETRITYPE_PYTHON_RUNNER has no `--module <module>` to replace with {module}: {:?}",
                runner.argv
            )
        });
    runner.argv[at + 1] = module.to_string();
    runner
        .env
        .push(("PETRITYPE_RUNNER_HEARTBEAT_MS", "100".to_string()));
    Ok(runner)
}

/// One `#[test]` per runner for each body: `rust::NAME` and `python::NAME`.
macro_rules! for_each_runner {
    ($($body:ident),* $(,)?) => {
        mod rust {
            $(
                #[test]
                fn $body() {
                    super::run(super::rust_runner(), stringify!($body), super::$body);
                }
            )*
        }
        mod python {
            $(
                #[test]
                fn $body() {
                    super::run(super::python_runner(), stringify!($body), super::$body);
                }
            )*
        }
    };
}

for_each_runner!(
    goes_live,
    repeat_step_runs_to_the_end,
    activate_runs_to_the_end,
    reset_starts_again,
    single_steps,
);

/// Rust only, on `transit`, which the Rust runner's example binary carries
/// (DESIGN §3.5).
#[test]
fn rust_descends_into_a_cabin_and_back() {
    run(
        rust_runner(),
        "descends_into_a_cabin_and_back",
        descends_into_a_cabin_and_back,
    );
}

/// Rust only, on `transit`: a double-click on the bus descends into its
/// cabin (DESIGN §3.5).
#[test]
fn rust_descends_into_a_cabin_by_double_click() {
    run(
        rust_runner(),
        "descends_into_a_cabin_by_double_click",
        descends_into_a_cabin_by_double_click,
    );
}

/// Rust only, on `transit`: the side panel shows the bus's cabin while the
/// city steps, and names the outer firing that touched it.
#[test]
fn rust_the_side_panel_shows_the_cabin_while_the_city_steps() {
    run(
        rust_runner(),
        "the_side_panel_shows_the_cabin_while_the_city_steps",
        the_side_panel_shows_the_cabin_while_the_city_steps,
    );
}

/// Rust only, on `transit`: the inspector's peek into the bus's cabin.
#[test]
fn rust_peeks_into_the_bus() {
    run(rust_runner(), "peeks_into_the_bus", peeks_into_the_bus);
}

/// Rust only, on `transit`: a window on the ferry's deck while the canvas
/// shows the bus's cabin.
#[test]
fn rust_opens_a_window_on_the_ferry_while_the_canvas_shows_the_bus() {
    run(
        rust_runner(),
        "opens_a_window_on_the_ferry_while_the_canvas_shows_the_bus",
        opens_a_window_on_the_ferry_while_the_canvas_shows_the_bus,
    );
}

/// Rust only, on `wildlife`, which the Rust runner's example binary carries
/// since the keys (DESIGN §3.6): the spec's done-when for the viewer.
#[test]
fn rust_filters_wildlife_through_the_mammal_tab() {
    run(
        rust_runner(),
        "filters_wildlife_through_the_mammal_tab",
        filters_wildlife_through_the_mammal_tab,
    );
}

/// Rust only, on `wildlife`: the Mammal tab projected on the connection
/// (DESIGN §3.6): only mammals told of, the counts true through a migration
/// of the hidden robin.
#[test]
fn rust_projects_wildlife_through_the_mammal_tab() {
    run(
        rust_runner(),
        "projects_wildlife_through_the_mammal_tab",
        projects_wildlife_through_the_mammal_tab,
    );
}

/// Rust only, on `transit`: a second level down, if a cabin holds a token
/// that holds a net; none does as `transit` is built, which it says.
#[test]
fn rust_descends_a_second_level_where_a_cabin_holds_a_net() {
    run(
        rust_runner(),
        "descends_a_second_level_where_a_cabin_holds_a_net",
        descends_a_second_level_where_a_cabin_holds_a_net,
    );
}

/// Rust only, on `transit`: the city's history kept through a trip into
/// the bus's cabin and back, and going on from there (DESIGN §10, "A net
/// keeps its history while the canvas shows another").
#[test]
fn rust_keeps_the_citys_history_through_a_trip_inside_the_bus() {
    run(
        rust_runner(),
        "keeps_the_citys_history_through_a_trip_inside_the_bus",
        keeps_the_citys_history_through_a_trip_inside_the_bus,
    );
}

/// On `shop`, which the Rust runner's example binary carries since slice
/// 22, reduced to the survey since the split: a survey read over the wire,
/// and transcript 07's script driven through it.
#[test]
fn rust_records_every_inner_net_unseen() {
    run(
        rust_runner(),
        "records_every_inner_net_unseen",
        records_every_inner_net_unseen,
    );
}

#[test]
fn rust_opens_the_buses_cabin_from_the_history_at_its_moment() {
    run(
        rust_runner(),
        "opens_the_buses_cabin_from_the_history_at_its_moment",
        opens_the_buses_cabin_from_the_history_at_its_moment,
    );
}

#[test]
fn rust_surveys_the_shop() {
    run(rust_runner(), "surveys_the_shop", surveys_the_shop);
}

/// The same under the Python runner, on its `tests.protocol_nets.shop`.
#[test]
fn python_surveys_the_shop() {
    run(
        python_runner_for(SHOP_MODULE),
        "surveys_the_shop",
        surveys_the_shop,
    );
}

/// On `traffic-light`, which both runners carry: a reset arc and a read
/// over the wire, and transcript 08's script driven through them.
#[test]
fn rust_drains_the_traffic_light() {
    run(
        rust_runner(),
        "drains_the_traffic_light",
        drains_the_traffic_light,
    );
}

/// The same under the Python runner, on its
/// `tests.protocol_nets.traffic_light`.
#[test]
fn python_drains_the_traffic_light() {
    run(
        python_runner_for(TRAFFIC_LIGHT_MODULE),
        "drains_the_traffic_light",
        drains_the_traffic_light,
    );
}

/// On `traffic-light` again, its two controls (protocol §6.6): `press`
/// over the wire, answered by the process that owns the net.
#[test]
fn rust_presses_the_traffic_light() {
    run(
        rust_runner(),
        "presses_the_traffic_light",
        presses_the_traffic_light,
    );
}

/// The same under the Python runner, on its
/// `tests.protocol_nets.traffic_light`.
#[test]
fn python_presses_the_traffic_light() {
    run(
        python_runner_for(TRAFFIC_LIGHT_MODULE),
        "presses_the_traffic_light",
        presses_the_traffic_light,
    );
}

/// On `levels`, the conformance net of subnet places (protocol §11,
/// §12.7): three heroes through both levels and out, both levels' views
/// open.
/// Under the Rust runner's example binary; `tests/remote_subnets.rs` drives
/// the same net under the Rust runner's state machine in process.
#[test]
fn rust_climbs_the_levels() {
    run(rust_runner(), "climbs_the_levels", climbs_the_levels);
}

/// The same under the Python runner, on its `tests.protocol_nets.levels`.
#[test]
fn python_climbs_the_levels() {
    run(
        python_runner_for(LEVELS_MODULE),
        "climbs_the_levels",
        climbs_the_levels,
    );
}

/// On `levels` with the thumbnail's histories: the level recorded unseen
/// from the port arrival its world told, and opened by its box at a moment
/// of the history.
#[test]
fn rust_opens_a_level_from_the_history_at_its_moment() {
    run(
        rust_runner(),
        "opens_a_level_from_the_history_at_its_moment",
        opens_a_level_from_the_history_at_its_moment,
    );
}

/// The same under the Python runner, on its `tests.protocol_nets.levels`.
#[test]
fn python_opens_a_level_from_the_history_at_its_moment() {
    run(
        python_runner_for(LEVELS_MODULE),
        "opens_a_level_from_the_history_at_its_moment",
        opens_a_level_from_the_history_at_its_moment,
    );
}

/// On `harbour` with the thumbnail's histories (protocol §11): a ship that
/// stows its crate in its hold, sails and is scrapped, opened from the
/// history with its hold after it is gone (DESIGN §3.14).
#[test]
fn rust_opens_a_scrapped_ship_and_its_hold_from_the_history() {
    run(
        rust_runner(),
        "opens_a_scrapped_ship_and_its_hold_from_the_history",
        opens_a_scrapped_ship_and_its_hold_from_the_history,
    );
}

/// On `harbour`, live (DESIGN §3.5): the side panel on the ship goes down
/// into its hold and back up, never above the ship, the canvas unmoved.
#[test]
fn rust_the_side_panel_goes_down_into_the_ships_hold_and_back() {
    run(
        rust_runner(),
        "the_side_panel_goes_down_into_the_ships_hold_and_back",
        the_side_panel_goes_down_into_the_ships_hold_and_back,
    );
}

/// The same under the Python runner, on its `tests.protocol_nets.harbour`.
#[test]
fn python_the_side_panel_goes_down_into_the_ships_hold_and_back() {
    run(
        python_runner_for(HARBOUR_MODULE),
        "the_side_panel_goes_down_into_the_ships_hold_and_back",
        the_side_panel_goes_down_into_the_ships_hold_and_back,
    );
}

/// The same under the Python runner, on its `tests.protocol_nets.harbour`.
#[test]
fn python_opens_a_scrapped_ship_and_its_hold_from_the_history() {
    run(
        python_runner_for(HARBOUR_MODULE),
        "opens_a_scrapped_ship_and_its_hold_from_the_history",
        opens_a_scrapped_ship_and_its_hold_from_the_history,
    );
}

/// On `harbour`, the second voyage of transcript 14 (protocol §11, §12.6):
/// a reservation in the ship's hold moves with the ship and is cancelled
/// when `Scrap` takes it.
#[test]
fn rust_a_reservation_moves_with_its_ship_and_is_cancelled_when_it_is_scrapped() {
    run(
        rust_runner(),
        "a_reservation_moves_with_its_ship_and_is_cancelled_when_it_is_scrapped",
        a_reservation_moves_with_its_ship_and_is_cancelled_when_it_is_scrapped,
    );
}

/// The same under the Python runner, on its `tests.protocol_nets.harbour`.
#[test]
fn python_a_reservation_moves_with_its_ship_and_is_cancelled_when_it_is_scrapped() {
    run(
        python_runner_for(HARBOUR_MODULE),
        "a_reservation_moves_with_its_ship_and_is_cancelled_when_it_is_scrapped",
        a_reservation_moves_with_its_ship_and_is_cancelled_when_it_is_scrapped,
    );
}

/// On `groups`, the conformance net of groups (protocol §11, §5.1): the
/// net's boxes and frames on the canvas and the box's in the side panel, as
/// a net in process has them. `tests/groups.rs` draws the same net in
/// process and under the Rust runner's state machine.
#[test]
fn rust_draws_the_groups() {
    run(rust_runner(), "draws_the_groups", draws_the_groups);
}

/// The same under the Python runner, on its `tests.protocol_nets.groups`.
#[test]
fn python_draws_the_groups() {
    run(
        python_runner_for(GROUPS_MODULE),
        "draws_the_groups",
        draws_the_groups,
    );
}

/// On `groups` again: `Seal` fires inside the box, which the closed
/// `Packing` hides, and `Packing`'s box flashes for it.
#[test]
fn rust_flashes_the_box_for_a_firing_inside() {
    run(
        rust_runner(),
        "flashes_the_box_for_a_firing_inside",
        flashes_the_box_for_a_firing_inside,
    );
}

/// The same under the Python runner, on its `tests.protocol_nets.groups`.
#[test]
fn python_flashes_the_box_for_a_firing_inside() {
    run(
        python_runner_for(GROUPS_MODULE),
        "flashes_the_box_for_a_firing_inside",
        flashes_the_box_for_a_firing_inside,
    );
}

/// Rust only, on `couriers`, the conformance net of transitions that pair
/// two inputs by a key of each (protocol §11, §13.5): its `same_key`
/// guards read as the net in process has them.
#[test]
fn rust_reads_the_couriers_guards() {
    run(
        rust_runner(),
        "reads_the_couriers_guards",
        reads_the_couriers_guards,
    );
}

/// Rust only, on `roll-call`, the conformance net of the read arcs
/// (protocol §11, §5.1): its arcs read and drawn as the net in process
/// has them, and a roll called over the pipe that names no squad.
#[test]
fn rust_reads_the_roll_calls_read_arcs() {
    run(
        rust_runner(),
        "reads_the_roll_calls_read_arcs",
        reads_the_roll_calls_read_arcs,
    );
}

/// On `kitchen`, the conformance net of inhibitor arcs, weights, leasts
/// and arcs sharing a place (protocol §11, §5.1): its arcs read as the net in process
/// declares them, and each drawn as it declares.
#[test]
fn rust_reads_the_kitchens_arcs() {
    run(
        rust_runner(),
        "reads_the_kitchens_arcs",
        reads_the_kitchens_arcs,
    );
}

/// The same under the Python runner, on its `tests.protocol_nets.kitchen`.
#[test]
fn python_reads_the_kitchens_arcs() {
    run(
        python_runner_for(KITCHEN_MODULE),
        "reads_the_kitchens_arcs",
        reads_the_kitchens_arcs,
    );
}

/// On `kiln` (protocol §11), `Pack` takes its `pot` as a list of 1 and its
/// `crate` as one token: each read as the net in process declares it, the
/// two told apart, and each drawn as it declares.
#[test]
fn rust_tells_the_kilns_list_of_1_from_one_token() {
    run(
        rust_runner(),
        "tells_the_kilns_list_of_1_from_one_token",
        tells_the_kilns_list_of_1_from_one_token,
    );
}

/// The same under the Python runner, on its `tests.protocol_nets.kiln`.
#[test]
fn python_tells_the_kilns_list_of_1_from_one_token() {
    run(
        python_runner_for(KILN_MODULE),
        "tells_the_kilns_list_of_1_from_one_token",
        tells_the_kilns_list_of_1_from_one_token,
    );
}

/// On `kiln` again: a press refused for several reasons at once is said
/// with each (protocol §3).
#[test]
fn rust_says_every_reason_a_press_is_refused_for() {
    run(
        rust_runner(),
        "says_every_reason_a_press_is_refused_for",
        says_every_reason_a_press_is_refused_for,
    );
}

/// The same under the Python runner.
#[test]
fn python_says_every_reason_a_press_is_refused_for() {
    run(
        python_runner_for(KILN_MODULE),
        "says_every_reason_a_press_is_refused_for",
        says_every_reason_a_press_is_refused_for,
    );
}

/// On `kiln` again, loaded with a parameter it does not declare (protocol
/// §6.2).
#[test]
fn rust_refuses_a_parameter_the_net_does_not_declare() {
    run(
        rust_runner(),
        "refuses_a_parameter_the_net_does_not_declare",
        refuses_a_parameter_the_net_does_not_declare,
    );
}

/// The same under the Python runner.
#[test]
fn python_refuses_a_parameter_the_net_does_not_declare() {
    run(
        python_runner_for(KILN_MODULE),
        "refuses_a_parameter_the_net_does_not_declare",
        refuses_a_parameter_the_net_does_not_declare,
    );
}

/// On `depot`, the conformance net of filters as functions and of a key
/// that may be absent (protocol §11, §13): its filters and keys read as the
/// net in process declares them, and a parcel with no courier judged,
/// queried and projected by the key it lacks.
#[test]
fn rust_reads_the_depots_filters_and_keys() {
    run(
        rust_runner(),
        "reads_the_depots_filters_and_keys",
        reads_the_depots_filters_and_keys,
    );
}

/// The same under the Python runner, on its `tests.protocol_nets.depot`.
#[test]
fn python_reads_the_depots_filters_and_keys() {
    run(
        python_runner_for(DEPOT_MODULE),
        "reads_the_depots_filters_and_keys",
        reads_the_depots_filters_and_keys,
    );
}

/// On `trays`, the conformance net of a token's net with ports and of an
/// arc that names the ports it reaches (protocol §11, §5.1): its arcs read
/// and drawn with their reaches as the net in process has them, what each
/// transition function removes included, the unit's ports dotted, and an
/// order handed over, shot and collected over the pipe.
#[test]
fn rust_reads_the_trays_reaches_and_dots_the_units_ports() {
    run(
        rust_runner(),
        "reads_the_trays_reaches_and_dots_the_units_ports",
        reads_the_trays_reaches_and_dots_the_units_ports,
    );
}

/// The same under the Python runner, on its `tests.protocol_nets.trays`.
#[test]
fn python_reads_the_trays_reaches_and_dots_the_units_ports() {
    run(
        python_runner_for(TRAYS_MODULE),
        "reads_the_trays_reaches_and_dots_the_units_ports",
        reads_the_trays_reaches_and_dots_the_units_ports,
    );
}

/// On `post-office`, the conformance net of encapsulated nets (protocol §11,
/// §5.1, §6.4): an encapsulated post and an exposed one, each shown as such,
/// and a host's `inject` landing at an encapsulated post's port and refused
/// elsewhere.
#[test]
fn rust_shows_the_encapsulated_post_and_the_exposed_one() {
    run(
        rust_runner(),
        "shows_the_encapsulated_post_and_the_exposed_one",
        shows_the_encapsulated_post_and_the_exposed_one,
    );
}

/// The same under the Python runner, on its
/// `tests.protocol_nets.post_office`.
#[test]
fn python_shows_the_encapsulated_post_and_the_exposed_one() {
    run(
        python_runner_for(POST_OFFICE_MODULE),
        "shows_the_encapsulated_post_and_the_exposed_one",
        shows_the_encapsulated_post_and_the_exposed_one,
    );
}

/// On `ballroom`, the conformance net of the order of a topology's arcs
/// (protocol §11, §5.1): `Dance`'s two keyed arcs on `Floor` become two
/// arrows in their order, and each dancer flies along the arrow of the
/// arc that took them.
#[test]
fn rust_flies_each_dancer_along_the_arrow_of_the_arc_that_took_them() {
    run(
        rust_runner(),
        "flies_each_dancer_along_the_arrow_of_the_arc_that_took_them",
        flies_each_dancer_along_the_arrow_of_the_arc_that_took_them,
    );
}

/// The same under the Python runner, on its `tests.protocol_nets.ballroom`.
#[test]
fn python_flies_each_dancer_along_the_arrow_of_the_arc_that_took_them() {
    run(
        python_runner_for(BALLROOM_MODULE),
        "flies_each_dancer_along_the_arrow_of_the_arc_that_took_them",
        flies_each_dancer_along_the_arrow_of_the_arc_that_took_them,
    );
}

/// On `workshop`, whose `Dry` takes far longer than its real-time limit
/// (protocol §6.3): its limit and how its function runs read off the
/// topology, its firing failed out of time and its function abandoned, a
/// step refused until the function returns, and its return.
#[test]
fn rust_dries_a_pot_out_of_time() {
    run(
        rust_runner(),
        "dries_a_pot_out_of_time",
        dries_a_pot_out_of_time,
    );
}

/// The same under the Python runner, on its
/// `tests.protocol_nets.workshop`.
#[test]
fn python_dries_a_pot_out_of_time() {
    run(
        python_runner_for(WORKSHOP_MODULE),
        "dries_a_pot_out_of_time",
        dries_a_pot_out_of_time,
    );
}

/// On `workshop`, whose `Ship` is async (protocol §5.1, §6.3): it reads
/// `runs` `"async"`, a pot shipped lands in `Sent`, and a lost pot's
/// function is stopped at its real-time limit, its firing failed out of
/// time with nothing left running.
#[test]
fn rust_ships_a_pot_on_an_async_function() {
    run(
        rust_runner(),
        "ships_a_pot_on_an_async_function",
        ships_a_pot_on_an_async_function,
    );
}

/// The same under the Python runner, on its
/// `tests.protocol_nets.workshop`.
#[test]
fn python_ships_a_pot_on_an_async_function() {
    run(
        python_runner_for(WORKSHOP_MODULE),
        "ships_a_pot_on_an_async_function",
        ships_a_pot_on_an_async_function,
    );
}

/// On `workshop`, loaded on a clock standing still, whose `Polish` has 2
/// tries and is switched off when a firing of it fails (protocol §5.1,
/// §6.3): its tries read off the topology, a bowl's failed first try held
/// between tries until the clock is advanced and a step launches its
/// second, and a cracked bowl's last try switching Polish off.
#[test]
fn rust_polishes_a_bowl_on_its_second_try() {
    run(
        rust_runner(),
        "polishes_a_bowl_on_its_second_try",
        polishes_a_bowl_on_its_second_try,
    );
}

/// The same under the Python runner, on its
/// `tests.protocol_nets.workshop`.
#[test]
fn python_polishes_a_bowl_on_its_second_try() {
    run(
        python_runner_for(WORKSHOP_MODULE),
        "polishes_a_bowl_on_its_second_try",
        polishes_a_bowl_on_its_second_try,
    );
}

/// On `transit`: a token whose net is saved with what it was built with is
/// shown so, and a host that sends back what is shown gets the same net.
#[test]
fn rust_shows_what_a_net_was_built_with_and_takes_it_back() {
    run(
        rust_runner(),
        "shows_what_a_net_was_built_with_and_takes_it_back",
        shows_what_a_net_was_built_with_and_takes_it_back,
    );
}

/// The same under the Python runner, on its `tests.protocol_nets.transit`.
#[test]
fn python_shows_what_a_net_was_built_with_and_takes_it_back() {
    run(
        python_runner_for(TRANSIT_MODULE),
        "shows_what_a_net_was_built_with_and_takes_it_back",
        shows_what_a_net_was_built_with_and_takes_it_back,
    );
}

/// Python only: the Rust runner has no `slow-function` net, and its side of
/// the comparison is in `tests/remote_drive.rs`.
#[test]
fn python_slow_function_is_in_flight_at_once() {
    run(
        python_runner_for(SLOW_MODULE),
        "slow_function_is_in_flight_at_once",
        slow_function_is_in_flight_at_once,
    );
}

/// Runs `body` against `runner` and says how long it took, or skips.
fn run(runner: Result<Runner, &'static str>, name: &str, body: fn(&Runner)) {
    match runner {
        Err(what) => eprintln!("skipping: {what}"),
        Ok(runner) => {
            let started = Instant::now();
            body(&runner);
            eprintln!("{} {name}: {:.2?}", runner.runtime, started.elapsed());
        }
    }
}

// ----- driving the app in real time ----------------------------------------------

/// An app with the mirror and a freshly spawned net process, in real time.
fn spawn(runner: &Runner) -> App {
    spawn_net(runner, NET, json!({}))
}

/// A net process whose `load` is sent with a simulated clock standing
/// still at `start`.
struct Simulated(ChildTransport, &'static str);

impl Transport for Simulated {
    fn send(&mut self, line: &str) -> Result<(), TransportError> {
        let mut value: Value =
            serde_json::from_str(line).map_err(|error| TransportError(error.to_string()))?;
        if value["method"] == "load" {
            value["params"]["clock"] = json!({"kind": "simulated", "start": self.1});
        }
        self.0.send(&value.to_string())
    }

    fn receive(&mut self) -> Result<Vec<String>, TransportError> {
        self.0.receive()
    }

    fn stderr(&mut self) -> Vec<String> {
        self.0.stderr()
    }

    fn set_wake(&mut self, wake: petritype_bevy::Wake) {
        self.0.set_wake(wake);
    }
}

/// An app with the mirror and a freshly spawned process loading `net` on
/// a simulated clock standing still at `start`, in real time.
fn spawn_simulated(runner: &Runner, net: &str, start: &'static str) -> App {
    let child = ChildTransport::spawn(runner.command())
        .unwrap_or_else(|error| panic!("could not start {:?}: {error}", runner.argv));
    let remote = RemoteNet::connect(Simulated(child, start), Some(net), json!({}));
    let mut app = headless(remote);
    app.insert_resource(TimeUpdateStrategy::Automatic);
    app
}

/// An app with the mirror and a freshly spawned process loading `net`.
fn spawn_net(runner: &Runner, net: &str, params: Value) -> App {
    let remote = RemoteNet::spawn(runner.command(), Some(net), params)
        .unwrap_or_else(|error| panic!("could not start {:?}: {error}", runner.argv));
    let mut app = headless(remote);
    // Real time, not the stepped frames of the other remote tests: the
    // process answers when it answers.
    app.insert_resource(TimeUpdateStrategy::Automatic);
    app
}

fn set_mode(app: &mut App, mode: RunMode) {
    *app.world_mut().resource_mut::<RunMode>() = mode;
}

fn mode(app: &App) -> RunMode {
    *app.world().resource::<RunMode>()
}

fn step_phase(app: &App) -> FirePhase {
    FirePhase::of(app.world().resource::<Stepper>())
}

/// Updates the app, napping between updates, until `done` holds; fails
/// after a minute, or as soon as the connection closes, with the phase and
/// the end of the process's stderr.
#[track_caller]
fn wait_for(app: &mut App, what: &str, done: impl Fn(&mut App) -> bool) {
    let started = Instant::now();
    loop {
        update(app);
        if done(app) {
            return;
        }
        let closed = matches!(phase(app), Phase::Closed(_));
        if closed || started.elapsed() > PATIENCE {
            let log: Vec<&str> = remote(app).log().collect();
            let tail = &log[log.len().saturating_sub(10)..];
            panic!(
                "{} waiting for {what}: phase {:?}, mode {:?}, stepper {:?}; the end of stderr:\n{}",
                if closed { "closed" } else { "timed out" },
                phase(app),
                mode(app),
                step_phase(app),
                tail.join("\n"),
            );
        }
        std::thread::sleep(NAP);
    }
}

#[track_caller]
fn wait_live(app: &mut App) {
    wait_for(app, "the connection to go live", |app| {
        phase(app) == Phase::Live
    });
}

/// The conformance net's end: all seven parcels dispatched, every other
/// place empty.
#[track_caller]
fn assert_finished(app: &mut App) {
    assert_eq!(read(app, |view| view.count(DISPATCHED)), 7);
    for place in [RECEIVING, SORTING, STAGING] {
        assert_eq!(read_count(app, place), 0, "{place:?} is empty");
        assert!(tokens_of(app, place).is_empty(), "{place:?} lists no token");
    }
    assert!(read(app, |view| view.counts().landed) > 0);
    assert_mirror_exact(app);
}

fn read_count(app: &mut App, place: PlaceId) -> usize {
    match place.index() {
        0 => read(app, |view| view.count(RECEIVING)),
        1 => read(app, |view| view.count(SORTING)),
        2 => read(app, |view| view.count(STAGING)),
        _ => read(app, |view| view.count(DISPATCHED)),
    }
}

/// Repeat Step until the mode drops back to idle by itself.
#[track_caller]
fn repeat_step_to_the_end(app: &mut App) {
    set_mode(app, RunMode::RepeatFire);
    wait_for(app, "Repeat Step to finish", |app| {
        mode(app) == RunMode::Idle && step_phase(app) == FirePhase::Ready
    });
}

// ----- the bodies --------------------------------------------------------------------

fn goes_live(runner: &Runner) {
    let mut app = spawn(runner);
    wait_live(&mut app);
    assert_eq!(remote(&app).runtime(), Some(runner.runtime));
    assert_eq!(remote(&app).net_name(), Some(NET));
    assert_eq!(read(&mut app, |view| view.places().len()), 4);
    assert_eq!(read(&mut app, |view| view.transitions().len()), 4);
    assert_eq!(read(&mut app, |view| view.arcs().len()), 12);
    assert_eq!(token_entities(&mut app).len(), 7);
    assert_eq!(tokens_of(&mut app, RECEIVING).len(), 7);
    assert_mirror_exact(&mut app);

    // Dropping the app closes the process's stdin and it exits; a second
    // process starts as the first did.
    let dropping = Instant::now();
    drop(app);
    let dropped = dropping.elapsed();
    assert!(
        dropped < Duration::from_secs(3),
        "the drop took {dropped:?}"
    );
    let mut app = spawn(runner);
    wait_live(&mut app);
    assert_eq!(token_entities(&mut app).len(), 7);
}

fn repeat_step_runs_to_the_end(runner: &Runner) {
    let mut app = spawn(runner);
    wait_live(&mut app);
    repeat_step_to_the_end(&mut app);
    assert_finished(&mut app);
}

fn activate_runs_to_the_end(runner: &Runner) {
    let mut app = spawn(runner);
    wait_live(&mut app);
    set_mode(&mut app, RunMode::Activate);
    wait_for(&mut app, "Activate to finish", |app| {
        mode(app) == RunMode::Idle
    });
    // The last firings may still be travelling; the marking is final.
    assert_finished(&mut app);
}

fn reset_starts_again(runner: &Runner) {
    let mut app = spawn(runner);
    wait_live(&mut app);
    repeat_step_to_the_end(&mut app);
    assert_finished(&mut app);
    app.world_mut().write_message(ResetNet);
    wait_for(&mut app, "the reset net", |app| {
        epoch(app)
            == Some(Epoch::Remote {
                generation: 2,
                sync: 1,
            })
            && tokens_of(app, RECEIVING).len() == 7
    });
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(token_entities(&mut app).len(), 7);
    assert_eq!(read(&mut app, |view| view.count(DISPATCHED)), 0);
    assert_eq!(read(&mut app, |view| view.counts().landed), 0);
}

fn single_steps(runner: &Runner) {
    let mut app = spawn(runner);
    wait_live(&mut app);
    // The first step is `Sort`'s, which passes the front parcel on: it is
    // in Sorting under the id it had, drawn as one disc every frame.
    let parcel = tokens_of(&mut app, RECEIVING)[0];
    for fired in 1..=2 {
        app.world_mut().resource_mut::<Stepper>().request_fire();
        wait_for(&mut app, "the step", move |app| {
            assert!(discs_of(app, parcel).len() <= 1, "one disc for the parcel");
            step_phase(app) == FirePhase::Ready && read(app, |view| view.counts().landed) == fired
        });
        if fired == 1 {
            assert_eq!(tokens_of(&mut app, SORTING), [parcel], "under its id");
            assert_eq!(discs_of(&mut app, parcel).len(), 1);
        }
    }
    // Nothing more is asked for, so nothing more fires.
    for _ in 0..20 {
        update(&mut app);
        std::thread::sleep(NAP);
    }
    assert_eq!(read(&mut app, |view| view.counts().landed), 2);
    assert_eq!(mode(&app), RunMode::Idle);
}

/// One frame of [`slow_function_is_in_flight_at_once`].
#[derive(Debug)]
struct Sample {
    at: Duration,
    phase: FirePhase,
    in_flight: usize,
    /// Tokens in `In` and in `Out`.
    counts: (usize, usize),
}

/// Tokens in `In` and in `Out` of the `slow-function` net, found by name.
fn in_and_out(app: &mut App) -> (usize, usize) {
    read(app, |view| {
        let places = view.places();
        let count = |name: &str| {
            places
                .iter()
                .find(|place| place.name == name)
                .unwrap_or_else(|| panic!("no place {name}"))
                .count
        };
        (count("In"), count("Out"))
    })
}

/// The Python runner reports a firing in two pieces (since 2026-10-04):
/// `launched` goes out as soon as the step is taken, so within a few frames,
/// long before the transition function's second is up, the view shows
/// `Work` in flight, the taken token gone from `In`, nothing yet in `Out`,
/// and the stepper past `Requested`; `landed` comes when the function
/// returns. The Rust side of the same shape is covered in process by
/// `tests/remote_drive.rs`.
fn slow_function_is_in_flight_at_once(runner: &Runner) {
    let mut app = spawn_net(
        runner,
        "slow-function",
        json!({"delay_s": SLOW_DELAY.as_secs_f64()}),
    );
    wait_live(&mut app);
    assert_eq!(in_and_out(&mut app), (2, 0));

    let asked = Instant::now();
    app.world_mut().resource_mut::<Stepper>().request_fire();
    let mut samples = Vec::new();
    let landed = loop {
        update(&mut app);
        let at = asked.elapsed();
        samples.push(Sample {
            at,
            phase: step_phase(&app),
            in_flight: read(&mut app, |view| view.in_flight_count()),
            counts: in_and_out(&mut app),
        });
        if read(&mut app, |view| view.counts().landed) == 1 {
            break at;
        }
        assert!(
            at < PATIENCE && !matches!(phase(&app), Phase::Closed(_)),
            "no firing landed: phase {:?}; the last samples: {:?}",
            phase(&app),
            &samples[samples.len().saturating_sub(5)..],
        );
        std::thread::sleep(NAP);
    };

    let in_flight = samples.iter().find(|sample| {
        sample.in_flight == 1
            && sample.counts == (1, 0)
            && matches!(
                sample.phase,
                FirePhase::Absorbing(_) | FirePhase::Running(_)
            )
    });
    eprintln!(
        "slow-function: {} samples, first in flight at {:?}, landed at {landed:?}",
        samples.len(),
        in_flight.map(|sample| sample.at),
    );
    let in_flight = in_flight.unwrap_or_else(|| {
        panic!("no frame showed Work in flight with its token taken: {samples:?}")
    });
    assert!(
        in_flight.at < Duration::from_millis(300),
        "Work was first shown in flight after {:?}",
        in_flight.at
    );
    assert!(
        landed >= SLOW_DELAY.mul_f64(0.8),
        "the firing landed after {landed:?}, before the transition function's \
         {SLOW_DELAY:?} were up"
    );

    wait_for(&mut app, "the stepper to be ready", |app| {
        step_phase(app) == FirePhase::Ready
    });
    assert_eq!(in_and_out(&mut app), (1, 1));
    assert_eq!(read(&mut app, |view| view.counts().landed), 1);
}

/// A place of the net shown, by name.
#[track_caller]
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
        .unwrap_or_else(|| panic!("no place {name}"))
}

/// How many tokens a place of the net shown holds.
fn count_in(app: &mut App, place: PlaceId) -> usize {
    app.world_mut()
        .run_system_once(move |net: NetReader| net.view().count(place))
        .expect("the reader runs")
}

/// The tokens a place of the net shown lists.
fn listed(app: &mut App, place: PlaceId) -> Vec<TokenId> {
    app.world_mut()
        .run_system_once(move |net: NetReader| net.view().tokens(place))
        .expect("the reader runs")
}

/// How many tokens a token's nets hold, which its badge shows while it is
/// hovered or selected, as the reader answers it.
fn inner_count(app: &mut App, place: PlaceId, token: TokenId) -> Option<usize> {
    app.world_mut()
        .run_system_once(move |net: NetReader| net.view().inner_count(place, token))
        .expect("the reader runs")
}

/// One step, until the stepper is ready again and `done` holds.
#[track_caller]
fn step_until(app: &mut App, what: &str, done: impl Fn(&mut App) -> bool) {
    app.world_mut().resource_mut::<Stepper>().request_fire();
    wait_for(app, what, |app| {
        step_phase(app) == FirePhase::Ready && done(app)
    });
}

/// The transitions held off so that the city stands still around the bus
/// at `Depot`: the journey's (alighting, departing, arriving), and the
/// ferry's boarding, so that once the bus has boarded the city has nothing
/// to fire and a step fires inside a cabin, the bus's first.
const HOLDS: [&str; 10] = [
    "Alight Depot",
    "Alight Central",
    "Alight Harbour",
    "Alight Airport",
    "Depart Depot",
    "Depart Central",
    "Depart Harbour",
    "Depart Airport",
    "Arrive",
    "Board Harbour",
];

/// Switches off [`HOLDS`] and waits until the mirror says so.
#[track_caller]
fn hold_the_city(app: &mut App) {
    for transition in HOLDS {
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .request("switch_off", json!({ "transition": transition }))
            .expect("the request is sent");
    }
    wait_for(app, "the holds", |app| {
        read(app, |view| {
            view.transitions().iter().filter(|t| !t.switched_on).count()
        }) == HOLDS.len()
    });
}

/// Transcript 05's opening over `transit`, then the viewer's part: the
/// city held, three boardings counted on the bus's count (over the cabin's
/// one open door, `Front`, which every cabin holds as built), a descent
/// into its cabin by the nested id the mirror holds, a step that fires
/// `Sit` inside (a token from `Door` to `Seats`), the way back up, and one
/// more step inside that leaves the count at four.
fn descends_into_a_cabin_and_back(runner: &Runner) {
    let mut app = spawn_net(runner, "transit", json!({}));
    wait_live(&mut app);
    hold_the_city(&mut app);
    let depot = place_named(&mut app, "Depot");
    let bus = listed(&mut app, depot)[0];
    assert_eq!(
        inner_count(&mut app, depot, bus),
        Some(1),
        "nobody aboard, the front door open"
    );
    for aboard in 1..=3 {
        step_until(&mut app, "a boarding", move |app| {
            inner_count(app, depot, bus) == Some(aboard + 1)
        });
    }
    let shown = token_view(&mut app, bus).expect("the bus has an entity");
    assert_eq!(
        shown.inner_count,
        Some(4),
        "the count says three aboard and the open door"
    );

    let nested_id = read(&mut app, |view| {
        let depot = view
            .places()
            .into_iter()
            .find(|place| place.name == "Depot")
            .expect("a depot");
        let bus = view.tokens(depot.id)[0];
        view.inner_nets(depot.id, bus)
            .expect("the bus holds its cabin")[0]
            .nested_id
            .clone()
    });
    assert!(
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .descend(depot, bus)
    );
    wait_for(&mut app, "the cabin", |app| {
        phase(app) == Phase::Live && remote(app).net_name() == Some("cabin")
    });
    assert_eq!(
        remote(&app).address().map(|a| a.nested_id.clone()),
        Some(nested_id)
    );
    assert_eq!(remote(&app).template(), Some("Cabin"));
    let door = place_named(&mut app, "Door");
    let seats = place_named(&mut app, "Seats");
    let open = place_named(&mut app, "Doors Open");
    assert_eq!(
        (
            count_in(&mut app, door),
            count_in(&mut app, seats),
            count_in(&mut app, open)
        ),
        (3, 0, 1)
    );
    let first = listed(&mut app, door)[0];
    step_until(&mut app, "Sit inside the cabin", move |app| {
        count_in(app, seats) == 1
    });
    assert_eq!(count_in(&mut app, door), 2);
    assert!(
        !listed(&mut app, door).contains(&first),
        "the oldest at the door sat down"
    );
    assert_eq!(listed(&mut app, seats).len(), 1);
    assert_mirror_exact(&mut app);

    assert!(app.world_mut().resource_mut::<RemoteNet>().ascend());
    wait_for(&mut app, "the city", |app| {
        phase(app) == Phase::Live && remote(app).net_name() == Some("transit")
    });
    let depot = place_named(&mut app, "Depot");
    let bus = listed(&mut app, depot)[0];
    // Inside the cabin again, unseen: the count stays.
    step_until(&mut app, "the second sit", |_| true);
    assert_eq!(inner_count(&mut app, depot, bus), Some(4));
    assert_eq!(
        token_view(&mut app, bus).and_then(|view| view.inner_count),
        Some(4)
    );
}

/// The log of the net the canvas shows.
fn canvas_log(app: &App) -> &petritype_activity::EventLog {
    let name = app
        .world()
        .resource::<Activities>()
        .canvas_name()
        .expect("a net on the canvas");
    app.world()
        .resource::<Histories>()
        .log(name.as_deref())
        .expect("the canvas's log")
}

/// The canvas's event log, entry by entry with its absolute index.
fn canvas_entries(app: &App) -> Vec<(u64, Logged)> {
    let log = canvas_log(app);
    (log.first()..).zip(log.iter().cloned()).collect()
}

/// The counts the canvas's log leads to through the entry at `at`, place
/// by place, from its base.
fn logged_counts(app: &App, at: u64, places: &[PlaceId]) -> Vec<usize> {
    let log = canvas_log(app);
    let mut standing: Standing = log.base().clone();
    for (index, logged) in (log.first()..).zip(log.iter()) {
        if index > at {
            break;
        }
        standing.advance(&logged.entry);
    }
    places.iter().map(|&place| standing.count(place)).collect()
}

/// The history on by event, as it stands.
fn history_by_event(app: &mut App) {
    if app.world().resource::<History>().mode() != HistoryMode::Events {
        app.world_mut().resource_mut::<History>().toggle_mode();
    }
    if !app.world().resource::<History>().is_on() {
        app.world_mut().resource_mut::<History>().toggle();
    }
    update(app);
}

/// Transcript 05's opening over `transit` with the thumbnail's model, the
/// city held: a boarding, a descent into the bus's cabin, a second
/// boarding while the canvas is inside, the way back up, and a third
/// boarding. The city's log keeps the first boarding's entries at the same
/// positions with the same times, takes the second's as they came, and the
/// third's after them; the history by event, turned on after the trip,
/// starts at the same oldest entry, stands at the newest, and stepped back
/// across the trip shows each entry's counts.
fn keeps_the_citys_history_through_a_trip_inside_the_bus(runner: &Runner) {
    let mut app = spawn_net(runner, "transit", json!({}));
    app.add_plugins(ThumbnailPlugin);
    app.world_mut().resource_mut::<RecordSettings>().motion = false;
    wait_live(&mut app);
    hold_the_city(&mut app);
    let depot = place_named(&mut app, "Depot");
    let bus = listed(&mut app, depot)[0];
    let aboard = |n: usize| move |app: &mut App| inner_count(app, depot, bus) == Some(n + 1);
    step_until(&mut app, "the first boarding", aboard(1));
    let before = canvas_entries(&app);
    assert!(!before.is_empty(), "the boarding logged");

    assert!(
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .descend(depot, bus)
    );
    wait_for(&mut app, "the cabin", |app| {
        phase(app) == Phase::Live && remote(app).net_name() == Some("cabin")
    });
    assert_eq!(app.world().resource::<Activities>().kept().count(), 1);
    let door = place_named(&mut app, "Door");
    let waiting = count_in(&mut app, door);
    step_until(&mut app, "the second boarding, seen inside", move |app| {
        count_in(app, door) == waiting + 1
    });
    assert!(app.world_mut().resource_mut::<RemoteNet>().ascend());
    wait_for(&mut app, "the city", |app| {
        phase(app) == Phase::Live && remote(app).net_name() == Some("transit")
    });

    // The same entries at the same positions with the same times, and the
    // second boarding's after them, taken as it came.
    let after = canvas_entries(&app);
    assert_eq!(&after[..before.len()], &before[..]);
    assert!(
        after[before.len()..].iter().any(|(_, logged)| matches!(
            logged.entry,
            Entry::Launched { .. } | Entry::Landed { .. }
        )),
        "the boarding while inside: {after:?}"
    );
    history_by_event(&mut app);
    let (first, newest) = app
        .world()
        .resource::<History>()
        .range()
        .expect("entries to show");
    assert_eq!(first, before[0].0, "from the same oldest");
    assert_eq!(
        app.world().resource::<History>().position(),
        Some(newest),
        "at the newest"
    );
    for (at, logged) in &before {
        assert_eq!(
            app.world()
                .resource::<History>()
                .events()
                .and_then(|events| events.get(*at)),
            Some(logged),
            "entry {at}"
        );
    }

    // A third boarding: new entries after them, the history holding still.
    let depot = place_named(&mut app, "Depot");
    let bus = listed(&mut app, depot)[0];
    let aboard = move |app: &mut App| inner_count(app, depot, bus) == Some(4);
    step_until(&mut app, "the third boarding", aboard);
    let (_, later) = app
        .world()
        .resource::<History>()
        .range()
        .expect("entries to show");
    assert!(later > newest, "{later} after {newest}");
    assert_eq!(app.world().resource::<History>().position(), Some(newest));

    // Back from the newest across the trip, entry by entry: the position
    // and the fold's counts move, each the log's own.
    let places: Vec<PlaceId> = read(&mut app, |view| {
        view.places().into_iter().map(|place| place.id).collect()
    });
    app.world_mut().resource_mut::<History>().seek(later);
    update(&mut app);
    let mut seen: Vec<Vec<usize>> = Vec::new();
    for at in (first..=later).rev() {
        if at != later {
            app.world_mut().resource_mut::<History>().step_back();
            update(&mut app);
        }
        assert_eq!(app.world().resource::<History>().position(), Some(at));
        let wanted = logged_counts(&app, at, &places);
        let fold: Vec<usize> = {
            let mut history = app.world_mut().resource_mut::<History>();
            let fold = history.fold().expect("a fold");
            places
                .iter()
                .map(|&place| fold.place(place).map_or(0, |p| p.count))
                .collect()
        };
        assert_eq!(fold, wanted, "the fold at {at}");
        seen.push(wanted);
    }
    seen.dedup();
    assert!(
        seen.len() >= 3,
        "the counts change across the trip: {seen:?}"
    );
}

/// The nested id of the first net of `token` in `place` of the loaded net.
fn nested_id_of(app: &mut App, place: &'static str) -> String {
    app.world_mut()
        .run_system_once(move |net: NetReader| {
            let view = net.view();
            let place = view
                .places()
                .into_iter()
                .find(|found| found.name == place)
                .expect("the place");
            let token = view.tokens(place.id)[0];
            view.inner_nets(place.id, token)
                .expect("the token holds a net")[0]
                .nested_id
                .clone()
        })
        .expect("the reader runs")
}

/// Every token a standing counts.
fn total(standing: &Standing) -> usize {
    standing.counts().iter().map(|(_, count)| count).sum()
}

/// Transcript 05's opening over `transit` with the thumbnail's histories,
/// the city held and no view opened: the bus's cabin has a history from its
/// first boarding, kept by its nested id, begun on the state before it (the
/// open door alone, as built) and read once from the runner, each boarding
/// an entry at a position of its own that the city's log never takes; the
/// ferry's cabin, which nothing touched, has none; and the city's history
/// names the bus as holding the cabin.
fn records_every_inner_net_unseen(runner: &Runner) {
    let mut app = spawn_net(runner, "transit", json!({}));
    app.add_plugins(ThumbnailPlugin);
    wait_live(&mut app);
    hold_the_city(&mut app);
    let depot = place_named(&mut app, "Depot");
    let bus = listed(&mut app, depot)[0];
    let cabin = nested_id_of(&mut app, "Depot");
    let ferry = nested_id_of(&mut app, "Harbour");
    assert!(
        app.world()
            .resource::<Histories>()
            .get(Some(&cabin))
            .is_none()
    );
    for aboard in 1..=2 {
        step_until(&mut app, "a boarding", move |app| {
            inner_count(app, depot, bus) == Some(aboard + 1)
        });
    }
    wait_for(&mut app, "the cabin's history", |app| {
        app.world()
            .resource::<Histories>()
            .log(Some(&cabin))
            .is_some_and(|log| log.len() >= 2)
    });
    assert!(remote(&app).inner_views().is_empty(), "no view opened");
    let histories = app.world().resource::<Histories>();
    let log = histories.log(Some(&cabin)).expect("the cabin's");
    assert_eq!(total(log.base()), 1, "the open door, before any boarding");
    assert_eq!(
        total(histories.get(Some(&cabin)).expect("the cabin's").standing()),
        3,
        "two aboard and the door"
    );
    assert!(
        log.iter()
            .all(|logged| matches!(logged.entry, Entry::Added { .. })),
        "{:?}",
        log.iter().collect::<Vec<_>>()
    );
    assert!(
        log.iter().all(|logged| !logged.looks.is_empty()),
        "each passenger's label kept"
    );
    assert!(
        histories.get(Some(&ferry)).is_none(),
        "the idle ferry has none"
    );
    let city = histories.log(None).expect("the city's");
    let cabin_seqs: Vec<u64> = log.iter().map(|logged| logged.seq).collect();
    assert!(
        city.iter().all(|logged| !cabin_seqs.contains(&logged.seq)),
        "one sequence, each position one net's"
    );
    let bus = listed(&mut app, depot)[0];
    assert_eq!(
        app.world()
            .resource::<Histories>()
            .get(None)
            .map(|city| city.carried(bus).to_vec()),
        Some(vec![cabin])
    );
}

/// The history discs of `place` on the canvas, by slot, with the tokens
/// they stand for and where they are drawn.
fn history_discs(app: &mut App, place: PlaceId) -> Vec<(Option<HistoryToken>, Vec2)> {
    let mut query = app
        .world_mut()
        .query::<(&HistoryDisc, Option<&HistoryToken>, &Transform)>();
    let mut found: Vec<(usize, Option<HistoryToken>, Vec2)> = query
        .iter(app.world())
        .filter(|(disc, _, _)| disc.place == place)
        .map(|(disc, named, at)| (disc.slot, named.cloned(), at.translation.truncate()))
        .collect();
    found.sort_by_key(|(slot, _, _)| *slot);
    found
        .into_iter()
        .map(|(_, named, at)| (named, at))
        .collect()
}

/// The count of every place of the history's fold, together.
fn folded_total(app: &mut App) -> usize {
    let mut history = app.world_mut().resource_mut::<History>();
    let fold = history.fold().expect("a fold");
    (0..fold.place_count())
        .filter_map(|k| u32::try_from(k).ok())
        .map(|k| fold.place(PlaceId::new(k)).map_or(0, |p| p.count))
        .sum()
}

/// Transcript 05's opening over `transit` with the thumbnail's histories,
/// the city held: two boardings, then the history by event rewound to the
/// city's entry where the first boarding landed, the bus passed on back to
/// `Depot` before the second boarding takes it. The
/// bus's disc at `Depot` stands for the bus: named, its label then, and
/// ringed for the cabin it held. A double-click on it opens the cabin at
/// the same moment, drawn from what the history kept of it (its shape from
/// the one read of its state the record made, and its log): the open door
/// and one aboard.
/// A step back inside moves the moment to before the cabin's first
/// boarding, the open door alone, and Up comes back to the city at it.
fn opens_the_buses_cabin_from_the_history_at_its_moment(runner: &Runner) {
    let mut app = spawn_net(runner, "transit", json!({}));
    app.add_plugins(ThumbnailPlugin);
    app.world_mut().resource_mut::<RecordSettings>().motion = false;
    wait_live(&mut app);
    hold_the_city(&mut app);
    let depot = place_named(&mut app, "Depot");
    let bus = listed(&mut app, depot)[0];
    let cabin = nested_id_of(&mut app, "Depot");
    for aboard in 1..=2 {
        step_until(&mut app, "a boarding", move |app| {
            inner_count(app, depot, bus) == Some(aboard + 1)
        });
    }
    wait_for(&mut app, "the cabin's history", |app| {
        app.world()
            .resource::<Histories>()
            .log(Some(&cabin))
            .is_some_and(|log| log.len() >= 2)
    });
    let cabin_seqs: Vec<u64> = app
        .world()
        .resource::<Histories>()
        .log(Some(&cabin))
        .expect("the cabin's")
        .iter()
        .map(|logged| logged.seq)
        .collect();
    // The bus stands in `Depot` once the first boarding has landed, and
    // the second takes it until it lands too.
    let city = app
        .world()
        .resource::<Histories>()
        .log(None)
        .expect("the city's");
    let landed = city
        .iter()
        .filter(|logged| logged.seq < cabin_seqs[1] && matches!(logged.entry, Entry::Landed { .. }))
        .map(|logged| logged.seq)
        .next_back()
        .expect("the first boarding landed before the second reached the cabin");
    let at = city.index_at(landed).expect("the city's entry");
    // The side panel open on the bus's cabin, live, before the history is
    // on: no disc of the history in it.
    let (_, pane) = panel_on(
        &mut app,
        Selection::Token {
            place: depot,
            token: bus,
        },
    );
    assert_eq!(pane_discs(&mut app, pane), 0, "live");
    history_by_event(&mut app);
    app.world_mut().resource_mut::<History>().seek(at);
    update(&mut app);
    update(&mut app);
    let moment = app
        .world()
        .resource::<History>()
        .moment()
        .expect("a moment");
    assert!(
        cabin_seqs[0] <= moment && moment < cabin_seqs[1],
        "{moment} in {cabin_seqs:?}"
    );
    // The pane shows the cabin at the moment too, from its own log: the
    // open door and one aboard, where live there are two aboard; a step of
    // the city moves it, and a step back brings it back (DESIGN §3.14).
    assert_eq!(
        pane_discs(&mut app, pane),
        total_at_the_moment(&app, &cabin)
    );
    assert_eq!(
        pane_discs(&mut app, pane),
        2,
        "the open door and one aboard"
    );
    app.world_mut().resource_mut::<History>().step_forward();
    update(&mut app);
    update(&mut app);
    assert_eq!(
        pane_discs(&mut app, pane),
        total_at_the_moment(&app, &cabin)
    );
    app.world_mut().resource_mut::<History>().step_back();
    update(&mut app);
    update(&mut app);
    assert_eq!(app.world().resource::<History>().moment(), Some(moment));
    panel_off(&mut app);
    let discs = history_discs(&mut app, depot);
    let (named, drawn) = discs
        .iter()
        .find(|(named, _)| named.as_ref().is_some_and(|named| named.token == bus))
        .cloned()
        .expect("a disc stands for the bus");
    let named = named.expect("named");
    assert_eq!(
        named.nets,
        std::slice::from_ref(&cabin),
        "ringed for its cabin"
    );
    assert!(named.label.is_some(), "with the label it had");

    // A double-click on it: the cabin, at the same moment.
    for _ in 0..2 {
        app.world_mut().write_message(CanvasClick { world: drawn });
        update(&mut app);
    }
    wait_for(&mut app, "the cabin", |app| {
        phase(app) == Phase::Live && remote(app).net_name() == Some("cabin")
    });
    wait_for(&mut app, "the cabin's history on the canvas", |app| {
        app.world().resource::<History>().range().is_some()
    });
    update(&mut app);
    assert_eq!(app.world().resource::<History>().moment(), Some(moment));
    assert_eq!(folded_total(&mut app), 2, "the open door and one aboard");
    // A step back inside: before the cabin's first boarding.
    app.world_mut().resource_mut::<History>().step_back();
    update(&mut app);
    assert!(app.world().resource::<History>().at_base());
    let before = app
        .world()
        .resource::<History>()
        .moment()
        .expect("a moment");
    assert!(before < cabin_seqs[0]);
    assert_eq!(folded_total(&mut app), 1, "the open door alone");
    // Up: the city at that moment.
    assert!(app.world_mut().resource_mut::<RemoteNet>().ascend());
    wait_for(&mut app, "the city", |app| {
        phase(app) == Phase::Live && remote(app).net_name() == Some("transit")
    });
    update(&mut app);
    update(&mut app);
    assert_eq!(app.world().resource::<History>().moment(), Some(before));
    let city = app
        .world()
        .resource::<Histories>()
        .log(None)
        .expect("the city's");
    let shown = app.world().resource::<History>();
    match city.index_at(before) {
        Some(index) => assert_eq!(shown.position(), Some(index)),
        None => assert!(shown.at_base()),
    }
}

/// `transit` live and held ([`HOLDS`]), and the bus at `Depot`: its place
/// and token.
fn held_transit(runner: &Runner) -> (App, PlaceId, TokenId) {
    let mut app = spawn_net(runner, "transit", json!({}));
    wait_live(&mut app);
    hold_the_city(&mut app);
    let depot = place_named(&mut app, "Depot");
    let bus = listed(&mut app, depot)[0];
    (app, depot, bus)
}

/// Where a token of the canvas is drawn.
fn drawn_at(app: &mut App, id: TokenId) -> Vec2 {
    let mut query = app
        .world_mut()
        .query_filtered::<(&TokenView, &Transform), Without<InPane>>();
    query
        .iter(app.world())
        .find(|(view, _)| view.id == id)
        .map(|(_, at)| at.translation.truncate())
        .expect("the token is drawn")
}

/// How many tokens a place of an inner view's net holds, by name.
fn inner_count_in(app: &App, view: InnerViewId, name: &str) -> Option<usize> {
    let net = remote(app).inner_net_view(view)?;
    let place = net.places().into_iter().find(|place| place.name == name)?;
    Some(net.count(place.id))
}

fn descends_into_a_cabin_by_double_click(runner: &Runner) {
    let (mut app, _depot, bus) = held_transit(runner);
    let at = drawn_at(&mut app, bus);
    for _ in 0..2 {
        app.world_mut().write_message(CanvasClick { world: at });
        update(&mut app);
    }
    wait_for(&mut app, "the cabin", |app| {
        phase(app) == Phase::Live && remote(app).net_name() == Some("cabin")
    });
    let open = place_named(&mut app, "Doors Open");
    assert_eq!(count_in(&mut app, open), 1, "the front door, open");
    assert_eq!(
        remote(&app)
            .breadcrumb()
            .as_deref()
            .map(|crumb| crumb.starts_with("transit > Depot/#")),
        Some(true)
    );
    assert_mirror_exact(&mut app);
}

fn the_side_panel_shows_the_cabin_while_the_city_steps(runner: &Runner) {
    let (mut app, depot, bus) = held_transit(runner);
    app.world_mut().resource_mut::<SidePanel>().open = true;
    *app.world_mut().resource_mut::<Selection>() = Selection::Token {
        place: depot,
        token: bus,
    };
    wait_for(&mut app, "the panel's cabin", |app| {
        let panel = app.world().resource::<SidePanel>();
        panel.view().is_some_and(|view| {
            remote(app).inner_status(view) == Some(InnerStatus::Live)
                && app
                    .world()
                    .get::<Pane>(panel.pane().expect("a pane"))
                    .and_then(Pane::built)
                    == Some(view)
        })
    });
    let view = app.world().resource::<SidePanel>().view().expect("a view");
    assert_eq!(inner_count_in(&app, view, "Door"), Some(0));
    // The city steps: `Board Depot` puts a passenger at the cabin's door.
    step_until(&mut app, "a boarding seen inside", move |app| {
        inner_count_in(app, view, "Door") == Some(1)
    });
    wait_for(&mut app, "the outer firing named", move |app| {
        app.world().resource::<OuterNotes>().text(view).as_deref() == Some("outer: Board Depot")
    });
    assert_eq!(
        remote(&app).inner_fired(view).map(|(_, outer)| outer),
        Some(1)
    );
    let line = {
        let panel = app.world().resource::<SidePanel>();
        panel.status_line(Some(remote(&app)), app.world().resource::<OuterNotes>())
    };
    assert!(
        line.contains("outer: Board Depot") && line.contains("| 1 outer"),
        "{line}"
    );
    let pane = app.world().resource::<SidePanel>().pane().expect("a pane");
    let drawn: HashSet<TokenId> = {
        let mut query = app.world_mut().query::<(&TokenView, &InPane)>();
        query
            .iter(app.world())
            .filter(|(_, in_pane)| in_pane.0 == pane)
            .map(|(view, _)| view.id)
            .collect()
    };
    let known: HashSet<TokenId> = {
        let net = remote(&app).inner_net_view(view).expect("live");
        net.places()
            .iter()
            .flat_map(|place| net.tokens(place.id))
            .collect()
    };
    assert_eq!(drawn, known, "the pane draws the cabin's tokens");
    assert_eq!(
        remote(&app).net_name(),
        Some("transit"),
        "the canvas stays on the city"
    );
    assert_mirror_exact(&mut app);
}

fn peeks_into_the_bus(runner: &Runner) {
    let (mut app, depot, bus) = held_transit(runner);
    let nested_id = read(&mut app, |view| {
        let depot = view
            .places()
            .into_iter()
            .find(|place| place.name == "Depot")
            .expect("a depot");
        let bus = view.tokens(depot.id)[0];
        view.inner_nets(depot.id, bus).expect("its cabin")[0]
            .nested_id
            .clone()
    });
    *app.world_mut().resource_mut::<Selection>() = Selection::Token {
        place: depot,
        token: bus,
    };
    let id = nested_id.clone();
    wait_for(&mut app, "the peek", move |app| {
        remote(app).peek_answer(&id).is_some()
    });
    let peek = remote(&app)
        .peek_answer(&nested_id)
        .cloned()
        .expect("answered");
    let counts: Vec<(&str, usize)> = peek
        .places
        .iter()
        .map(|(name, count)| (name.as_str(), *count))
        .collect();
    assert_eq!(
        counts,
        [
            ("Door", 0),
            ("Seats", 0),
            ("Standing", 0),
            ("Announcements", 0),
            ("Doors Open", 1),
            ("Doors Closed", 0)
        ]
    );
    assert!(
        peek.enabled.contains(&"Close Doors".to_string()),
        "nobody aboard: the doors may close; {:?}",
        peek.enabled
    );
}

fn opens_a_window_on_the_ferry_while_the_canvas_shows_the_bus(runner: &Runner) {
    let (mut app, depot, bus) = held_transit(runner);
    let harbour = place_named(&mut app, "Harbour");
    let ferry = listed(&mut app, harbour)[0];
    assert!(
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .descend(depot, bus)
    );
    wait_for(&mut app, "the cabin", |app| {
        phase(app) == Phase::Live && remote(app).net_name() == Some("cabin")
    });
    app.world_mut().write_message(OpenInnerWindow {
        place: harbour,
        token: ferry,
    });
    wait_for(&mut app, "the ferry's window", |app| {
        app.world()
            .resource::<InnerWindows>()
            .iter()
            .next()
            .is_some_and(|window| remote(app).inner_status(window.view) == Some(InnerStatus::Live))
    });
    let window = app
        .world()
        .resource::<InnerWindows>()
        .iter()
        .next()
        .cloned()
        .expect("a window");
    assert_eq!(app.world().resource::<InnerWindows>().len(), 1);
    assert!(
        remote(&app)
            .inner_address(window.view)
            .is_some_and(|address| matches!(
                &address.path[..],
                [PathStep::Token { place, .. }] if place == "Harbour"
            )),
        "{:?}",
        remote(&app).inner_address(window.view)
    );
    assert_eq!(
        inner_count_in(&app, window.view, "Doors Open"),
        Some(2),
        "bow and stern"
    );
    assert!(
        inner_count_in(&app, window.view, "Lower Deck").is_some(),
        "a deck"
    );
    assert_eq!(
        remote(&app).net_name(),
        Some("cabin"),
        "the canvas stays on the bus"
    );
    assert_ne!(remote(&app).shown_inner(), Some(window.view));
    assert_mirror_exact(&mut app);
}

/// The species of the drawn tokens, by place name: the token entities the
/// token filter does not hide, sorted.
fn drawn_species(app: &mut App) -> Vec<(String, String)> {
    let shown: Vec<(PlaceId, TokenId)> = {
        let mut query = app
            .world_mut()
            .query_filtered::<&TokenView, Without<FilteredOut>>();
        query
            .iter(app.world())
            .map(|view| (view.place, view.id))
            .collect()
    };
    let mut drawn: Vec<(String, String)> = app
        .world_mut()
        .run_system_once(move |net: NetReader| {
            let view = net.view();
            shown
                .iter()
                .map(|&(place, token)| {
                    let name = view.place(place).map(|p| p.name).unwrap_or_default();
                    let species = view
                        .keys(place, token)
                        .and_then(|keys| keys.get("species").map(ToString::to_string))
                        .unwrap_or_default();
                    (name, species)
                })
                .collect::<Vec<_>>()
        })
        .expect("the reader runs");
    drawn.sort();
    drawn
}

/// `(matching, count)` of the place called `name`, as its label reads it.
fn matching_of(app: &mut App, name: &'static str) -> (usize, usize) {
    let place = place_named(app, name);
    app.world_mut()
        .run_system_once(move |net: NetReader, hidden: Res<HiddenTokens>| {
            let view = net.view();
            (hidden.matching(&view, place), view.count(place))
        })
        .expect("the reader runs")
}

/// The spec's done-when (`TOKEN_QUERYING_AND_FILTERING.md` R4) against the
/// real process: the `Mammal` tab shows the eight mammals only, the counts
/// read `matching / count`, the banner's count is the twelve hidden, and
/// with `season` at its Autumn default a step migrates the robin while the
/// filter stands, the robin hidden throughout.
fn filters_wildlife_through_the_mammal_tab(runner: &Runner) {
    let mut app = spawn_net(runner, "wildlife", json!({}));
    let started = Instant::now();
    loop {
        update(&mut app);
        match phase(&app) {
            Phase::Live => break,
            Phase::Closed(reason) if reason.contains("no net named") => {
                eprintln!(
                    "skipping: {reason}; the runner's example binary predates the keys, rebuild \
                     it with `cargo build --manifest-path ../petritype-rs/Cargo.toml -p \
                     petritype-runner --example parcel_runner`"
                );
                return;
            }
            Phase::Closed(reason) => panic!("closed: {reason}"),
            _ => {}
        }
        assert!(started.elapsed() < PATIENCE, "timed out going live");
        std::thread::sleep(NAP);
    }
    if !wildlife_second_edition(&mut app) {
        return;
    }
    {
        let mut filter = app.world_mut().resource_mut::<TokenFilter>();
        filter.set_tabs(Some("class".into()));
        filter.select_tab(Some("Mammal".into()));
    }
    update(&mut app);
    let mammals: Vec<(String, String)> = [
        ("Forest", "Deer"),
        ("Forest", "Fox"),
        ("Savanna", "Lion"),
        ("Savanna", "Zebra"),
        ("Tundra", "Arctic Hare"),
        ("Tundra", "Fox"),
        ("Tundra", "Lemming"),
        ("Wetland", "Otter"),
    ]
    .map(|(place, species)| (place.to_string(), species.to_string()))
    .to_vec();
    assert_eq!(drawn_species(&mut app), mammals);
    for (place, counts) in [
        ("Forest", (2, 4)),
        ("Wetland", (1, 4)),
        ("Savanna", (2, 4)),
        ("Reef", (0, 4)),
        ("Tundra", (3, 4)),
        ("Migrating", (0, 0)),
    ] {
        assert_eq!(matching_of(&mut app, place), counts, "{place}");
    }
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 12);

    let migrating = place_named(&mut app, "Migrating");
    step_until(&mut app, "the robin to migrate", move |app| {
        count_in(app, migrating) == 1
    });
    assert_eq!(drawn_species(&mut app), mammals, "the filter stands");
    assert_eq!(matching_of(&mut app, "Forest"), (2, 3));
    assert_eq!(matching_of(&mut app, "Migrating"), (0, 1));
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 12);
    assert_eq!(
        app.world().resource::<TokenFilter>().tab,
        Some("Mammal".into())
    );
    assert_mirror_exact(&mut app);
}

/// Waits for `wildlife` to go live, or says the example binary predates
/// the keys; `false` when it does.
fn wildlife_live(app: &mut App) -> bool {
    let started = Instant::now();
    loop {
        update(app);
        match phase(app) {
            Phase::Live => return true,
            Phase::Closed(reason) if reason.contains("no net named") => {
                eprintln!(
                    "skipping: {reason}; the runner's example binary predates the keys, rebuild \
                     it with `cargo build --manifest-path ../petritype-rs/Cargo.toml -p \
                     petritype-runner --example parcel_runner`"
                );
                return false;
            }
            Phase::Closed(reason) => panic!("closed: {reason}"),
            _ => {}
        }
        assert!(started.elapsed() < PATIENCE, "timed out going live");
        std::thread::sleep(NAP);
    }
}

/// Whether the live `wildlife` is its second edition (twenty species, the
/// Forest holding four; petritype-rs `cd9475d`), which these tests expect.
/// A binary carrying the first edition says so and `false` comes back, so
/// a main checkout from before it still passes.
fn wildlife_second_edition(app: &mut App) -> bool {
    if matching_of(app, "Forest").1 == 4 {
        return true;
    }
    eprintln!(
        "skipping: the runner's example binary carries the first edition of wildlife; \
         rebuild it from petritype-rs at or after cd9475d, or set PETRITYPE_RUNNER_BIN"
    );
    false
}

/// The projection against the real process: the Mammal tab projected, the
/// mirror holds the eight mammals alone with every count true, a migration
/// of the hidden robin keeps them true, and ending the projection brings
/// the hidden tokens back.
fn projects_wildlife_through_the_mammal_tab(runner: &Runner) {
    let mut app = spawn_net(runner, "wildlife", json!({}));
    if !wildlife_live(&mut app) || !wildlife_second_edition(&mut app) {
        return;
    }
    {
        let mut filter = app.world_mut().resource_mut::<TokenFilter>();
        filter.set_tabs(Some("class".into()));
        filter.select_tab(Some("Mammal".into()));
        filter.projected = true;
    }
    wait_for(&mut app, "the projected state", |app| {
        remote(app).is_projected() && phase(app) == Phase::Live && marking(app).len() == 8
    });
    let mammals: Vec<(String, String)> = [
        ("Forest", "Deer"),
        ("Forest", "Fox"),
        ("Savanna", "Lion"),
        ("Savanna", "Zebra"),
        ("Tundra", "Arctic Hare"),
        ("Tundra", "Fox"),
        ("Tundra", "Lemming"),
        ("Wetland", "Otter"),
    ]
    .map(|(place, species)| (place.to_string(), species.to_string()))
    .to_vec();
    assert_eq!(drawn_species(&mut app), mammals);
    for (place, counts) in [
        ("Forest", (2, 4)),
        ("Wetland", (1, 4)),
        ("Savanna", (2, 4)),
        ("Reef", (0, 4)),
        ("Tundra", (3, 4)),
        ("Migrating", (0, 0)),
    ] {
        assert_eq!(matching_of(&mut app, place), counts, "{place}");
    }
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 12);

    let migrating = place_named(&mut app, "Migrating");
    step_until(&mut app, "the hidden robin to migrate", move |app| {
        count_in(app, migrating) == 1
    });
    wait_for(&mut app, "the forest's count", |app| {
        matching_of(app, "Forest") == (2, 3)
    });
    assert_eq!(matching_of(&mut app, "Migrating"), (0, 1));
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 12);
    assert_eq!(drawn_species(&mut app), mammals, "no hidden token drawn");
    assert_eq!(marking(&mut app).len(), 8);

    app.world_mut().resource_mut::<TokenFilter>().projected = false;
    wait_for(&mut app, "the hidden tokens back", |app| {
        !remote(app).is_projected() && phase(app) == Phase::Live && marking(app).len() == 20
    });
    assert_eq!(drawn_species(&mut app), mammals, "the view filters them");
    assert_mirror_exact(&mut app);
}

/// Waits for `net` to go live, or says that the runner predates it: an
/// example binary with no such net, or a Python checkout with no such
/// module, which is how either reads from before the split of 2026-10-16
/// for `traffic-light`; `false` when it does.
fn live_or_skip(app: &mut App, net: &str) -> bool {
    let started = Instant::now();
    loop {
        update(app);
        match phase(app) {
            Phase::Live => return true,
            Phase::Closed(reason) if reason.contains("no net named") => {
                eprintln!(
                    "skipping: {reason}; the runner's example binary predates `{net}`, rebuild \
                     it from petritype-rs at or after the traffic light with `cargo build \
                     --manifest-path ../petritype-rs/Cargo.toml -p petritype-runner --example \
                     parcel_runner`, or set PETRITYPE_RUNNER_BIN"
                );
                return false;
            }
            Phase::Closed(reason)
                if remote(app)
                    .log()
                    .any(|line| line.contains("No module named")) =>
            {
                eprintln!(
                    "skipping: {reason}; the Python checkout has no module carrying `{net}`, \
                     which petritype has from the traffic light on"
                );
                return false;
            }
            Phase::Closed(reason) => panic!("closed: {reason}"),
            _ => {}
        }
        assert!(started.elapsed() < PATIENCE, "timed out going live");
        std::thread::sleep(NAP);
    }
}

/// Whether the live `shop` is the priced shop (protocol §11, one shop
/// since stage 2, round 6c), which the script expects. A runner carrying a
/// shop from before, of plain strings with `Discounts Applied`, says so and
/// `false` comes back, so a main checkout from before still passes.
fn shop_priced(app: &mut App) -> bool {
    let names: Vec<String> = read(app, |view| {
        view.places().into_iter().map(|place| place.name).collect()
    });
    if names == SHOP_PLACES {
        return true;
    }
    eprintln!(
        "skipping: the runner carries a shop from before the priced shop (places {names:?}); \
         rebuild it from petritype-rs, or point PETRITYPE_PYTHON_RUNNER at petritype, at or \
         after stage 2, round 6c"
    );
    false
}

/// `inject` over the pipe of a string token, the place named from
/// `places`, waiting until the view lists the token.
fn inject_over_the_pipe(places: &'static [&'static str]) -> impl FnMut(&mut App, PlaceId, &str) {
    let mut inject = inject_json_over_the_pipe(places);
    move |app, place, value| inject(app, place, json!(value))
}

/// `inject` over the pipe of a token given as JSON, the place named from
/// `places`, waiting until the view lists the token.
fn inject_json_over_the_pipe(
    places: &'static [&'static str],
) -> impl FnMut(&mut App, PlaceId, Value) {
    move |app, place, value| {
        let before = count_in(app, place);
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .request(
                "inject",
                json!({"place": places[place.index() as usize], "token": value}),
            )
            .expect("sent");
        wait_for(app, "the injected token", move |app| {
            count_in(app, place) == before + 1
        });
    }
}

/// The conformance net `levels` against the real process (protocol §11,
/// §12.7): a view of each level opened beside the world, as the side
/// panel and a window open them, then the stated run one step at a time:
/// each hero in turn entering level 1 through its lobby, walking in,
/// fighting and winning; each climbing into level 2 and the same again;
/// and all three leaving. After every step the world's counts, the boxes'
/// counts inside and the levels' own places are where the run says, the
/// two views of each port agree, and no net was read whole again: each was
/// told every change, at the stamp given for it. Then a step fires
/// nothing.
fn climbs_the_levels(runner: &Runner) {
    let mut app = spawn_net(runner, "levels", json!({}));
    if !live_or_skip(&mut app, "levels") {
        return;
    }
    let views = [PlaceId::new(1), PlaceId::new(4)].map(|place| {
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .open_subnet(None, place)
            .expect("a level's view opens")
    });
    wait_for(&mut app, "both levels' views", move |app| {
        views
            .iter()
            .all(|&view| remote(app).inner_status(view) == Some(InnerStatus::Live))
    });
    assert_eq!(whereabouts(&mut app, views), levels_seeded());
    assert_eq!(assert_ports_agree(&mut app), 2);
    let before = epochs(&app, &views);
    for (firing, expected) in levels_story() {
        let wanted = expected.clone();
        step_until(&mut app, firing, move |app| {
            whereabouts(app, views) == wanted
        });
        assert_eq!(whereabouts(&mut app, views), expected, "after {firing}");
        assert_eq!(assert_ports_agree(&mut app), 2, "after {firing}");
        assert_eq!(
            epochs(&app, &views),
            before,
            "nothing read whole again, after {firing}"
        );
    }
    let fired = read(&mut app, |view| view.counts().landed);
    step_until(&mut app, "a step that fires nothing", |_| true);
    assert_eq!(read(&mut app, |view| view.counts().landed), fired);
    assert_eq!(whereabouts(&mut app, views), levels_done());
}

/// On `levels` with the thumbnail's histories and no view opened: Ada
/// enters `Level 1` and walks in. The level has a history from the arrival
/// its world told, begun on its empty lobby, and its own firing after it,
/// by the one sequence; the world's has her leaving the lobby, its port, at
/// that firing's position. The world's history rewound to the moment she
/// stood in the lobby, the level's box opens the level there: one hero in
/// the lobby, none in the arena.
fn opens_a_level_from_the_history_at_its_moment(runner: &Runner) {
    let mut app = spawn_net(runner, "levels", json!({}));
    app.add_plugins(ThumbnailPlugin);
    app.world_mut().resource_mut::<RecordSettings>().motion = false;
    if !live_or_skip(&mut app, "levels") {
        return;
    }
    let level_1 = place_named(&mut app, "Level 1");
    let level_id = app
        .world_mut()
        .run_system_once(move |net: NetReader| net.view().subnet(level_1).map(|net| net.nested_id))
        .expect("the reader runs")
        .expect("level 1 holds its subnet");
    let door = place_named(&mut app, "Door");
    step_until(&mut app, "Enter", move |app| count_in(app, door) == 2);
    wait_for(&mut app, "the level's history, a firing inside", |app| {
        step_requested(app);
        app.world()
            .resource::<Histories>()
            .log(Some(&level_id))
            .is_some_and(|log| {
                log.iter()
                    .any(|logged| matches!(logged.entry, Entry::Landed { .. }))
            })
    });
    assert!(remote(&app).inner_views().is_empty(), "no view opened");
    let level_log = app
        .world()
        .resource::<Histories>()
        .log(Some(&level_id))
        .expect("the level's");
    assert_eq!(total(level_log.base()), 0, "an empty level before the hero");
    assert!(
        matches!(
            level_log.get(level_log.first()).map(|l| &l.entry),
            Some(Entry::Added { .. })
        ),
        "the arrival its world told first: {:?}",
        level_log.iter().collect::<Vec<_>>()
    );
    let arrived = level_log
        .get(level_log.first())
        .map(|logged| logged.seq)
        .expect("the arrival");
    let walked_in = level_log
        .iter()
        .find(|logged| !matches!(logged.entry, Entry::Added { .. }))
        .map(|logged| logged.seq)
        .expect("the walk in");
    // The walk in took her from the lobby, a port and so a place of the
    // world's too: the world's log has it at the same position, and no
    // correction of a count.
    let world_log = app
        .world()
        .resource::<Histories>()
        .log(None)
        .expect("the world's");
    assert!(
        world_log
            .iter()
            .any(|logged| logged.seq == walked_in && matches!(logged.entry, Entry::Removed { .. })),
        "{:?}",
        world_log.iter().collect::<Vec<_>>()
    );
    assert!(
        !world_log
            .iter()
            .any(|logged| matches!(logged.entry, Entry::Count { .. })),
        "{:?}",
        world_log.iter().collect::<Vec<_>>()
    );
    let at = app
        .world()
        .resource::<Histories>()
        .log(None)
        .and_then(|world| world.index_at(walked_in - 1))
        .expect("a world entry between the arrival and the walk in");
    history_by_event(&mut app);
    app.world_mut().resource_mut::<History>().seek(at);
    update(&mut app);
    update(&mut app);
    let moment = app
        .world()
        .resource::<History>()
        .moment()
        .expect("a moment");
    assert!(
        arrived <= moment && moment < walked_in,
        "{arrived} <= {moment} < {walked_in}"
    );
    // The side panel on the level, opened from the history: the hero in
    // its lobby then (DESIGN §3.14).
    let (view, pane) = panel_on(&mut app, Selection::Place(level_1));
    wait_for(&mut app, "the level's pane at the moment", |app| {
        pane_discs(app, pane) == 1
    });
    assert_eq!(
        pane_discs(&mut app, pane),
        total_at_the_moment(&app, &level_id)
    );
    // Up at the panel's root stays, and says why; a new selection on the
    // canvas, the other level, takes the panel there, at its new root.
    app.world_mut().resource_mut::<SidePanel>().request_up();
    update(&mut app);
    assert_eq!(app.world().resource::<SidePanel>().view(), Some(view));
    let line = app
        .world()
        .resource::<SidePanel>()
        .status_line(Some(remote(&app)), app.world().resource::<OuterNotes>());
    assert!(
        line.ends_with("the side panel is at the net it was opened on"),
        "{line}"
    );
    let level_2 = place_named(&mut app, "Level 2");
    let (other, _) = panel_on(&mut app, Selection::Place(level_2));
    assert_ne!(other, view);
    assert!(app.world().resource::<SidePanel>().at_root());
    panel_off(&mut app);
    assert!(
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .descend_subnet(level_1)
    );
    wait_for(&mut app, "the level", move |app| {
        phase(app) == Phase::Live
            && remote(app)
                .address()
                .map(|address| address.nested_id.as_str())
                == Some(level_id.as_str())
    });
    wait_for(&mut app, "the level's history on the canvas", |app| {
        app.world().resource::<History>().range().is_some()
    });
    update(&mut app);
    assert_eq!(app.world().resource::<History>().moment(), Some(moment));
    let (lobby, arena) = (
        place_named(&mut app, "Lobby"),
        place_named(&mut app, "Arena"),
    );
    let folded = |app: &mut App, place: PlaceId| {
        let mut history = app.world_mut().resource_mut::<History>();
        history
            .fold()
            .and_then(|fold| fold.place(place))
            .map_or(0, |p| p.count)
    };
    assert_eq!(folded(&mut app, lobby), 1, "the hero in the lobby then");
    assert_eq!(folded(&mut app, arena), 0, "none in the arena yet");
}

/// The count of `place` in the history's fold.
fn folded_count(app: &mut App, place: PlaceId) -> usize {
    let mut history = app.world_mut().resource_mut::<History>();
    history
        .fold()
        .and_then(|fold| fold.place(place))
        .map_or(0, |p| p.count)
}

/// Two clicks at `world`, a frame apart, and a frame more: a double-click.
fn double_click_at(app: &mut App, world: Vec2) {
    for _ in 0..2 {
        app.world_mut().write_message(CanvasClick { world });
        update(app);
    }
    update(app);
}

/// Where the canvas's layout puts the box of `place`.
fn box_of(app: &mut App, place: PlaceId) -> Vec2 {
    app.world()
        .resource::<LayoutRes>()
        .position_of_place(place)
        .map(ToBevy::to_bevy)
        .expect("the place is laid out")
}

/// The counts of `places` the history of `net` gives at the moment the
/// history shows: its base advanced by each entry up to the moment, or its
/// base alone where the history stands before its first entry.
fn counts_at_the_moment(app: &App, net: &str, places: &[PlaceId]) -> Vec<usize> {
    let history = app.world().resource::<History>();
    let log = app
        .world()
        .resource::<Histories>()
        .log(Some(net))
        .expect("its log");
    let mut standing = log.base().clone();
    if !history.at_base() {
        let moment = history.moment().expect("a moment");
        for logged in log.iter().take_while(|logged| logged.seq <= moment) {
            standing.advance(&logged.entry);
        }
    }
    places.iter().map(|&place| standing.count(place)).collect()
}

/// The history discs a pane draws, all its places together.
fn pane_discs(app: &mut App, pane: Entity) -> usize {
    let mut query = app.world_mut().query::<(&HistoryDisc, &InPane)>();
    query
        .iter(app.world())
        .filter(|(_, in_pane)| in_pane.0 == pane)
        .count()
}

/// The side panel unfolded on `selection` of the canvas, once its net is
/// in: its view and its pane.
fn panel_on(app: &mut App, selection: Selection) -> (InnerViewId, Entity) {
    app.world_mut().resource_mut::<SidePanel>().open = true;
    *app.world_mut().resource_mut::<Selection>() = selection;
    wait_for(app, "the side panel's net", |app| {
        let panel = app.world().resource::<SidePanel>();
        panel.pane().is_some()
            && panel
                .view()
                .is_some_and(|view| remote(app).inner_status(view) == Some(InnerStatus::Live))
    });
    let panel = app.world().resource::<SidePanel>();
    (panel.view().expect("a view"), panel.pane().expect("a pane"))
}

/// The side panel folded away.
fn panel_off(app: &mut App) {
    app.world_mut().resource_mut::<SidePanel>().open = false;
    update(app);
}

/// How many tokens the history of `net` counts at the history's moment,
/// all its places together: its base, advanced by each entry up to the
/// moment.
fn total_at_the_moment(app: &App, net: &str) -> usize {
    let moment = app
        .world()
        .resource::<History>()
        .moment()
        .expect("a moment");
    let log = app
        .world()
        .resource::<Histories>()
        .log(Some(net))
        .expect("its log");
    let mut standing = log.base().clone();
    for logged in log.iter().take_while(|logged| logged.seq <= moment) {
        standing.advance(&logged.entry);
    }
    total(&standing)
}

/// The key the canvas's net has in the histories.
fn canvas_key(app: &App) -> Option<Option<String>> {
    app.world().resource::<Activities>().canvas_name()
}

/// `harbour` with the thumbnail's histories (protocol §11): the ship stows
/// its crate in its hold, the hold settles it, the ship sails and is
/// scrapped, each step waited for so that each inner net's state is read
/// while it lives. The ship and its hold are gone. The harbour's history
/// rewound to before the ship sailed, the ship's disc at `Quay` opens it
/// from what the history kept, at the same moment, its crate stowed; its
/// hold's box opens the hold the same way, the crate settled in its bay,
/// and a step back inside shows it at the hatch. Nothing is asked of the
/// runner about either. Up twice comes back to the harbour at that moment,
/// the ship at the quay. Down both again and the history off, neither
/// lives: the canvas goes up to the harbour and the status line says so.
fn opens_a_scrapped_ship_and_its_hold_from_the_history(runner: &Runner) {
    let mut app = spawn_net(runner, "harbour", json!({}));
    app.add_plugins(ThumbnailPlugin);
    app.world_mut().resource_mut::<RecordSettings>().motion = false;
    if !live_or_skip(&mut app, "harbour") {
        return;
    }
    let (quay, sea) = (place_named(&mut app, "Quay"), place_named(&mut app, "Sea"));
    let ship = nested_id_of(&mut app, "Quay");
    let log_len = |app: &App, net: &str| {
        app.world()
            .resource::<Histories>()
            .log(Some(net))
            .map_or(0, |log| log.len())
    };
    let ship_id = ship.clone();
    step_until(&mut app, "Stow", move |app| log_len(app, &ship_id) >= 1);
    let hold = app
        .world()
        .resource::<Histories>()
        .nets()
        .find_map(|(net, _)| net.filter(|net| *net != ship).map(str::to_string))
        .expect("the hold's history, from the crate its ship stowed");
    let logged = |hold: String, entry: fn(&Entry) -> bool| {
        move |app: &mut App| {
            app.world()
                .resource::<Histories>()
                .log(Some(&hold))
                .is_some_and(|log| log.iter().any(|logged| entry(&logged.entry)))
        }
    };
    // Settle waits for its launch: a step reserves it, and a launch
    // addressed to the hold lands it.
    step_until(
        &mut app,
        "Settle reserved",
        logged(hold.clone(), |entry| {
            matches!(entry, Entry::Reserved { .. })
        }),
    );
    app.world_mut()
        .resource_mut::<RemoteNet>()
        .request(
            "launch",
            json!({"transition": "Settle", "nested_id": hold.clone()}),
        )
        .expect("sent");
    wait_for(
        &mut app,
        "Settle",
        logged(hold.clone(), |entry| matches!(entry, Entry::Landed { .. })),
    );
    step_until(&mut app, "Sail", move |app| count_in(app, sea) == 1);
    step_until(&mut app, "Scrap", move |app| count_in(app, sea) == 0);
    assert_eq!(count_in(&mut app, quay), 0, "the ship is gone");

    // The harbour before the ship sailed: its disc at the quay stands for
    // it, and opens it as the history kept it.
    history_by_event(&mut app);
    app.world_mut().resource_mut::<History>().jump_oldest();
    app.world_mut().resource_mut::<History>().step_back();
    update(&mut app);
    update(&mut app);
    assert!(app.world().resource::<History>().at_base());
    let moment = app.world().resource::<History>().moment();
    let (named, drawn) = history_discs(&mut app, quay)
        .into_iter()
        .next()
        .expect("the ship's disc");
    let named = named.expect("the ship is named");
    assert_eq!(named.nets, std::slice::from_ref(&ship), "ringed for itself");
    // The side panel on the ship's disc, the ship gone: it opens from the
    // history, goes down into the hold at the moment, the crate settled
    // there, and back up to the ship, no further (DESIGN §3.5, §3.14).
    let (root, pane) = panel_on(
        &mut app,
        Selection::Token {
            place: quay,
            token: named.token,
        },
    );
    let hold_in_ship = remote(&app)
        .inner_net_view(root)
        .and_then(|net| net.places().into_iter().find(|p| p.name == "Hold"))
        .map(|p| p.id)
        .expect("the ship's hold");
    app.world_mut()
        .resource_mut::<SidePanel>()
        .request_down(hold_in_ship, None);
    wait_for(&mut app, "the hold in the panel, from the history", |app| {
        app.world().resource::<SidePanel>().view() != Some(root) && pane_discs(app, pane) == 1
    });
    for _ in 0..2 {
        app.world_mut().resource_mut::<SidePanel>().request_up();
        update(&mut app);
    }
    assert_eq!(app.world().resource::<SidePanel>().view(), Some(root));
    assert_eq!(canvas_key(&app), Some(None), "the canvas unmoved");
    panel_off(&mut app);
    double_click_at(&mut app, drawn);
    wait_for(&mut app, "the ship, from the history", |app| {
        canvas_key(app) == Some(Some(ship.clone()))
    });
    update(&mut app);
    assert_eq!(app.world().resource::<History>().moment(), moment);
    let deck = place_named(&mut app, "Deck");
    assert_eq!(folded_count(&mut app, deck), 0, "its crate stowed by then");
    assert!(
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .request("get_state", json!({}))
            .is_err(),
        "nothing is asked of the runner about it"
    );

    // The side panel on its hold, opened from the history, the ship and
    // its hold both gone: the crate settled in its bay then.
    let hold_place = place_named(&mut app, "Hold");
    let (_, pane) = panel_on(&mut app, Selection::Place(hold_place));
    wait_for(&mut app, "the hold's pane at the moment", |app| {
        pane_discs(app, pane) == 1
    });
    assert_eq!(pane_discs(&mut app, pane), total_at_the_moment(&app, &hold));
    panel_off(&mut app);

    // Its hold, by its box: the crate settled, then at the hatch.
    let at = box_of(&mut app, hold_place);
    double_click_at(&mut app, at);
    wait_for(&mut app, "the hold, from the history", |app| {
        canvas_key(app) == Some(Some(hold.clone()))
    });
    update(&mut app);
    let crumb = remote(&app).breadcrumb().expect("a breadcrumb");
    assert!(
        crumb.contains("Quay/#") && crumb.ends_with(" > Hold"),
        "{crumb}"
    );
    let (hatch, bay) = (place_named(&mut app, "Hatch"), place_named(&mut app, "Bay"));
    assert_eq!(
        (folded_count(&mut app, hatch), folded_count(&mut app, bay)),
        (0, 1)
    );
    // A step back inside, to the moment before: the hold as its own log
    // has it then.
    let before = app.world().resource::<History>().moment();
    app.world_mut().resource_mut::<History>().step_back();
    update(&mut app);
    let stepped = app.world().resource::<History>().moment();
    assert!(stepped < before, "{stepped:?} before {before:?}");
    assert_eq!(
        vec![folded_count(&mut app, hatch), folded_count(&mut app, bay)],
        counts_at_the_moment(&app, &hold, &[hatch, bay])
    );

    // Up twice: the ship had stowed the crate by then, and the harbour
    // had done nothing yet.
    assert!(app.world_mut().resource_mut::<RemoteNet>().ascend());
    update(&mut app);
    update(&mut app);
    assert_eq!(canvas_key(&app), Some(Some(ship.clone())));
    assert_eq!(app.world().resource::<History>().moment(), stepped);
    assert_eq!(folded_count(&mut app, deck), 0);
    assert!(app.world_mut().resource_mut::<RemoteNet>().ascend());
    update(&mut app);
    update(&mut app);
    assert_eq!(canvas_key(&app), Some(None));
    assert!(app.world().resource::<History>().at_base());
    assert_eq!(folded_count(&mut app, quay), 1, "the ship at the quay");

    // Down both again, and the history off: neither lives.
    let (_, drawn) = history_discs(&mut app, quay)
        .into_iter()
        .next()
        .expect("the ship's disc");
    double_click_at(&mut app, drawn);
    update(&mut app);
    let hold_place = place_named(&mut app, "Hold");
    let at = box_of(&mut app, hold_place);
    double_click_at(&mut app, at);
    update(&mut app);
    assert_eq!(canvas_key(&app), Some(Some(hold.clone())));
    app.world_mut().resource_mut::<History>().toggle();
    update(&mut app);
    update(&mut app);
    assert_eq!(canvas_key(&app), Some(None), "up to the harbour");
    assert_eq!(
        remote(&app).notice(),
        Some("inner net gone: up to the nearest net that lives")
    );
}

/// `harbour`'s second voyage, as transcript 14 ends (protocol §11, §12.6),
/// after a reset, with the thumbnail's histories and the views of the ship
/// and of its hold open. The ship stows its crate, and a step reserves
/// `Settle` in the hold: the hold shows it reserved, its crate drawn at the
/// hatch, held. `Sail` passes the ship on to sea with the reservation
/// standing, and both views follow it there, the hold still reserved and
/// its crate still at the hatch, its path now through `Sea`. `Scrap`, which
/// cancels what is reserved, takes the ship: the hold's log has its
/// reservation cancelled, the crate put back at the hatch, before the
/// harbour's log has Scrap's landing, and neither the ship's log nor the
/// hold's has anything after it or any correction; both views are gone.
/// The hold's history, and the ship's, whose place for the hatch is the
/// hold's port, have the crate out of the hatch from the reservation and
/// back at the cancel, so at Scrap's landing; and the history by event,
/// stepped back from the newest entry, draws the ship gone and then at sea.
fn a_reservation_moves_with_its_ship_and_is_cancelled_when_it_is_scrapped(runner: &Runner) {
    let mut app = spawn_net(runner, "harbour", json!({}));
    app.add_plugins(ThumbnailPlugin);
    app.world_mut().resource_mut::<RecordSettings>().motion = false;
    if !live_or_skip(&mut app, "harbour") {
        return;
    }
    app.world_mut().write_message(ResetNet);
    wait_for(&mut app, "the reset harbour", |app| {
        remote(app).generation() == 2 && phase(app) == Phase::Live
    });
    let (quay, sea) = (place_named(&mut app, "Quay"), place_named(&mut app, "Sea"));
    wait_for(&mut app, "the ship at the quay", move |app| {
        count_in(app, quay) == 1
    });
    let ship_token = listed(&mut app, quay)[0];
    let ship = app
        .world_mut()
        .resource_mut::<RemoteNet>()
        .open_inner(quay, ship_token)
        .expect("the ship opens");
    wait_for(&mut app, "the ship's view", move |app| {
        remote(app).inner_status(ship) == Some(InnerStatus::Live)
    });
    let place_in = |app: &App, view: InnerViewId, name: &str| {
        remote(app)
            .inner_net_view(view)
            .and_then(|net| net.places().into_iter().find(|p| p.name == name))
            .map(|p| p.id)
            .unwrap_or_else(|| panic!("{name} in {view:?}"))
    };
    let hold_place = place_in(&app, ship, "Hold");
    let hold = app
        .world_mut()
        .resource_mut::<RemoteNet>()
        .open_subnet(Some(ship), hold_place)
        .expect("the hold opens");
    wait_for(&mut app, "the hold's view", move |app| {
        remote(app).inner_status(hold) == Some(InnerStatus::Live)
    });
    let hatch = place_in(&app, hold, "Hatch");
    let settle = remote(&app)
        .inner_net_view(hold)
        .and_then(|net| {
            net.transitions()
                .into_iter()
                .find(|t| t.name == "Settle")
                .map(|t| t.id)
        })
        .expect("Settle");
    // What the hold's view shows: whether Settle is reserved, how many
    // firings are, the tokens drawn at the hatch, and how many are in it,
    // which a token a reservation took is not.
    let shown = move |app: &App| {
        let net = remote(app).inner_net_view(hold).expect("the hold is live");
        (
            net.is_reserved(settle),
            net.reserved_count(),
            net.drawn_tokens(hatch).len(),
            net.count(hatch),
        )
    };
    let nested = |app: &mut App, place: PlaceId| {
        app.world_mut()
            .run_system_once(move |net: NetReader| {
                let view = net.view();
                let token = view.tokens(place)[0];
                view.inner_nets(place, token)
                    .expect("the token holds a net")[0]
                    .nested_id
                    .clone()
            })
            .expect("the reader runs")
    };
    let ship_id = nested(&mut app, quay);
    let log_len = |app: &App, net: &str| {
        app.world()
            .resource::<Histories>()
            .log(Some(net))
            .map_or(0, |log| log.len())
    };
    let stowed = ship_id.clone();
    step_until(&mut app, "Stow", move |app| log_len(app, &stowed) >= 1);
    step_until(&mut app, "Settle reserved", move |app| shown(app).1 == 1);
    assert_eq!(shown(&app), (true, 1, 1, 0), "reserved, its crate drawn");
    let hold_id = remote(&app)
        .inner_address(hold)
        .map(|address| address.nested_id.clone())
        .expect("the hold's nested id");

    // The ship sails with the reservation standing: the views follow it.
    step_until(&mut app, "Sail", move |app| count_in(app, sea) == 1);
    assert_eq!(count_in(&mut app, quay), 0);
    assert_eq!(nested(&mut app, sea), ship_id, "the ship keeps its net");
    for view in [ship, hold] {
        assert_eq!(
            remote(&app).inner_status(view),
            Some(InnerStatus::Live),
            "{view:?}"
        );
    }
    wait_for(&mut app, "the hold's path through the sea", move |app| {
        remote(app)
            .inner_breadcrumb(hold)
            .is_some_and(|crumb| crumb.contains("Sea/#"))
    });
    assert_eq!(shown(&app), (true, 1, 1, 0), "still reserved, at the hatch");

    // Scrap takes the ship and cancels the reservation in its hold.
    step_until(&mut app, "Scrap", move |app| count_in(app, sea) == 0);
    wait_for(&mut app, "both views gone", move |app| {
        [ship, hold].iter().all(|&view| {
            matches!(
                remote(app).inner_status(view),
                Some(InnerStatus::Gone(_)) | None
            )
        })
    });
    let histories = app.world().resource::<Histories>();
    let hold_log = histories.log(Some(&hold_id)).expect("the hold's log");
    let cancelled = hold_log
        .iter()
        .find(|logged| matches!(logged.entry, Entry::Failed { .. }))
        .expect("the reservation cancelled");
    let Entry::Failed {
        kind,
        transition,
        put_back,
        ..
    } = &cancelled.entry
    else {
        unreachable!("found as a failure");
    };
    assert_eq!(
        (*kind, *transition),
        (petritype::FailureKind::Cancelled, settle)
    );
    assert_eq!(
        put_back.iter().map(|token| token.place).collect::<Vec<_>>(),
        [hatch],
        "the crate back at the hatch"
    );
    let harbour_log = histories.log(None).expect("the harbour's log");
    let scrapped = harbour_log
        .iter()
        .rfind(|logged| matches!(logged.entry, Entry::Landed { .. }))
        .expect("Scrap's landing");
    assert!(
        cancelled.seq < scrapped.seq,
        "the cancel ({}) is told before the landing ({})",
        cancelled.seq,
        scrapped.seq
    );
    // Nothing of either net comes after the landing, not even a
    // correction of a count: the logs led to every count.
    for net in [&ship_id, &hold_id] {
        let log = histories.log(Some(net)).expect("a log");
        let after: Vec<&Entry> = log
            .iter()
            .filter(|logged| {
                logged.seq > scrapped.seq || matches!(logged.entry, Entry::Count { .. })
            })
            .map(|logged| &logged.entry)
            .collect();
        assert!(after.is_empty(), "{net}: {after:?}");
    }
    let reserved_at = hold_log
        .iter()
        .find(|logged| matches!(logged.entry, Entry::Reserved { .. }))
        .map(|logged| logged.seq)
        .expect("the reservation");
    // The hold's history and the ship's, whose place for the hatch is the
    // hold's port: the crate out of the hatch from the reservation, back at
    // the cancel, and still there at Scrap's landing.
    let crates = |net: &str, seq: u64| histories.count_at(net, seq).expect("a history");
    for net in [&hold_id, &ship_id] {
        assert_eq!(
            [reserved_at, cancelled.seq, scrapped.seq].map(|seq| crates(net, seq)),
            [0, 1, 1],
            "{net}: {:?}",
            histories.log(Some(net))
        );
    }

    // The history by event, at the newest entry and stepped back from it:
    // the ship gone, then at sea before Scrap took it, the canvas drawing
    // each.
    history_by_event(&mut app);
    update(&mut app);
    assert_eq!(
        (folded_count(&mut app, quay), folded_count(&mut app, sea)),
        (0, 0)
    );
    let mut stepped = 0;
    while folded_count(&mut app, sea) == 0 {
        assert!(stepped < 8, "the ship at sea within the voyage's entries");
        app.world_mut().resource_mut::<History>().step_back();
        update(&mut app);
        stepped += 1;
    }
    assert_eq!(folded_count(&mut app, quay), 0, "at sea, not at the quay");
}

/// `harbour` live, the ship at the quay (DESIGN §3.5): the side panel on
/// the ship goes down into its hold, a subnet, by a request as a
/// double-click or `Enter` over it makes, its line naming the path; back up
/// to the ship, and no further, its line saying why; and a new selection on
/// the canvas, the quay's ship again after none, starts at the ship. The
/// canvas never moves.
fn the_side_panel_goes_down_into_the_ships_hold_and_back(runner: &Runner) {
    let mut app = spawn_net(runner, "harbour", json!({}));
    if !live_or_skip(&mut app, "harbour") {
        return;
    }
    let quay = place_named(&mut app, "Quay");
    let ship = listed(&mut app, quay)[0];
    let (root, _) = panel_on(
        &mut app,
        Selection::Token {
            place: quay,
            token: ship,
        },
    );
    let hold = remote(&app)
        .inner_net_view(root)
        .and_then(|net| net.places().into_iter().find(|p| p.name == "Hold"))
        .map(|p| p.id)
        .expect("the ship's hold");
    app.world_mut()
        .resource_mut::<SidePanel>()
        .request_down(hold, None);
    wait_for(&mut app, "the hold in the panel", move |app| {
        app.world()
            .resource::<SidePanel>()
            .view()
            .is_some_and(|view| {
                view != root && remote(app).inner_status(view) == Some(InnerStatus::Live)
            })
    });
    assert_eq!(app.world().resource::<SidePanel>().root(), Some(root));
    let line = |app: &App| {
        app.world()
            .resource::<SidePanel>()
            .status_line(Some(remote(app)), app.world().resource::<OuterNotes>())
    };
    assert!(line(&app).contains(" > Hold"), "{}", line(&app));
    assert!(remote(&app).address().is_none(), "the canvas unmoved");
    for _ in 0..2 {
        app.world_mut().resource_mut::<SidePanel>().request_up();
        update(&mut app);
    }
    assert_eq!(app.world().resource::<SidePanel>().view(), Some(root));
    assert!(
        line(&app).ends_with("the side panel is at the net it was opened on"),
        "{}",
        line(&app)
    );
    // Down again, then no selection and the ship again: at its root.
    app.world_mut()
        .resource_mut::<SidePanel>()
        .request_down(hold, None);
    wait_for(&mut app, "the hold again", move |app| {
        !app.world().resource::<SidePanel>().at_root()
    });
    *app.world_mut().resource_mut::<Selection>() = Selection::None;
    update(&mut app);
    let (again, _) = panel_on(
        &mut app,
        Selection::Token {
            place: quay,
            token: ship,
        },
    );
    assert!(app.world().resource::<SidePanel>().at_root());
    assert_eq!(app.world().resource::<SidePanel>().root(), Some(again));
    assert!(remote(&app).address().is_none(), "the canvas never moved");
}

/// Asks for one more step whenever the stepper is ready: for waiting on
/// what several steps make.
fn step_requested(app: &mut App) {
    if step_phase(app) == FirePhase::Ready {
        app.world_mut().resource_mut::<Stepper>().request_fire();
    }
}

/// Each closed group's name and box, in the order the layout draws them.
fn boxes_of(layout: &Layout) -> Vec<(String, Rect)> {
    layout
        .group_names()
        .map(|name| {
            let drawn = layout.group_box(name).expect("a closed group's box");
            (name.to_string(), drawn.bounds().to_bevy())
        })
        .collect()
}

/// Each group's name and frame, in the order the layout draws them.
fn frames_of(layout: &Layout) -> Vec<(String, Rect)> {
    layout
        .group_names()
        .map(|name| {
            let frame = layout.group_bounds(name).expect("an open group's frame");
            (name.to_string(), frame.to_bevy())
        })
        .collect()
}

/// The names of the group entities among `entities`.
fn group_entities(app: &App, entities: &[Entity]) -> Vec<String> {
    entities
        .iter()
        .map(|&entity| app.world().get::<GroupView>(entity).unwrap().name.clone())
        .collect()
}

/// The conformance net `groups` against the real process (protocol §11,
/// §5.1): the topology's groups read, every group closed at the start, a
/// box each on the canvas in declared order where the net laid out in
/// process with both closed has it, `Inbox` in none; a step takes the
/// letter into the closed `Sorting`, whose box counts it; opened, a frame
/// each where the net laid out in process has it. Then the side panel on
/// the box, whose own group `Sealing` starts closed in the panel and opened
/// is framed where the box's net laid out in process has it. Whichever
/// runner serves the net, the boxes and the frames are the same.
fn draws_the_groups(runner: &Runner) {
    let mut app = spawn_net(runner, "groups", json!({}));
    if !live_or_skip(&mut app, "groups") {
        return;
    }
    wait_for(&mut app, "the net's view", |app| {
        app.world().resource::<ViewIndex>().groups.len() == 2
    });
    let net = nets::groups::groups(&Params::new()).expect("the net builds");
    let mut closed = Layout::default().with_closed(["Sorting", "Packing"]);
    closed.compute(&net);
    let mut here = Layout::default();
    here.compute(&net);
    assert_eq!(read(&mut app, |view| view.groups()), ["Sorting", "Packing"]);
    let index = app.world().resource::<ViewIndex>();
    assert_eq!(group_entities(&app, &index.groups), ["Sorting", "Packing"]);
    assert_eq!(index.places.len(), 1, "Inbox alone has a place of its own");
    let layout = app.world().resource::<LayoutRes>();
    assert_eq!(boxes_of(layout), boxes_of(&closed));
    let inbox = net.place_named("Inbox").expect("Inbox");
    assert_eq!(layout.group_of(LayoutNode::Place(inbox)), None);

    // A step: `Sort` takes the letter from `Inbox` into `Sorted`, in the
    // closed `Sorting`, whose box counts it.
    step_over_the_pipe()(&mut app);
    wait_for(&mut app, "the letter counted in Sorting's box", |app| {
        read(app, |view| view.group_count("Sorting")) == 1
    });
    assert!(app.world().resource::<ViewIndex>().tokens.is_empty());

    // Opened, every group in its frame, the letter in `Sorted`.
    app.world_mut().resource_mut::<ClosedGroups>().open_all();
    wait_for(&mut app, "the frames", |app| {
        app.world().resource::<ViewIndex>().places.len() == 4
    });
    let layout = app.world().resource::<LayoutRes>();
    assert_eq!(frames_of(layout), frames_of(&here));
    assert_eq!(app.world().resource::<ViewIndex>().tokens.len(), 1);

    // The box's own group, in the side panel: closed at the start there
    // too, then opened in the panel alone.
    let the_box = net.place_named("Box").expect("the box");
    app.world_mut().resource_mut::<SidePanel>().open = true;
    *app.world_mut().resource_mut::<Selection>() = Selection::Place(the_box);
    wait_for(&mut app, "the box's view in the side panel", |app| {
        app.world()
            .resource::<SidePanel>()
            .pane()
            .and_then(|root| app.world().get::<Pane>(root))
            .is_some_and(|pane| !pane.index().groups.is_empty())
    });
    let root = app.world().resource::<SidePanel>().pane().expect("a pane");
    let pane = app.world().get::<Pane>(root).expect("the pane");
    assert_eq!(group_entities(&app, &pane.index().groups), ["Sealing"]);
    let mut inside_closed = Layout::default().with_closed(["Sealing"]);
    inside_closed.compute(net.subnet(the_box).expect("the box's net"));
    assert_eq!(boxes_of(pane.layout()), boxes_of(&inside_closed));
    app.world_mut()
        .get_mut::<Pane>(root)
        .expect("the pane")
        .closed_groups_mut()
        .open_all();
    wait_for(&mut app, "the box's group open in the side panel", |app| {
        app.world()
            .get::<Pane>(root)
            .is_some_and(|pane| pane.layout().group_bounds("Sealing").is_some())
    });
    let pane = app.world().get::<Pane>(root).expect("the pane");
    let mut inside = Layout::default();
    inside.compute(net.subnet(the_box).expect("the box's net"));
    assert_eq!(frames_of(pane.layout()), frames_of(&inside));
    // The canvas kept its own: every group open.
    assert!(app.world().resource::<ClosedGroups>().closed().is_empty());
}

/// The conformance net `couriers` against the real process (protocol §11,
/// §13.5): `Load` takes the courier the order it takes names and puts a
/// new one back, and
/// `Dispatch` takes the courier the call it takes names, each paired by a
/// `same_key` guard. Both guards read as the net in process declares them,
/// each pair in the order written; no arc has a filter, and every arc reads
/// as the net in process has it.
fn reads_the_couriers_guards(runner: &Runner) {
    use petritype::ArcKey;
    use petritype_bevy::{ArcSummary, GuardSummary};

    let mut app = spawn_net(runner, "couriers", json!({}));
    if !live_or_skip(&mut app, "couriers") {
        return;
    }
    let net = nets::couriers::couriers(&Params::new()).expect("the net builds");
    let side = |arc: &str, key: &str| ArcKey {
        arc: arc.into(),
        key: key.into(),
    };
    let named_by = |arc: &str| GuardSummary::SameKey {
        arcs: [side(arc, "courier"), side("courier", "name")],
    };
    let declared = vec![
        ("Load".to_string(), Some(named_by("order"))),
        ("Dispatch".to_string(), Some(named_by("call"))),
    ];
    let here: Vec<(String, Option<GuardSummary>)> = net
        .transitions()
        .map(|(_, info)| (info.name.to_string(), info.guard.map(GuardSummary::of)))
        .collect();
    assert_eq!(
        here, declared,
        "the net in process, as the conformance net declares it"
    );
    let there: Vec<(String, Option<GuardSummary>)> = read(&mut app, |view| {
        view.transitions()
            .into_iter()
            .map(|transition| (transition.name, transition.guard))
            .collect()
    });
    assert_eq!(there, declared, "the same guards over the wire");

    let here: Vec<ArcSummary> = ArcSummary::of_net(&net);
    assert!(
        here.iter()
            .all(|arc| arc.input().is_none_or(|input| !input.filtered)),
        "{here:?}"
    );
    let there = read(&mut app, |view| view.arcs());
    assert_eq!(there.len(), here.len(), "{there:?}");
    for arc in &here {
        assert!(there.contains(arc), "{arc:?} is not among {there:?}");
    }
}

/// The conformance net `kitchen` against the real process (protocol §11,
/// §5.1): a weight of 3, a read of 2, a least of 2 and one of 1 with a
/// filter, two inhibitor arcs, the second of count 2 with a filter, and
/// the arcs sharing a place: `Sort Fridge`'s survey, reset and take on
/// `Fridge`, `Cover`'s take and read on `Brigade`, `Taste`'s two takes
/// on `Pass`, `Clear Pass`'s list of 1 beside a survey there, and `Line
/// Up`'s list of 2 soups and one salad, both passed on into `Counter`.
/// Read as the net in process declares them, names, filters and all, and
/// each drawn as it declares; and `Line Up`'s placement function,
/// `soup_salad_soup`, the kitchen's only one, read by its name.
fn reads_the_kitchens_arcs(runner: &Runner) {
    use petritype::Count;
    use petritype_bevy::{ArcSummary, ArcView, ArcViewKind, InputArc, InputDoes};

    let mut app = spawn_net(runner, "kitchen", json!({}));
    if !live_or_skip(&mut app, "kitchen") {
        return;
    }
    let net = nets::kitchen::kitchen(&Params::new()).expect("the net builds");
    let here: Vec<ArcSummary> = ArcSummary::of_net(&net);
    let declared: Vec<(String, InputArc)> = here
        .iter()
        .filter_map(|arc| Some((arc.name().to_string(), arc.input()?)))
        .collect();
    let arc = |does, count| InputArc::new(does, count);
    let (take, reads, inhibit) = (InputDoes::Take, InputDoes::Read, InputDoes::Inhibit);
    let one = Count::One;
    let expected = [
        ("sign", arc(take, one)),
        ("eggs", arc(take, Count::Number(3))),
        ("recipes", arc(reads, Count::Number(2))),
        ("closed", arc(inhibit, Count::Number(1))),
        ("order", arc(take, one).with_filter()),
        ("urgent", arc(inhibit, Count::Number(2)).with_filter()),
        ("order", arc(take, one).with_filter()),
        ("crates", arc(take, Count::All { at_least: 2 })),
        ("food", arc(take, Count::All { at_least: 1 }).with_filter()),
        ("notice", arc(take, one)),
        ("staff", arc(reads, Count::All { at_least: 1 })),
        ("kept", arc(reads, Count::All { at_least: 1 }).with_filter()),
        (
            "spoiled",
            arc(take, Count::All { at_least: 0 }).with_filter(),
        ),
        ("snack", arc(take, one)),
        ("cook", arc(take, one)),
        ("partner", arc(reads, one)),
        ("dish", arc(take, one)),
        ("check", arc(take, one)),
        ("first", arc(take, one)),
        ("second", arc(take, one)),
        ("plates", arc(take, Count::Number(1))),
        ("left", arc(reads, Count::All { at_least: 1 })),
        ("soups", arc(take, Count::Number(2))),
        ("salad", arc(take, one)),
    ]
    .map(|(name, arc)| (name.to_string(), arc));
    assert_eq!(
        declared, expected,
        "the net in process, as the conformance net declares it"
    );
    // `Line Up`'s outputs into `Counter`, each passing on its input arc's
    // tokens.
    let line_up = net.transition_named("Line Up").expect("Line Up");
    let counter = net.place_named("Counter").expect("Counter");
    let passed: Vec<(String, bool, Option<String>)> = here
        .iter()
        .filter_map(|arc| match arc {
            ArcSummary::Output {
                name,
                transition,
                place,
                passes_on,
                ..
            } if *transition == line_up => {
                Some((name.clone(), *place == counter, passes_on.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        passed,
        [
            ("soups_out".to_string(), true, Some("soups".to_string())),
            ("salad_out".to_string(), true, Some("salad".to_string())),
        ],
        "Line Up's outputs in the net in process"
    );
    // The same arcs over the wire, names, counts, leasts and filters all.
    let there: Vec<ArcSummary> = read(&mut app, |view| view.arcs());
    assert_eq!(there.len(), here.len(), "{there:?}");
    for arc in &here {
        assert!(there.contains(arc), "{arc:?} is not among {there:?}");
    }
    // `Line Up`'s placement function by its name, the kitchen's only one,
    // in process and over the wire.
    let placements: Vec<(String, Option<String>)> = net
        .transitions()
        .map(|(_, info)| {
            (
                info.name.to_string(),
                info.placement_function.map(str::to_string),
            )
        })
        .collect();
    assert_eq!(
        placements
            .iter()
            .filter(|(_, placement)| placement.is_some())
            .collect::<Vec<_>>(),
        [&("Line Up".to_string(), Some("soup_salad_soup".to_string()))],
        "the net in process"
    );
    let there: Vec<(String, Option<String>)> = read(&mut app, |view| {
        view.transitions()
            .into_iter()
            .map(|transition| (transition.name, transition.placement_function))
            .collect()
    });
    assert_eq!(
        there, placements,
        "the same placement functions over the wire"
    );
    // Each drawn as it declares.
    let drawn: Vec<ArcViewKind> = expected
        .iter()
        .map(|(_, arc)| ArcViewKind::Input(*arc))
        .collect();
    wait_for(&mut app, "the kitchen's arcs drawn", move |app| {
        let mut query = app
            .world_mut()
            .query_filtered::<&ArcView, Without<InPane>>();
        let kinds: Vec<ArcViewKind> = query.iter(app.world()).map(|arc| arc.kind).collect();
        drawn.iter().all(|kind| kinds.contains(kind))
    });
}

/// The kiln's input arcs, read as the net in process declares them and
/// over the wire: `Load` takes a list of 2, `Fire` and `Sell` every pot
/// with a least of 1, `Pack` a list of 1, its `pot`, beside one crate,
/// which reaches and is drawn as any take of one, and `Throw` a list of 2
/// lumps, for one time of its batch, and reads the wheel, and `Inspect`
/// takes an inspector and reads a pot; drawn so, the
/// list of 1 and the take of one token each as it declares.
fn tells_the_kilns_list_of_1_from_one_token(runner: &Runner) {
    use petritype::Count;
    use petritype_bevy::{ArcSummary, ArcView, ArcViewKind, InputArc, InputDoes};

    let mut app = spawn_net(runner, "kiln", json!({}));
    if !live_or_skip(&mut app, "kiln") {
        return;
    }
    let inputs = |arcs: &[ArcSummary]| -> Vec<(String, InputArc)> {
        arcs.iter()
            .filter_map(|arc| Some((arc.name().to_string(), arc.input()?)))
            .collect()
    };
    let take = |count| InputArc::new(InputDoes::Take, count);
    let (listed, one) = (take(Count::Number(1)), take(Count::One));
    let every = take(Count::All { at_least: 1 });
    let expected = [
        ("pots", take(Count::Number(2))),
        ("pots", every),
        ("pot", listed),
        ("crate", one),
        ("pots", every),
        ("lumps", take(Count::Number(2))),
        ("wheel", InputArc::new(InputDoes::Read, Count::One)),
        ("inspector", one),
        ("pot", InputArc::new(InputDoes::Read, Count::One)),
    ]
    .map(|(name, arc)| (name.to_string(), arc));
    let net = nets::kiln::kiln(&Params::new()).expect("the net builds");
    let here: Vec<ArcSummary> = ArcSummary::of_net(&net);
    assert_eq!(inputs(&here), expected, "the net in process");
    let there = inputs(&read(&mut app, |view| view.arcs()));
    assert_eq!(there.len(), expected.len(), "{there:?}");
    for arc in &expected {
        assert!(there.contains(arc), "{arc:?} is not among {there:?}");
    }
    wait_for(&mut app, "the kiln's arcs drawn", move |app| {
        let mut query = app
            .world_mut()
            .query_filtered::<&ArcView, Without<InPane>>();
        let kinds: Vec<ArcViewKind> = query.iter(app.world()).map(|arc| arc.kind).collect();
        [listed, one]
            .iter()
            .all(|arc| kinds.contains(&ArcViewKind::Input(*arc)))
    });
}

/// Two pots on the kiln's shelf, which keeps two, and four firings of
/// `Inspect` reserved that read the older: a press of `break_one`, which
/// would remove it, is refused for the shelf's minimum and for each reader,
/// and the answer says the first's code and every reason, of one kind the
/// first three and how many more. The two runners say the reasons alike but
/// for their quotes.
fn says_every_reason_a_press_is_refused_for(runner: &Runner) {
    fn ask(app: &mut App, method: &str, params: Value) {
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .request(method, params)
            .expect("sent");
    }
    let mut app = spawn_net(runner, "kiln", json!({}));
    if !live_or_skip(&mut app, "kiln") {
        return;
    }
    fn tokens_at(app: &mut App, name: &str) -> Vec<u64> {
        let places = read(app, |view| {
            view.places()
                .into_iter()
                .map(|place| {
                    let tokens = view.tokens(place.id);
                    (place.name, tokens.into_iter().map(|id| id.get()).collect())
                })
                .collect::<Vec<(String, Vec<u64>)>>()
        });
        let found = places.into_iter().find(|(place, _)| place == name);
        found.expect("the place").1
    }
    for pot in ["g1", "g2"] {
        ask(
            &mut app,
            "inject",
            json!({"place": "Greenware", "token": {"id": pot}}),
        );
    }
    ask(&mut app, "fire", json!({"transition": "Load"}));
    ask(&mut app, "launch", json!({"transition": "Load"}));
    wait_for(&mut app, "two pots in the kiln", |app| {
        tokens_at(app, "Kiln").len() == 2
    });
    ask(&mut app, "fire", json!({"transition": "Fire"}));
    wait_for(&mut app, "two pots on the shelf", |app| {
        tokens_at(app, "Shelf").len() == 2
    });
    for inspector in ["i1", "i2", "i3", "i4"] {
        ask(
            &mut app,
            "inject",
            json!({"place": "Inspectors", "token": {"id": inspector}}),
        );
        ask(&mut app, "fire", json!({"transition": "Inspect"}));
    }
    let answer = press_over_the_pipe(&mut app, "break_one", ControlValue::None);
    assert_eq!(answer.status, PressStatus::Error("below_minimum".into()));
    let reason = answer.reason.expect("the reasons").replace('\'', "\"");
    let pot = tokens_at(&mut app, "Shelf")[0];
    let mut every =
        "place \"Shelf\" keeps 2, and it would be left with 1 of the 2 present".to_string();
    // Load and Fire fired once each: Inspect's firings are 3 to 6.
    for firing in 3..6 {
        every.push_str(&format!(
            "; also, firing {firing} of transition \"Inspect\" reads token {pot}, until it lands"
        ));
    }
    every.push_str(", and 1 more");
    assert!(reason.ends_with(&every), "{reason}\nis not\n{every}");
}

/// A parameter the net does not declare is sent as it was given, and the
/// runner refuses the load, which closes the connection with words that name
/// it.
fn refuses_a_parameter_the_net_does_not_declare(runner: &Runner) {
    let mut app = spawn_net(runner, "kiln", json!({"heet": 3}));
    let started = Instant::now();
    let reason = loop {
        update(&mut app);
        if let Phase::Closed(reason) = phase(&app) {
            break reason;
        }
        assert!(started.elapsed() < PATIENCE, "{:?}", phase(&app));
    };
    assert!(
        reason.starts_with("load failed: invalid_params: ") && reason.contains("heet"),
        "{reason}"
    );
}

/// What a process loaded tells of each place's limits, its capacity, its
/// minimum and, for a place with a capacity, its holding (protocol §5.1,
/// §5.3), and of each transition held back by a limit (§5.2), as the same
/// net built in process tells them before anything has happened; and the
/// place `named` has the capacity `capacity`.
fn assert_limits_as_in_process(app: &mut App, net: &Net, named: &str, capacity: Option<u32>) {
    use petritype::NotEnabledReason;
    use petritype_bevy::HoldingSummary;
    let places = read(app, |view| view.places());
    assert_eq!(places.len(), net.places().count(), "{places:?}");
    for place in &places {
        let (_, info) = net
            .places()
            .find(|(id, _)| *id == place.id)
            .expect("a place of the net");
        let holding = net.holding(place.id);
        assert_eq!(
            (place.capacity, place.minimum, place.holding),
            (
                info.capacity,
                info.minimum,
                info.capacity
                    .map(|_| HoldingSummary::new(holding.out, holding.coming))
            ),
            "{}",
            place.name
        );
    }
    assert!(
        places
            .iter()
            .any(|place| place.name == named && place.capacity == capacity),
        "{places:?}"
    );
    for transition in read(app, |view| view.transitions()) {
        let by_a_limit = matches!(
            net.why_held_back(transition.id),
            Some(
                NotEnabledReason::KeepsMinimum { .. }
                    | NotEnabledReason::NoRoom { .. }
                    | NotEnabledReason::NoRoomInCarriedNet { .. }
            )
        );
        assert_eq!(
            transition.held_back.is_some(),
            by_a_limit,
            "{}",
            transition.name
        );
    }
}

/// The conformance net `depot` against the real process (protocol §11,
/// §13): every arc read as the net in process declares it, filters and
/// all, among them a comparison with a net parameter, `all_of`, `one_of` on
/// an inhibitor arc, a designer's filter by its name and a filter over all;
/// `Dock`'s keys with their kinds, `courier` one that may be absent. Then a
/// parcel injected with no courier and one with a courier: the first's keys
/// leave `courier` off, `absent` keeps it and `present` does not, here, in a
/// query the process answers and in a projection; and stepped to `Held`,
/// its keys, told by the firing, still leave it off.
fn reads_the_depots_filters_and_keys(runner: &Runner) {
    use petritype::{Count, Filter, KeyKind, KeyValue, Parameter, Query};
    use petritype_bevy::{
        ArcSummary, ArcView, BindingSummary, FilterSummary, InputArc, InputDoes, KeySummary,
    };

    let mut app = spawn_net(runner, "depot", json!({}));
    if !live_or_skip(&mut app, "depot") {
        return;
    }
    let net = nets::depot::depot(&Params::new()).expect("the net builds");
    let here: Vec<ArcSummary> = ArcSummary::of_net(&net);
    let there: Vec<ArcSummary> = read(&mut app, |view| view.arcs());
    assert_eq!(there.len(), here.len(), "{there:?}");
    for arc in &here {
        assert!(there.contains(arc), "{arc:?} is not among {there:?}");
    }
    assert_limits_as_in_process(&mut app, &net, "Crane", Some(5));
    // The binding functions, a designer's by its name and a standard one,
    // and the arcs they decide, told and drawn so.
    let bindings: Vec<(String, BindingSummary)> = read(&mut app, |view| view.transitions())
        .into_iter()
        .filter_map(|transition| Some((transition.name, transition.binding_function?)))
        .collect();
    let named = |name: &str| BindingSummary::Function { name: name.into() };
    let shares = BindingSummary::EvenShares { arcs: Vec::new() };
    assert_eq!(
        bindings,
        [
            ("pick".to_string(), named("heaviest_pair")),
            ("consolidate".to_string(), shares)
        ]
    );
    let decided: Vec<InputArc> = there
        .iter()
        .filter_map(ArcSummary::input)
        .filter(|input| input.chosen)
        .collect();
    let every = InputArc::new(InputDoes::Take, Count::All { at_least: 0 }).with_chosen();
    let pair = InputArc::new(InputDoes::Take, Count::Number(2)).with_chosen();
    assert_eq!(decided, [pair, every, every]);
    wait_for(&mut app, "the arcs decided drawn", move |app| {
        let mut query = app
            .world_mut()
            .query_filtered::<&ArcView, Without<InPane>>();
        let drawn = |wanted: InputArc| {
            let kind = ArcViewKind::Input(wanted);
            query
                .iter(app.world())
                .filter(|arc| arc.kind == kind)
                .count()
        };
        [pair, every].map(drawn) == [1, 2]
    });
    // The filters as the conformance net declares them, read from the wire.
    let filter_of = |transition: &str, arc: &str| -> Option<FilterSummary> {
        let transition = net
            .transitions()
            .find(|(_, info)| info.name == transition)
            .map(|(id, _)| id)
            .expect("a transition of the net");
        there.iter().find_map(|summary| match summary {
            ArcSummary::Input {
                name,
                transition: t,
                filter,
                ..
            } if *t == transition && name == arc => Some(filter.clone()),
            _ => None,
        })?
    };
    let limit = || Parameter::named("limit");
    for (transition, arc, filter) in [
        (
            "weigh_heavy",
            "parcel",
            FilterSummary::of(&Filter::greater_than("weight", limit())),
        ),
        (
            "weigh_light",
            "parcel",
            FilterSummary::of(&Filter::all_of([
                Filter::at_most("weight", limit()),
                Filter::present("courier"),
            ])),
        ),
        (
            "lift",
            "parcels",
            FilterSummary::OverAll {
                name: "two_heaviest".into(),
            },
        ),
        (
            "load_truck",
            "rush",
            FilterSummary::of(&Filter::one_of("zone", [7, 9])),
        ),
        (
            "claim",
            "parcel",
            FilterSummary::Function {
                name: "even_zone".into(),
            },
        ),
    ] {
        assert_eq!(
            filter_of(transition, arc),
            Some(filter),
            "{transition} {arc}"
        );
    }

    // The keys with their kinds, as the net in process declares them.
    let dock = place_named(&mut app, "Dock");
    let held = place_named(&mut app, "Held");
    let keys = app
        .world_mut()
        .run_system_once(move |net: NetReader| net.view().place(dock).map(|place| place.keys))
        .expect("the reader runs");
    let declared = [
        KeySummary::new("weight", KeyKind::Float, false),
        KeySummary::new("zone", KeyKind::Int, false),
        KeySummary::new("courier", KeyKind::Str, true),
    ];
    assert_eq!(keys.as_deref(), Some(&declared[..]));
    let in_process: Vec<KeySummary> = net
        .places()
        .find(|(id, _)| *id == dock)
        .map(|(_, info)| {
            info.keys
                .iter()
                .map(|key| KeySummary::new(key.name, key.kind, key.optional))
                .collect()
        })
        .expect("the dock");
    assert_eq!(in_process, declared);

    // Two parcels at the dock, the first with no courier.
    let parcel = |id: &str, courier: Option<&str>| json!({"id": id, "weight": 12.5, "zone": 2, "courier": courier});
    for (n, token) in [parcel("p1", None), parcel("p2", Some("Ada"))]
        .into_iter()
        .enumerate()
    {
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .request("inject", json!({"place": "Dock", "token": token}))
            .expect("sent");
        wait_for(&mut app, "the parcel at the dock", move |app| {
            count_in(app, dock) == n + 1
        });
    }
    let parcels = listed(&mut app, dock);
    let keys_of = |app: &mut App, place: PlaceId, token: TokenId| {
        app.world_mut()
            .run_system_once(move |net: NetReader| {
                net.view().keys(place, token).map(|keys| {
                    keys.iter()
                        .map(|(name, value)| (name.to_string(), value.clone()))
                        .collect::<Vec<_>>()
                })
            })
            .expect("the reader runs")
    };
    let unclaimed = keys_of(&mut app, dock, parcels[0]).expect("keys");
    assert_eq!(
        unclaimed,
        [
            ("weight".to_string(), KeyValue::Float(12.5)),
            ("zone".to_string(), KeyValue::Int(2)),
        ],
        "the courier left off"
    );
    assert_eq!(
        keys_of(&mut app, dock, parcels[1])
            .expect("keys")
            .last()
            .cloned(),
        Some(("courier".to_string(), KeyValue::from("Ada")))
    );
    let judged = |app: &mut App, query: Query| {
        app.world_mut()
            .run_system_once(move |net: NetReader| {
                let view = net.view();
                view.tokens(dock)
                    .into_iter()
                    .map(|token| view.matches(&query, dock, token))
                    .collect::<Vec<bool>>()
            })
            .expect("the reader runs")
    };
    assert_eq!(
        judged(&mut app, Query::from(Filter::absent("courier"))),
        [true, false]
    );
    assert_eq!(
        judged(&mut app, Query::from(Filter::present("courier"))),
        [false, true]
    );
    assert_eq!(
        judged(&mut app, Query::from(Filter::not_equal("courier", "Ada"))),
        [true, false],
        "a missing key is equal to nothing"
    );

    // A query the process answers: the unclaimed parcel alone.
    app.world_mut().resource_mut::<RemoteNet>().query(
        &Query::from(Filter::absent("courier")).in_places([dock]),
        10,
    );
    wait_for(&mut app, "the query's answer", |app| {
        remote(app).query_answer().is_some()
    });
    let answer = remote(&app).query_answer().expect("an answer").clone();
    assert_eq!(answer.count, 1);
    assert_eq!(
        (answer.matches[0].place, answer.matches[0].token),
        (dock, parcels[0])
    );
    assert_eq!(answer.matches[0].keys.get("courier"), None);

    // Projected through `present`: the process tells of the parcel with a
    // courier alone, and counts both.
    {
        let mut filter = app.world_mut().resource_mut::<TokenFilter>();
        filter.query = Query::from(Filter::present("courier"));
        filter.projected = true;
    }
    let claimed = parcels[1];
    wait_for(&mut app, "the projection", move |app| {
        remote(app).is_projected()
            && listed(app, dock) == [claimed]
            && read(app, |view| view.projected_matching(PlaceId::new(0))) == Some(1)
    });
    assert_eq!(count_in(&mut app, dock), 2);
    {
        let mut filter = app.world_mut().resource_mut::<TokenFilter>();
        filter.clear();
        filter.projected = false;
    }
    let both = parcels.clone();
    wait_for(&mut app, "both parcels again", move |app| {
        !remote(app).is_projected() && listed(app, dock) == both
    });

    // Stepped until `hold` takes the parcel with no courier to `Held`
    // (each runner chooses among what is enabled in its own order): its
    // keys there, as the firing tells them, still leave the courier off.
    let mut step = step_over_the_pipe();
    for _ in 0..4 {
        if count_in(&mut app, held) == 1 {
            break;
        }
        step(&mut app);
    }
    let in_held = listed(&mut app, held);
    assert_eq!(in_held.len(), 1, "the unclaimed parcel held");
    let keys = keys_of(&mut app, held, in_held[0]).expect("keys");
    assert!(keys.iter().all(|(name, _)| name != "courier"), "{keys:?}");
    assert_eq!(keys.len(), 2, "{keys:?}");
}

/// The places of the conformance net `roll-call` (protocol §11), in
/// declaration order, which is the order of their ids.
const ROLL_CALL_PLACES: [&str; 6] = [
    "Barracks",
    "Calls",
    "Checks",
    "Inspections",
    "Dismissals",
    "Roll",
];

/// The conformance net `roll-call` against the real process (protocol §11,
/// §5.1, §5.2): `Call the Roll` reads every squad in `Barracks`, `Check the
/// Front` the front one, and `Inspect` the one led by the leader the
/// inspection it takes names, which its `same_key` guard says; `Dismiss`
/// takes one. Every arc reads as the net in process has it, each read arc
/// drawn with its kind, and so does the guard, and each transition's
/// auto-concurrency, 2 for `Check the Front`, and priority, 1 for
/// `Dismiss`. Then a call, `"Sarge"`,
/// injected and one step: `Call the Roll` fires, taking the call alone and
/// writing the roll line of both squads; its launch lists the squads as
/// read, they stay in `Barracks`, ids and all, and no event moves one.
/// Two checks injected give `Check the Front` an enabling degree of 2 over
/// the wire, as in process; last, a dismissal makes `Dismiss` firable, and
/// the check, enabled still, is held back and drawn as one that cannot
/// fire now.
fn reads_the_roll_calls_read_arcs(runner: &Runner) {
    use petritype::{ArcKey, Count};
    use petritype_bevy::{
        ArcSummary, ArcView, ArcViewKind, FilterSummary, GuardSummary, InputArc, InputDoes,
        PrioritySummary, TransitionState, TransitionView,
    };

    let mut app = spawn_net(runner, "roll-call", json!({}));
    if !live_or_skip(&mut app, "roll-call") {
        return;
    }
    let net = nets::roll_call::roll_call(&Params::new()).expect("the net builds");
    let place = |name: &str| net.place_named(name).expect("a place of the net");
    let (barracks, calls, roll) = (place("Barracks"), place("Calls"), place("Roll"));

    // The read arcs of the net in process, as the conformance net
    // declares them, and every arc read from the process as they are.
    let here: Vec<ArcSummary> = ArcSummary::of_net(&net);
    let readers: Vec<(InputArc, Option<&FilterSummary>)> = here
        .iter()
        .filter_map(|arc| match arc {
            ArcSummary::Input { place, filter, .. } if *place == barracks => {
                Some((arc.input()?, filter.as_ref()))
            }
            _ => None,
        })
        .collect();
    let read_one = InputArc::new(InputDoes::Read, Count::One);
    let read_all = InputArc::new(InputDoes::Read, Count::All { at_least: 0 });
    let take_one = InputArc::new(InputDoes::Take, Count::One);
    assert_eq!(
        readers,
        [
            (read_all, None),
            (read_one, None),
            (read_one, None),
            (take_one, None)
        ],
        "the net in process, as the conformance net declares it"
    );
    // The same arcs over the wire, names and all.
    let there: Vec<ArcSummary> = read(&mut app, |view| view.arcs());
    assert_eq!(there.len(), here.len(), "{there:?}");
    for arc in &here {
        assert!(there.contains(arc), "{arc:?} is not among {there:?}");
    }
    // `Inspect`'s guard, in process and over the wire, its arcs in the
    // order written.
    let side = |arc: &str| ArcKey {
        arc: arc.into(),
        key: "leader".into(),
    };
    let by_leader = Some(GuardSummary::SameKey {
        arcs: [side("inspection"), side("squad")],
    });
    let guard = net
        .transitions()
        .find(|(_, info)| info.name == "Inspect")
        .and_then(|(_, info)| info.guard.map(GuardSummary::of));
    assert_eq!(guard, by_leader, "the net in process");
    let guard = read(&mut app, |view| {
        view.transitions()
            .into_iter()
            .find(|transition| transition.name == "Inspect")
            .and_then(|transition| transition.guard)
    });
    assert_eq!(guard, by_leader, "the same guard over the wire");
    // Each transition's auto-concurrency, in process and over the wire.
    let declared = [
        ("Call the Roll", Some(1)),
        ("Check the Front", Some(2)),
        ("Inspect", Some(1)),
        ("Dismiss", Some(1)),
        ("Muster", Some(1)),
    ];
    let here: Vec<(String, Option<u32>)> = net
        .transitions()
        .map(|(_, info)| (info.name.to_string(), Some(info.auto_concurrency)))
        .collect();
    let there: Vec<(String, Option<u32>)> = read(&mut app, |view| {
        view.transitions()
            .into_iter()
            .map(|t| (t.name, t.auto_concurrency))
            .collect()
    });
    let declared = declared.map(|(name, n)| (name.to_string(), n));
    assert_eq!(here, declared, "the net in process");
    assert_eq!(there, declared, "over the wire");
    // Each transition's priority as declared, 1 for `Dismiss`, the
    // default for the readers, and `Muster`'s function, in process and
    // over the wire.
    let declared: Vec<(String, Option<PrioritySummary>)> = [
        ("Call the Roll", 0.0),
        ("Check the Front", 0.0),
        ("Inspect", 0.0),
        ("Dismiss", 1.0),
    ]
    .map(|(name, n)| (name.to_string(), Some(PrioritySummary::Number(n))))
    .into_iter()
    .chain([(
        "Muster".to_string(),
        Some(PrioritySummary::Function {
            name: "rank".into(),
        }),
    )])
    .collect();
    let here: Vec<(String, Option<PrioritySummary>)> = net
        .transitions()
        .map(|(_, info)| {
            (
                info.name.to_string(),
                Some(PrioritySummary::of(info.priority)),
            )
        })
        .collect();
    let there: Vec<(String, Option<PrioritySummary>)> = read(&mut app, |view| {
        view.transitions()
            .into_iter()
            .map(|t| (t.name, t.priority))
            .collect()
    });
    assert_eq!(here, declared, "the net in process");
    assert_eq!(there, declared, "over the wire");
    // Each drawn as it declares, `Inspect`'s plain: its guard pairs it,
    // and no filter dashes it.
    let reads = [read_one, read_all].map(ArcViewKind::Input);
    wait_for(&mut app, "the read arcs drawn", move |app| {
        let mut query = app
            .world_mut()
            .query_filtered::<&ArcView, Without<InPane>>();
        let drawn: Vec<ArcViewKind> = query.iter(app.world()).map(|arc| arc.kind).collect();
        reads.iter().all(|kind| drawn.contains(kind))
    });
    let mut query = app
        .world_mut()
        .query_filtered::<&ArcView, Without<InPane>>();
    let dashed = query
        .iter(app.world())
        .filter(|arc| matches!(arc.kind, ArcViewKind::Input(input) if input.filtered))
        .count();
    assert_eq!(dashed, 0, "no arc of the roll call has a filter");

    // A roll called: the call taken, the squads read where they are.
    let squads = listed(&mut app, barracks);
    assert_eq!(squads.len(), 2, "two squads in the barracks");
    let seen = app.world().resource::<Seen>().0.len();
    let mut inject = inject_over_the_pipe(&ROLL_CALL_PLACES);
    inject(&mut app, calls, "Sarge");
    let call = listed(&mut app, calls);
    let mut step = step_over_the_pipe();
    step(&mut app);
    wait_for(&mut app, "the roll line", move |app| {
        step_phase(app) == FirePhase::Ready && count_in(app, roll) == 1
    });
    assert_eq!(values(&mut app, roll), ["Sarge: Ada 2, Cy 1"]);
    assert_eq!(
        listed(&mut app, barracks),
        squads,
        "the squads, ids and all"
    );
    // The firing, launched and landed as every firing is, took the call
    // alone and read the squads where they lie.
    let events = &app.world().resource::<Seen>().0[seen..];
    let launched: Vec<&[petritype::InputToken]> = events
        .iter()
        .filter_map(|event| match event {
            Event::Launched {
                tokens: Some(tokens),
                ..
            } => Some(&tokens[..]),
            _ => None,
        })
        .collect();
    assert_eq!(launched.len(), 1, "one launch: {events:?}");
    let doing = |does: petritype::Does| -> Vec<(PlaceId, TokenId)> {
        launched[0]
            .iter()
            .filter(|token| token.does == does)
            .map(|token| (token.place, token.id))
            .collect()
    };
    assert_eq!(
        doing(petritype::Does::Take),
        [(calls, call[0])],
        "the call alone taken"
    );
    assert_eq!(
        doing(petritype::Does::Read),
        squads
            .iter()
            .map(|squad| (barracks, *squad))
            .collect::<Vec<_>>(),
        "every squad read"
    );
    let told: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            Event::Launched { .. } => Some("launched"),
            Event::Landed { .. } => Some("landed"),
            Event::Failed { .. } => Some("failed"),
            _ => None,
        })
        .collect();
    assert_eq!(told, ["launched", "landed"], "{events:?}");
    let moves_a_squad = |event: &Event| match event {
        Event::Launched {
            tokens: Some(tokens),
            ..
        } => tokens
            .iter()
            .any(|token| token.place == barracks && token.does != petritype::Does::Read),
        Event::Landed {
            produced: placed, ..
        }
        | Event::Failed {
            put_back: placed, ..
        } => placed.iter().any(|token| token.place == barracks),
        Event::Added { place, .. }
        | Event::Removed { place, .. }
        | Event::Mutated { place, .. }
        | Event::Nested { place, .. } => *place == barracks,
        _ => false,
    };
    assert!(
        !events.iter().any(moves_a_squad),
        "no event moves a squad: {events:?}"
    );

    // Two checks waiting: `Check the Front` could start both at once, as
    // the net in process says, and `enabled` tells it so.
    let checks = place("Checks");
    let check = net
        .transitions()
        .find(|(_, info)| info.name == "Check the Front")
        .map(|(id, _)| id)
        .expect("Check the Front");
    inject(&mut app, checks, "Ada");
    inject(&mut app, checks, "Cy");
    let mut here = net;
    let to_checks = here
        .place_ref::<String>("Checks")
        .expect("Checks holds strings");
    here.put(to_checks, "Ada".to_string());
    here.put(to_checks, "Cy".to_string());
    assert_eq!(
        here.transition_status(check).map(|s| s.enabling_degree),
        Some(2),
        "in process"
    );
    let told = |app: &mut App| {
        read(app, |view| {
            let check = view
                .transitions()
                .into_iter()
                .find(|t| t.name == "Check the Front")?;
            Some((
                check.enabling_degree,
                check.waiting_for_free_token,
                view.enabled().contains(&check.id),
            ))
        })
    };
    wait_for(&mut app, "Check the Front at degree 2", move |app| {
        told(app) == Some((2, false, true))
    });

    // A dismissal waiting: `Dismiss`, of priority 1, is firable and holds
    // `Check the Front` back, still enabled at degree 2, as in process; the
    // check is drawn waiting, enabled and not launching.
    let dismiss = here
        .transitions()
        .find(|(_, info)| info.name == "Dismiss")
        .map(|(id, _)| id)
        .expect("Dismiss");
    let dismissals = here.place_named("Dismissals").expect("Dismissals");
    inject(&mut app, dismissals, "Sarge");
    let to_dismissals = here
        .place_ref::<String>("Dismissals")
        .expect("Dismissals holds strings");
    here.put(to_dismissals, "Sarge".to_string());
    assert_eq!(here.firable(), Ok(vec![dismiss]), "in process");
    assert!(
        here.transition_status(check).is_some_and(|s| s.enabled),
        "in process, enabled all the same"
    );
    wait_for(&mut app, "Dismiss firable over the wire", move |app| {
        read(app, |view| view.firable()) == [dismiss]
    });
    assert_eq!(told(&mut app), Some((2, false, true)), "still enabled");
    let mut query = app
        .world_mut()
        .query_filtered::<&TransitionView, Without<InPane>>();
    let mut drawn = |id| {
        query
            .iter(app.world())
            .find(|view| view.id == id)
            .map(|view| view.state)
    };
    assert_eq!(drawn(check), Some(TransitionState::Waiting), "outranked");
    assert_eq!(drawn(dismiss), Some(TransitionState::Enabled));
}

/// The places of the conformance net `trays` (protocol §11), in
/// declaration order, which is the order of their ids.
const TRAYS_PLACES: [&str; 3] = ["Orders", "Field", "Reports"];

/// The places drawn dotted, a port's outline, in the canvas's drawing,
/// for `pane` `None`, or in that pane's.
fn dotted(app: &mut App, pane: Option<Entity>) -> HashSet<PlaceId> {
    use petritype_bevy::{PlaceLine, PlaceView};

    let mut query = app
        .world_mut()
        .query::<(&PlaceView, &PlaceLine, Option<&InPane>)>();
    query
        .iter(app.world())
        .filter(|(_, line, in_pane)| {
            **line == PlaceLine::Dotted && in_pane.map(|in_pane| in_pane.0) == pane
        })
        .map(|(view, ..)| view.id)
        .collect()
}

/// One arrow of a reach as the canvas draws it: its transition, its cell,
/// how it is drawn, whether it goes into the cell, and its fan.
type ReachDrawn = (TransitionId, String, ArcViewKind, bool, Fan);

/// The canvas's cells of `place`, in the order spawned, which is the
/// layout's, each at the layout's centre for it, and every arrow of a
/// reach drawn on the canvas, in order, each checked to join its own
/// transition's entity and its cell's.
fn reaches_drawn(app: &mut App, place: PlaceId) -> (Vec<String>, Vec<ReachDrawn>) {
    use petritype_bevy::{ReachArrow, ReachCellView, ViewIndex};

    let world = app.world_mut();
    let index = world.resource::<ViewIndex>();
    let (cells, reaches, transitions) = (
        index.cells.clone(),
        index.reaches.clone(),
        index.transitions.clone(),
    );
    let layout = &world.resource::<LayoutRes>().0;
    let mut named: Vec<String> = Vec::new();
    for drawn in layout.reach_cells(place) {
        let Some(&entity) = cells.get(&(place, drawn.name.clone())) else {
            continue;
        };
        let at = world.get::<Transform>(entity).expect("placed").translation;
        let view = world.get::<ReachCellView>(entity).expect("a cell");
        assert_eq!(
            (view.place, view.name.as_str()),
            (place, drawn.name.as_str())
        );
        assert_eq!(
            (at.x, at.y),
            (drawn.centre.x, drawn.centre.y),
            "{}",
            drawn.name
        );
        named.push(drawn.name.clone());
    }
    let arrows = reaches
        .iter()
        .map(|&entity| {
            let reach = world.get::<ReachArrow>(entity).expect("an arrow");
            let cell = cells[&(reach.place, reach.cell.clone())];
            let at = transitions[&reach.transition];
            let into = reach.arrow.to == cell;
            assert_eq!(
                (reach.arrow.from, reach.arrow.to),
                if into { (at, cell) } else { (cell, at) },
                "{reach:?}"
            );
            (
                reach.transition,
                reach.cell.clone(),
                reach.arrow.kind,
                into,
                reach.arrow.fan,
            )
        })
        .collect();
    (named, arrows)
}

/// The conformance net `trays` against the real process (protocol §11,
/// §5.1): `Hand Over` takes an order and hands it into the front unit's
/// `Orders In`, `Collect` takes the unit's shots from `Shots Out` into
/// `Reports`, and `Change Order` removes the order in `Orders In` as it
/// moves a change in, each taking the unit from `Field` through an arc
/// that names the port it reaches and passing it on back. Every arc reads
/// as the Rust net in process has it, the three reaches among them with
/// what each transition function puts and removes, and each is drawn at
/// `Field`'s cells, an arrow into a cell for each put and one out of it for
/// each removal, the taking arcs drawn as any take. `Orders`,
/// where the order is injected, and `Changes` are the trays' ports. The
/// unit's net, read by its nested id
/// on the canvas and in the side panel, has its two ports dotted. Then an
/// order, `"Hold the bridge"`, injected and three steps, the
/// panel showing the unit: `Hand Over` puts it in the unit's `Orders In`,
/// the unit's `Fire` shoots it into `Shots Out`, inner first, and
/// `Collect` writes the shot to `Reports`.
fn reads_the_trays_reaches_and_dots_the_units_ports(runner: &Runner) {
    use petritype::{Count, OutputCount, Removal};
    use petritype_bevy::{ArcSummary, ArcView, InputArc, InputDoes, ReachSummary};

    let mut app = spawn_net(runner, "trays", json!({}));
    if !live_or_skip(&mut app, "trays") {
        return;
    }
    let net = nets::trays::trays(&Params::new()).expect("the net builds");
    let place = |name: &str| net.place_named(name).expect("a place of the net");
    let (orders, field, reports) = (place("Orders"), place("Field"), place("Reports"));
    let names = |names: &[&str]| -> Vec<String> { names.iter().map(|n| n.to_string()).collect() };

    // The arcs on `Field` of the net in process, as the conformance net
    // declares them, and every arc read from the process as they are.
    let here: Vec<ArcSummary> = ArcSummary::of_net(&net);
    let reaching = InputArc::new(InputDoes::Take, Count::One);
    let on_field: Vec<(InputArc, Vec<ReachSummary>)> = here
        .iter()
        .filter_map(|arc| match arc {
            ArcSummary::Input { place, reaches, .. } if *place == field => {
                Some((arc.input()?, reaches.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        on_field,
        [
            (
                reaching,
                vec![ReachSummary::new(
                    "Orders In",
                    Some(OutputCount::AsManyAs("order".into())),
                    Some("order".into()),
                    None
                )]
            ),
            (
                reaching,
                vec![ReachSummary::new(
                    "Shots Out",
                    None,
                    None,
                    Some(Removal::Range {
                        at_least: 1,
                        at_most: None
                    })
                )]
            ),
            (
                reaching,
                vec![ReachSummary::new(
                    "Orders In",
                    Some(OutputCount::AsManyAs("change".into())),
                    Some("change".into()),
                    Some(Removal::Exactly(1))
                )]
            ),
        ],
        "the net in process, as the conformance net declares it: Hand Over passes the order \
         on into the unit's net and removes none there, Collect removes at least one shot and \
         puts none, and Change Order removes one order as it passes the change on"
    );
    // The same arcs over the wire, names, numbers and removals and all.
    let there: Vec<ArcSummary> = read(&mut app, |view| view.arcs());
    assert_eq!(there.len(), here.len(), "{there:?}");
    for arc in &here {
        assert!(there.contains(arc), "{arc:?} is not among {there:?}");
    }
    assert_limits_as_in_process(&mut app, &net, "Orders", Some(1));
    // Drawn at `Field`'s two cells, `Orders In` and `Shots Out`, where the
    // layout puts them: an arrow from `Hand Over` into `Orders In` for the
    // order it puts there; one out of `Shots Out` to `Collect`, a filled
    // square at the cell for its one or more; and from `Change Order` one
    // into `Orders In` and one out of it for the one it removes, fanned
    // apart. Each taking arc is drawn as a take of one.
    let transition = |name: &str| net.transition_named(name).expect("a transition");
    let (hand_over, collect, change) = (
        transition("Hand Over"),
        transition("Collect"),
        transition("Change Order"),
    );
    let put = ArcViewKind::Output;
    let removes = |count| ArcViewKind::Input(InputArc::new(InputDoes::Take, count));
    let fan = |nth, count| Fan { nth, count };
    let expected = vec![
        (hand_over, "Orders In".to_string(), put, true, Fan::LONE),
        (
            collect,
            "Shots Out".to_string(),
            removes(Count::All { at_least: 1 }),
            false,
            Fan::LONE,
        ),
        (change, "Orders In".to_string(), put, true, fan(0, 2)),
        (
            change,
            "Orders In".to_string(),
            removes(Count::One),
            false,
            fan(0, 2),
        ),
    ];
    wait_for(&mut app, "the reaches drawn", move |app| {
        reaches_drawn(app, field) == (names(&["Orders In", "Shots Out"]), expected.clone())
    });
    // `Orders In`, named by `Hand Over` before `Field` and by `Change
    // Order` after it, beside its circle, to its right top down; `Shots
    // Out`, named by `Collect` alone, after it, under it. Each has room for
    // its name, where the canvas draws it.
    {
        let layout = &app.world().resource::<LayoutRes>().0;
        let (at, r) = (
            layout.position_of_place(field).expect("placed"),
            layout.place_radius,
        );
        let cell = |name: &str| layout.reach_cell(field, name).expect("a cell");
        let (orders_in, shots_out) = (cell("Orders In"), cell("Shots Out"));
        assert!(
            orders_in.centre.x - orders_in.radius > at.x + r
                && (orders_in.centre.y - at.y).abs() < r,
            "Orders In beside Field: {orders_in:?}, Field at {at:?}"
        );
        assert!(
            shots_out.centre.y + shots_out.radius < at.y - r
                && (shots_out.centre.x - at.x).abs() < r,
            "Shots Out under Field: {shots_out:?}, Field at {at:?}"
        );
        assert!(
            orders_in.label.is_some() && shots_out.label.is_some(),
            "each named"
        );
    }
    let mut query = app
        .world_mut()
        .query_filtered::<&ArcView, Without<InPane>>();
    let takes = query
        .iter(app.world())
        .filter(|arc| arc.kind == ArcViewKind::Input(reaching))
        .count();
    assert_eq!(
        takes, 5,
        "Orders', Changes' and Field's three, the reaching arcs drawn as any take of one"
    );
    let outer = read(&mut app, |view| view.places());
    let ports: Vec<&str> = outer
        .iter()
        .filter(|place| place.port)
        .map(|place| place.name.as_str())
        .collect();
    assert_eq!(ports, ["Orders", "Changes"], "the trays' ports: {outer:?}");

    // The unit's net on the canvas, its two ports dotted, and back up.
    let unit = listed(&mut app, field)[0];
    assert!(
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .descend(field, unit)
    );
    wait_for(&mut app, "the unit", |app| {
        phase(app) == Phase::Live
            && read(app, |view| view.places())
                .iter()
                .any(|place| place.name == "Orders In")
    });
    let marked: Vec<String> = read(&mut app, |view| {
        view.places()
            .into_iter()
            .filter(|place| place.port)
            .map(|place| place.name)
            .collect()
    });
    assert_eq!(
        marked,
        names(&["Orders In", "Shots Out"]),
        "the unit's topology marks both"
    );
    let ports = HashSet::from([
        place_named(&mut app, "Orders In"),
        place_named(&mut app, "Shots Out"),
    ]);
    assert_eq!(dotted(&mut app, None), ports, "dotted on the canvas");
    assert!(app.world_mut().resource_mut::<RemoteNet>().ascend());
    wait_for(&mut app, "the trays", |app| {
        phase(app) == Phase::Live
            && read(app, |view| view.places())
                .iter()
                .any(|place| place.name == "Field")
    });

    // The side panel on the unit, its two ports dotted there too.
    let (view, pane) = panel_on(
        &mut app,
        Selection::Token {
            place: field,
            token: unit,
        },
    );
    let ports: HashSet<PlaceId> = remote(&app)
        .inner_net_view(view)
        .expect("live")
        .places()
        .into_iter()
        .filter(|place| ["Orders In", "Shots Out"].contains(&place.name.as_str()))
        .map(|place| place.id)
        .collect();
    assert_eq!(ports.len(), 2, "the unit's two trays");
    wait_for(
        &mut app,
        "the unit's ports dotted in the panel",
        move |app| {
            app.world().get::<Pane>(pane).and_then(Pane::built) == Some(view)
                && dotted(app, Some(pane)) == ports
        },
    );
    assert_eq!(
        dotted(&mut app, None),
        HashSet::from([orders, place("Changes")]),
        "the trays' two ports"
    );

    // An order handed over, shot inside the unit, and collected.
    let mut inject = inject_over_the_pipe(&TRAYS_PLACES);
    inject(&mut app, orders, "Hold the bridge");
    step_until(&mut app, "Hand Over", move |app| {
        count_in(app, orders) == 0 && inner_count_in(app, view, "Orders In") == Some(1)
    });
    step_until(&mut app, "Fire inside the unit", move |app| {
        inner_count_in(app, view, "Orders In") == Some(0)
            && inner_count_in(app, view, "Shots Out") == Some(1)
    });
    step_until(&mut app, "Collect", move |app| {
        count_in(app, reports) == 1 && inner_count_in(app, view, "Shots Out") == Some(0)
    });
    assert_eq!(values(&mut app, reports), ["Shot: Hold the bridge"]);
    assert_eq!(
        listed(&mut app, field),
        [unit],
        "the unit stays where it is, its id and all"
    );
}

/// What the reader says of a net that is encapsulated, and of one declared
/// exposed: `(is_encapsulated, is_exposed)`.
const ENCAPSULATED: (bool, bool) = (true, false);
const EXPOSED: (bool, bool) = (false, true);

/// `(is_encapsulated, is_exposed)` of the net the canvas shows.
fn encapsulated_and_exposed(app: &mut App) -> (bool, bool) {
    read(app, |view| (view.is_encapsulated(), view.is_exposed()))
}

/// An `inject` of the string `value` into `place` of the net `path` names,
/// as a host program sends it through `RemoteNet::request`: the viewer
/// sends none of its own (DESIGN §3.17).
fn inject_by_path(app: &mut App, path: &Value, place: &str, value: &str) {
    app.world_mut()
        .resource_mut::<RemoteNet>()
        .request(
            "inject",
            json!({"place": place, "token": value, "path": path}),
        )
        .expect("sent");
}

/// The conformance net `post-office` against the real process (protocol
/// §11, §5.1, §6.4, §12.7): `Posts` holds a `Post`, which marks its `Inbox`
/// a port and so is encapsulated, and an `Exposed Post`, the same declared
/// exposed; the office itself marks no port and declares itself exposed,
/// so that a host's `inject` reaches the posts inside it. Each post's net,
/// read by its nested id as the viewer reads every token's net, says so on
/// the canvas, in a peek and, for the encapsulated one, in the side panel,
/// as the net in process has them. Then `Deliver` puts the letter into the
/// encapsulated post's `Inbox`; a host's `inject` by the post's path lands at
/// that port, is refused at its `Ledger` with nothing told, and lands at
/// the exposed post's `Ledger`; and `Forge`, which writes a forgery into the
/// encapsulated post's `Ledger`, fails, and the forgery and the post are back
/// where they were, the post's net as it stood.
fn shows_the_encapsulated_post_and_the_exposed_one(runner: &Runner) {
    let mut app = spawn_net(runner, "post-office", json!({}));
    if !live_or_skip(&mut app, "post-office") {
        return;
    }
    // The net in process, as the conformance net builds it.
    let net = nets::post_office::post_office(&Params::new()).expect("the net builds");
    let posts_here = net.place_named("Posts").expect("a place of the net");
    let here: Vec<(bool, bool)> = net
        .tokens(posts_here)
        .flat_map(|(token, _)| net.nested(posts_here, token).expect("a post"))
        .map(|(_, post)| (post.is_encapsulated(), post.is_exposed()))
        .collect();
    assert_eq!(here, [ENCAPSULATED, EXPOSED], "the posts in process");
    assert_eq!((net.is_encapsulated(), net.is_exposed()), EXPOSED);

    // Over the pipe, the office first: declared exposed, marking no port of
    // its own.
    assert_eq!(encapsulated_and_exposed(&mut app), EXPOSED, "the office");
    let letters = place_named(&mut app, "Letters");
    let forgeries = place_named(&mut app, "Forgeries");
    let posts = place_named(&mut app, "Posts");
    let both = listed(&mut app, posts);
    assert_eq!(both.len(), 2, "two posts: {both:?}");
    let (encapsulated_post, exposed_post) = (both[0], both[1]);

    // Each post's net on the canvas, and back up.
    for (post, fact) in [(encapsulated_post, ENCAPSULATED), (exposed_post, EXPOSED)] {
        assert!(
            app.world_mut()
                .resource_mut::<RemoteNet>()
                .descend(posts, post)
        );
        wait_for(&mut app, "the post", |app| {
            phase(app) == Phase::Live
                && read(app, |view| view.places())
                    .iter()
                    .any(|place| place.name == "Ledger")
        });
        assert_eq!(encapsulated_and_exposed(&mut app), fact, "post {post:?}");
        let ports: Vec<String> = read(&mut app, |view| {
            view.places()
                .into_iter()
                .filter(|place| place.port)
                .map(|place| place.name)
                .collect()
        });
        assert_eq!(ports, ["Inbox"], "post {post:?}");
        assert!(app.world_mut().resource_mut::<RemoteNet>().ascend());
        wait_for(&mut app, "the office", |app| {
            phase(app) == Phase::Live
                && read(app, |view| view.places())
                    .iter()
                    .any(|place| place.name == "Posts")
        });
    }

    // A peek into each, from the post's own topology.
    for (post, fact) in [(encapsulated_post, ENCAPSULATED), (exposed_post, EXPOSED)] {
        let nested_id = app
            .world_mut()
            .run_system_once(move |net: NetReader| {
                net.view().inner_nets(posts, post).expect("a post")[0]
                    .nested_id
                    .clone()
            })
            .expect("the reader runs");
        *app.world_mut().resource_mut::<Selection>() = Selection::Token {
            place: posts,
            token: post,
        };
        let id = nested_id.clone();
        wait_for(&mut app, "the peek", move |app| {
            remote(app).peek_answer(&id).is_some()
        });
        let peek = remote(&app)
            .peek_answer(&nested_id)
            .cloned()
            .expect("answered");
        assert_eq!(
            (peek.encapsulated, peek.exposed),
            fact,
            "the peek of {post:?}"
        );
    }

    // The side panel on the encapsulated post.
    let (view, _pane) = panel_on(
        &mut app,
        Selection::Token {
            place: posts,
            token: encapsulated_post,
        },
    );
    let inner = remote(&app).inner_net_view(view).expect("live");
    assert_eq!(
        (inner.is_encapsulated(), inner.is_exposed()),
        ENCAPSULATED,
        "the panel's"
    );

    // `Deliver` puts the letter into the encapsulated post's `Inbox`, its port.
    step_until(&mut app, "Deliver", move |app| {
        count_in(app, letters) == 0 && inner_count_in(app, view, "Inbox") == Some(1)
    });

    // A host's `inject` by path: at the encapsulated post's port it lands; at
    // its `Ledger` the runner answers `encapsulated_net` and tells nothing; at
    // the exposed post's `Ledger` it lands. The answers come in order, so
    // once the last has landed the refusal has been answered.
    let path =
        |post: TokenId| json!([{"place": "Posts", "token": post.get().to_string(), "net": ""}]);
    inject_by_path(&mut app, &path(encapsulated_post), "Inbox", "Note");
    wait_for(
        &mut app,
        "the note in the encapsulated post's inbox",
        move |app| inner_count_in(app, view, "Inbox") == Some(2),
    );
    inject_by_path(&mut app, &path(encapsulated_post), "Ledger", "Note");
    inject_by_path(&mut app, &path(exposed_post), "Ledger", "Note");
    wait_for(
        &mut app,
        "the note in the exposed post's ledger",
        move |app| inner_count(app, posts, exposed_post) == Some(1),
    );
    assert_eq!(
        inner_count_in(&app, view, "Ledger"),
        Some(0),
        "refused, and nothing told"
    );
    assert_eq!(inner_count_in(&app, view, "Inbox"), Some(2));
    assert_eq!(
        inner_count(&mut app, posts, encapsulated_post),
        Some(2),
        "the letter and the note"
    );

    // `Forge` takes the forgery and the encapsulated post and writes into its
    // `Ledger`, which the post refuses: the firing fails, and both are back
    // where they were, the post with its letter and note and no forgery.
    // The exposed post stays, its note in it.
    panel_off(&mut app);
    let forge = read(&mut app, |view| {
        view.transitions()
            .into_iter()
            .find(|transition| transition.name == "Forge")
            .expect("a transition of the net")
            .id
    });
    step_until(&mut app, "Forge", move |app| {
        app.world()
            .resource::<petritype_bevy::FiringStats>()
            .last_failure(forge)
            .is_some()
    });
    assert_eq!(count_in(&mut app, forgeries), 1, "the forgery is back");
    assert_eq!(
        listed(&mut app, posts),
        both,
        "and the post, where it stood"
    );
    assert_eq!(
        inner_count(&mut app, posts, encapsulated_post),
        Some(2),
        "as it stood"
    );
    assert_eq!(inner_count(&mut app, posts, exposed_post), Some(1));
}

/// The tokens `transition` is taking now on the canvas, each with the path
/// it travels.
fn departing(app: &mut App, transition: TransitionId) -> Vec<(TokenId, Vec<Vec2>)> {
    use petritype_bevy::Tween;
    let mut query = app
        .world_mut()
        .query_filtered::<(&Departing, &Tween), Without<InPane>>();
    query
        .iter(app.world())
        .filter(|(departing, _)| departing.transition == transition)
        .map(|(departing, tween)| (departing.token, tween.points().collect()))
        .collect()
}

/// The conformance net `ballroom` against the real process (protocol §11,
/// §5.1): `Dance` takes a lady and then a gentleman from `Floor` through
/// two keyed arcs, read in that order as the net in process has them and
/// drawn as two arrows bowing to either side. In each of two dances a
/// gentleman stands before the lady, and the lady flies along the first
/// arrow and the gentleman along the second, which a pairing by age would
/// swap.
fn flies_each_dancer_along_the_arrow_of_the_arc_that_took_them(runner: &Runner) {
    use petritype::{Count, Filter};
    use petritype_bevy::{
        ArcSummary, ArcView, ArcViewKind, Fan, FilterSummary, InputArc, InputDoes,
    };

    let mut app = spawn_net(runner, "ballroom", json!({}));
    // Moves long enough that the dancers are seen on their way.
    app.insert_resource(Pace {
        step_tween: Duration::from_secs(1),
        activate_tween: Duration::from_secs(1),
    });
    if !live_or_skip(&mut app, "ballroom") {
        return;
    }
    let floor = place_named(&mut app, "Floor");
    let dance = read(&mut app, |view| view.transitions())
        .into_iter()
        .find(|transition| transition.name == "Dance")
        .expect("Dance")
        .id;

    // `Dance`'s two entries in their order, the lady's first, as the net
    // in process declares them, and two arrows from `Floor`.
    let filters = |arcs: Vec<ArcSummary>| -> Vec<(InputArc, Option<FilterSummary>)> {
        arcs.into_iter()
            .filter_map(|arc| match &arc {
                ArcSummary::Input {
                    place,
                    transition,
                    filter,
                    ..
                } if *place == floor && *transition == dance => {
                    Some((arc.input()?, filter.clone()))
                }
                _ => None,
            })
            .collect()
    };
    let here = filters(
        nets::ballroom::ballroom(&Params::new())
            .expect("the net builds")
            .arcs()
            .filter_map(ArcSummary::of)
            .collect(),
    );
    let role = |name: &str| Some(FilterSummary::of(&Filter::equal("role", name)));
    let take_where = InputArc::new(InputDoes::Take, Count::One).with_filter();
    assert_eq!(
        here,
        [(take_where, role("lady")), (take_where, role("gentleman"))]
    );
    assert_eq!(filters(read(&mut app, |view| view.arcs())), here);
    let mut arrows = app
        .world_mut()
        .query_filtered::<&ArcView, Without<InPane>>();
    let mut fans: Vec<Fan> = arrows
        .iter(app.world())
        .filter(|arc| arc.kind == ArcViewKind::Input(take_where))
        .map(|arc| arc.fan)
        .collect();
    fans.sort_by_key(|fan| fan.nth);
    assert_eq!(fans, [Fan { nth: 0, count: 2 }, Fan { nth: 1, count: 2 }]);

    // Which side of the chord from `Floor` to `Dance` a path bows to, and
    // the side of the arrow of the `nth` arc, through its control point.
    let layout = &app.world().resource::<LayoutRes>().0;
    let (a, b) = (
        layout.position_of_place(floor).expect("Floor is laid out"),
        layout
            .position_of_transition(dance)
            .expect("Dance is laid out"),
    );
    let (from, to) = (a.to_bevy(), b.to_bevy());
    let left = (to - from).perp();
    let side = move |point: Vec2| (point - (from + to) / 2.0).dot(left);
    let arrow_side = [0, 1].map(|nth| side(layout.fan(a, b, nth, 2).to_bevy()).signum());
    assert_ne!(arrow_side[0], arrow_side[1], "the two arrows bow apart");
    let bows = move |points: &[Vec2]| {
        points[1..points.len() - 1]
            .iter()
            .map(|point| side(*point))
            .sum::<f32>()
            .signum()
    };

    let named = |app: &mut App, name: &'static str| -> TokenId {
        app.world_mut()
            .run_system_once(move |net: NetReader| {
                let view = net.view();
                view.tokens(floor).into_iter().find(|token| {
                    view.label(floor, *token)
                        .is_some_and(|label| label.contains(&format!("\"{name}\"")))
                })
            })
            .expect("the reader runs")
            .unwrap_or_else(|| panic!("{name} is not on the floor"))
    };
    for (fired, lady, gentleman) in [(1, "Ada", "Ben"), (2, "Cleo", "Dan")] {
        let dancers = [
            (named(&mut app, lady), lady),
            (named(&mut app, gentleman), gentleman),
        ];
        app.world_mut().resource_mut::<Stepper>().request_fire();
        wait_for(&mut app, "the dancers on their way", move |app| {
            departing(app, dance).len() == 2
        });
        let routes = departing(&mut app, dance);
        for (nth, (token, name)) in dancers.into_iter().enumerate() {
            let (_, path) = routes
                .iter()
                .find(|(departed, _)| *departed == token)
                .unwrap_or_else(|| panic!("{name} is not on the way: {routes:?}"));
            assert_eq!(
                bows(path),
                arrow_side[nth],
                "{name} along arc {nth}'s arrow"
            );
        }
        wait_for(&mut app, "the couple", move |app| {
            step_phase(app) == FirePhase::Ready && read(app, |view| view.counts().landed) == fired
        });
    }
}

/// The conformance net `groups` against the real process, every group
/// closed at the start and then every group open: two steps take the
/// letter into the box's port, `Sort` and `Pack`, and the third, the box
/// stepping inner first, seals it inside the box (`Seal`). Closed, the box
/// is hidden in `Packing`, whose box flashes for the firing inside it as
/// for its own `Pack`, and no subnet place flashes; open, the box's own
/// outline flashes, and no group's box.
fn flashes_the_box_for_a_firing_inside(runner: &Runner) {
    // Whether `Packing`'s box flashes on the canvas, and whether a subnet
    // place does.
    let flashes = |app: &mut App| {
        let mut boxes = app
            .world_mut()
            .query_filtered::<&GroupView, (With<GroupFlash>, Without<InPane>)>();
        let packing = boxes.iter(app.world()).any(|view| view.name == "Packing");
        let mut own = app
            .world_mut()
            .query_filtered::<(), (With<SubnetFlash>, Without<InPane>)>();
        (packing, own.iter(app.world()).count() > 0)
    };
    let clear = |app: &mut App| {
        let mut query = app
            .world_mut()
            .query_filtered::<Entity, Or<(With<GroupFlash>, With<SubnetFlash>)>>();
        let flashed: Vec<Entity> = query.iter(app.world()).collect();
        for entity in flashed {
            app.world_mut()
                .entity_mut(entity)
                .remove::<(GroupFlash, SubnetFlash)>();
        }
    };
    // The box's port, `Tray`, as the net around the box has it.
    let on_the_tray = |app: &mut App| read(app, |view| view.count(PlaceId::new(3)));
    for (start, expected) in [
        (GroupsAtStart::Closed, (true, false)),
        (GroupsAtStart::Open, (false, true)),
    ] {
        let mut app = spawn_net(runner, "groups", json!({}));
        app.insert_resource(start);
        if !live_or_skip(&mut app, "groups") {
            return;
        }
        wait_for(&mut app, "the net's view", |app| {
            app.world().resource::<ViewIndex>().groups.len() == 2
        });
        let mut step = step_over_the_pipe();
        step(&mut app);
        step(&mut app);
        wait_for(&mut app, "the letter on the box's tray", |app| {
            on_the_tray(app) == 1
        });
        clear(&mut app);
        app.world_mut().resource_mut::<Stepper>().request_fire();
        wait_for(&mut app, "the flash for the sealing", |app| {
            flashes(app) != (false, false)
        });
        assert_eq!(flashes(&mut app), expected, "{start:?}");
        wait_for(&mut app, "the letter sealed", |app| {
            step_phase(app) == FirePhase::Ready && on_the_tray(app) == 0
        });
    }
}

/// One step over the pipe, waiting until the view has the firing.
fn step_over_the_pipe() -> impl FnMut(&mut App) {
    let mut fired = 0;
    move |app| {
        fired += 1;
        let fired = fired;
        step_until(app, "the step", move |app| {
            read(app, |view| view.counts().landed) == fired
        });
    }
}

/// The survey against the real process (protocol §11, transcript
/// `07_shop.json`): `Price Order` surveys `Promotions`, read as
/// the core's kind, and the transcript's orders and promotions, injected
/// and stepped over the pipe, leave the shop's table after every step: an
/// order priced with no promotion running, nothing enabled without an
/// order, a saving per promotion that applies, and the survey leaving
/// `Promotions` as it was.
fn surveys_the_shop(runner: &Runner) {
    let mut app = spawn_net(runner, "shop", json!({}));
    if !live_or_skip(&mut app, "shop") || !shop_priced(&mut app) {
        return;
    }
    the_shop_script(
        &mut app,
        inject_json_over_the_pipe(&SHOP_PLACES),
        step_over_the_pipe(),
        |app, what, holds| wait_for(app, what, holds),
    );
    assert_mirror_exact(&mut app);
}

/// The drain against the real process (protocol §11, transcript
/// `08_traffic_light.json`): `Go` drains `Waiting` and reads `Light`
/// through a read arc, both read as the core's kinds, and the transcript's
/// script leaves every place, the light's colour among them, and what is
/// enabled as it pins them after every step: `Change` alone enabled
/// round the colours with nobody waiting and with two cars waiting at
/// amber and red, `Go` beside it once the light is green with cars
/// waiting, the drain taking both and then a third car alone, the light
/// left in place, id and all, and the light still cycling at the end.
fn drains_the_traffic_light(runner: &Runner) {
    let mut app = spawn_net(runner, "traffic-light", json!({}));
    if !live_or_skip(&mut app, "traffic-light") {
        return;
    }
    the_traffic_light_script(
        &mut app,
        inject_json_over_the_pipe(&TRAFFIC_LIGHT_PLACES),
        step_over_the_pipe(),
        |app, what, holds| wait_for(app, what, holds),
    );
    assert_mirror_exact(&mut app);
}

/// Whether the live traffic light declares its controls (protocol §5.1,
/// since 2026-10-16), which the presses expect. A runner from before says
/// so and `false` comes back.
fn declares_controls(app: &mut App) -> bool {
    if !read(app, |view| view.controls()).is_empty() {
        return true;
    }
    eprintln!(
        "skipping: the runner's traffic light declares no controls; rebuild it from \
         petritype-rs, or point PETRITYPE_PYTHON_RUNNER at petritype, at or after the \
         net-declared controls (2026-10-16)"
    );
    false
}

/// Presses `control` with `value` through `NetEvents::press`, as the legend
/// does, and waits for the process's answer.
#[track_caller]
fn press_over_the_pipe(app: &mut App, control: &'static str, value: ControlValue) -> PressAnswer {
    let at_once = app
        .world_mut()
        .run_system_once(move |mut net: NetEvents| net.press(control, value.clone()))
        .expect("the press runs");
    assert_eq!(at_once, None, "a remote net answers later");
    let started = Instant::now();
    loop {
        update(app);
        let answers = app
            .world_mut()
            .run_system_once(|mut net: NetEvents| net.press_answers())
            .expect("the answers are read");
        if let Some(answer) = answers.into_iter().next() {
            assert_eq!(answer.control, control);
            return answer;
        }
        assert!(
            started.elapsed() < PATIENCE,
            "no answer to the press of {control}"
        );
        std::thread::sleep(NAP);
    }
}

/// The light's colour, as the view reads it from its one token.
fn light_fill(app: &mut App) -> Option<Color> {
    read(app, |view| {
        let token = *view.tokens(LIGHT).first()?;
        view.fill(LIGHT, token)
    })
}

fn polishes_a_bowl_on_its_second_try(runner: &Runner) {
    let mut app = spawn_simulated(runner, "workshop", "2026-12-14T08:00:00.000Z");
    if !live_or_skip(&mut app, "workshop") {
        return;
    }
    let polish = read(&mut app, |view| view.transitions())
        .into_iter()
        .find(|t| t.name == "Polish")
        .expect("Polish");
    assert_eq!(
        (
            polish.tries,
            polish.switched_off_when_failed,
            polish
                .wait_between_tries
                .as_ref()
                .map(petritype::Timing::wait_words)
        ),
        (2, true, Some("waits 1s doubling".to_string()))
    );
    let polish = polish.id;
    let (rough, shelf) = (
        place_named(&mut app, "Rough"),
        place_named(&mut app, "Shelf"),
    );
    let ask = |app: &mut App, method: &str, params: Value| {
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .request(method, params)
            .expect("sent");
    };
    let drawn = |app: &mut App, place: PlaceId| {
        app.world_mut()
            .run_system_once(move |net: NetReader| net.view().drawn_tokens(place).len())
            .expect("the reader runs")
    };

    // Its first coat fails: between tries, the bowl out of Rough but drawn
    // there, held, nothing in flight or reserved.
    ask(
        &mut app,
        "inject",
        json!({"place": "Rough", "token": "Bowl"}),
    );
    wait_for(&mut app, "the bowl in Rough", move |app| {
        count_in(app, rough) == 1
    });
    ask(&mut app, "fire", json!({"transition": "Polish"}));
    wait_for(&mut app, "the bowl between tries", move |app| {
        count_in(app, rough) == 0
            && drawn(app, rough) == 1
            && transition_state(app, polish) == TransitionState::Reserved
    });
    assert_eq!(
        (
            read(&mut app, |view| view.in_flight_count()),
            read(&mut app, |view| view.reserved_count())
        ),
        (0, 0),
        "between tries, neither in flight nor reserved"
    );
    let marks: Vec<HeldMark> = {
        let mut query = app.world_mut().query::<&HeldMark>();
        query.iter(app.world()).cloned().collect()
    };
    assert_eq!(
        marks,
        [HeldMark {
            reserved: true,
            holders: 1,
            transitions: vec![polish],
        }],
        "ringed as a reservation's token"
    );

    // Its second, once due, lands it on the shelf.
    ask(&mut app, "advance", json!({}));
    ask(&mut app, "step", json!({}));
    wait_for(&mut app, "the bowl on the shelf", move |app| {
        drawn(app, rough) == 0 && drawn(app, shelf) == 1
    });
    assert_eq!(read(&mut app, |view| view.counts().landed), 1);

    // A cracked bowl fails both: back in Rough, free, and Polish off.
    ask(
        &mut app,
        "inject",
        json!({"place": "Rough", "token": "Cracked bowl"}),
    );
    wait_for(&mut app, "the cracked bowl in Rough", move |app| {
        count_in(app, rough) == 1
    });
    ask(&mut app, "fire", json!({"transition": "Polish"}));
    wait_for(&mut app, "the cracked bowl between tries", move |app| {
        count_in(app, rough) == 0 && transition_state(app, polish) == TransitionState::Reserved
    });
    ask(&mut app, "advance", json!({}));
    ask(&mut app, "step", json!({}));
    wait_for(&mut app, "Polish switched off", move |app| {
        count_in(app, rough) == 1 && transition_state(app, polish) == TransitionState::SwitchedOff
    });
    assert_eq!(read(&mut app, |view| view.counts().failed), 1);
}

/// A pod whose cabin was built for four and has room for three now: the
/// value the viewer fetched and shows says both, `built_with` beside
/// `params` (protocol §12.5). Sent back by the host as it is shown, it is
/// the same pod again; without `built_with` it is a net of another shape,
/// which the runner refuses, so that no token comes of it.
fn shows_what_a_net_was_built_with_and_takes_it_back(runner: &Runner) {
    fn inject(app: &mut App, token: &Value) {
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .request("inject", json!({"place": "Depot", "token": token}))
            .expect("sent");
    }
    let mut app = spawn_net(runner, "transit", json!({}));
    if !live_or_skip(&mut app, "transit") {
        return;
    }
    let depot = place_named(&mut app, "Depot");
    // Injects `token` and reads the value the inspector shows of it.
    let shown = |app: &mut App, token: &Value| -> Value {
        let before = listed(app, depot);
        inject(app, token);
        wait_for(app, "the pod at the depot", |app| {
            listed(app, depot).len() > before.len()
        });
        let after = listed(app, depot);
        assert_eq!(after.len(), before.len() + 1, "one token came: {after:?}");
        let pod = after[after.len() - 1];
        *app.world_mut().resource_mut::<Selection>() = Selection::Token {
            place: depot,
            token: pod,
        };
        wait_for(app, "the pod's value", |app| {
            remote(app).token_value(pod).is_some()
        });
        match remote(app).token_value(pod) {
            Some(TokenValue::Json(value)) => value.clone(),
            other => panic!("not JSON: {other:?}"),
        }
    };
    let pod = json!({"name": "Pod Nine", "kind": "Shuttle", "destination": null, "cabin": {
        "template": "Pod",
        "marking": {"Seats": ["Kit"], "Doors Open": ["Front"]},
        "params": {"seats": 4, "capacity": 3},
        "built_with": {"seats": 4, "capacity": 4},
        "switched_on": {"Sit": true, "Go To Door": true, "Close Doors": true,
                        "Clear Announcement": true},
        "stepping": {}}});
    let first = shown(&mut app, &pod);
    for part in ["params", "built_with"] {
        assert_eq!(first["cabin"][part], pod["cabin"][part], "{part}");
    }
    let mut otherwise = first.clone();
    otherwise["cabin"]
        .as_object_mut()
        .expect("a cabin")
        .remove("built_with");
    inject(&mut app, &otherwise);
    assert_eq!(shown(&mut app, &first), first, "sent back as it is shown");
}

fn dries_a_pot_out_of_time(runner: &Runner) {
    use petritype_bevy::AbandonedFiring;
    let mut app = spawn_net(runner, "workshop", json!({}));
    if !live_or_skip(&mut app, "workshop") {
        return;
    }
    let transitions = read(&mut app, |view| view.transitions());
    let dry = transitions
        .iter()
        .find(|t| t.name == "Dry")
        .expect("Dry")
        .clone();
    assert_eq!(
        (dry.runs, dry.real_time_limit),
        (Some(Runs::Thread), Some(Duration::from_millis(50)))
    );
    for transition in &transitions {
        assert!(
            transition.runs.is_some(),
            "{} says how its function runs",
            transition.name
        );
        assert!(
            transition.real_time_limit.is_some(),
            "{} says its limit",
            transition.name
        );
    }
    let rack = read(&mut app, |view| view.places())
        .into_iter()
        .find(|place| place.name == "Rack")
        .expect("Rack")
        .id;
    app.world_mut()
        .resource_mut::<RemoteNet>()
        .request("inject", json!({"place": "Rack", "token": "pot"}))
        .expect("sent");
    wait_for(&mut app, "the pot on the rack", move |app| {
        count_in(app, rack) == 1
    });

    // Dry is declared first: the step fires it, and it runs out of time.
    app.world_mut().resource_mut::<Stepper>().request_fire();
    wait_for(&mut app, "Dry out of time", |app| {
        read(app, |view| view.counts().failed) == 1 && step_phase(app) == FirePhase::Ready
    });
    assert_eq!(count_in(&mut app, rack), 1, "the pot is back");
    let dry_id = dry.id;
    wait_for(&mut app, "its function listed as abandoned", move |app| {
        read(app, |view| view.abandoned())
            .iter()
            .any(|each| each.transition == dry_id)
    });
    let abandoned: Vec<AbandonedFiring> = read(&mut app, |view| view.abandoned());

    // Refused while the function dries the pot: nothing launches.
    app.world_mut().resource_mut::<Stepper>().request_fire();
    update(&mut app);
    wait_for(&mut app, "the step refused", |app| {
        step_phase(app) == FirePhase::Ready
    });
    assert_eq!(read(&mut app, |view| view.counts().launched), 1, "refused");
    assert_eq!(
        read(&mut app, |view| view.abandoned()),
        abandoned,
        "answered before the pot dried"
    );

    wait_for(&mut app, "the function's return", |app| {
        read(app, |view| view.abandoned()).is_empty()
    });
    app.world_mut().resource_mut::<Stepper>().request_fire();
    wait_for(&mut app, "Dry launched again", |app| {
        read(app, |view| view.counts().launched) == 2
    });
}

fn ships_a_pot_on_an_async_function(runner: &Runner) {
    let mut app = spawn_net(runner, "workshop", json!({}));
    if !live_or_skip(&mut app, "workshop") {
        return;
    }
    let ship = read(&mut app, |view| view.transitions())
        .into_iter()
        .find(|t| t.name == "Ship")
        .expect("Ship");
    assert_eq!(
        (ship.runs, ship.per_thread),
        (Some(Runs::Async), Some(1)),
        "async, on no thread"
    );
    let crate_place = place_named(&mut app, "Crate");
    let sent = place_named(&mut app, "Sent");
    let ask = |app: &mut App, method: &str, params: Value| {
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .request(method, params)
            .expect("sent");
    };

    ask(
        &mut app,
        "inject",
        json!({"place": "Crate", "token": "Vase"}),
    );
    wait_for(&mut app, "the vase in the crate", move |app| {
        count_in(app, crate_place) == 1
    });
    ask(
        &mut app,
        "fire",
        json!({"transition": "Ship", "wait": true}),
    );
    wait_for(&mut app, "the vase sent", move |app| {
        count_in(app, sent) == 1 && count_in(app, crate_place) == 0
    });
    assert_eq!(read(&mut app, |view| view.counts().landed), 1);

    // A lost mug waits for a van that never comes, past its limit.
    ask(
        &mut app,
        "inject",
        json!({"place": "Crate", "token": "Lost mug"}),
    );
    wait_for(&mut app, "the mug in the crate", move |app| {
        count_in(app, crate_place) == 1
    });
    ask(
        &mut app,
        "fire",
        json!({"transition": "Ship", "wait": true}),
    );
    wait_for(&mut app, "the mug's firing out of time", |app| {
        read(app, |view| view.counts().failed) == 1
    });
    wait_for(&mut app, "the mug back in the crate", move |app| {
        count_in(app, crate_place) == 1
    });
    assert!(
        read(&mut app, |view| view.abandoned()).is_empty(),
        "stopped, nothing runs on"
    );
    assert_eq!(count_in(&mut app, sent), 1);
}

/// The traffic light's controls against the real process (protocol §6.6,
/// the end of transcript `08_traffic_light.json`): all four read as
/// declared, `Light` filled by its token, and the light's fill read from
/// its token; `change` fires `Change`, red to green, and the view follows;
/// `car` with nothing typed adds `Car 1`, and with `"Taxi"` adds `Taxi`;
/// `change` again, with both waiting at green, fires `Change` and not `Go`,
/// green to amber; a control the net does not declare is `unknown_control`,
/// and values of the wrong kind `invalid_params`, nothing run. Then `hold`
/// reserves `Hold`, the light ringed as a reservation's, and `release`
/// launches it with a reason: it lands with its note, which the viewer
/// keeps with the landing, and the hold is noted in `Holds`.
fn presses_the_traffic_light(runner: &Runner) {
    let mut app = spawn_net(runner, "traffic-light", json!({}));
    if !live_or_skip(&mut app, "traffic-light") || !declares_controls(&mut app) {
        return;
    }
    let controls = read(&mut app, |view| view.controls());
    let names: Vec<(&str, &str)> = controls
        .iter()
        .map(|c| (c.name.as_str(), c.label.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("car", "+ Car"),
            ("change", "Change"),
            ("hold", "Hold"),
            ("release", "Release")
        ]
    );
    assert_eq!(
        (controls[2].node, controls[2].action),
        (Some(ControlNode::Transition(HOLD)), Some(Action::Fire))
    );
    assert_eq!(
        (controls[3].node, controls[3].action),
        (Some(ControlNode::Transition(HOLD)), Some(Action::Launch))
    );
    assert_eq!(
        (&controls[0].kind, controls[0].node, controls[0].action),
        (
            &ControlKind::Text {
                placeholder: Some("name".into())
            },
            Some(ControlNode::Place(WAITING)),
            Some(Action::Inject)
        )
    );
    assert_eq!(
        (&controls[1].kind, controls[1].node, controls[1].action),
        (
            &ControlKind::Button,
            Some(ControlNode::Transition(CHANGE)),
            Some(Action::Fire)
        )
    );
    assert_eq!(
        read(&mut app, |view| view.place_style(LIGHT)),
        Some(PlaceStyle::fill_token())
    );
    assert_eq!(read(&mut app, |view| view.place_style(WAITING)), None);
    let row = |app: &mut App, what: &str, expected: [&[&str]; 3]| {
        let expected: [Vec<String>; 3] =
            expected.map(|column| column.iter().map(|value| value.to_string()).collect());
        wait_for(app, what, |app| traffic_light_table(app) == expected);
    };
    row(&mut app, "the seed", [&["red"], &[], &[]]);
    assert_eq!(light_fill(&mut app), Some(Color::srgb_u8(0xff, 0x63, 0x47)));

    let pressed = |answer: PressAnswer| (answer.status, answer.reason);
    assert_eq!(
        pressed(press_over_the_pipe(&mut app, "change", ControlValue::None)),
        (PressStatus::Pressed, None)
    );
    row(&mut app, "Change pressed", [&["green"], &[], &[]]);
    assert_eq!(light_fill(&mut app), Some(Color::srgb_u8(0x32, 0xcd, 0x32)));

    assert_eq!(
        pressed(press_over_the_pipe(
            &mut app,
            "car",
            ControlValue::Text(String::new())
        )),
        (PressStatus::Pressed, None)
    );
    row(
        &mut app,
        "a car with no name",
        [&["green"], &["Car 1"], &[]],
    );
    assert_eq!(
        pressed(press_over_the_pipe(
            &mut app,
            "car",
            ControlValue::Text("Taxi".into())
        )),
        (PressStatus::Pressed, None)
    );
    row(&mut app, "the taxi", [&["green"], &["Car 1", "Taxi"], &[]]);
    wait_for(&mut app, "Go, Change and Hold enabled", |app| {
        read(app, |view| view.enabled()) == [GO, CHANGE, HOLD]
    });

    // `change` fires Change, whatever the net's own choice would be.
    assert_eq!(
        pressed(press_over_the_pipe(&mut app, "change", ControlValue::None)),
        (PressStatus::Pressed, None)
    );
    row(
        &mut app,
        "Change pressed with two waiting",
        [&["amber"], &["Car 1", "Taxi"], &[]],
    );
    assert_eq!(light_fill(&mut app), Some(Color::srgb_u8(0xff, 0xa5, 0x00)));

    // Refused, and nothing run.
    let refused = |answer: PressAnswer| match answer.status {
        PressStatus::Error(code) => code,
        other => panic!("not refused: {other:?} {:?}", answer.reason),
    };
    assert_eq!(
        refused(press_over_the_pipe(&mut app, "nope", ControlValue::None)),
        "unknown_control"
    );
    assert_eq!(
        refused(press_over_the_pipe(
            &mut app,
            "car",
            ControlValue::Number(7.0)
        )),
        "invalid_params"
    );
    assert_eq!(
        refused(press_over_the_pipe(
            &mut app,
            "change",
            ControlValue::Bool(true)
        )),
        "invalid_params"
    );
    assert_eq!(
        traffic_light_table(&mut app),
        [
            vec!["amber".to_string()],
            vec!["Car 1".to_string(), "Taxi".to_string()],
            vec![]
        ]
    );

    // `hold` reserves Hold, which reads the light: the light is held by a
    // reservation, and stays where it is.
    assert_eq!(
        pressed(press_over_the_pipe(&mut app, "hold", ControlValue::None)),
        (PressStatus::Pressed, None)
    );
    let light = tokens_in(&mut app, LIGHT)[0];
    wait_for(&mut app, "the light held by Hold's reservation", |app| {
        held_mark(app, light)
            == Some(HeldMark {
                reserved: true,
                holders: 1,
                transitions: vec![HOLD],
            })
    });
    // `release` launches it with a reason: it lands with its note.
    assert_eq!(
        pressed(press_over_the_pipe(
            &mut app,
            "release",
            ControlValue::Text("parade".into())
        )),
        (PressStatus::Pressed, None)
    );
    wait_for(&mut app, "Hold landed, with its note", |app| {
        let stats = app.world().resource::<FiringStats>();
        stats.of(HOLD).last_landing.and_then(|landing| landing.note)
            == Some("held for the parade".to_string())
    });
    assert_eq!(
        app.world()
            .resource::<FiringStats>()
            .last_landing()
            .map(|landing| landing.transition),
        Some(HOLD)
    );
    wait_for(&mut app, "the hold noted, the light free", |app| {
        read(app, |view| view.count(common::HOLDS)) == 1 && held_mark(app, light).is_none()
    });
    assert_mirror_exact(&mut app);
}

/// The mark of the canvas's token `token`, when a firing holds it.
fn held_mark(app: &mut App, token: TokenId) -> Option<HeldMark> {
    let mut query = app
        .world_mut()
        .query_filtered::<(&TokenView, Option<&HeldMark>), Without<InPane>>();
    query
        .iter(app.world())
        .find(|(view, _)| view.id == token)
        .and_then(|(_, mark)| mark.cloned())
}

/// A second level against the real process: into the bus's cabin, then
/// into a token of the cabin that holds a net, if any does. As `transit`
/// is built (petritype-rs `79a7778`) no cabin place is nested: it says so,
/// and the depth is tested headless (`tests/nested.rs`).
fn descends_a_second_level_where_a_cabin_holds_a_net(runner: &Runner) {
    let mut app = spawn_net(runner, "transit", json!({}));
    wait_live(&mut app);
    let depot = place_named(&mut app, "Depot");
    let bus = listed(&mut app, depot)[0];
    assert!(
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .descend(depot, bus)
    );
    wait_for(&mut app, "the cabin", |app| {
        phase(app) == Phase::Live && remote(app).net_name() == Some("cabin")
    });
    let holder = app
        .world_mut()
        .run_system_once(|net: NetReader| {
            let view = net.view();
            view.places()
                .into_iter()
                .filter(|place| place.nested)
                .find_map(|place| {
                    view.tokens(place.id)
                        .into_iter()
                        .find(|&token| view.inner_count(place.id, token).is_some())
                        .map(|token| (place.id, token))
                })
        })
        .expect("the reader runs");
    let Some((place, token)) = holder else {
        eprintln!("no token of transit's cabins holds a net: the second level is tested headless");
        return;
    };
    assert!(
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .descend(place, token)
    );
    wait_for(&mut app, "the second level", |app| {
        phase(app) == Phase::Live
            && remote(app)
                .breadcrumb()
                .is_some_and(|crumb| crumb.matches(" > ").count() == 2)
    });
    assert_mirror_exact(&mut app);
}

// ----- no runner needed ----------------------------------------------------------------

#[test]
fn a_program_that_does_not_exist_is_an_error() {
    let spawned = RemoteNet::spawn(
        Command::new("/definitely/not/a/program"),
        Some(NET),
        json!({}),
    );
    assert!(spawned.is_err());
}

#[cfg(unix)]
#[test]
fn a_process_that_exits_at_once_closes_the_connection() {
    let remote = RemoteNet::spawn(Command::new("true"), None, json!({})).expect("`true` starts");
    let mut app = headless(remote);
    app.insert_resource(TimeUpdateStrategy::Automatic);
    // A few updates, as a rule; the bound is generous because a process
    // another test spawns at the same moment can briefly hold this one's
    // pipes open (see the end of the file).
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(10) {
        update(&mut app);
        if matches!(phase(&app), Phase::Closed(_)) {
            break;
        }
        std::thread::sleep(NAP);
    }
    let Phase::Closed(reason) = phase(&app) else {
        panic!("still {:?}", phase(&app));
    };
    eprintln!("`true` closed the connection: {reason}");
}

#[cfg(unix)]
#[test]
fn a_child_transport_echoes_through_cat_and_drops_promptly() {
    let mut transport = ChildTransport::spawn(Command::new("cat")).expect("`cat` starts");
    transport.send("{\"hello\": 1}").expect("`cat` reads");
    let started = Instant::now();
    let mut lines = Vec::new();
    while lines.is_empty() && started.elapsed() < Duration::from_secs(10) {
        lines = transport.receive().expect("`cat` is still there");
        std::thread::sleep(NAP);
    }
    assert_eq!(lines, ["{\"hello\": 1}"]);
    assert!(transport.stderr().is_empty());
    let dropping = Instant::now();
    drop(transport);
    // `cat` exits on end of file, and at worst it is killed when the two
    // seconds' grace is up: either way the drop does not hang.
    assert!(dropping.elapsed() < Duration::from_secs(3));
}

#[cfg(unix)]
#[test]
fn lines_written_before_an_exit_are_not_lost() {
    let mut command = Command::new("sh");
    command.args(["-c", "echo one; echo two >&2; echo; echo three; exit 3"]);
    let mut transport = ChildTransport::spawn(command).expect("`sh` starts");
    let started = Instant::now();
    let mut lines = Vec::new();
    let error = loop {
        match transport.receive() {
            Ok(more) => lines.extend(more),
            Err(error) => break error,
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "no end of file"
        );
        std::thread::sleep(NAP);
    };
    assert_eq!(lines, ["one", "three"], "every line, and no empty one");
    assert!(error.0.starts_with("the net process"), "{error}");
    assert_eq!(transport.receive(), Err(error), "it keeps failing");
    let mut stderr = transport.stderr();
    while stderr.is_empty() && started.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(NAP);
        stderr = transport.stderr();
    }
    assert_eq!(stderr, ["two"]);
    // That a `send` now fails is not asserted: it once succeeded, most
    // likely because on macOS a pipe is made close-on-exec only after it is
    // made, so a process another test spawned at that moment inherited the
    // read end of this one's stdin and kept it open.
}
