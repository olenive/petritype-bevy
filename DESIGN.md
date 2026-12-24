# petritype-bevy: design

What the viewer decided, why, and what is still open. The code is the
source of truth for how each thing is done, and its documentation says
where; the protocol, `../petritype/PROTOCOL.md`, is the source of truth for
every shape on the wire, and this file does not restate it. The code cites
the sections below by number, so the numbers stay. Git history keeps the
notes of each slice of the work.

## 1. The goal

The viewer shows a net it does not own as well as one it does. A net in
process is a `NetRes(Net)`; a remote net is reached through the shared
protocol, Python (`python -m petritype.runner --module M`) or Rust (a binary
built with `petritype-runner`). The view, layout, animation, inspector and
controls do not care which.

Why: the runtime is chosen per net and the viewer per session. A Python net
should be watchable in Bevy without porting it, and a Rust net served by
petritype-server watchable in Bevy as well as in the browser.

## 2. One reader, two sources

The app inserts exactly one source, `NetRes` or `RemoteNet`; a startup
check panics with a plain message otherwise. Every system reads the net
through `NetReader`, a `NetView` that answers the same questions from
either (`src/reader.rs`). Anything only a net in process can answer goes
through `NetView::local`, anything only a remote one through `remote`.

- **The crate's own summaries.** `PlaceSummary`, `TransitionSummary`,
  `ArcSummary` and the rest, rather than the core's `PlaceInfo` and
  `TransitionInfo`, which are `#[non_exhaustive]` and cannot be built
  outside the core: the remote mirror has to build them.
- **The core's ids and events.** The view is keyed by `PlaceId`,
  `TransitionId` and `TokenId` and `PetritypeEvent` wraps `petritype::Event`
  for both sources, so the view's event path is one. Places and transitions
  are numbered in topology order, and a token's decimal id on the wire is
  parsed as a `u64`: lossless for both runtimes, and the one place the
  viewer reads an id's digits. An id that does not parse is a gap (§4.3).
- **The layout is fed from either source** (`Layout::compute_from`), since
  the core's `Topology` cannot be built outside it.
- **A net in process is asked for its statuses once for each change of
  it** (`KeptStatuses`): a move of its state counter, another net in its
  place, or its clock coming to something due. Each asking is a piece of
  work in which a guard that failed is asked again and its panic printed,
  which every system asking afresh did several times a frame. A transition
  that reads external state is asked again then, or at its recheck instant,
  as a waiting run asks it.

## 3. The remote net

`RemoteNet` (`src/remote/`) holds a transport, the connection's phase, the
requests awaiting answers and the mirror. Everything it does happens in
systems of `MirrorPlugin`, once a frame, so it is headless and tested under
`MinimalPlugins` like the rest.

### 3.1 Transport

A `Transport` (`src/remote/transport.rs`) carries lines both ways without
blocking: `ChildTransport` (a spawned process's stdin and stdout),
`TcpTransport` (a program's `HostServer`), `ScriptedTransport` (a test, and
public so that an app can test itself; `out_of_order` plays a relay),
`HttpTransport` and `BrowserTransport` (§3.4). A transport says what its far
end cannot do through provided methods (`skips_handshake`,
`addresses_inner_nets`, `sets_filters`, `keeps_order`, `moves_clock`); that
is how a view or a control is refused with a reason rather than sent and
lost. The tests also drive the Rust runner's `Owner` in process behind the
same trait, which gives real Rust-shaped traffic with no child process;
Python-shaped lines are written by hand from the protocol.

Dropping a `ChildTransport` closes the process's stdin, which is the
protocol's way to ask it to exit, and kills one that has not exited two
seconds later, so a drop never blocks for longer. The process tests assert
nothing that depends on a pipe closing exactly when its process exits: on
macOS a child spawned meanwhile by another thread can inherit the pipe.

### 3.2 Connecting

```
Describing  --describe answered, version 4-->  Loading
Loading     --load answered-->                Syncing   (get_state sent)
Syncing     --get_state answered-->           Live
Live        --reloaded, or a gap-->           Syncing   (get_state sent)
any         --error, EOF, wrong version-->    Closed(reason)
```

A transport whose far end already holds a loaded net (HTTP, a host over
TCP) starts at `Syncing`. Nothing blocks: the resource is inserted and the
connection proceeds frame by frame, so a slow load is seen loading rather
than missing, and a scripted test drives the whole sequence.

The viewer reads protocol version 4 only, since a reader of version 4 does
not read version 3 (protocol §10). The version is checked in `describe` and
in every whole state, so that a transport with no handshake refuses another
version too, and the connection closes saying which version the runtime
speaks and which the viewer needs.

### 3.3 The mirror

What the net process last said, kept equal to it by applying notifications
(`src/remote/mirror.rs`): the topology, the marking with each known token's
label, fill, keys and nets, the transitions' states, the firings reserved
and in flight with the tokens they hold, and the queue of core events the
view has not drained. A word this version does not know is never guessed
at: an arc's `does` is kept as unknown and drawn as such, and a control of
an unknown kind, or a stepping rule, is dropped, each with a warning.

A token's fetched value (`get_token`) is dropped when a line tells a change
it does not hold, and an answer that does not hold every change heard while
it was in the air is not kept (`src/remote/values.rs`). The marking stamps
the answer gives, of the token's net and of each net the token holds, say
which; a change of a net deeper inside has no stamp there, and over a relay
the token is asked again. Open: over a relay, while a token changes faster
than a read of it comes back, its value is never shown.

### 3.4 HTTP and server-sent events through petritype-server

`HttpTransport` (feature `http`) and `BrowserTransport` (feature `browser`,
on `wasm32`) reach a net already loaded on a petritype-server worker:
requests become the server's HTTP routes and notifications arrive as
server-sent events (protocol §9). The rules are in one place,
`src/remote/relay.rs`, which calls no clock, starts no thread and waits on
nothing, the time given to it as a value; `http.rs` and `browser.rs` are
the two carriers of those rules. So one test suite holds both to them.

- **Routes.** The server's version 2 routes, where no name is a segment of a
  route, only ids; `distinct` is always the `POST`, since a port named by its
  pair cannot ride a query. A method that acts on the outer net only and
  names an inner net is refused `invalid_params` without a request, as a
  net process refuses it, where the server would drop the address and
  drive the outer net. `describe`, `load`, `launch`, `advance`,
  `set_clock_rate` and anything else with no route answer `unsupported`.
  Each request runs on a thread of its own, with a timeout above the
  server's own bound (70 s for `start` and `reset`, 30 s otherwise), so that
  the viewer reads the server's `timeout` rather than give up first.
- **Refusals are read by their `reason`, not their status**, which is the
  protocol's code whatever the status, and keep their `data`; a refusal with
  no `reason` is named `http_<status>` and marked `by_status`, the server's
  own word (below).
- **The stream's cursor.** The first connection skips the replay; a later
  one resumes from the cursor, and a replay the worker cannot give whole, a
  restarted worker or any reopen is a `stream_gap`, which reads the state
  again (§4.2). A stream that ends is reopened after a second; one the
  server says it cannot reach waits twice as long each time, to thirty
  seconds, and is said as a gap when it reopens rather than at once, since
  a read meanwhile would be refused and close the connection.
- **No state is read ahead of the stream** (decided 2026-11-25). A
  connection that skips the replay hears every event after the worker's
  marker and none before it, so a state read before the marker could miss
  what came between: on the server a reset made in the first moments, its
  `reloaded` lost, left the viewer on the old generation for 90 seconds. A
  `get_state` sent before the stream's first marker waits for it. A read
  that waits is never left waiting: when the stream is refused or fails,
  the reads go without it, and their answers say why the connection ends.
- **The hold rule** restores protocol §3's order, in which a request's
  notifications come before its answer, since the mirror and the stepper
  were built on a pipe's order and one place that restores it leaves them
  unchanged. The answer to a request that changes the net is held until the
  stream reaches its marking stamp. Two baselines (the stream's stamp and
  the latest answer's) keep an answer that changed nothing from waiting on a
  quiet stream; both are the latest, not the highest, so that they follow a
  net whose stamps start over in a new net process. An answer is held two
  seconds at most: a step whose events come later is shown after the stepper
  has moved on, in trade for controls that never wedge. Stamps are per net
  (protocol §12.3), so an inner net's answer is weighed against that net's
  own. §4.1 orders a state and the stream.
- **The filter gate.** Every request waits, before it is made, until every
  `set_filter` sent before it has been answered: one rule, nothing overtakes
  a change of filter, is simpler to hold than a list of the routes a filter
  projects, and a filter's answer is quick.
- **A dead transport.** A 401 anywhere, a net with no worker or a refused
  stream ends the transport in words that say why; a 401 gets no response
  line, so the connection ends in the sign-in's words whichever refusal
  comes first. A 403 on a request is only that request's error (a `read`
  token driving the net). An ended transport closes its stream at once: its
  reads wait a twentieth of a second at a time and give up between waits,
  since a blocking read cannot be ended from another thread and a quiet
  stream carries nothing for up to thirty seconds.
- **A busy net** (`src/remote/busy.rs`). The server may answer `timeout`
  (the net did not answer in time; a `fire`, `step`, press, start or stop
  goes on and its effect arrives on the stream) or `net_busy` (enough
  requests wait already; not sent). Neither is a failure: the state is
  kept and the status says `the net is busy` until the next answer or event
  of the net. A refusal named only by its status, such as the `409` the
  server gives a step while another is in progress, does not end that
  (decided 2026-11-26: read as the net's answer, it ended the busy time on
  the server), nor does a `heartbeat`, which says nothing of an answer owed
  (decided 2026-11-25: a Python worker's heartbeat ended the words while the
  transition function ran on). Every read the busy net refused is asked
  again no sooner than five seconds after its refusal, and meanwhile the
  viewer begins no read of its own accord, since each waits on the server as
  a request of its own and once enough wait the server refuses every one. After
  a gap the loaded net's state is asked at once, the gap perhaps having
  taken the event that ended the busy time. What a person asks for goes at
  once. A `fire` or `step` answered busy lets the stepper go and is not sent
  again.
- **In a browser.** The sign-in is the page's session cookie, so a 401
  anywhere ends the connection with `the session has ended`. The stream is
  read as it arrives rather than through `EventSource`, which hides a
  refusal's status. A transport must be `Send` and `Sync` and the page's
  handles are neither, so they sit in a registry on the page's thread.
  *A hidden page holds no stream*: a browser stops a hidden tab's frames
  while a stream would keep arriving, so the events of hours would land in
  one burst on return, and the account's limited streams would be held
  while nobody looks; shown again, the stream reopens as a gap.
  *Dropping it stops everything at once*, every fetch and timer, since the
  server counts streams per account. `streaming_while_hidden` switches the
  first rule off for a comparison.
- **What is held unread is bounded**, on both carriers: past twenty thousand
  events or 16 MiB the relay drops them and says there is a gap, so the
  state is read afresh. A hidden minute's burst once took seconds and 2.5 GB.
- **A wake for each line.** Every transport wakes the app's event loop for
  the first line after each `receive` (`Transport::set_wake`), so that an app
  that draws only on change draws the frame that reads the line.
- **The bundle a page holds** is the example `browser`, a contract with the
  hosting page (`web/EMBEDDING.md`), its logic the library's `page` module.
  The plugins read a source every frame, so a stop puts in its place a
  `RemoteNet` closed from the start rather than taking it away.
- **Drawing only on change** (`DrawOnChangePlugin`, `src/redraw.rs`): a
  frame is asked for while anything moves or waits, a quarter of a second
  at a time for the slow glows, and once a second for an idle net. A wait is
  counted whole on the virtual clock, so that a double-click is told from two
  clicks a second apart, and the frame after a wait gets a sixtieth of a
  second, so that an animation it starts begins at its start. On the test
  page an idle net took 5 to 7 ms of each second where it had taken 195.
- **Not yet.** A short outage of the worker is met only by the stream's
  reconnect: a `get_state` refused meanwhile closes the connection. The
  worker is looked up once, so a net moved to another worker is not
  followed.

### 3.5 Nested nets: the ring and the badge, and inner nets four ways

A token may hold nets of its own (protocol §12): a bus carrying its cabin.
The owner, descending into a cabin, could not tell what was going on: outer
firings that touched it showed only as counts changing, and leaving the
cabin meant losing it. So the viewer follows any number of inner nets
beside the outer one, over one connection, and shows each four ways.

- **Paths are lists of steps, never text.** The viewer keeps a path as
  `PathStep`s, every name as given, and builds the breadcrumb (`transit >
  Depot/#17/cabin`) for display only, so a place may be called anything,
  `/` and a leading `#` included.
- **The ring and the badge.** A token that holds nets wears a thin ring, in
  every view, within the room the layout gives a token; the badge counting
  the tokens inside shows only while it is hovered or selected, and a click
  on it is its token's. Until then every such token wore its badge at rest:
  a place of five soldiers showed five overlapping badges over tokens that
  could be neither seen nor clicked.
- **The count is kept from `nested` events** between full listings rather
  than read after each, so a busy net costs no extra requests. A listing
  gives the net's marking stamp with its count, so that a line it counts
  already is not counted again, and an older listing does not put the count
  back, whatever order they come in. A token put into a nested place, or
  replaced there, is read for its nets, which no line of it carries.
- **Several views over one connection, the outer mirror kept live.** Each
  inner view has its own mirror and marking stamp, so a gap in one resyncs
  it alone, and going back up rebuilds from a mirror that is current with
  nothing fetched. The side panel and the windows need the outer net and an
  inner one at once, and the protocol's stamps are per net already.
- **Named by nested id, never path**, in every read: the id survives the
  token's moves, which change its path.
- **The views form a tree**, a child holding its parent, since the parent's
  mirror is where a child's token is seen to leave; a child goes with its
  parent. The canvas keeps every level it went down through, so that
  `Backspace` goes up one level at a time.
- **Lifetimes.** A view closes when its net is gone: `unknown_net`, an outer
  `reloaded`, its token `removed`, or its parent's going; the presentations
  showing it say so and fall back. A net whose token a firing holds is said
  held, by whom, until that firing ends.
- **The four presentations.** *In place*: Descend shows the net on the
  canvas, the net above drawn until its state is in. *The side panel*,
  folded at first, since a net without nested places has no use for it and
  folded it asks nothing; it follows the canvas's selection, and from the
  net it is opened on, its root, goes down and back up on its own, never
  above the root (`Drill` in `inner_views.rs`). *A window* per inner net,
  read-only. *A peek*: the inspector lists the net's counts, read once and
  again only when a line or a listing gives the net a higher marking stamp.
- **A net inside that has not moved is not read again** with the state of
  the net that holds it: a view, or a record for the history, only where
  that state lists its net at a higher stamp, lines of it having been
  missed. Not over a relay, where a state may only be ahead of the stream,
  and a loss is told by a gap, after which every net followed is read
  whatever its stamp, since another net process may stand there.
- **Inner windows are read-only**: every control acts on the outer net
  anyway (protocol §12.3), and a bar per window would drive one net from
  several places.
- **The pointer picks the camera.** A wheel, a pinch, a drag or `F` goes to
  the drawing under the pointer: the user is looking there, and a focused
  pane would need a way to tell focus that the canvas does not have. Each
  pane keeps its own fit until panned or zoomed.
- **Outer firings seen from inside.** An inner change made by a firing of
  the net above is put down to that firing, named on the status line of
  whatever shows the inner net (`outer: Board Depot`) and flashed at the
  places it touched; one that names no firing is a change from outside.
- **A net in process has the same views**, kept in `LocalViews` and reached
  with the remote ones through `InnerNets`. Each is a mirror of the remote
  kind, read whole from the inner net whenever its counter, its holders or
  the tree's threads in use move, because a firing that holds a token holds
  its nets out of reach, and a view on one would otherwise have nothing to
  draw; the cost is one read per change, for open views only. The local run
  modes step it by the net's choice, so each place fires its nets by its own
  stepping rule and the viewer has no order of its own.
- **The panels' widths** are set by dragging the line at the side panel's
  and the inspector's left edges, worked out in one place (`Edges` in
  `camera.rs`) that every view reads, so that all follow the line in the
  frame it moves.
- **Open.** What a view open on a token's net does when a caller replaces
  that token: since 2026-12-21 the libraries let the replacement give back
  the token's own net, under the same nested id, or it may bring another.
  **Not yet.** Keys of inner tokens by path; the projection of a net a pane
  shows (the token filter is the canvas's).

### 3.6 Keys and the token filter

A place may declare keys (protocol §13); the token filter draws only the
tokens whose keys match, and the filter bar sets it.

- **The token filter is separate from the view filter and composes with
  it**: `ViewFilter` decides the layout, rebuilt when it changes;
  `TokenFilter` decides which tokens of the shown places are drawn, which
  needs no layout. One resource would rebuild the view on every toggle.
- **Hidden is not absent.** A filter that hid tokens silently would make a
  busy place look empty, so a place reads `matching / count`, its tooltip
  and the inspector say how many are hidden, and a banner says so and
  clears it in one click. A hidden token keeps its entity, marked
  `FilteredOut`, so the token entities stay exactly the mirror's tokens,
  which every animation path relies on, and a toggle marks rather than
  rebuilds.
- **Matching asks the keys alone**, for either source (`filter::accepts`).
  A comparison with a net parameter and a designer's filter keep nothing,
  since the viewer knows no parameter's value over the wire and no
  function; a filter that differed by source would show one net two ways.
- **Tabs replace a key's toggles**, so the tab chosen is the whole of what
  the filter says of that key.
- **`distinct` is asked only when the mirror knows less than the net**, a
  place holding more than its state listed; otherwise the mirror's own
  values are all of them.
- **Key names are interned**, each leaked once, so a remote token's keys are
  the core's own `Keys` and judged alike; a second keys type would have
  answered two ways.
- **The projection** (`TokenFilter::projected`) has the far end apply the
  filter (`set_filter`, protocol §13.4). Every change of it reads the whole
  state again, since the far end announces nothing and a widened filter
  shows tokens the mirror never saw; one rule for every change is simpler,
  and a change is a click. Under it the counts stay true: an `added` or
  `removed` no firing explains, or a firing whose lists are shorter than its
  arcs, may be a token crossing the filter, which nothing on the wire tells
  apart, so one count read (`get_state {token_limit: 0}`) settles it. A
  projection is cleared with the view it was set on, by that net's nested
  id. A refused projection ends on the viewer's side, and the status line
  says why.
- **Over HTTP** the server keeps a filter per client rather than passing it
  to the net process, which every viewer shares. The transport mints one
  client id per connection and sends it on every read the server projects,
  filter or none, so that two viewers, or two connections of one, never
  project each other. The stream begins with the filters the server holds
  for the client; `RemoteNet`, which owns the projection, clears one it does
  not project and sets again one the server lost. A count read that comes
  back ahead of the mirror waits for it rather than being asked again,
  which on a running net would poll for as long as the net ran.
- **Open.** A relay's `projection` entry is read as the members `set_filter`
  gave it, as the stand-in and the tests' control plane write it;
  petritype-server's own shape for it is still to be seen.

### 3.7 Token fills

A token's `fill` (protocol §5.3), or the style its place declares in
process, is drawn as its colour; one that is not `#rrggbb` is ignored. A
filled token is ringed in the theme's token colour: a runtime chooses a fill
without knowing the theme, and a dark token on the dark theme's place fill
would vanish.

### 3.8 Moves along the arrows

- **One geometry** (`src/route.rs`): the renderer draws every arc through
  the points `route::arrow` gives, and the mirror moves every token along
  the same function's points for the same arc, so the two cannot disagree.
  It is drawing geometry, not layout, so it is not in the layout crate.
- **A move takes a fixed time, whatever its length** (`Pace`), not a
  constant speed: Repeat Fire waits for each move, a fixed time keeps every
  step's rhythm the same, and at a constant speed a long back-arc would
  crawl and a short arrow blink.
- **Several arcs between two nodes fan apart**, and each token travels the
  arc its event names (protocol §5.1).
- **A route keeps its course when its slot moves**: only its end moves,
  rather than a fresh straight move that would leave the arrow mid-flight.
  A token taken while still on its way in goes the rest of that arrow, then
  into the transition: a net fired faster than the view plays did this
  whenever it was watched attached, and the straight move cut across the
  canvas.

### 3.9 The speed control and the key tooltips

- **Speed** shows milliseconds per move, with a slider and `slower` and
  `faster` buttons, and `-` and `+` that do the same without opening it. The
  number says exactly what is set, the slider gets there in one gesture, and
  the keys adjust while watching. Right is faster. The track is logarithmic,
  since what a viewer feels is the speed: halving the time is the same slide
  anywhere. It snaps to 10 ms, so the fast end is in reach, while the buttons
  step a countable 100 ms. The number is a box to type in, for a time known
  in advance; while it is edited the bar's keys are off, since every key it
  does not take would otherwise be a command too.
- **One factor.** Activate's moves scale with a step's, at 2 : 7.
- **No settings file**: a library viewer writes no files of its own; an app
  sets `Pace` at start-up.
- **Keys bound once.** `controls::KEYS` binds each key to its button, and a
  key and its button go through one press path (`BarActions::press`), so a
  key cannot drift from its button, a tooltip cannot name a key that is not
  bound, and the key sheet lists every one; a test fails otherwise.
- **Key tooltips after a 400 ms rest**: one at once over every button would
  flicker as the pointer crosses the bar. A node's tooltip on the canvas
  stays immediate: there the hover is the question.
- **The key sheet's `?`** stands outside the bar's row, at its right end:
  the bar clips what does not fit (§10), and a button in the row would be
  the first thing cut on a narrow window. `?` is read as the character
  typed, so it works on any keyboard layout.

### 3.10 How an arc is drawn

Decided with the owner on 2026-12-02, for the viewer and the libraries'
drawings alike (petritype-dot's module documentation, "How an arc and a
guard are drawn"): the viewer draws from what an arc declares, the same for
either source, with no words on an arc, at most one number, and each part
saying one thing (`arcs.rs`; the README's table).

- The hollow arrowhead is retired; an inhibitor arc has the literature's
  hollow circle.
- A broken line is laid from the head back, so that the head always meets a
  stroke.
- The marks are meshes, not gizmos, so that they thin as the view zooms out
  and a hollow mark stays open.
- A word this version does not know, an older runner's `"mutate"` and
  `"snapshot"` among them, is an unknown arc: a `?`, solid and grey, no
  tail, and no token travels it.
- An arc whose tokens its transition's binding function chooses has a double
  outline round its number or square, where the libraries write `chosen`.
  Ghosts stand a little further from their transition, for its room.
- A closed group's arrow is drawn as the arcs it stands for when they all
  declare the same, and plainly when not.
- **Not yet.** An arc that cancels what is reserved has no mark; the
  inspector says `cancels reserved`.

### 3.11 Controls a net declares, and its styles

A net declares, as data, the controls it wants and how its tokens and
places look (protocol §5.1, §6.6); the legend draws them with widgets the
viewer already has (`src/legend.rs`).

- **The viewer never executes a control.** A press names the control and
  carries its value, and the runtime that owns the net runs the code written
  beside it; what it did comes back as the net's own events.
- **The place tint is a viewer rule.** The net says only `fill: token`;
  which token, when and in what colour is worked out here from the marking.
- **The legend is the single source** of a net's controls; buttons at the
  nodes they act on would be shortcuts to its rows, not a second home.
- **A click away from a text box keeps what was typed** for `send`, rather
  than sending it: a stray click must not press a control.
- **The controls are the outer net's**, whatever the canvas shows, as the
  bar's are (§10).
- A row is lit by protocol §5.1's rule; a press while dim is still sent and
  the net's refusal noted, except while a function the net abandoned has
  not returned, when a row that would launch sends nothing (§5).

### 3.12 Subnet places

A subnet place holds a net of its own, its subnet, which the net around it
reaches only through the subnet's ports (protocol §12.7).

- **A port is named by its pair**, its subnet place and its name, so two
  subnet places built from one template never collide, and its tokens are
  kept apart from the net's own, since a subnet mints its own token ids.
- **Drawn closed**, a box with a circle per port, where the arrows end. A
  port's count is a bare number and it has no name drawn, which is what the
  room beside a circle holds; the tooltip names it. A port's tokens are the
  subnet's, so no disc is drawn in its circle: a token put into a port goes
  out of sight there.
- **One place, two views.** A change of a port is told once, by the net
  whose transition made it, and the notification gives the new stamp of
  both nets, so the viewer applies it to both views and neither reads its
  state again.
- **A remote subnet's activity** (`SubnetActivity`) is kept for the frame
  beside its mirror, since the core's `Event::Subnet` needs a `NetId` that
  only a net in process mints; both reach the drawing through one function.
- **Not yet.** Unfolding the box inside the drawing around it. A token's
  net inside a port, when the net around takes the token, is followed, but
  its view stays below the subnet's.

### 3.13 Groups

A group is a named set of places and transitions of one net, set in its
definition, that only drawings read.

- **Every group starts closed**, so that a large net first shows as a few
  named boxes, unless `GroupsAtStart` says otherwise.
- **Closed or open is each view's own** (`ClosedGroups`) and the viewer's
  alone: not in the definition, not on the wire, not saved. A view of another
  net, or of its net after a reset or a reload, starts again as
  `GroupsAtStart` says; a whole state read again of the same net keeps what
  was open.
- **A closed box's members have no entities.** Its arrows stand for its
  members' arcs; a token going in vanishes at its edge and one coming out
  starts there; a firing inside, or inside a subnet place hidden in it,
  flashes the box. The count leaves the token filter out.
- **The history's discs cross a box as the live tokens do**, through the
  same functions, and the box takes the mark of the transitions it hides:
  their brightest glow and freshest failure, mixed from a place's fill at
  rest, so that a quiet box looks as it did.
- The thumbnail packs every group open; a click on a hidden node's cell
  pans to its box.

### 3.14 The history of every net

Asked for by the owner after rewinding `transit` and finding he could not
open a vehicle's net as it stood then (`histories.rs`, `history_view.rs`,
`pane_history.rs`).

- **Every net is recorded, shown or not**, from its first event: the loaded
  net and every inner net at any depth, by the id that stays with it while
  its token moves. A net that never does anything costs nothing. A change
  at a port is an entry of both its nets at one position, or the other
  net's count would wait for a correction.
- **One sequence.** Every entry of every net takes a position on one
  sequence, so a moment in one net's history is the same moment in every
  other's, and going in and out never jumps in time.
- **Tokens as they were**: each entry keeps the label, cut to a cap, and
  the colour of each token it put down, never its value.
- **A net opened from the history is a kept view**, one path for every
  descent made while the history is on: a view built from the shape the
  history kept and drawn from its log, the same whether the net lives where
  it was, lives elsewhere or is gone. A live view for a net that lives and a
  kept one for a net that does not would be two paths for one thing. Nothing is asked of the net process
  about it. A net the history kept nothing of, one that never did anything,
  opens live where the net shown holds it. Turning the history off shows the
  deepest net that still lives, live where it is now.
- **The panes follow the moment, one fold per net on screen**, never per
  pane, made again only when the moment, the mode or the log moves, so a
  paused history costs a lookup. The side panel and a window open from the
  history whenever a descent would, so that the panes and the canvas never
  disagree about which net a disc stands for.
- **One budget** for every history, the net whose last event is oldest
  losing its history first, never the canvas's.
- **By time**, a net with no bins at the moment, an inner net first shown or
  a kept view, is shown by its log.
- **A filtered connection.** Protocol §13.4 says nothing of the nets inside
  a token a connection's filter hides; both runners send their events whole
  (read in their code, not run), so the viewer records them as any other.

### 3.15 Read arcs

A read arc lends its tokens to the transition function without taking them,
and a survey arc lends every token (protocol §5.1). Nothing moves: a launch
lists the tokens it reads, and the view moves only those it takes, so a read
token keeps its place and id, is marked held while its firing runs (§3.19),
and never puts a projection's counts in doubt. Open: the process test of the
conformance net `roll-call`, and of `couriers`, runs under the Rust runner
alone, though petritype now carries both nets.

### 3.16 Ports on every net, and the ports an arc reaches

- **Ports on every net.** A place its own net marks a port is drawn dotted
  wherever that net is drawn, not in a subnet alone.
- **Reaches.** An input arc on a place of net-carrying tokens may name the
  places of those nets its transition function changes, with what it puts
  and removes there (`TakeArc::reaching`). The place that holds the nets has
  a cell per place named, with arrows for what is put and removed. A ghosted
  place keeps its cells at home, so the arrows stay true; cells beside the
  ghosts would need the layout to place them. The viewer shows the names as
  declared; the library holds the function to them.
- **Not yet.** A put's number, passing on and a removal's most have no mark.

### 3.17 Encapsulated nets

Every net is encapsulated unless its definition declares it exposed: from
outside it, tokens land only at its ports, and the program and the runner
are kept out of every net inside it (protocol §5.1, §12.7).

- **How it is drawn** (the owner's decision, 2026-11-28): as the libraries'
  drawings do, a port dotted, another place of an exposed net dashed (the
  README's "Lines").
- **Where it is said**: the inspector's overview of every net it describes,
  and a peek, so a token's net is told encapsulated or exposed before it is
  opened. A subnet place's rows leave it out, since the net around a subnet
  does not say whether the subnet declares itself exposed. A net inside an
  encapsulated one names the net that shields it (the owner's decision,
  2026-11-28).
- **The viewer writes no token itself**, in process or over the wire; a
  host's `inject` through `RemoteNet::request` that the rule refuses is
  a line of the viewer's log (§6).

### 3.18 A transition's box, its look, and the net's caption

- **The box's rows** are petritype-dot's, each for a thing the transition
  declares away from the default (`render::transition_rows`), a binding
  function by its name or its rule among them; the tooltip says what each
  means, and the inspector which arcs the binding function decides. The
  drawings write `×3`, the viewer `x3`, its font being ASCII (§10).
- **Every box of a net has one width**, sized for the widest row and the
  most rows, since the layout spaces every transition by one size. Left for
  the later stage where drawings are settled for both libraries (the owner,
  2026-12-04): a box of its own width, which needs a width per transition in
  petritype-layout.
- **Lit, waiting, idle** (the owner, 2026-12-07). A transition that can fire
  now is lit; one enabled and not launching, for whatever reason, is drawn
  *waiting*, with the reason on hover and in the inspector. One look for
  every reason: a look per reason would need a legend. Who outranks is the
  library's answer, or the wire's. While the system refuses a thread, every
  firable transition on a thread waits for one, in every net of the tree;
  a remote net inside reads the thread limit and the refusal from the
  loaded net's, since only the loaded net's `enabled` tells them anew.
- **The caption** under the drawing says how the net settles a tie where it
  departs from the default, as petritype-dot's does.

### 3.19 A firing reserved, and the tokens a firing holds

The viewer draws what the library or the wire tells and works nothing out,
but where a reserved token stood (protocol §5.2, §6.3, §7.1).

- **Reserved** is a transition state of its own: a firing reserved, or
  between tries, and none in flight. A reserved token stays drawn where it
  stood until the launch; a place's count counts what is drawn there and
  says how many are held (`2 tokens (1 held)`), so the number and the discs
  agree.
- **One mark for a held token** (`HeldMark`), a reserved one or one a read
  arc holds while its firing runs: a ring, the number of holders when more
  than one, and its holders lit on hover. Not taken: a line to the holder,
  which crowds a busy net; a corner dot, which does not say who. The
  colours wait for the owner's word.
- **Launching** goes through a control the net declares; the inspector's
  Launch launches the oldest reservation with no value. A batch firing's
  times and a landing's note are told in words.
- **A firing whose cancel was asked** launches no next try and reaches no
  deadline (protocol §6.3), so neither is said of it; its transition's state
  says `its cancel asked` in their place, a firing that still waits first.
- **Not yet: the history.** The history draws a reserved token out of its
  place at the reservation, and a firing between tries out of its place
  too, since `petritype-activity` records no try. Drawing them in place
  needs the activity crate to tell, at a moment, what each standing
  reservation took and where each token stood, and to take the reservations
  standing when a record begins.

### 3.20 Timed transitions and the net's clock

The libraries' clock is the shared rules' `rules/time.md`; the wire's is
protocol §5, §6.3 and §7.

- **One writer of the words.** A timing, a length and an instant are written
  by the library's own `Timing` and words, in process and over the wire.
- **The clock held** (`clock::NetClock`): over the wire the reading told is
  carried forward at the rate told between a state and a `clock`. Every time
  counted since an instant of the net is on it; tweens, flashes and the glow
  stay on the viewer's own time.
- **Coming due with no event.** Over the wire a transition whose `due` the
  reading has passed is shown firable; the frame loop waits no longer than
  the next due instant.
- **`next due` in doubt** (2026-12-24). The wire tells `next_due` in a state,
  a `clock`, an `idle` and an `execution_stopped`, not with a `switched` or a
  firing. After a line that may have changed it the status line says none
  until one tells it again, rather than an instant that may be untrue; an
  `enabled` that moves no due instant leaves it. The loop still wakes at it.
- **Controls**: Advance and Clock, only for a simulated clock, an
  interactive view and a connection that moves a clock (none over a relay).
- **Activate** on a net in process sleeps where the library's run sleeps on
  a clock that moves, and carries on there as the run does. For what only a
  firing holds back it does not sleep, since no clock brings that about.
- **What a net waits for** (decided 2026-12-20: one typed answer, read from
  its fields, never from its words). A remote net shows what its wire last
  told, until a line that may change it or until the clock reads the instant
  told, since what is due can launch then. A wait whose instant had come as
  it was told stands past it: a firing holds the net it is due in, or a run
  given an instant left it due. With a firing of the net's own in flight,
  only a wait on a net a firing holds is said, naming that firing.
- **Lines composed from fields** (the owner, 2026-12-22). What a
  net waits for, and a net in process's refusal of why a transition cannot
  launch, are composed from the answer's fields, and so is a key that
  failed, the same for either source, a long line cut with where it is last;
  the library's sentence is on the line's hover. A name from the net and a
  Petri net term are each drawn in a colour of their own, chosen in one
  place (`marked::colour`). A wait or refusal that comes as a finished
  sentence alone is shown as it is.
- **A refusal says every reason it has** (2026-12-24). A write refused for
  several, and an advance that would pass several things due, are shown in
  the library's or runner's whole sentence, which says each, of one kind
  the first three and how many more; the line composed of a refusal says
  each too, and gives way to the sentence where one has no composed words,
  so that none is left out.
- **One wording for both sources** (2026-12-21). A net in process says its
  refusals, failures and what it waits for in the words a runner sends,
  each net named as protocol §3 names it (`net "Ship" (nested_id 9)`) and
  itself `the net in process` (`src/said.rs`): the hover's words, and the
  status line's where nothing is composed.
- **Open.** The looks are proposals to judge live: `due 06:30` under a
  waiting box, the status line's clock words, an instant as a time of day,
  the colours of names and terms. A remote net's refusal comes as a
  sentence with a code and no fields but a failed key's, so any other is
  shown as it is, and reads otherwise than the same refusal composed in
  process. A running count, `in flight: firing 7, 3.2 s`,
  keeps the viewer's own words, since the library's `3200ms` flickers as a
  count. A firing in process reserved and then launched tells no instant it
  was chosen at, so it says no `late by`. The panes draw no `due` line.

### 3.21 Place limits

A place's capacity and minimum and its holding, an output arc's number and
what it passes on, a reach's removal, a firing's room reserved and what it
left behind, and why a limit holds a transition back are read from both
sources into the reader's types (protocol §5.1 to §5.3, §7); of them only a
reach's removal is drawn. The README's "Not here yet" lists the rest.
Open: a change of a port's holding by the firings of the net on its other
side is not followed; the drawing round settles it.

## 4. Applying the protocol

### 4.1 Order and the stamp rule

A message that lacks a field the protocol always sends, or sends a field
where the protocol refuses it, is refused naming the field, as both runners
refuse it (the owner, 2026-12-07): a state is not read, a notification is
skipped with a warning (`src/remote/wire.rs`). A net process writes every
notification a request causes before the request's response, from one
thread (protocol §3). So:

- **The stamp rule.** A state notification is applied when its
  `marking_stamp` is the mirror's plus one; a higher one is a gap; one at
  or below is stale, applies nothing and is not a gap (over a relay a state
  can overtake the notifications it reflects).
- **While a `get_state` is out, the net's notifications are kept**, and
  applied by the stamp rule once the state is in (decided 2026-11-25, for
  every transport): over a relay the stream can bring an event the worker
  made after it read the state ahead of the read's answer, and dropping it
  left the mirror behind until the net next moved. Past 10 000 kept the
  state is read afresh (`src/remote/held.rs`).
- **Whether the net runs** is what the line with the highest
  `running_stamp` read so far says (protocol §4, `src/remote/running.rs`),
  over every transport and whatever order the lines come in: one word for the
  whole tree. A gap forgets the stamp held, not the word, since a new net
  process counts from 0.

### 4.2 Resync

A `reloaded`, a gap in the stamps or a `stream_gap` sends a fresh `get_state`;
only the answer to the latest counts. The answer replaces the mirror
wholesale and rebuilds the view, every token snapping into its slot.
Diffing the old marking against the new to keep tokens animating across a
gap is not done: gaps are rare, and a snap is honest about what happened.

### 4.3 Gaps within a place: ids the mirror does not know

A state lists 200 tokens of a place by default (protocol §5.3), so of a larger
place the mirror knows the oldest and those that came since. When a
notification names one it does not know, it reads the place's page and
installs it, queueing the difference as events, so the view adjusts without
a rebuild. Open, for the protocol: a token that came since is drawn right
after the oldest, though the unknown stand between; a page does not say
where a token a launch holds stood. Open: on a busy net over a relay, a
page asked again can keep coming behind the stream.

### 4.4 A firing's two moments

Every firing is told as `launched` and then `landed` or `failed`, paired by
the firing's id, as the library's own log pairs them.

- **Failure kinds.** A wire kind reads as the core's kind of the same word,
  anything else as the transition function's; a failure's `error` is shown
  whole, two failures of one firing included. A cancelled firing is no
  failure of the net's own: it neither flashes nor stops Repeat Fire.
- **The real-time limit.** A transition says how its function runs (`runs`)
  and its `real_time_limit`; a state lists the abandoned functions that
  have not returned, and `function_returned` drops one. One whose `error`
  says it went wrong as it ended is a fault, logged as a warning and said
  first on the status line for a moment.
- **Decided: in, then out.** A token is not drawn out of its transition
  while the tokens its firing took may still be on their way in: a fast
  firing's `launched` and `landed` are read in one frame, and both moving at
  once would read as one token drawn twice.
- **Decided: in, then back** (the owner, 2026-12-08). A failed or cancelled
  firing's discs go on to the transition and the tokens put back leave once
  they are in; the flash, the inspector's last failure, Repeat Fire stopping
  and a press's note wait for that moment, up to one move late.

## 5. Driving the net process

The run modes mean the same for either source; a remote net is asked to do
what a net in process does itself (`run.rs`, `reset.rs`, `remote/drive.rs`).

| control | in process | remote |
|---|---|---|
| Fire | `Net::fire_with(None, ..)`, the net's choice | `fire`, answered at launch |
| Step | `Net::step_with(..)`, a maximal step of the net's own transitions | `step`, answered at launch |
| Repeat Fire | Fire, waiting for each animation and for what is in flight in any net inside | `fire`, then the next once drawn |
| Activate | every frame the net's choice, and a maximal step beside a firing of its own | `start`, then `stop` on leaving |
| Reset | rebuild from `NetFactory` | `reset` |

- **Fire, Step and Repeat Fire** (the owner, 2026-12-07): Fire is one
  transition, the net's choice; Step is every firing that can start now;
  Repeat Fire repeats Fire. Once `step` means a maximal step, a Step button
  that fired one transition would mislead.
- **Inner nets in process** fire by the net's choice, each place's stepping
  rule ordering them (protocol §12.3). Activate fires the net's choice every
  frame and, after a firing of the net's own, a maximal step of its own
  transitions, held to the thread limit; still to decide: whether it should
  launch the inner nets' firings beside the net's own, as the core's
  concurrent driver does.
- **The real-time limit in process** (the owner, 2026-12-06): a function
  starts at its launch, so the limit is not spent on the animation, and
  every frame the viewer calls `Net::catch_up_deep`, which lands what
  returned, fails what is out of time and launches the tries due, in every
  net inside. A reset carries the old net's firing ids and unreturned
  functions to the new net, as a runner's reset does.
- **Async functions in process** run on the executor the program gave the
  net; the viewer gives one with none a spawner on Bevy's
  `AsyncComputeTaskPool`, natively on threads of its own and in a browser on
  the page's one thread between frames. A launch it cannot run is refused
  in the library's words.
- **The net's own code failing in process.** The library lets a guard's,
  filter's or priority function's panic go on out of a fire, a step and a
  press, and the Rust runner catches it. The viewer catches it too, and a
  key that fails as a landing changes a net its token carries, and says it as
  it shows the runner's answer. Fire, Step, a run mode and the frame's
  catch-up stop the mode, a press does not; a landing stands, and the net
  stays usable.
- **An error after the change is no refusal.** After `key_failed`,
  `net_function_failed` or `internal` what was asked stands, or may (protocol
  §3), so the viewer calls it a failure, follows a firing launched before it
  to its landing, and keeps Activate on where a `start` left the net running.
- **An abandoned function, shown** (the owner, 2026-12-07): until it
  returns the net launches nothing, so the viewer says so wherever a launch
  would be asked for (`abandoned.rs`), as both libraries do. Activate stays
  on, and waits for the return as the library's run does, where a failure
  switches off every such transition.
- **Short of quiescence.** A step may do nothing while a transition is
  enabled and every binding takes a token a firing reads or holds; the
  status line says what the net waits for (§3.20).
- **Remotely**, the stepper follows the firings each answer names, by id, and
  a firing ends at its landing or failure or when the mirror no longer has it
  in flight, so a missed message cannot wedge it. Repeat Fire waits for the
  firings of the net shown alone, and so may stop while one in a net inside
  would let it go on. Both runners fire one transition at a time under
  `start`, so a remote Activate goes at the net process's pace. Reset needs
  no factory and no flag: the process rebuilds from its own factory.
- **Read-only** (`ViewMode::ReadOnly`) drives nothing, whatever sets the run
  mode: the bar's run controls are not spawned, the legend's rows and the
  inspector's Launch are dim and send nothing, and the keys check it too.
  Switching to it pauses driving where it is, which is why a viewer that must
  never drive sets it before the first frame.

## 6. Inspector, status line, refusal line, tooltip

The inspector (`inspector.rs`), the status line (`controls.rs`,
`status_line`) and the tooltip describe what the reader gives, in the
drawings' words where the drawings have words (a filter, a guard, a timing).
The inspector changes the net in one way only, a transition's Launch;
switching on and off, `inject` and `set_param` from the inspector stay
future, a control the net declares being how a net is driven beyond the bar
(§3.11). The token filter does not apply to the side panel's net.

**A refusal has a line of its own** (the owner, 2026-12-24; `log_window.rs`),
under the status line, which keeps its usual text: a note of three seconds
went before it could be read, and the viewer then held no copy. It stands
until the next press of a control that drives the net, or a click on it; a
press that changes only the view leaves it to be read. It stands beside the
legend where the canvas has the room, and never moves the legend's rows, or
the next click would land on another one.

**The viewer's log** (the owner, 2026-12-24; `viewer_log.rs`,
`log_window.rs`) is the session's refusals with every reason, the
connection's changes and the viewer's own warnings; what the nets did is left
out, since the history records it. The list of refusals a click on the line
opens is the log filtered: one mechanism.

- **Finite always.** The lines are held to a size, 2 MB unless set and never
  over 100 MB, their stamps counted with their text, the oldest going first;
  what waits to be stamped is held to 2 MB. One warning is cut at 2 KB, since
  it may quote a line of the wire; a refusal at 64 KB.
- **Times.** A refusal is about a moment of the net, so it has the net's
  clock's reading. A connection closing or a warning is not, and a simulated
  clock that stands still would say nothing of when it came, so those have
  the viewer's own time, in UTC. A saved line has both where it has both.
- **Warnings of the wire** are met in deserializers, which take nothing
  beside their input, so a macro (`warned!`) hands each to what listens on
  its thread, which a connection does only while it reads a frame's lines.
- **Not logged**: what is said elsewhere for as long as it holds (why a
  descend did nothing), what repeats another line, a net process's stderr
  (`RemoteNet::log`), and the console's news of what the viewer does.
- **Only the rows in view are drawn**, wrapped by counting characters, since
  a log may hold tens of thousands of lines.
- **Not yet**: options set by a page; a save in a page, which has no files;
  names styled in a refused write, which needs typed fields in `data.also`.

## 7. What stays

`NetRes` and the path of a net in process serve a Rust net compiled into
the app. `MirrorPlugin` stays headless, so that either source is tested
without a window (§3.1; the README's "The plugins").

## 8. What the remote state must carry, and does

Everything drawn for a net in process is drawn the same for a remote one,
from the protocol's fields (protocol §5, §7, §12, §13). What the wire does
not carry: whether a net is resettable and the executor, which the overview
shows for a net in process only. What the viewer reads and does not draw
yet is in §3.21, §9 and the README's "Not here yet".

## 9. Open

What is open across the sections; a section's own open points are in it.

- **Driving requests are not numbered.** The viewer sends no `viewer` and
  `request_number` (protocol §6.7), so over a relay two may be applied in
  another order than they were asked for in; nor does it queue presses.
- **A gap and a new net process.** An answer to a request sent before a gap
  is still read for its stamps and for `running` (protocol §9.1), and a peek
  keeps the highest stamp seen before it.
- **Notifications not read**: `key_failed`, `thread_unavailable` and
  `no_spawner`, which tell what no answer and no stop does.
- **What a net inside waits for** is not said where that net is shown; the
  status line says it of the loaded net, or the net in process.
- **A failure has no mark** on a transition whose guard, a filter, priority
  function or timing failed: the hover and the inspector say it. A failed
  binding function (`binding_failed`) is not read.
- **A token whose key failed** rests without keys, and looks like one that
  has none.
- **An arc of a single token that a binding function decides** has no number
  or square to outline, so the inspector alone says it.

## 10. Decisions of this pass

Decisions not tied to one section above, each with its reason.

- **Own wire types**, not `petritype_runner::protocol`: the runner's types
  are strict where a client must be lenient about what it does not know.
  Replaying the Rust runner through the in-process `Owner` keeps the two
  readings honest.
- **The remote source is always compiled**: `serde_json` is small and one
  build is one thing to test. **The `http` feature** keeps ureq, rustls and
  ring out of the default build, and blocking ureq on threads needs no async
  runtime. **The token comes from the environment** (`PETRITYPE_TOKEN`),
  never an argument, which a shell keeps in its history.
- **Read-only is a resource checked every frame** (`ViewMode`), not a plugin
  option or a feature, so one binary serves both and a test can flip it.
  **The fit margin** (`FitMargin`) is a resource for an app's overlay.
- **Controls stay outer-level** wherever an inner net is shown: the
  protocol has no inner-only step, so a control that seemed to act on the
  inner net would act on the whole net all the same; hiding them would leave
  a viewer that cannot move the net it shows. The legend stays likewise.
- **ASCII only.** Bevy's bundled font maps printable ASCII alone, so the
  breadcrumb is `transit > Depot/#17/cabin`, the banner `5 tokens hidden by
  filter | clear`, the legend's folds `v` and `>`, labels are cut with
  `...`, and the cog and the history player's symbols are drawn.
- **The bar's text is 13 px and never wraps**: at 15 px a two-word button
  broke into two lines and bulged out of the bar. The bar clips what does not
  fit; Bevy hands a node's clip to every descendant, so the speed panel hanging
  below it ignores the clip it inherits (`OverrideClip`), and a test lays the
  bar out to check.
- **A filled token keeps the theme's outline** (§3.7).
- **Pane entities are the canvas's components, marked `InPane`**, so the
  meshes, tweens, flashes and visibility rules apply as they are; a query of
  the canvas's tokens is `Without<InPane>`. **Panes sit far apart, on layers
  of their own**, since gizmo groups cannot be made per pane.
- **The layout is a crate of its own**, `petritype-layout`, so that another
  renderer lays out the same; the orphan rule keeps a `From` to `Vec2` out of
  this crate, hence `ToBevy` and `LayoutRes`.
- **The activity thumbnail** keeps one `petritype-activity` model per net on
  screen, fed the same core events from either source, and a picture per
  net in one row, each at one cell size so that a small net is a small
  picture. A click on a picture pans that view to the cell's node, as a
  minimap does; bringing a pane forward was set aside, since Bevy cannot ask
  for a window's focus on every platform.
- **The drawing follows the history**, so that the review is on the drawing
  itself, with its names and arcs. The run controls, the speed, the filter
  and the record work on the live net underneath, and a frame and a caption
  say that the drawing is not live.
- **The history player at the canvas's bottom-left**, shown whatever the
  pointer does: the controls above the thumbnail, shown only on hover, were
  taken for missing. **The history turns on by event**: by time was
  confusing as the first thing a user meets, the picture moving with no
  clear meaning to the controls.
- **The history with nothing to show names no position**, rather than the
  last it stood at, and its moves are dim: a thumb on a track that spans
  nothing still points at a place.
- **A net keeps its history while the canvas shows another**: a trip into a
  vehicle and back threw away the record and log of the net left. The models
  of the nets left are kept (eight by default) and fed while their events
  still come, and the history lands at the same moment in the net it comes
  back to (§3.14).
- **A token passed back to a port** goes after the token the other view has
  before it, as for a failure; slots kept for the other net's firings would
  need that net's transition on every change.
- **Not taken**: position hints, the layout being the viewer's (protocol
  §5.1); a search over labels, keys being the searchable surface.
- **Open: the linker's warning.** On macOS, linking a binary that holds all
  of Bevy warns `__eh_frame section too large (max 16MB)`, which may slow
  exception handling. What to do about it, if anything, is not decided.
