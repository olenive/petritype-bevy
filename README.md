# petritype-bevy

A [Bevy](https://bevy.org) visualiser for [`petritype`](https://github.com/olenive/petritype-rs)
nets: typed, executable, observable Petri nets.

A `Net` goes in as a resource and comes out as entities: one per place,
transition, edge and token, laid out in ranks the way Graphviz `dot` would.
The app launches firings when you ask it to, runs their bodies off the main
thread, mirrors the net's event log onto those entities, and animates tokens
travelling from place to transition to place. A frame costs O(changes), never
O(state).

```rust
use bevy::prelude::*;
use petritype_bevy::{NetRes, PetritypePlugin};

App::new()
    .add_plugins((DefaultPlugins, PetritypePlugin))
    .insert_resource(NetRes(net))
    .run();
```

## The demo

```
cargo run --example parcel
```

A parcel distribution centre: `Receiving -> Sort -> Sorting -> Stage ->
Staging Area -> Dispatch Truck -> Dispatched`, seeded with eight parcels. The
truck loads the whole platform at once, and every fourth parcel misses its
first truck, which is the edge curving back up to Staging Area. It starts
idle, so the seeded parcels are visible before anything moves.

## Controls

| Control | What it does |
|---|---|
| **Step** button, or `Right` | One animated step, while idle. Ignored while a step is under way. |
| **Repeat Step** button, or `Space` | Toggle Repeat Step mode. |
| **Activate** button | Toggle Activate mode. |
| **Reset** button, or `R` | Rebuild the net from its `NetFactory`: the starting marking, counters at zero. Greyed out, with a tooltip saying why, unless the net is resettable and a factory is present. |
| **Light** / **Dark** button, or `T` | Switch the theme (dark by default). |
| Hover | A token's full label, a transition's name and state, or a place's name and count. |

The status line shows `fired`, the net's `state` counter, the mode, and how
many transitions are `in flight`.

## The two modes

- **Repeat Step** is for watching. One firing at a time, chosen by the
  net's selector (`Net::select`: a custom one if the net has one, otherwise
  highest priority, then declaration order). The
  chosen transition and its input places light up, the consumed tokens travel
  into the transition, and only then does its body run, on a thread of its
  own. When it finishes, the output places light up and the produced tokens
  travel out. The next firing waits for that animation. Click the button
  again to stop after the current firing. A failed firing flashes the
  transition red; if the transition restores its tokens, they travel back.
- **Activate** is for running. Every frame it launches everything fireable,
  as the core's concurrent driver does (the selector is not consulted), and
  distributes each result as soon as its thread finishes. Tokens still
  travel, faster, but nothing waits for them.

Both go back to idle by themselves when nothing is fireable and nothing is in
flight. Bodies already running when you stop a mode are still distributed.

## Reset

A `Net` cannot be cloned and a run consumes its seed tokens, so Reset builds
the net again. Whether that really is a reset only the author knows (a body
may write files, call a service or draw random numbers), so it takes two
things:

- the net declares it, with `NetBuilder::resettable()` in its definition;
- the app inserts a `NetFactory` beside the `NetRes`, usually the same
  function that built the first net:

```rust
.insert_resource(NetRes(build()?))
.insert_resource(NetFactory::new(build))
```

Without both, the button is greyed out and hovering it says what is missing.

Reset drops the mode to idle, abandons any animation, replaces the net and
rebuilds the whole view (an identical net lays out identically). Bodies still
running on threads cannot be stopped; when they finish, their results are
recognised as belonging to the old net and thrown away.

## Layout

Places and transitions are ranked top to bottom by their longest path from a
source; edges that close a cycle are set aside as back-edges and drawn as a
curve bowing to the right. Within a rank, nodes are ordered to reduce
crossings. To change it, insert a `Layout` before the app runs: set
`direction`, `rank_sep` or `node_sep` on a `Layout::default()`, or use
`Layout::default().with_direction(Direction::LeftRight)`. The camera frames the whole net below the control bar and
reframes when the window is resized.

Tokens are small circles packed inside their place: one in the centre, a ring
of 6, then a ring of 12. A place holding more than 19 draws 19 and its count
says the rest.

## The plugins

`PetritypePlugin` is `MirrorPlugin` + `RenderPlugin`.

- **`MirrorPlugin`** needs no window. It owns `NetRes`, the `Layout`, the
  run modes (`RunMode`, `Pace`, `Executor`, `Stepper`), the `ViewIndex`, and
  the systems that keep `PlaceView`, `TransitionView`, `TokenView` and
  `EdgeView` equal to the net and move tokens with `Tween`s. They are named by
  the `MirrorSystems` set, so your own systems can order against them. Each
  drained event is also re-emitted as a `PetritypeEvent` message.
- **`RenderPlugin`** needs `DefaultPlugins`. It draws the entities, the edges
  (as gizmos), the control bar and the tooltip, frames the camera, and reads
  the keyboard. It includes **`ThemePlugin`** (`Theme::Light` or
  `Theme::Dark`, each with a `Palette`; dark is the default).

Splitting them is what makes the mirror testable: `tests/mirror.rs` runs
`MinimalPlugins` + `MirrorPlugin` with time stepped by hand, bodies run inline
(`Executor::Inline`) and zero-length moves (`Pace`), and checks after every
frame that the set of token entities *is* the net's marking.

## Not here yet

Clicking on nodes, an inspector panel, panning and zooming.

## Licence

MIT. See `LICENSE-MIT`.
