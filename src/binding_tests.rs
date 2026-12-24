//! A transition's binding function and the arcs it decides, shown alike for
//! a net in process and for the same net on the Rust runner: the row of the
//! box, the inspector's words and the double outline at an arc's place; and
//! read from the wire as the runner itself reads one, or refused.

use bevy::prelude::Vec2;
use petritype::{
    BindingBound, BindingFunction, Count, Lent, Net, NetBuilder, Parameter, PlaceId, TakeArc,
};
use petritype_runner::{NetEntry, Params};
use serde_json::{Value, json};

use crate::arcs::{ArcShape, CHOSEN_BOX, CHOSEN_GAP, HOLLOW_STROKE, TAIL_BOX, Tail};
use crate::filter::{binding_label, binding_text};
use crate::reader::{ArcSummary, BindingSummary, NetView, TransitionSummary};
use crate::remote::testing::{depot_net, depot_registry, live_carrying, live_on};
use crate::render::rows_of;
use crate::view::{ArcViewKind, InputArc, InputDoes};

/// One transition as shown: its name, its binding function, its box's rows
/// of it and its input arcs.
type Shown = (
    String,
    Option<BindingSummary>,
    Vec<String>,
    Vec<(PlaceId, InputArc)>,
);

/// Each transition of a net as shown, and its input arcs whose tokens a
/// binding function chooses.
fn shown(net: &NetView) -> (Vec<Shown>, Vec<String>) {
    let transitions = net
        .transitions()
        .into_iter()
        .map(|transition| {
            let rows = rows_of(&transition).into_iter().map(|row| row.text);
            let rows = rows.filter(|row| row.starts_with("binding")).collect();
            let binding = transition.binding_function;
            (transition.name, binding, rows, transition.inputs)
        })
        .collect();
    let chosen = net
        .arcs()
        .into_iter()
        .filter(|arc| arc.input().is_some_and(|input| input.chosen))
        .map(|arc| arc.name().to_string())
        .collect();
    (transitions, chosen)
}

/// The transition `name` of `net`.
fn named(net: &NetView, name: &str) -> TransitionSummary {
    let mut transitions = net.transitions().into_iter();
    transitions
        .find(|transition| transition.name == name)
        .expect("a transition of the net")
}

/// `Sort`, whose two arcs take all, those `binding` decides chosen by it.
fn sorting(binding: impl Into<BindingFunction>) -> Net {
    let mut b = NetBuilder::new();
    b.param::<u32>("load", 4);
    let shelf = b.place::<u32>("Shelf");
    let bins = b.place::<u32>("Bins");
    let done = b.place::<u32>("Done");
    b.transition(
        "Sort",
        (
            petritype::ResetArc::new(shelf).at_least(1).named("parcels"),
            petritype::ResetArc::new(bins).named("bins"),
        ),
        (
            done.named("sorted").passing_on("parcels"),
            done.named("emptied").passing_on("bins"),
        ),
        |parcels: Vec<Lent<u32>>, bins: Vec<Lent<u32>>| {
            let pass = |all: Vec<Lent<u32>>| all.into_iter().map(Lent::pass_on).collect::<Vec<_>>();
            (pass(parcels), pass(bins))
        },
    )
    .binding_function(binding);
    b.build().expect("the net builds")
}

/// `depot`, whose `pick` a designer's function decides and whose
/// `consolidate` shares evenly between two bays: the same in process and
/// from the Rust runner, in the box, in the arcs and in the inspector.
#[test]
fn a_binding_function_is_shown_alike_in_process_and_from_the_runner() {
    let net = depot_net();
    let here = shown(&NetView::of_local(&net));
    let remote = live_carrying(depot_registry(), "depot");
    let there = shown(&NetView::of_remote(&remote));
    assert_eq!(there, here);
    let (transitions, chosen) = here;
    assert_eq!(chosen, ["parcels", "north", "south"]);
    let rows: Vec<(&str, &str)> = transitions
        .iter()
        .flat_map(|(name, _, rows, _)| rows.iter().map(|row| (name.as_str(), row.as_str())))
        .collect();
    assert_eq!(
        rows,
        [
            ("pick", "binding heaviest_pair"),
            ("consolidate", "binding even shares")
        ]
    );
    for view in [NetView::of_local(&net), NetView::of_remote(&remote)] {
        for (name, said) in [
            (
                "pick",
                vec![
                    "binding: heaviest_pair",
                    "parcels from Shelf: takes a list of 2, chosen by its binding function",
                    "pallet from Pallets: takes one",
                ],
            ),
            (
                "consolidate",
                vec![
                    "binding: even shares of every arc that takes all",
                    "north from North Bay: takes all, chosen by its binding function",
                ],
            ),
            ("scan", vec![]),
        ] {
            let transition = named(&view, name).id;
            let rows = crate::inspector::rows_for_test(&view, transition);
            for row in &said {
                assert!(rows.iter().any(|each| each == row), "{row:?}: {rows:?}");
            }
            assert_eq!(
                rows.iter().any(|row| row.starts_with("binding: ")),
                !said.is_empty(),
                "{name}: {rows:?}"
            );
        }
    }
}

/// Each standard function in the libraries' words, a bound where given and
/// a parameter in angle brackets, and in the inspector with the arcs it
/// names; from a net in process and from the runner's topology of it.
#[test]
fn each_standard_binding_function_is_worded_as_the_libraries_draw_it() {
    fn much() -> petritype::AsMuchAsFits {
        BindingFunction::as_much_as_fits("parcels")
    }
    type Build = fn() -> BindingFunction;
    let cases: [(Build, &str, &str); 6] = [
        (
            || much().into(),
            "parcels as much as fits",
            "parcels as much as fits",
        ),
        (
            || much().least(1).most(Parameter::named("load")).into(),
            "parcels as much as fits, at least 1, up to <load>",
            "parcels as much as fits, at least 1, up to <load>",
        ),
        (
            || much().most(3).into(),
            "parcels as much as fits, up to 3",
            "parcels as much as fits, up to 3",
        ),
        (
            || BindingFunction::declaration_order(&["bins", "parcels"]),
            "declaration order",
            "declaration order of bins, parcels",
        ),
        (
            || BindingFunction::declaration_order(&[]),
            "declaration order",
            "declaration order of every arc that takes all",
        ),
        (
            || BindingFunction::even_shares(&["parcels", "bins"]),
            "even shares",
            "even shares of parcels, bins",
        ),
    ];
    for (binding, label, text) in cases {
        let build = move || sorting(binding());
        let net = build();
        let entry = NetEntry::new("sorting", move |_: &Params| Ok(build()));
        let remote = live_carrying(vec![entry], "sorting");
        for view in [NetView::of_local(&net), NetView::of_remote(&remote)] {
            let sort = named(&view, "Sort");
            let binding = sort.binding_function.as_ref().expect("its function");
            assert_eq!((binding_label(binding), binding_text(binding)), {
                (label.to_string(), text.to_string())
            });
            let rows: Vec<String> = rows_of(&sort).into_iter().map(|row| row.text).collect();
            assert_eq!(rows, ["Sort".to_string(), format!("binding {label}")]);
        }
        assert_eq!(
            shown(&NetView::of_local(&net)),
            shown(&NetView::of_remote(&remote)),
            "{label}"
        );
    }
}

/// A topology of one transition with `binding`, and an arc of `fields`.
fn topology(binding: Value, fields: Value) -> Value {
    let mut arc = json!({"name": "a", "place": "Dock", "transition": "Pack", "direction": "in",
                         "does": "take"});
    for (name, value) in fields.as_object().expect("fields") {
        arc[name] = value.clone();
    }
    let mut pack = crate::remote::testing::transition("Pack");
    pack["binding_function"] = binding;
    json!({"places": [{"name": "Dock", "type_name": "u32", "serializable": true}],
           "transitions": [pack], "arcs": [arc], "tie_break": "first_declared"})
}

/// Whether the viewer reads `topology`, or why not, the Rust runner's own
/// reader having come to the same.
fn read_as_the_runner_does(topology: &Value) -> Result<crate::remote::wire::Topology, String> {
    let ours = serde_json::from_value::<crate::remote::wire::Topology>(topology.clone())
        .map_err(|error| error.to_string());
    let theirs = serde_json::from_value::<petritype_runner::protocol::Topology>(topology.clone());
    assert_eq!(
        ours.is_ok(),
        theirs.is_ok(),
        "{topology}: {ours:?}, the runner {theirs:?}"
    );
    ours
}

/// Each shape reads as written, a member given as `null` being absent; one
/// whose members do not fit its function refuses the topology, as it does
/// in the runner.
#[test]
fn a_binding_function_reads_in_every_shape_and_one_of_no_shape_is_refused() {
    let read = |binding: Value| {
        read_as_the_runner_does(&topology(binding, json!({}))).map(|read| {
            read.transitions[0]
                .binding_function
                .as_ref()
                .map(|binding| binding.0.clone())
        })
    };
    let much = |least, most| BindingSummary::AsMuchAsFits {
        arc: "a".into(),
        least,
        most,
    };
    let load = || Some(BindingBound::Parameter("load".into()));
    for (written, expected) in [
        (
            json!({"function": "as_much_as_fits", "arc": "a"}),
            much(None, None),
        ),
        (
            json!({"function": "as_much_as_fits", "arc": "a", "least": 0,
                   "most": {"parameter": "load"}}),
            much(Some(BindingBound::Number(0)), load()),
        ),
        (
            json!({"function": "as_much_as_fits", "arc": "a", "least": {"parameter": "load"},
                   "most": 1}),
            much(load(), Some(BindingBound::Number(1))),
        ),
        (
            json!({"function": "as_much_as_fits", "arc": "a", "least": null, "arcs": null}),
            much(None, None),
        ),
        (
            json!({"function": "declaration_order", "arcs": ["a", "b"]}),
            BindingSummary::DeclarationOrder {
                arcs: vec!["a".into(), "b".into()],
            },
        ),
        (
            json!({"function": "even_shares", "arcs": []}),
            BindingSummary::EvenShares { arcs: Vec::new() },
        ),
        (
            json!({"function": "heaviest_two"}),
            BindingSummary::Function {
                name: "heaviest_two".into(),
            },
        ),
    ] {
        assert_eq!(read(written.clone()), Ok(Some(expected)), "{written}");
    }
    assert_eq!(read(Value::Null), Ok(None), "none");

    for (bad, named) in [
        (json!({}), "\"function\""),
        (json!({"function": 3}), "\"function\""),
        (json!({"function": ""}), "\"function\""),
        (
            json!({"function": "heaviest_two", "arcs": ["a"]}),
            "\"arcs\"",
        ),
        (json!({"function": "as_much_as_fits"}), "\"arc\""),
        (json!({"function": "as_much_as_fits", "arc": ""}), "\"arc\""),
        (json!({"function": "as_much_as_fits", "arc": 3}), "\"arc\""),
        (
            json!({"function": "as_much_as_fits", "arc": "a", "arcs": []}),
            "\"arcs\"",
        ),
        (
            json!({"function": "as_much_as_fits", "arc": "a", "least": -1}),
            "\"least\"",
        ),
        (
            json!({"function": "as_much_as_fits", "arc": "a", "least": 1.5}),
            "\"least\"",
        ),
        (
            json!({"function": "as_much_as_fits", "arc": "a", "most": 0}),
            "\"most\"",
        ),
        (
            json!({"function": "as_much_as_fits", "arc": "a", "most": true}),
            "\"most\"",
        ),
        (
            json!({"function": "as_much_as_fits", "arc": "a", "most": {"parameter": ""}}),
            "\"most\"",
        ),
        (
            json!({"function": "as_much_as_fits", "arc": "a",
                   "most": {"parameter": "load", "least": 1}}),
            "\"most\"",
        ),
        (json!({"function": "even_shares"}), "\"arcs\""),
        (json!({"function": "even_shares", "arcs": "a"}), "\"arcs\""),
        (
            json!({"function": "declaration_order", "arcs": [3]}),
            "\"arcs\"",
        ),
        (
            json!({"function": "declaration_order", "arcs": [""]}),
            "\"arcs\"",
        ),
        (
            json!({"function": "declaration_order", "arcs": ["a"], "most": 1}),
            "\"most\"",
        ),
    ] {
        let refused = read(bad.clone()).expect_err(&bad.to_string());
        assert!(refused.contains(named), "{bad}: {refused}");
    }
}

/// `chosen_by` reads on an arc that takes, whatever its count, as the one
/// word the protocol writes; on an arc that reads or inhibits, on an output
/// arc and as any other word it refuses the topology, naming it, as in the
/// runner.
#[test]
fn chosen_by_is_read_on_an_arc_that_takes_and_refused_elsewhere() {
    let heaviest = || json!({"function": "heaviest_two"});
    let read = |fields: Value| read_as_the_runner_does(&topology(heaviest(), fields));
    let by = "binding_function";
    for fields in [
        json!({"chosen_by": by}),
        json!({"chosen_by": by, "list_of": 2}),
        json!({"chosen_by": by, "list_of": "all", "at_least": 0}),
    ] {
        let topology = read(fields.clone()).expect("it reads");
        assert_eq!(topology.arcs[0].chosen_by.as_deref(), Some(by), "{fields}");
    }
    assert!(read(json!({"chosen_by": null})).is_ok_and(|read| read.arcs[0].chosen_by.is_none()));
    for fields in [
        json!({"does": "read", "chosen_by": by}),
        json!({"does": "inhibit", "count": 1, "chosen_by": by}),
        json!({"chosen_by": "guard"}),
        json!({"direction": "out", "does": null, "count": 1, "chosen_by": by}),
        json!({"direction": "out", "does": null, "count": 1, "chosen_by": "guard"}),
    ] {
        let refused = read(fields.clone()).expect_err(&fields.to_string());
        assert!(
            refused.contains("`chosen_by") && refused.contains("arc \"a\" of transition \"Pack\""),
            "{fields}: {refused}"
        );
    }
}

/// An arc its binding function decides is drawn as it would be, with an
/// outline round its square or its least's box and two round its number,
/// each clear of what is inside it and the line starting beyond; one of a
/// single token has no mark at its place, and none is drawn.
#[test]
fn a_chosen_arcs_mark_has_a_double_outline_the_line_starts_beyond() {
    use crate::arcs::HollowMark;
    let all = |at_least| Count::All { at_least };
    let points = [Vec2::new(0.0, 100.0), Vec2::ZERO];
    let start = |shape: &ArcShape| shape.stretches[0][0];
    for (count, tail) in [
        (all(0), Tail::Square { filled: false }),
        (all(1), Tail::Square { filled: true }),
        (all(12), Tail::Least(12)),
        (Count::Number(1), Tail::Number(1)),
        (Count::Number(12), Tail::Number(12)),
    ] {
        let plain = InputArc::new(InputDoes::Take, count);
        let shape_of = |arc| ArcShape::of(ArcViewKind::Input(arc), &points).expect("drawn");
        let (bare, chosen) = (shape_of(plain), shape_of(plain.with_chosen()));
        assert_eq!((bare.chosen, chosen.chosen), (false, true), "{tail:?}");
        let (drawn, centre) = chosen.tail.expect("a tail");
        assert_eq!(drawn, tail);
        let (outer, inside) = HollowMark::Chosen(tail).outlines();
        let half = |outline: &[Vec2]| outline.iter().fold(Vec2::ZERO, |far, at| far.max(at.abs()));
        assert_eq!(half(&outer) - half(&inside), Vec2::splat(HOLLOW_STROKE));
        // What the outer outline goes round, and the gap to it.
        let within = match tail {
            Tail::Number(_) => {
                let (edge, clear) = HollowMark::ChosenNumber(tail).outlines();
                let number = tail.half_size();
                assert!(half(&clear).x > number.x * 0.9, "{tail:?}: the number fits");
                assert_eq!(half(&edge).y, CHOSEN_BOX / 2.0);
                half(&edge)
            }
            _ => Vec2::new(tail.half_size().x, TAIL_BOX / 2.0),
        };
        let gap = half(&inside) - within;
        assert!((gap - Vec2::splat(CHOSEN_GAP)).length() < 1e-3, "{gap}");
        let line = start(&chosen);
        assert!(
            (centre.y - half(&outer).y - line.y).abs() < 1e-3,
            "{tail:?}: the line starts at the outline"
        );
        assert!(line.y < start(&bare).y, "further than without it");
        assert!(
            points[0].y - centre.y > half(&outer).y,
            "clear of the place"
        );
    }
    let one = InputArc::new(InputDoes::Take, Count::One).with_chosen();
    let shape = ArcShape::of(ArcViewKind::Input(one), &points).expect("drawn");
    assert_eq!((shape.tail, shape.chosen), (None, false));
}

/// A wire that marks an arc whose `does` this version does not know leaves
/// it unknown, its tokens chosen by nothing the viewer can say.
#[test]
fn an_arc_of_an_unknown_kind_is_not_told_chosen() {
    let mut state = crate::remote::testing::city(1);
    state["topology"]["arcs"][0]["does"] = json!("snapshot");
    state["topology"]["arcs"][0]["chosen_by"] = json!("binding_function");
    let (remote, _handle) = live_on(state);
    let arcs = NetView::of_remote(&remote).arcs();
    assert!(matches!(
        &arcs[0],
        ArcSummary::Input {
            does: InputDoes::Unknown,
            chosen: false,
            ..
        }
    ));
}

/// [`TakeArc`]s of one token that a designer's function decides are told
/// chosen from either source, though the drawing has no mark for them.
#[test]
fn an_arc_of_one_token_is_told_chosen_and_the_inspector_says_it() {
    use petritype::Candidates;
    fn heaviest(parcels: Candidates<'_, u32>) -> Option<(Vec<&u32>,)> {
        parcels.iter().copied().max().map(|parcel| (vec![parcel],))
    }
    let build = || {
        let mut b = NetBuilder::new();
        let shelf = b.place::<u32>("Shelf");
        b.transition(
            "Pick",
            (TakeArc::new(shelf).named("parcel"),),
            (),
            |_: Lent<u32>| {},
        )
        .binding_function(BindingFunction::function(
            "heaviest",
            ("parcel",),
            ("parcel",),
            heaviest,
        ));
        b.build().expect("the net builds")
    };
    let net = build();
    let entry = NetEntry::new("picking", move |_: &Params| Ok(build()));
    let remote = live_carrying(vec![entry], "picking");
    for view in [NetView::of_local(&net), NetView::of_remote(&remote)] {
        assert_eq!(shown(&view).1, ["parcel"]);
        let pick = named(&view, "Pick").id;
        let rows = crate::inspector::rows_for_test(&view, pick);
        let said = "parcel from Shelf: takes one, chosen by its binding function";
        assert!(rows.iter().any(|row| row == said), "{rows:?}");
    }
}
