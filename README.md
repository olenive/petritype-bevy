# petritype-bevy

A [Bevy](https://bevy.org) visualiser for [`petritype`](https://github.com/olenive/petritype-rs)
nets: typed, executable, observable Petri nets.

A `Net` goes in as a resource and comes out as entities: one per place,
transition, arc and token, laid out in ranks the way Graphviz `dot` would.
The app launches firings when asked, runs their transition functions off the
main thread (an async function as a task of the net's executor, Bevy's task
pool unless the program gave it one), mirrors the net's event log onto those
entities, and animates tokens along the arcs. A frame costs O(changes),
never O(state). The same view shows a net in another process, Python or
Rust, over the shared protocol.

```rust
use bevy::prelude::*;
use petritype_bevy::{NetRes, PetritypePlugin};

App::new()
    .add_plugins((DefaultPlugins, PetritypePlugin))
    .insert_resource(NetRes(net))
    .run();
```

`DESIGN.md` holds the decisions and what is still open; the crate's
documentation (`cargo doc`, starting at `src/lib.rs`) says where things are.

## Building

The viewer reads the petritype-rs crates by path until they are on crates.io,
so it builds only with that repository checked out beside this one:

```
git clone https://github.com/olenive/petritype-rs
git clone https://github.com/olenive/petritype-bevy
cd petritype-bevy
cargo run --example parcel --features serde
```

On Linux, Bevy needs `libasound2-dev`, `libudev-dev`, `libwayland-dev`,
`libxkbcommon-dev` and `pkg-config`. The tests (`just check`) also spawn both
runners: the Rust one, built in `../petritype-rs`, and the Python one, run
through [uv](https://docs.astral.sh/uv/) in a checkout of
[petritype](https://github.com/olenive/petritype) at `../petritype`. Both
must speak protocol version 4, the only one this viewer reads: petritype-rs
later than 0.5.0 and petritype later than 0.7.0.

## The demo

| Command | What it shows |
|---|---|
| `cargo run --example parcel --features serde` | petritype-rs's parcel distribution centre, in process: seven parcels sorted, staged and dispatched by truck; a truck takes the platform once it holds two, and `Dispatch Last Truck` what is left (its inhibitor arcs). |
| `cargo run --example traffic_light --features serde` | The traffic light, in process, left to right. Its controls are in the legend: `+ Car` adds a car named as typed, `Change` turns the light, `Hold` reserves a hold of it and `Release` launches that with the reason chosen. |
| `cargo run --example levels --features serde` | A world of two levels, each a subnet place; select one and press `Enter` to see inside it. |
| `cargo run --example hike` | A hiker whose walking, eating and resting are three groups round the one `Energy` place, each closed at first; `O` or a double-click opens one, `]` all. |
| `cargo run --example bakery --features serde` | Timed transitions on a simulated clock standing still at 06:00; **Advance** (`A`) moves it to what is next due. |
| `cargo run --example remote -- ...` | A net in another process ([Try it](#try-it)). |

## Controls

Along the top is the control bar: its buttons, then the status line, and
`?` at the right end. Down the left edge, while open, is the filter bar;
under the bar at the left, the legend of the net's own controls. Down the
right edge are the inspector (`I`) and, left of it, the side panel (`P`);
drag the line at either's left edge to resize it, and double-click it to put
it back. At the canvas's bottom-left is the history player, at its
bottom-right the thumbnail panel. `?` opens the key sheet, which lists every
key and what the pointer does; this is the short form:

| Key | What it does |
|---|---|
| `Right` (**Fire**) | One transition fires, the one the net chooses. |
| `S` (**Step**) | Every transition that can fire now fires, at once (a maximal step). |
| `Space` (**Repeat Fire**) | Fire again and again, each once the last is drawn. |
| **Activate** | Run: fire the net's choice every frame, tokens moving faster. |
| `R` (**Reset**) | Build the net again ([Reset](#reset)). |
| `A` (**Advance**), **Clock** | On a simulated clock: move it to what is next due; set its rate. |
| **Speed**, `-`, `+` | Milliseconds per token move, 100 to 5000, 700 by default; click the number to type it. |
| `T`, `F`, `I`, `K`, `M` | Theme; fit the view; inspector; filter bar; thumbnail panel. |
| `Enter` (**Descend**), `Backspace` (**Up**) | Into the selected token's net or subnet place, and back up. |
| `P` (**Panel**), **Window** | The selected net beside the canvas, or in a window of its own. |
| `H`, `E`, `,`, `.`, `G` | History on or off; by event or by time; a step back or on; activity settings. |
| `J` | The viewer's [log](#the-viewers-log). |
| `O`, `[`, `]` | Open or close the selected group; close every group; open every group. |
| `L`, `1` to `9` | Fold the legend; press its rows. |
| `Escape` | Close the key sheet, else clear the selection. |
| Click, double-click, drag, wheel | Select; descend or open a group; pan; zoom about the pointer. Over the side panel or an inner window these act on that pane, and `F` fits it. |

In a read-only view (`ViewMode::ReadOnly`) nothing that changes the net is
sent: the run controls are not drawn, and the legend's rows and the
inspector's Launch are dim. Hovering a button for 400 ms names its key.

The status line shows the firings landed (`fired`) and the note the last
landing's transition function handed back, the net's marking stamp (`state`;
in process its state counter), the mode, the firings reserved, between tries
and in flight, the clock where there is something to say of it (`clock 06:10
x60`, `next due 06:30`), what the net waits for (`waiting: firing 3 of
Approve waits for its launch`), and the token filter.
A remote net's `next due` is left out from a line that may have made it
untrue, a switch or a firing, until its wire tells it again. With a firing of
its own in flight, a net waits only for what has come due in a net a firing
holds. While an inner net is shown the line starts with where it
is, `transit > Depot/#17/cabin`, and counts `fired: 3 inner | 5 outer`.

A refusal has a line of its own under the status line: a press, a launch or
an advance the net refused, with every reason, or a firing a press made that
failed. It stands until the next press that drives the net, or a click on
it, which opens the [log](#the-viewers-log) on the session's refusals. A key that could not be worked out again as a landing changed the net its
token carries is said there too, `key crates of token 3 at Bays failed`; the
landing stands. That line, what a net waits for, and why a transition of a
net in process cannot launch are composed from the answer's fields, names
from the net and Petri net terms each in a colour of their own; hovering
shows the library's or runner's own words, in which any other refusal is
shown.

## The viewer's log

`J` opens a window under the bar with what the viewer has to tell beside what
the nets do, which the [history](#the-activity-thumbnail) records: refusals,
each with every reason, those the refusal's line only counts among them; the
connection's changes (syncing, live, closed and why, a gap in the stream, a
busy net); and the viewer's own warnings, which go to the console too. A line
is its time, a word (`refused`, `failed`, `connection`, `warning`), its net
and its sentence. A refusal's time is the net's clock's, `clock 06:10`; the
others' is the viewer's own, in UTC, `14:03:22`.

Buttons show one kind alone or all, the wheel goes to older lines and back,
and **Save log** writes all of it as text beside the records
(`viewer-<YYYYMMDD-HHMMSS>.log.txt`; not in a page). The activity settings
(`G`) turn each kind on or off and set the size: 2 MB unless set, the oldest
lines dropped first. The log is the session's, in memory alone. `ViewerLog`,
`LogSettings`, `LogWindow` and `SaveLog` are resources and a message for an
app of its own.

## Camera and inspector

Until you pan or zoom, the camera frames the whole net in the room the bar
and the panels leave, and reframes when that room changes; `F`, Fit or Reset
hands it back to the viewer (`ViewCamera`). `PanelWidths` holds the side
panel's and the inspector's widths; an app may insert its own, and
`FitMargin` keeps room for an overlay of its own.

The inspector describes the selection: with nothing selected, the net (its
counts, whether it is encapsulated, the mode, the thread limit, what is in
use and whether the system refuses a thread); a place, its tokens and its
arcs, each in words from what it declares; a transition, its guard,
placement function, state and why it waits, its firings reserved (with a
**Launch** button for the oldest), in flight and between tries, its last
landing and failure; a token, its keys, label, its JSON with the `serde`
feature, and the nets it holds; a subnet place, a port or a group. It
changes the net in one way only: **Launch**.
`Selection`, `Inspector` and `FiringStats` are plain resources of
`MirrorPlugin`, so they work, and are tested, without a window.

## The activity thumbnail

The thumbnail panel shows each net on screen in small, the canvas's first,
then one per pane: a cell per place and transition, laid out as the drawing
is and lit by what the net does, a fast pulse for each firing and a slow
ember after it. A click on a cell pans that view to the node. `M` hides the
panel; `ThumbnailPanel` and `CellSize` set its size.

Every net of the session is recorded as it runs, shown or not, the loaded
net and every net inside it at any depth: its activity in bins (100 ms, ten
minutes kept) and its event log (the last 100 000 events), all on one
sequence, so that a moment in one net's history is the same moment in every
other's. Labels are kept cut to 200 characters, never a token's value, and
all histories share a budget of 100 MB, the net whose last event is oldest
losing its history first. A reset, a reload or a new connection starts every
recording afresh.

`H` turns the history on, by event, and the drawing follows it: discs stand
for the tokens as they were, the places an entry took from and put into are
lit, a step moves the discs along the arrows, and a frame round the canvas
with a caption says where the history stands (`net event 5678, 0:12.3`,
`landed dispatch: queue +1`). `E` flips to the record by time. A
double-click on a disc, or `Enter`, opens the net its token held as it stood
then, whatever has become of it since; the side panel and every window show
the same moment. The live net runs on underneath, and `H` again, or the jump
to the newest, gives it back. The cog (`G`) opens the activity settings:
the glow, the record's bin, length and events, the budget, whether the
drawing follows the history and moves the discs, and **Save record**, which
writes the canvas's record and log as JSON under `records/` (the `serde`
feature). `Activities`, `RecordSettings` and `History` hold all this for an
app that sets its own.

## Fire, Step and the two modes

- **Fire** launches one firing, the net's choice (`Net::fire` given no
  transition). For a net whose places hold nets, each place's stepping rule
  says whether its nets fire before the net, in turn with it or after it.
  The transition function starts on a thread of its own, inline, or as an
  async task (`Net::set_spawner`; the viewer gives a net with no executor a
  spawner on Bevy's task pool), while the consumed tokens travel into the
  transition; the produced ones travel out once it lands. A failed firing's
  tokens travel in and back. A failed try with tries left holds its tokens
  as a reservation does until the next try.
- **Step** launches a maximal step of the net's own transitions
  (`Net::step`).
- **Repeat Fire** is for watching: Fire again and again, each waiting for
  the last one's animation and, in process, for what is in flight in any net
  inside.
- **Activate** is for running: every frame fires the net's choice, and with
  a firing of the net's own launches a maximal step beside it, held to the
  thread limit (16 by default; an async function uses no thread).

Both modes go back to idle when nothing can launch and nothing is in flight
(Activate on a net in process sleeps instead where the library's run sleeps
for a clock that moves), when a firing fails without that switching its
transition off, or when the net cannot choose. Firings in flight when a mode
stops still land.

A transition that could fire now is lit. One enabled and not launching
(timed and not yet due, outranked, waiting for a free token, or for a thread
at the thread limit or while the system refuses one) is drawn *waiting*,
with the reason on hover, where one whose guard, a filter, priority function
or timing failed says so too. One with a firing reserved, or between tries, and
none in flight is drawn *reserved*, and the tokens that firing holds stay
ringed in their places (`2 tokens (1 held)`). A transition function the net
abandoned (out of time, or its firing cancelled) and that has not returned
outlines its transition in the failure colour with `not returned` under it;
until it returns the net launches nothing, and the controls that would
launch are dim and say why, but for Activate where a failure switches off
every such transition: it waits for the return, as the library's run does.

Under its name a transition's box has a row for each thing it declares away
from the default, as petritype-dot's drawing has (`x3`, `batch 5..10`,
`priority 5`, `binding even shares` for its binding function, its guard,
`after 5min`, `tries 3, waits 1s doubling`, `waits for launch`, and the
like); hovering says what each means. A net that settles a tie otherwise than
by the first declared says so under its drawing (`ties: round robin`,
`selector: prefer_urgent`).

Every instant is on the net's clock (`Net::now`, or the state's `clock`
carried forward at the rate told), written as a UTC time of day, `06:10`;
the animations go by the viewer's own time. A token travels the arrow drawn
for its arc, every move taking the same time whatever its length (`Pace`).

## Reset

A `Net` cannot be cloned and a run consumes its seed tokens, so Reset builds
the net again. Whether that really is a reset only the author knows, so it
takes two things: the net declares `NetBuilder::resettable()`, and the app
inserts a `NetFactory` beside the `NetRes`:

```rust
.insert_resource(NetRes(build()?))
.insert_resource(NetFactory::new(build))
```

Without both, Reset is dim and its tooltip says what is missing; a build
that fails keeps the current net and logs why. The old net cancels its
firings in flight; a function it abandoned keeps the new net from launching
until it returns, as at a runner's reset. A remote net needs neither: Reset
sends `reset`, and the net process rebuilds from its own factory.

## A net's own controls

A net may declare, as data, the controls it wants and how its tokens and
places look (protocol §5.1, §6.6; `petritype::control` and
`petritype::style` in process). The legend, under the bar at the left,
lists them in declared order with their keys `1` to `9`: buttons, toggles,
sliders, selects and text boxes. A press names the control and carries its
value; the runtime that owns the net runs it (`Net::press` in process,
`press` on the wire), and what it did comes back as the net's own events.
A refusal, with every reason it has, or a press that did nothing is said on
the line under the status line until the next press. A token whose place declares a style is
drawn in its fill, and a place styled `fill: token` takes the fill of the one
token it holds.

## Subnet places

A subnet place holds a net of its own, its subnet, which the net around it
reaches only through the subnet's port places (`NetBuilder::subnet_place`,
`port_of`). It is drawn closed, as a box with its name, the count inside and
a circle per port, where the arrows end; a token put into a port goes out
of sight at its circle. Select it and `Enter`, double-click, **Descend**,
**Window** or **Panel** open it, at any depth. A change of a port shows in
both nets' views at once.

```
cargo run --example remote -- --net levels -- ../petritype-rs/target/debug/examples/parcel_runner
```

## Encapsulated nets

Every net is encapsulated unless its definition declares it exposed
(`NetBuilder::exposed`): from outside it, tokens land only at its ports. A
port is drawn dotted and another place of an exposed net dashed. The
inspector says which, for every net it describes, and for a net inside an
encapsulated one names the net that shields it. The viewer writes no token
itself; an `inject` a host program sends through `RemoteNet::request` that
the rule refuses is a line of the viewer's log. The conformance net `post-office`
shows an encapsulated post beside an exposed one.

## A net in another process

Insert a `RemoteNet` instead of a `NetRes`, for a net whose transition
functions are Python, or a Rust net built into a runner binary:

```rust
.insert_resource(RemoteNet::spawn(command, Some("parcel-distribution"), json!({}))?)  // a child process
.insert_resource(RemoteNet::connect(transport, Some("parcel-distribution"), json!({}))) // any Transport
```

Nothing blocks: the first frames send `describe`, `load` and `get_state`,
`RemoteNet::phase` says how far it has got, and the process's notifications
keep the view from then on. A runtime of another protocol version is
refused, and the status line says which it speaks; it also names a parameter
given that the net does not declare, which the runner refuses. The controls
drive a remote net as they drive one in process: Fire sends `fire`, Step
`step`, Activate `start` and `stop`, Reset `reset`. A selected token's full
value comes from `get_token`; a token a host injects with a net in it gives
that net whole, `built_with` included, as `get_token` does. The spawned
process's stderr is kept in `RemoteNet::log`; dropping the `RemoteNet`
closes its stdin, and one that has not exited two seconds later is killed.

### Tokens that hold nets

A token that holds Petri nets of its own (protocol §12), a bus carrying its
cabin, is drawn with a thin ring; hovered or selected, a badge counts the
tokens inside. There are four ways to look inside, over the one connection,
which follows the whole net throughout: **in place** (`Enter`, Descend or a
double-click shows the inner net on the canvas, `Backspace` goes back up);
**beside the canvas** (`P` unfolds the side panel on the selected token's
net, and the panel goes down and back up on its own); **in a window**
(**Window**, read-only); and **a peek** (the inspector lists the inner net's
counts). The outer firing that touches an inner net shown anywhere is named
on its status line (`outer: Board Depot`). `RemoteNet::descend`, `ascend`,
`open_inner`, `open_inner_net`, `close_inner` and `peek` do the same from
code. A net in process has the same views, and its run modes step the nets
inside by each place's stepping rule.

### Try it

The conformance net under the Python runner, then under the Rust runner's
example binary (built first), then the Rust runner's city:

```
cargo run --example remote -- --net parcel-distribution -- uv run --directory ../petritype python -m petritype.runner --module tests.protocol_nets.parcel_distribution
cargo build --manifest-path ../petritype-rs/Cargo.toml -p petritype-runner --example parcel_runner
cargo run --example remote -- --net parcel-distribution -- ../petritype-rs/target/debug/examples/parcel_runner
cargo run --example remote -- --net transit -- ../petritype-rs/target/debug/examples/parcel_runner
```

Everything after `--` is the command; `--net` picks the net, each `--param
KEY=VALUE` is a load parameter (JSON when it reads as JSON), and
`--open-groups` starts every group open. The Rust runner's example binary
carries the other conformance nets by name too (`levels`, `groups`,
`wildlife`, `post-office`, `harbour`, `ballroom`, ...), and
`cargo run --example remote -- --help` prints more commands.
`ScriptedTransport` plays a net process in a test.

### A net on petritype-server

petritype-server is a separate product that hosts nets for remote viewers;
the viewer does not need it. With the `http` feature it shows a net already
loaded on a server worker: requests go to the server's HTTP routes and
notifications arrive as server-sent events.

```
PETRITYPE_TOKEN=petri_pat_... cargo run --example remote --features http -- --server https://petritype.example --net NET_ID
```

```rust
.insert_resource(RemoteNet::connect_http(server, net_id, &token))
```

The personal access token is read from `PETRITYPE_TOKEN`, never the command
line, which a shell keeps in its history. Scope `read` is enough to watch;
the controls need `operate`. There is no `describe` or `load`, and Reset
rebuilds the net for everyone watching it. Inner nets and the token
filter's projection work as over a pipe. A busy server (`timeout`,
`net_busy`) is no failure: the status line says `the net is busy`, and the
viewer asks no read again sooner than five seconds after its refusal.
DESIGN.md §3.4 has the rules.

### A net inside a running program

A program that fires its own net can host it with `petritype-runner`'s
`HostServer` on a TCP port, and the viewer attaches to it read-only, from
the state as it is:

```
cargo run --example remote -- --attach 127.0.0.1:7878
```

```rust
.insert_resource(ViewMode::ReadOnly)
.insert_resource(RemoteNet::attach("127.0.0.1:7878")?)
```

### The viewer in a browser

With the `browser` feature the viewer builds for `wasm32-unknown-unknown`
and runs on a page, showing a net loaded on a petritype-server worker,
signed in by the page's session cookie
(`RemoteNet::connect_browser(api_origin, net_id)`). The bundle is the
example `browser`, built by `just build-browser` into
`target/browser-bundle` (`browser.js`, `browser_bg.wasm` and
`manifest.json`); it needs the `wasm-bindgen` command at exactly the
version of the `wasm-bindgen` crate in `Cargo.lock`. Its functions are a
contract with the hosting page, `web/EMBEDDING.md`, which is all a page's
author needs. A page has no Window button, no Save record in the settings
and no clock control; the event stream closes while the page is hidden.

The test page is `web/test-page`, served with the bundle by the example
`test_server`, a stand-in for petritype-server on the loopback address
running the Rust runner behind the server's routes. It differs from the
server in places, its filter above all: `examples/test_server/stand_in/mod.rs`
says where.

```
just build-browser
just page-server                  # prints the address to open
just page-server --net traffic-light
just page-server --outside-api http://localhost:8000 --net-id NET_ID   # the page alone, against a real server
```

#### The test page's tests

Playwright tests in `web/test-page-tests`, headless, each against a
stand-in of its own, in Chromium (the installed Google Chrome), WebKit and
Firefox (`npx playwright install webkit firefox` once; `PAGE_ENGINES`
picks one). `just page-measure` writes the measurements report's numbers to
`web/test-page-tests/measurements`. Neither is part of `just check`, since
CI has no browsers.

```
(cd web/test-page-tests && npm ci)
just page-test
```

#### Against petritype-server itself

`just page-outside` runs the page's tests in `web/test-page-tests/tests-outside`
against a real server, and `just desktop-outside` the desktop carrier's
(`tests/outside_server.rs`). `just --list` names the environment each needs;
without it they refuse to run, or skip saying so.

## Layout

Places and transitions are ranked by their longest path from a source; arcs
that close a cycle are drawn as curves, and nodes within a rank are ordered
to reduce crossings. The layout is petritype-rs's `petritype-layout` crate,
usable by a renderer that is not Bevy; `ToBevy` turns its `Point` and
`Bounds` into `Vec2` and `Rect`. Configure it before the app runs:

```rust
.insert_resource(LayoutRes(Layout::default().with_direction(Direction::LeftRight)))
```

### Lines

The lines are those of the libraries' Graphviz drawings (`petritype-dot`):
one meaning to each pattern, nothing that looks nested but a nested net, and
a quiet default. A port of its own net is dotted, another place of an
exposed net dashed, every other place solid; a group's frame and box are
dotted, and a ghost is a thin, faint circle.

### Arcs

No words are written on an arc and at most one number; each part says one
thing of what the arc declares:

| Part | Drawn | Says |
|---|---|---|
| head | a filled arrowhead | takes or reads (and every output arc) |
| | a small hollow circle | an inhibitor arc |
| | `?` | an arc this viewer does not know |
| line | solid | takes its tokens |
| | dotted, fainter | its tokens stay: a read, survey or inhibitor arc |
| | dashed, or dash and dot | it has a filter |
| tail | nothing | one token |
| | a number | a list of that many, or an inhibitor arc's count above 1 |
| | a square, hollow or filled | every token, none needed or at least one |
| | a number in a filled box | every token, at least that many |
| | a double outline round the number or square | its transition's binding function chooses the tokens |

An arc that takes tokens holding nets and reaches into them
(`TakeArc::reaching`) has its reach drawn at its place: a small circle per
place of those nets it names, with arrows for what the transition function
puts there and removes. Several arcs between one place and one transition
fan apart, and each token travels the arc its event names. The inspector
says each arc in words (`order from Orders: takes one where priority =
"routine"`). The conformance nets `shop`, `traffic-light`, `roll-call`,
`trays`, `kitchen` and `depot` have one of each.

### Groups

A group is a named set of places and transitions of one net, set in its
definition (`NetBuilder::group`, `in_group`), that only drawings read. Every
view draws them: an open group in a frame with its name as the title, laid
out on its own; a closed group as one box counting the tokens in its places,
its arrows standing for its members' arcs. Every group starts closed, so
that a large net first shows as a few named boxes; `GroupsAtStart::Open`
starts them open. Each view keeps its own `ClosedGroups`, the viewer's
alone, not saved.

### Ghosts

A hub place that dozens of transitions use draws a long arc for each. Named
in `Layout::ghosting`, it keeps one home node holding its tokens, and each
transition it is joined to gets a small ghost of it instead:

```rust
Layout::default().with_ghosting(Ghosting::named(["Events", "Dice"]))
```

### Filtered views

`ViewFilter` says which part of the net the canvas shows, by group: one
group, laid out on its own, or a set, each in its frame. The view is rebuilt
when it changes, so a hidden node has no entity. The side panel and the
inner windows show their nets whole.

```rust
fn show_def(mut filter: ResMut<ViewFilter>) {
    filter.set_if_neq(ViewFilter::group("Def"));
}
```

## Keys and the token filter

A place may declare keys, named attributes its tokens carry (`NetBuilder::key`;
protocol §13). `K` opens the filter bar, which lists the keys of the places
shown and their values as toggles, or as tabs; the token filter draws only
the tokens whose keys match. A hidden token is never taken for an absent
one: a place reads `1 / 2 tokens`, and a banner before the status line says
how many are hidden, one click clearing it. `TokenFilter` is a resource any
system can set:

```rust
fn mammals_only(mut filter: ResMut<TokenFilter>) {
    filter.set_tabs(Some("class".into()));
    filter.select_tab(Some("Mammal".into()));
}
```

The viewer judges a token by its keys alone, so a filter that compares with
a net parameter, or a designer's filter, keeps nothing until the net is
projected through it. For a remote net, **Project** (`TokenFilter::projected`)
has the far end apply the filter itself, so that it stops telling of the
hidden tokens; each place's count stays true. `RemoteNet::query` asks for
every token a query keeps, with its data. The conformance net `wildlife`
shows the keys.

## The plugins

`PetritypePlugin` is `MirrorPlugin` + `ThumbnailPlugin` + `RenderPlugin`.

- **`MirrorPlugin`** needs no window. It owns `NetRes`, the layout in
  `LayoutRes`, the run modes (`RunMode`, `Pace`, `Executor`, `Stepper`,
  `ViewMode`), the `ViewIndex`, and the systems that keep `PlaceView`,
  `TransitionView`, `TokenView` and `ArcView` equal to the net (the
  `MirrorSystems` set). Each drained event is also re-emitted as a
  `PetritypeEvent` message. Systems read the net through `NetReader`, a
  `NetView` of whichever source is present, `NetRes` or `RemoteNet`. It asks
  the net in `NetRes` to keep its record of events and drains it, so an app
  that also drains the record takes the viewer's events.
- **`ThumbnailPlugin`** needs no window either: the activity models, the
  recordings and the histories (`Activities`, `History`, `ThumbnailSystems`).
- **`RenderPlugin`** needs `DefaultPlugins`: it draws the entities, the bar,
  the panels and the tooltip, and reads the mouse and keyboard. Arcs are
  gizmos drawn by an `ArcCamera` it adds under each `Camera2d` (filter it
  out of your own camera queries with `Without<ArcCamera>`). It includes
  `ThemePlugin` and `CameraPlugin`.
- **`DrawOnChangePlugin`**, off unless added (the browser bundle adds it),
  draws a frame only when something changed; an idle net is drawn once a
  second.

A pane's entities (the side panel's and the windows' drawings) are marked
`InPane`; the canvas's are the ones without it.

Splitting the plugins is what makes the mirror testable: `tests/mirror.rs`
runs `MinimalPlugins` + `MirrorPlugin` with time stepped by hand, each frame
waiting for the transition functions it launches (`Executor::Blocking`),
and checks after every frame that the token entities *are* the net's
marking. `tests/remote_process.rs` spawns the real runners, the Rust one from
`PETRITYPE_RUNNER_BIN` and the Python one from `PETRITYPE_PYTHON_RUNNER`, a
whole command line, which `just check` sets; a test whose runner is not there
says so and passes. `tests/remote_http.rs`, with the `http` feature, runs
against a fake control plane on a local socket, and against a real server when
`PETRITYPE_SERVER_URL`, `PETRITYPE_NET_ID` and `PETRITYPE_TOKEN` are set.

## Housekeeping

This crate's build folder grows fast, since every test binary and example
links all of Bevy. `just housekeeping` prints one line per check, deletes
nothing, and exits with 1 when something needs attention. `just
housekeeping-clean` lists the build output the active Rust can never use, and
`--yes` deletes it (`--older-than-days N` takes stale per-variant folders
too).

## Not here yet

What is open in how the viewer follows and shows a net is in `DESIGN.md` §9.

- Marks petritype-dot draws, which this viewer reads and does not draw: a
  place's capacity and minimum (`capacity 5`, `keeps 2`); an output arc's
  number and the arc it passes on (`3`, `passes on parcels`); for a reach,
  the number a transition function puts, what it passes on and a removal
  with a most, drawn as one token; and an input arc's `cancels reserved`,
  which the inspector says.
- A transition's placement function on its box, and a mark for how its
  function runs, on a thread, inline or async: the inspector says both.
- Why a place's limit holds a transition back, the room a firing reserved
  and what an arc that takes all left behind: read, and shown nowhere.
- In the history, the tokens a firing reserved or between tries holds,
  drawn in their places: the activity record does not tell where they stood.
- Controls of the viewer's own to switch a transition on or off, to cancel
  a reserved firing, or to launch one with a value or by its id: these go
  only through a control the net declares.
- A subnet place unfolded inside the drawing around it.
- For a port that holds nets, its cells' names in its subnet place's box,
  which leaves no room for them, and those cells placed away from the
  arrows that cross the box.
- A control's button mirrored at the node it acts on: the legend stays where
  the controls live.
- Running until an instant (`start {until}`).
- Routes for the clock over petritype-server, `advance` and
  `set_clock_rate`, and so the clock's controls in a page.

## Licence

MIT. See `LICENSE-MIT`.
