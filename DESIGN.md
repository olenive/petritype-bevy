# petritype-bevy: design

Status: **design, 2026-10-03, revised the same day against protocol version
1 as built. Slice 1 of §9 (the `NetReader` over the local source) landed
the same day, slice 2 (the remote mirror) on 2026-10-04 and slice 3
(driving a remote net from the controls) the same day, and slice 4 (the
child process) on 2026-10-04 too, with slice 4a (hiding a token while
its tween waits, found on the first run on screen) the same day, and
slice 5 (HTTP and server-sent events through petritype-server, behind the
`http` feature) on 2026-10-05. Nested nets (§3.5: a badge on a token that
holds nets, and descending into one over `RemoteNet`), phase 4 of nets as
tokens, landed on 2026-10-09, and keys and the token filter (§3.6), phase 4
of token keys, the same day. Inner views (§3.5: several inner nets
followed beside the outer one over one connection, shown in place, in a
side panel, in windows of their own and as a peek, with the outer firings
that touch them shown from inside) on 2026-10-10. Slice 9, six follow-ups
(§9), on 2026-10-12: the projection (§3.6), inner views of a net in
process, deeper than one level and of a token's other nets (§3.5), panning
and zooming the panes, and token colours. Slice 10 (§9), on 2026-10-13:
tokens moving along the drawn edges (§3.8), and a speed control and key
tooltips (§3.9). Slice 11 (§9), on 2026-10-14: the input edges that accept
an empty place, drawn with a hollow arrowhead (§3.10). Slice 12 (§9), the
same day: inner views and the projection over HTTP, petritype-server
relaying both (§3.4 to §3.6). Slice 13 (§9), on 2026-10-16: the shop's
survey and the traffic light's drain. Slice 14 (§9), the same day: the
controls a net declares, in a legend, and the styles of its tokens and
places (§3.11). Slice 15 (§9), on 2026-11-21: protocol version 2, an inner
net's path a list of steps, and each place's stepping rule, shown in the
inspector and followed by the local run modes through the core's deep step
(§3.2, §3.5, §5). Slice 16 (§9), the same day: subnet places, drawn closed
and opened, for a net in process, the model shaped for the remote side to
fill (§3.12). Slice 17 (§9), the same day: the remote side of subnet
places, the wire's ports by their pairs and the two views of a port kept
level by the versions each notification gives (§3.12). Slice 18 (§9), on
2026-11-22: groups, read from the net and drawn in a frame in every view,
in place of clusters by name prefix (§3.13). Slice 19 (§9), the same day:
closing and opening groups, each view its own, every group closed at the
start (§3.13). Slice 20 (§9), the same day: the history's discs through a
closed box as the live tokens go, and a firing inside a subnet place
hidden in a box flashing the box (§3.13). Slice 21 (§9), on 2026-11-23: a
thin ring round a token that holds nets in place of its badge at rest,
the badge shown for the token hovered or selected and taking clicks
(§3.5). Slice 22 (§9), the same day: the history player at the canvas's
bottom-left corner, open while the history is on and closed to a `History`
button and the cog while it is off, in place of the controls shown above
the thumbnail on hover (§10). Slice 23 (§9), the same day: a `?` button
at the bar's right end and a sheet of every key and of what the pointer
does (§3.9). Slice 24 (§9), the same day: the history names no position
while it has nothing to show, and its moves do nothing then (§10). Slice
25 (§9), the same day: a net keeps its record and its log while the canvas
shows another, and its history goes on from there (§10). Slice 26 (§9),
the same day: by event, the history's entry lights the places it took
from and put into as a live firing does (§10). Slice 27 (§9), the same
day: every inner net recorded from its first event on one sequence, a
history disc standing for its token as it was, and going inside a net that
lives at the moment shown (§3.14). Slice 28 (§9), the same day: the
history turns on by event (§10). Slice 29 (§9), the same day: a net opened
from the history as it stood, whether it lives where it was, lives
elsewhere or is gone (§3.14, §10). Slice 30 (§9), the same day: the
panes and the inner windows at the history's moment (§3.14, §10).** This document
covers one change: letting the visualiser show a net it does not own.
The first cut of the crate is described in `../petritype-rs/DESIGN.md`
§15, the interop decisions in §19 of the same file, and the protocol
itself in
[`../petritype/PROTOCOL.md`](../petritype/PROTOCOL.md)
(<https://github.com/olenive/petritype/blob/main/PROTOCOL.md>), which is the
source of truth for every shape named here; this file does not restate them.
Both runners exist (`python -m petritype.runner` and `petritype-runner`)
and replay the same transcripts, so the rules below were checked against
what they send, not against the specification alone.

## 1. The goal

Today the visualiser owns its net: `NetRes(Net)` is a Bevy resource, the
mirror drains `net.drain_events()` every frame, and `run.rs` drives the net
itself through `select`, `launch`, `Firing::run` and `distribute`. That
covers a Rust net compiled into the app and nothing else.

**Decided 2026-10-03.** The mirror gains a **source**: either the net in
process, as today, or a **remote** net reached through the shared protocol.
A remote net may be Python (`python -m petritype.runner --module M`) or Rust
(a binary built with `petritype-runner`). The view, layout, animation,
inspector and controls do not care which.

Why: the runtime is chosen per net and the viewer per session. A Python net
should be watchable in Bevy without porting it, and a Rust net served by
petritype-server should be watchable in Bevy as well as in the browser.

## 2. One reader, two sources

Which source is in use is decided by which resource the app inserts:
`NetRes(Net)` for a local net, `RemoteNet` (§3) for a remote one. Exactly
one; a startup check panics with a plain message otherwise. `NetRes` stays
the public way to hand the plugin a net and the local path is unchanged.

Every system that reads the net today does so through `Res<NetRes>` (nine
files: `mirror.rs`, `run.rs`, `render.rs`, `inspector.rs`, `selection.rs`,
`controls.rs`, `reset.rs`, `view.rs`, `lib.rs`). They move to one
`SystemParam`, **`NetReader`**, holding `Option<Res<NetRes>>` and
`Option<Res<RemoteNet>>`, which answers the same questions from either:

| question | local | remote |
|---|---|---|
| `epoch()`: which net these ids belong to | `(Net::id, topology_counter)` | `(generation, sync)`, where `sync` counts whole-state fetches within the generation, from 1 (§4.2) |
| `version()` | `state_counter` | `marking_version` |
| `places()`, `transitions()`, `edges()`, `count`, `tokens`, `label` | the read API | the mirror |
| `is_enabled`, `is_in_flight`, `fireable()`, `priority_of` | the read API | `transitions[name]` and the `fireable` notification |
| `fired_count()`, `in_flight_count()` | `Net::fired_count`, `in_flight().len()` | `progress.step_count`, the `in_flight` flags |
| `is_resettable()` | the builder's flag | always true: the net process rebuilds from its own factory |
| `keys`, `distinct`, `matches` (§3.6) | `Net::keys`, `Net::distinct_values` | the keys the mirror keeps, and the `distinct` answers |
| `controls()`, `place_style()`, `colour()` (§3.7, §3.11) | `Net::controls`, `PlaceInfo::style`, `Net::style` | `topology.controls`, `places[].style`, the tokens' `color` |
| `local()` | `Some(&Net)` | `None` |

`places()` and `transitions()` return crate-owned summaries (`PlaceSummary`,
`TransitionSummary`) rather than the core's `PlaceInfo` and
`TransitionInfo`: those are `#[non_exhaustive]` structs, cannot be built
outside the core, and the mirror has to build them. `TransitionSummary`
carries `detachable` and `params` as options (a Rust net has them, a Python
net does not) and `detail` as free key and value rows (a remote net has
them, a local one does not).

`local()` is the escape hatch: anything only an in-process net can answer
(`token::<T>`, `json`, `tie_break`) goes through it and is shown only when
it answers. A richer local token view, deferred until a use case needs it
(`../petritype-rs/DESIGN.md` §19), would be added behind it without
touching the remote path.

**Identifiers.** The view is keyed by `PlaceId`, `TransitionId` and
`TokenId`, and `PetritypeEvent` wraps `petritype::Event`. The remote source
keeps those types: places and transitions are numbered in `topology` order
with `PlaceId::new` and `TransitionId::new`, and a token id, a decimal
string on the wire (protocol §2), is parsed as a `u64` for `TokenId::new`.
That is lossless for both runtimes and is the one place this viewer reads an
id's digits rather than comparing it as a string; an id that is not a
decimal integer is a gap (§4.3). The constructors landed in the core on
2026-10-03, so the remote source does not need the `serde` feature after all
(the earlier plan went through the ids' serde form).

**What the core lets us build.** `petritype::Event` and `EdgeInfo` are
`#[non_exhaustive]` enums whose variants are constructible, so the mirror
builds real events from notifications and the view's event path is shared
with the local source. `petritype::Topology` is a `#[non_exhaustive]` struct
and is not constructible, so `Layout::compute(&Net)` becomes a thin wrapper
over `Layout::compute_from(places, transitions, edges)`, which both sources
feed. `Event::ParamChanged` names a `&'static str` type, which a wire
`param` name cannot become, so a remote `param_changed` is not re-emitted as
a `PetritypeEvent` (the mirror ignores the variant anyway).

## 3. The remote net

`RemoteNet` is a resource in a `remote` module (`remote/wire.rs`,
`remote/transport.rs`, `remote/mirror.rs`, `remote/mod.rs`). It holds a
transport, the connection phase, the requests awaiting answers, and the
mirror. Everything it does happens in systems of `MirrorPlugin`, once per
frame, so it is headless and tested under `MinimalPlugins` like the rest.

### 3.1 Transport

```rust
pub trait Transport: Send + Sync + 'static {
    /// Writes one request line.
    fn send(&mut self, line: &str) -> Result<(), TransportError>;
    /// Every line that has arrived since the last call, without blocking.
    fn receive(&mut self) -> Result<Vec<String>, TransportError>;
    /// The net process's stderr since the last call, for the log.
    fn stderr(&mut self) -> Vec<String> { Vec::new() }
    /// The far end already holds a loaded net and does not speak
    /// `describe` or `load` (§3.4).
    fn skips_handshake(&self) -> bool { false }
    /// A request can name an inner net by `nested_id` (§3.5); true for
    /// every transport here, `HttpTransport` included since slice 12.
    fn addresses_inner_nets(&self) -> bool { true }
    /// The far end takes `set_filter` (§3.6); likewise.
    fn sets_filters(&self) -> bool { true }
    /// The lines come in the order the net process wrote them, answers
    /// and notifications alike (§4.1); false for the two relay carriers.
    fn keeps_order(&self) -> bool { true }
}
```

- **`ChildTransport`** spawns a `std::process::Command` with piped stdin,
  stdout and stderr. A thread per output pipe reads lines into a channel
  (lines may be long, protocol §3; `BufRead::read_until` has no cap), drops
  the line ending and empty lines, replaces bytes that are not UTF-8 rather
  than ending the pipe, and closes its channel at end of file or on a read
  error. `send` writes the line and a newline to stdin and flushes; the
  first failure is kept and every later `send` repeats it. `receive`
  drains the stdout channel without blocking; once the channel is closed
  **and** empty it fails, with `the net process exited with <status>` if
  `try_wait` already sees the exit and `the net process closed its output`
  otherwise, and keeps failing. So the lines written before an exit are all
  handed over first. `stderr` drains the other channel. Dropping it closes
  stdin, which is the protocol's end-of-file exit, polls `try_wait` for up
  to two seconds, then kills and reaps it: a drop never blocks for longer.
  If a reading thread cannot be started, `spawn` kills the child it has
  just started and returns the error. As built (slice 4).
- **`ScriptedTransport`** records what was sent and hands back whatever a
  test pushed. Public, because it is how a user tests their own app too.
  It plays a pipe; `ScriptedTransport::out_of_order` plays a relay, whose
  lines need not come in the order they were written (§4.1).
- **`HttpTransport`**, with the cargo feature `http`: a net already loaded
  on a petritype-server worker, requests as the server's HTTP routes and
  notifications as server-sent events. As built (slice 5), §3.4; inner nets
  and the projection over it since slice 12.

The two capabilities stay the mechanism by which a transport says no: one
that cannot name an inner net refuses every inner view (`descend needs a
connection that can name an inner net`, §3.5), and one that takes no
`set_filter` refuses the projection (`projecting needs a connection that
takes set_filter`, §3.6). Every transport of this crate says yes.
- Tests also drive the Rust runner's `Owner` in process, behind the same
  trait, as a dev-dependency on `petritype-runner`: every request line goes
  to `Owner::handle` and its lines come back. That gives real Rust-shaped
  traffic with no child process; Python-shaped lines are written by hand
  from the protocol's examples.

### 3.2 Connecting

```rust
RemoteNet::spawn(command, net, params)            // ChildTransport
RemoteNet::connect_http(server, net_id, token)    // HttpTransport, feature `http`
RemoteNet::connect(transport, net, params)
```

`net` names the net to `load`, or `None` for the first net `describe`
lists; `params` is its JSON object. Nothing blocks: the resource is
inserted and the connection proceeds frame by frame through a `Phase`:

```
Describing  --describe answered, version 2-->  Loading
Loading     --load answered-->                Syncing   (get_state sent)
Syncing     --get_state answered-->           Live
Live        --reloaded, or a gap-->           Syncing   (get_state sent)
any         --error, EOF, wrong version-->    Closed(reason)
```

`RemoteNet::phase` also reads `Syncing` while the canvas waits for the
state of the inner net it descended into, or of the one it shows after a
gap in it (§3.5); the connection itself stays `Live`.

A transport whose far end already holds a loaded net
(`Transport::skips_handshake`, §3.4) starts at `Syncing`: the first frame
sends `get_state`, and `net` and `params` are ignored.

`describe` is checked for `protocol_version == 2` and for the named net,
and so is the state of the loaded net, each time a whole one arrives, so
that a transport without a handshake (HTTP, a host attached over TCP)
refuses a runtime of another version too. A runtime that reports another
version, or none, closes the connection with a reason that says which it
speaks and which this viewer needs: `closed: the runtime speaks protocol
version 1, and this viewer needs version 2` on the status line. A reader
of version 2 does not read version 1 (protocol §10), and this viewer reads
version 2 only, since 2026-11-21 (slice 15).
`load` and `describe` errors close the connection with the error's message.
The status line and the inspector's overview show the phase, so a net that
takes a while to load is seen loading rather than missing. A transport
error at any point is `Closed`.

Requests carry decimal ids from a counter. Each one is remembered until its
response arrives, with what was asked (`GetState`, `Step`, `GetToken(id)`,
`Load`, ...), so the response is read with the right shape; an error
response is logged with its code and the request's kind. An error answering
`step` or `start` also drops the mode to idle; `reset` already did, and an
error answering `stop` leaves it idle.

### 3.3 The mirror

What the net process last said, kept equal to it by applying notifications:

- the name tables of this generation: `Vec<String>` per kind, index = id,
  and the reverse maps;
- per place: `type_name`, `serializable`, `nested`, `stepping` (the
  core's rule, read from its protocol name, one this version does not know
  dropped with a warning),
  `key_names`, the true `count`, under a projection its `matching` (§3.6),
  and the known tokens oldest first (a prefix, §4.3); its kind, and for a
  subnet place its subnet's `{nested_id, path, template?, count}`, each of
  its ports a place of its own numbered right after it and named by its
  pair (§3.12);
- per token: its place, `label`, `color?` (drawn, §3.7), its `keys` as the last entry
  that listed it gave them (§3.6), and the `nets` its last full listing
  gave, their counts kept since (§3.5); and which known token holds each
  inner net, by nested id;
- per transition: `enabled`, `in_flight`, `priority?`, `detail` rows; and
  the fireable set, with a counter moved by each `fireable` notification,
  because that notification leaves `marking_version` alone and the view's
  fireable cache would otherwise not notice it;
- the tokens a `launched` took, by transition, so that a `failed
  {restored: true}` can put them back at the front with their labels;
- `edges` as `EdgeInfo` (an input `kind` this version does not know draws
  as `Take`, the plain edge the protocol asks for; a `take_where`,
  `mutate_where` or `read_where` carries its `filter`, places by id, §3.6;
  a `drain` or `survey` is the core's `Drain` or `Survey`, §3.10; a
  `read`, `read_where` or `read_all` the core's `Read`, `ReadWhere` or
  `ReadAll`, §3.15; an input edge carries its `reaches`, the ports it
  names in its tokens' nets, §3.16);
- whether the net declares itself `open`, and whether it is closed, which
  it is without `open` (§3.17);
- `generation`, `marking_version`, `running`, `progress` (its
  `step_count` and `fired_counts` counted on from each `fired` and
  `distributed`, since no notification carries them), `runtime`, the loaded
  net's name, the last `heartbeat` (`runtime_version` comes from `describe`
  and is kept beside the mirror);
- the queue of `petritype::Event` values the view has not drained yet,
  which is what `NetReader` hands `mirror_events` in place of
  `net.drain_events()`; and, for the frame, what the subnets of its subnet
  places did (`SubnetActivity`, §3.12);
- the `get_token` cache, by id, emptied when a state of a new generation
  arrives: an id is never reused within a generation (protocol §2, §4), so
  nothing else invalidates it. An answer to a `get_token` asked in an
  earlier generation is dropped, and an id whose `get_token` failed is not
  asked again in the generation, since the selection would otherwise ask
  every frame;
- the `distinct` answers by key and the last `query` answer, of this
  generation and the net shown (§3.6).

### 3.4 HTTP and server-sent events through petritype-server

As built (slice 5, 2026-10-05), behind the cargo feature `http`:
`HttpTransport` reaches a net already loaded on a petritype-server worker
with a personal access token (`petri_pat_...`, scope `read` to watch,
`operate` to drive), and `RemoteNet::connect_http(server, net_id, token)`
makes one and connects. It speaks protocol §9 as the server serves it
(`petritype_server/execution/proxy.py`, `workers/routes.py`); ureq,
blocking, on `std` threads. Since 2026-11-24 it is in two parts, so that
another carrier can share the rules. `src/remote/relay.rs` decides: the
route of each request line, the response line of each answer, which
stream events become notifications, the hold rule, the filter gate, the
stream's cursor, gaps and waits between reconnects. It calls no clock,
starts no thread and waits on nothing, and is given the time as a value.
`src/remote/http.rs` is the carrier: ureq, the threads, the wait at the
filter gate, the naps between reconnects and the reading of bytes.

- **Requests.** Each request line becomes a route under `/api/nets/{net}`
  with `Authorization: Bearer <token>`, the routes of the server's version
  2 build (since 2026-11-24), where no name is a segment of a route:
  `get_state` is `GET /execution/state?token_limit=`, `get_log` `GET
  /execution/history?after=&limit=`, `get_token` `GET /tokens/{id}` (an
  id, not a name), `get_place_tokens` `GET
  /place-tokens?place=&offset=&limit=`, `step`, `start`, `stop` and `reset`
  `POST /execution/...`, `inject` `POST /inject` with `{place, token}`,
  `enable` and `disable` `POST /enable` or `POST /disable` with
  `{transition}`; since slice 12, `query` `POST /query` with `{filter?,
  token_limit?}`, `distinct` `POST /distinct` with `{key, places?}`, and
  `set_filter` `POST /filter` with `{filter?}`; since 2026-10-19, `press`
  `POST /press` with `{control, value?}` (§3.11). The server keeps `GET
  /distinct?key=&places=` for plain place names, and a `places` entry that
  is a `{place, port}` pair needs the `POST`, so the `POST` is used always.
  (Until 2026-11-24 a place and a transition were segments of the route,
  `/places/{place}/tokens` and `/transitions/{name}/enable`, and `distinct`
  was the `GET`.) An inner net's `path` and `nested_id` (§3.5) ride the
  reads as query parameters, after the method's own (`get_state`,
  `get_log`, `get_token`, `get_place_tokens`), and the bodies of `inject`,
  `query`, `distinct` and `set_filter` as fields. In a query a text, a
  number or a boolean is plain; in a body every value is its JSON value. A
  path is a list of steps (protocol §12.1, version 2): in a body it is that
  list, and in a query the JSON text of the list, percent-encoded, so that
  no name in it has to be spelt (since slice 15, 2026-11-21; until then the
  path was text and rode as it was). A port of a subnet place (§3.12) is
  named by its pair: `get_place_tokens` `GET
  /place-tokens?place=&port=&offset=&limit=`, and `inject` with `port` in
  its body beside `place` (since slice 17). A path
  that is not a list, or a nested id that is not a string, is
  `invalid_params` without a request. `step`, `start`, `stop`, `reset`,
  `enable`, `disable` and `press` act on the outer net only, and one that
  names a net, by a nested id or by a path, the empty one included, is
  answered `invalid_params` without a request, as a net process answers
  it, where the server would drop the address and drive the outer net.
  The client id (§3.6) rides last, as `client=`, on the reads the server
  projects (`get_state`, `get_place_tokens`, `get_token`, `query`) and on
  `POST /filter`. A query parameter or body field the params lack, or give
  as `null`, is left out; a query value is percent-encoded, and so is a
  segment of a route, as the server's `quote(text, safe='')` does, so a
  `#` or a `/` in a name is `%23` or `%2F`. Each request runs on a thread
  of its own (connect timeout 10 s; read timeout 70 s for `start` and
  `reset`, 30 s otherwise, each above the control plane's own bound, 60 s
  and 15 s, after which it answers `timeout`, so that the viewer reads that
  answer rather than give up first), so a slow `step` does not hold up a
  `get_token` sent after it, and `send` never blocks. A 2xx body is the
  `result`. A refusal is read by its body's `reason`, not its status: an
  error status whose body carries a string `reason` (a protocol error, at
  any status, `closed_net` with 409 and a code the control plane does not
  know with 500 among them, or one of the control plane's own refusals:
  `worker_unreachable`, `not_loaded`, `not_assigned`, `net_not_found`,
  `timeout`, `net_busy`) is an error with that code and the `detail` as
  its message; any other error status is `http_<status>` with the status
  line and up to 300 characters of the body, marked `by_status` in its
  response line (since 2026-11-26, for the busy time, below), a mark a
  pipe never writes; a request that got no answer
  (refused, timed out, TLS) is `unreachable`. A 401 is no response line
  (below). `describe`, `load`, `set_param` and anything else without
  a route answer `unsupported`, and a name a path needs and the params lack
  `invalid_params`, without a request.
- **No handshake.** The net is loaded on the server's page and the server
  has no `describe` or `load`. `HttpTransport::skips_handshake` is true, so
  `RemoteNet` starts at `Syncing` and the first frame sends `get_state`
  (§3.2), which the transport makes once the stream has reached the worker
  (below). `runtime()` comes from the state; `runtime_version()` stays
  `None`.
- **The stream.** One thread reads `GET /api/nets/{net}` for the net's
  `worker_id`, then the worker's stream, `GET
  /api/workers/{worker}/events?after=N&client=C` with `Accept:
  text/event-stream` and no read timeout, line by line. Each event's
  `data` is the worker's envelope `{seq, scope, net_id, kind, ts, data,
  marking_version, running}`. The net's own events (`scope: "net"` and its
  `net_id`) become notification lines `{method: kind, params: data}`,
  `nested` and `hidden` among them, except `subprocess_output`, whose
  `text` goes to `Transport::stderr` and so to `RemoteNet::log`, and
  `memory_stats` and `log`, which are dropped. Other nets' events and the
  worker's own are dropped. The thread keeps `stream_version`, the
  envelope `marking_version` of the net's latest event (a `nested`
  envelope carries the loaded net's, which an inner event does not move),
  and since slice 12, per nested id, the inner `marking_version` of that
  net's latest `nested` event, each moved under the same lock as the line
  it came with; an outer `reloaded` forgets the inner ones, every inner net
  being minted afresh (protocol §12.6). An event with `seq` 0 that is not
  a `stream_gap` is the control plane's own word to this connection (the
  `projection` announcement, §3.6): it is handed over if it is the net's,
  and moves neither the cursor nor the reconnect wait, since it says
  nothing of the worker.
- **Cursor rules**, petrivelte's (`openCursor` and `advanceCursor` in
  `frontend/src/lib/workerStream.ts`). The first connection asks
  `after=1000000000000`, so the worker replays nothing and sends one
  `stream_gap` marker, whose `current_seq` seeds the cursor and is not a
  gap. A later connection asks `after=<cursor>` and the worker replays what
  followed; a marker there says the replay is incomplete, which is a gap,
  and its `current_seq` becomes the cursor (0 after `restarted` without
  one). An ordinary event at or below the cursor means the worker
  restarted, a gap; otherwise the cursor moves up to its `seq`. Every
  reopen after the first successful connection is a gap too, since what was
  missed is unknown. A stream that ends is reopened after a second.
  `event: worker_unavailable` is the control plane saying it cannot reach
  the worker, before it closes the stream: the wait doubles, up to thirty
  seconds, until an event arrives again, and the reopen's gap names it
  (`worker unavailable: ConnectError`). Each gap reaches `RemoteNet` as a
  `stream_gap` notification (§4.2).
- **No state read ahead of the stream** (decided 2026-11-25, both
  carriers, in `relay`). A connection that skips the replay hears every
  event after the worker's marker and none before it, so a state read
  before the marker can miss what came between: on the server, on 25
  November 2026, a reset made in the first moments after going live, its
  `reloaded` lost, left the desktop viewer on the old generation for 90
  seconds (a Python net keeps its version across a reset, so nothing
  showed the gap). So every `get_state` sent before the stream's first
  marker, or its first event, waits in the relay's inbox (`Inbox::ahead`)
  and goes when it comes, the stream's side sending it; the start is the
  row's and the stream's round trips later, some tens of milliseconds.
  Nothing waits after that: a request a person makes once the viewer is
  live goes at once. A gap that a later connection skipping the replay
  opens with (a page shown again, a reconnect before any marker) is said
  when its marker comes, not when the server takes the connection, so that
  the state it asks for is read after the marker too. A reconnect that
  resumes from a cursor says its gap at once, as before: the worker replays
  what followed the cursor, and a replayed event the state already holds
  is stale by the version rule (§4.1). A read that waits is never left
  waiting: when the net's row or the stream is refused, or the row cannot
  be read, the stream's side makes the waiting reads itself and queues
  their answers before it ends the transport, so that a net the server
  does not hold still closes with `get_state failed: net_not_found: ...`
  and a lapsed session with `the session has ended`; when a connection
  fails, or ends before the worker said anything to it (a worker the server
  cannot reach among them), the reads go without the stream and its next
  marker is a gap (`the state was read before the stream opened`); and an
  ended transport sends none. (Until then the first `get_state` went at
  once, and the gap of a page shown again was said when the server took
  the connection.)
- **The hold rule.** A pipe writes a request's notifications before its
  response (protocol §3), and the mirror and the stepper (§5) depend on
  that order; over the relay the HTTP answer can overtake the stream. So
  `receive` holds the answer to a state-changing request (`step`, `start`,
  `stop`, `reset`, `inject`, `enable`, `disable`) when its
  `result.marking_version` is above two baselines: `stream_version`, and
  `answered_version`, the version of the latest answer handed over that
  carried one (reads included, `get_state` among them; a held answer counts
  when it is released). It hands the answer over, after the notification
  lines, once the stream reaches its version. Since the version and its
  line move under one lock, every notification that reaches the version is
  handed over first. The second baseline keeps an answer that changed
  nothing (a `stop`, an `enable`, a `step` that fired nothing) from waiting
  on a quiet stream that has not yet carried an event of the net: the
  `get_state` answer already said where the net is. **Decided 2026-10-05:**
  both baselines are the latest, not the highest, so that they follow a net
  whose versions start over, after a reload on the server's page or a
  worker restart; a highest never comes back down, and every hold after the
  restart would release at once until the stream passed the old mark. An
  answer is held for two seconds at most, so that a stream that has died
  cannot wedge the controls. Notifications that come after a released
  answer are applied when they come, the stepper having moved on; if they
  never come, the stream's reopen or the next notification's version is a
  gap, and the whole state is fetched again. Reads, errors and answers
  without a version are handed over at once. Versions are per net
  (protocol §12.3): since slice 12 an answer about an inner net, known by
  the `nested_id` its request named (or its answer gave, for a request by
  `path`), is weighed against that net's own baselines, the inner version
  of its latest `nested` event and of the latest answer about it, and
  moves neither of the loaded net's. So an `inject` into an inner net,
  answered at the inner net's version, waits for its `nested` `added`, and
  the change is seen as from outside any firing (§3.5) rather than claimed
  by the next outer `launched`. An inner net known by path alone, its
  answer not naming its nested id, cannot be matched to its events, and
  its answer is handed over at once.
- **The stale rule.** Over a relay a `get_state` answer can overtake the
  notifications it already reflects, so a state notification at or below
  the mirror's version applies nothing and is not a gap (§4.1). The stream
  can as well overtake the answer with an event the state does not
  reflect: since 2026-11-25 it is kept until the state is in, and applied
  then (§4.1).
- **The filter gate** (slice 12). On a pipe every request after
  `set_filter` is read through the new filter, and the viewer sends a
  whole `get_state` right after it (§3.6). Over HTTP each request runs on
  a thread of its own and could reach the server first, so every request
  waits on its thread, before it is made, until every `set_filter` sent
  before it has been answered, and a `set_filter` until the ones before
  it have. `send` still never blocks; a filter answered slowly delays the
  requests sent after it, never the ones before.
- **A dead transport.** A token the server refuses (401 on any route), a
  net row that cannot be read or has no `worker_id`, or an event stream
  answered with an error status (401, 403, 404, the control plane's 400
  `Worker is ..., not ready`) ends the transport: `receive` hands over the
  lines already queued, then fails with one line (`the server refused the
  token: 401 Unauthorized: ...`, `net <id> is not on a worker`, `the event
  stream was refused: 403 Forbidden: ...`) and keeps failing, and `send`
  fails the same way. `RemoteNet` closes as it does for a pipe. A request
  refused 401 gets no response line, so the connection ends in the sign-in's
  words whichever refusal comes back first (until 2026-11-24 a refused
  `get_state` could close it first with `get_state failed: http_401`). An
  ended transport closes its event stream at once and opens no other: the
  stream thread's connections come from a connector of its own
  (`Closing`, on `ureq`'s `unversioned` transport interface), whose reads
  wait for the server a twentieth of a second at a time and give up
  between those waits once the transport has ended or been dropped, since
  a blocking read cannot be ended from another thread and a quiet stream
  carries nothing for up to thirty seconds. A 403 on a route that changes
  the net (a `read` token driving it) is only that request's error.
- **A busy net** (since 2026-11-24). A Rust net answers nothing while a
  transition body runs inline, and the control plane then answers a
  relayed route with `timeout` (504: the worker took the request, and the
  net did not answer within the bound; a step, press, start or stop goes on,
  and its effect arrives on the stream) or `net_busy` (503: sixteen
  requests already wait behind the body, and this one was not sent). The
  relay reads them as any refusal, by their `reason`; what they mean is
  `RemoteNet`'s, the same over every transport. Neither is a failure of the
  net or the worker. The connection keeps the state it has, and its status
  (`RemoteNet::status`, which the status line, the inspector's
  `connection:` row and the test page's `viewer_status()` show) says `the
  net is busy` after the phase from that answer until the next answer of
  the net or its next event; a relay's `projection` or a `stream_gap` is
  not one, nor is the answer to a `set_filter`, which a relay keeps and
  answers itself. **Decided 2026-11-26:** an answer of the net, for the
  busy time, is a success or a refusal with a code of its own: a `reason`
  the body carried, the net's or the control plane's (`worker_unreachable`,
  `not_loaded` and the like), or the relay's `unreachable` for a request
  that got no answer. A refusal the relay could name only by its status, its
  body carrying no `reason` (`http_<status>`, marked `by_status`), is the
  word of the control plane or of something in front of it, given without
  asking the net, over both carriers: the busy time, every read owed and
  its five seconds stay as they were, and none begins. On the server, on
  25 November 2026, a step pressed while the test's own step ran was
  refused `409` (`A step is already in progress for this net`) with no
  `reason`; read as the net's answer, it ended the busy time, and the
  selected token's owed read went again 1.5 s after its refusal. (Until
  then every answer but `timeout`, `net_busy` and a `set_filter`'s ended
  the busy time.)
  **Decided 2026-11-25:** nor is a `heartbeat`, whatever it
  names, over every transport, the pipe included: it is the word of the
  worker or of the net that a body still runs, and is kept as the last
  heartbeat as before. (Until then a heartbeat ended the busy time: on the
  server a Python net's worker sent one 19 to 35 seconds into a body of
  40, which ended the words while the body ran on, and would have sent
  every owed read at once to a Rust net still busy.) A `get_state` refused so, of the loaded net or of an
  inner view, is not answered by closing: the net stays syncing, its
  mirror as it was and no notification applied to it. Every read a busy net
  refused (a state, a `get_token`, a peek, `distinct`, a recorded inner
  net's state) is owed, kept as it was (a `get_token` is not marked
  unfetchable, a record keeps what came for it), and asked again at the
  first frame five seconds after its refusal by the app's real clock
  (`Time<Real>`), never sooner while the net is still busy, whatever else
  asks for it meanwhile (`busy::Owed`). **Decided 2026-11-25**, on the
  server's word that each different read waits behind the body as a
  request of its own, and that at sixteen such the worker refuses every
  request to the net, the owner's step among them: while the net is busy
  the viewer begins no read of its own accord that it does not owe. After
  a gap in the stream the loaded net's state is asked at once, one read
  whose params never change, since the gap may have taken the event that
  said the body ended; each inner view's state and each recorded inner
  net's (§3.14) wait, and so does `distinct` for a net shown anew under the
  open filter bar. A read asked for a person goes at once: by hand, and the
  first ask of the selected token's value and of a peek into its net,
  which the inspector repeats every frame. When the busy time ends, every
  read owed or waiting is asked in that frame, whatever is left of its
  five seconds. The other reads the viewer makes of its own accord (a page
  of a place, a count under a projection, a probe, a token's nets, a
  recorded net's first state) come while it handles an event that moves
  the net, which has ended the busy time already. `src/remote/busy.rs` has the rule
  and its tests. (Until then a gap while the net was busy asked every inner
  view's and every recorded net's state at once, again at every gap, a
  refused peek was asked again every frame, a refused record was dropped,
  a selected token's value waited for the busy time to end, an answer to
  `set_filter` ended it, and an event of the net ended the words but not
  the wait.) A `step` answered either way lets the stepper go
  (`Outcome::StepBusy`, back to `Ready`, Repeat Step to idle) and is not
  sent again, and so is one refused by its status alone, as a failed step
  (`Outcome::StepError`); a `start` answered `timeout` leaves the mode at Activate, and
  one answered `net_busy` puts it back to idle so that it may be pressed
  again; a `stop` or a `press` is only logged and noted as before.
  `worker_unreachable` (502) is treated as before: it carries a `reason`
  and so ends the busy time, and a refused `get_state` closes the
  connection.
- **Not yet.** A transient worker outage is met only by the stream's
  reconnect: a `get_state` refused `worker_unreachable` meanwhile closes
  the connection, as any refused `get_state` but a busy net's does (§9,
  slice 2); riding out an outage is for a later slice. The worker is looked up once, so a net moved to
  another worker while connected is not followed. (`get_place_tokens`,
  listed here until slice 12, is relayed by the control plane since 6
  October 2026; an older one's plain 404 reaches `RemoteNet` as
  `http_404` and ends that place's paging, as a test still checks.)
- **In a browser.** As built 2026-11-24, behind the cargo feature
  `browser` and on `wasm32` only: `BrowserTransport`
  (`src/remote/browser.rs`) is a second carrier of the same rules, and
  `RemoteNet::connect_browser(api_origin, net_id)` makes one. Requests and
  the event stream are the browser's `fetch`, with `credentials: include`
  and no `Authorization` header: the sign-in is the page's session cookie,
  so a 401 anywhere ends the transport with `the session has ended: 401
  Unauthorized: ...` where the desktop says the token was refused. The
  stream's body is read as it arrives, not through `EventSource`, which
  hides a refusal's status; it resumes by `after=` and sends no
  `Last-Event-ID`. A request held at the filter gate waits in a queue
  (`relay::Queue`), the waits between reconnects and each request's
  timeout are browser timers, and the hold rule reads `performance.now()`.
  No response header is read, an answer's body has no 16 MiB limit, and
  the client id is `crypto.randomUUID()`. A `Transport` must be `Send` and
  `Sync` and JavaScript's handles are neither, so the transport holds
  plain data and a key, and its abort controllers, timers and page
  listener sit in a registry on the page's thread under that key. It has
  two rules the desktop's lacks:
  - *A hidden page holds no stream.* When the document becomes hidden the
    stream's fetch is aborted and nothing reopens it, and
    `Stream::paused` forgets the cursor. When the page is shown again the
    stream opens with the skip-replay cursor, as a first connection does,
    and it is a `stream_gap` (`the page was hidden`), said when the
    worker's marker comes (since 2026-11-25; until then when the server
    took the connection), so `RemoteNet` fetches the state again after
    the marker. A browser stops a hidden tab's
    frames while a stream would keep arriving, so without this the events
    of hours would land in one burst on return, and the account's limited
    event streams would be held while nobody looks. A page already hidden
    when the transport starts opens no stream until it is shown, its first
    state read waiting meanwhile, and that first connection is a gap too.
  - *Dropping it stops everything at once.* The stream's fetch and every
    request in the air are aborted, every timer is cleared and its wait
    ended, and the listener is removed, so nothing goes on or keeps memory
    and the server sees the stream close at once, which its count of
    streams per account needs. The desktop's stream thread closes its
    connection within a twentieth of a second of a drop, by `Closing`
    above.

  For one comparison, `BrowserTransport::streaming_while_hidden` switches
  the first rule off: the stream stays open while the page is hidden.
- **What is held unread** (since 2026-11-24, both carriers). The relay's
  inbox counts the stream's events it holds unread, and their bytes. Past
  twenty thousand events, or 16 MiB of them, it drops every event it holds
  and puts one `stream_gap` (`the viewer fell behind the stream and dropped
  N events unread`) where the first of them stood, so `RemoteNet` fetches
  the state afresh; answers are kept, in their places, each waiting for its
  request's notifications as before, and the stream's versions move with
  every event dropped, for the hold rule. An open page reads its inbox
  every frame it draws, some hundreds of events at the busiest a worker
  streams, so the bound is met only by a page that is shown and not drawn,
  or a hidden one under `streaming_while_hidden`: twenty thousand events
  take a frame of about a tenth of a second, where the burst of a hidden
  minute took seconds and 2.5 GB. The `subprocess_output` lines held are
  bounded at a thousand, the oldest dropped. The hidden-page rule stays the
  first defence.
- **A wake for each line** (since 2026-11-24). `Transport::set_wake`, a
  provided method that does nothing by default, hands a transport a
  `Wake`, a function that wakes the app's event loop; every transport here
  calls it for the first line to arrive after each `receive`, and when the
  far end goes, from whatever thread noticed: the inbox for both HTTP
  carriers, the reading threads of the pipe and TCP transports, and the
  scripted one's `push`. `RemoteNet::set_wake` passes one on, and
  `DrawOnChangePlugin` (below) hands every connection one made from the
  windowing library's event loop proxy, so that an app that draws only on
  change draws the frame that reads the line.
- **The bundle a page holds** (since 2026-11-24, stage two). The example
  `browser` is the bundle, and its exported functions are a contract with
  the hosting page, version 1, written for the page's author in
  `web/EMBEDDING.md`: `contract_version()`, `start(options)`, `stop()`,
  `shutdown()` (a promise resolved once the app has ended), `set_theme`,
  `set_read_only`, `status()` and `facts()`, a `petritype-status`
  `CustomEvent` on the canvas whenever the status text changes, and a
  closed set of status words (`no app`, `syncing`, `live`, `closed: ...`,
  `failed: ...`, with `, the net is busy` after the first two while the
  net is busy). The logic is the library's `page` module: `PageOptions`,
  read from the page's object with every key checked, so that an unknown
  one, a missing one or a mistyped one is refused by name; `PageFacts`;
  `watch`, `stop`, `set_theme` and `set_read_only`, which a frame applies
  to the app; and on `wasm32` the app itself (Bevy's default plugins, the
  window on the page's canvas at its parent's size, the page's keys left to
  it, the focus left where it is, Bevy's panic handler left out and its
  logger added once per page, `PetritypePlugin` and
  `DrawOnChangePlugin`), the check for WebGL2 on a scratch canvas never put
  on the page, the canvas found by its selector, and the status event,
  dispatched from a microtask. The example keeps what the functions must
  hold between calls, the one page-level state of the crate: whether an app
  runs, the orders for its next frame, its status and facts, the wake that
  brings that frame at once, whether the logger and the panic hook have
  been set, and the promises a shutdown resolves. Without WebGL2 `start`
  builds nothing and says `failed: this browser offers no WebGL2, which
  the viewer draws with`, the page's canvas untouched; a panic later says
  `failed: the viewer stopped on an error: ` and its message, through the
  hook the example installs once per page, and logs it with its stack. The
  canvas may leave the document and come back, the same element under
  another parent, as a single-page app keeps one canvas for the life of
  its document: while it has no parent, or one with `display: none`, the
  window's fit to its parent leaves it 1 by 1 pixels, and under a parent
  again it takes that parent's size; the app stays on the element it was
  built on, whatever a later start's selector finds (`web/EMBEDDING.md`,
  "When the canvas leaves the document", which `13-canvas-leaves.spec.js`
  checks in the three engines). The
  bundle no longer reads the page's address: the test page's own script,
  `start.js`, reads `api`, `net`, `theme`, `read_only` and `stream_hidden`
  and passes them as options, and follows the status by the event. The
  viewer's plugins read a source every frame, and
  `NetReader` and `NetEvents` panic with none, so the remote net cannot be
  taken away while the app runs. A stop therefore inserts in its place a
  `RemoteNet` over a transport closed from the start (`closed: the page
  stopped the viewer`), and a start a fresh `connect_browser`. Either drops
  the old connection at that moment, and puts the run mode, the stepper
  and the selection back as they start. In a page the bar offers no
  Window button and the activity settings window no Save record button,
  neither meaning anything there. `just build-browser` writes the bundle's
  paths without the build machine's folders (rustc's
  `--remap-path-prefix`, for that build alone), fails if the home folder's
  path is left, and writes `manifest.json` beside the two files. (Until
  2026-11-24 the example read `api` and `net` from the address itself and
  exported `start_viewer`, `stop_viewer`, `shutdown_app`, `launch_app`,
  `viewer_status`, `viewer_facts` and `app_alive`.)
- **Drawing only on change** (since 2026-11-24). `DrawOnChangePlugin`, off
  unless added and added by the bundle, sets Bevy's `WinitSettings` to a
  reactive mode that wakes for the window's events and the event loop's
  own wake-ups, not raw device events, and waits at most a safety tick of
  a second. Each frame, in `Last`, it asks for the next one
  (`RequestRedraw`) while anything moves or waits: a token's `Tween` or
  one waiting for its slot, a flash of any kind, a history disc's
  `Motion`, a run mode or a step in hand, a body on a thread of the app's,
  a request not yet answered or a read a busy net refused, owed at a time
  still to come, a line that moved what is shown, the history playing, a
  note on a status line, a bar
  button's key tooltip still to show, a change of theme or mode, the
  thumbnail's pulse while the panel is open; and for one frame after the
  last of them. Only slow glows left (the thumbnail's ember and flow, the
  dim of a stale picture, the history's newest bin, the save note), it
  waits a quarter of a second instead. `DrawOnChange` keeps what each frame
  asked for and why. Two clocks matter after a wait. The virtual clock's
  longest frame is raised to twice the safety tick, so that its elapsed
  time counts a wait whole and a double-click, which compares elapsed
  times, is told from two clicks a second apart; and the frame after one
  that asked for no frame or a slow one is given at most a sixtieth of a
  second of `Time`, its elapsed time kept, so that a token's move or a
  flash it starts begins at its start rather than part way or done. The
  activity's models and their recorders add the time taken off
  (`DrawOnChange::eased`), so that they fade and record by the whole time.
  Measured on the test page in the three engines: an idle `post-office`
  draws one frame a second where it drew sixty, its frames taking 5 to 7 ms
  of each second where they took 195, and a step made on the server is
  drawn about as soon after as before, 5 to 14 ms.
  `test_server`, grew from the fake control plane, whose request reader
  and envelope shapes it shares (`tests/control_plane/wire.rs`). It listens
  on two loopback origins. The page's sends the policy header with a nonce
  fresh on every answer and neither cross-origin isolation header. The
  API's signs in with an `HttpOnly` session cookie (`SameSite=Lax`, or
  `SameSite=None; Secure` by a flag) or a bearer token, sends the
  cross-origin headers to a configured page origin, refuses a change that
  carries the cookie from a foreign `Origin`, and counts its event streams,
  refusing the twenty-fifth. Behind the routes the runner's state machine
  runs in process, holding `post-office` or the traffic light, and each
  route is read back as the request line it came from
  (`stand_in/inverse.rs`). Where it differs from the server: it passes
  `set_filter` to the runner, which projects its one connection, so one
  viewer's filter is every viewer's, and its `projection` announcement
  lists the runner's filters to every client; and it serves one net on one
  worker and counts every stream against one account. It answers the
  version 2 routes the relay writes, waits for the runner as long as the
  control plane waits for a worker (15 s, 60 s for `start` and `reset`),
  and has a hook of its own for tests, outside `/api` and taken from the
  loopback address only: `POST /busy?answer=net_busy&count=N` (or
  `answer=timeout`) makes the next `N` routes it would pass to the runner,
  the filter route aside, answer as a busy net, `503 net_busy` and not
  sent, or `504 timeout` at once and sent to the runner a second later, its
  answer discarded. `GET /busy` says how many are left. Since 2026-11-26 a
  step while a step of the net is in progress, from the moment the
  stand-in takes it until its runner has answered it (a second and more
  for one the hook answered `timeout`), is refused first, as the control
  plane refuses it: `409` with `{"detail": "A step is already in progress
  for this net"}` and no `reason`, counted by no hook and sent to no runner
  (`10-busy.spec.js`). A second hook,
  since 2026-11-25: `POST /hold-streams?on=1` holds every event stream
  opened from then on after its headers and its announcement, before the
  worker's marker, until `on=0`, so that a test can change the net while a
  stream waits for its worker (`16-stream-first.spec.js`); and a third:
  `POST /slow-states?ms=N&count=K` answers the next `K` whole state reads
  of a viewer `N` ms after the runner answered them, so that what the net
  does meanwhile reaches the viewer's stream ahead of the answer
  (`17-overtaken-state.spec.js`). Since 2026-11-25,
  for a first run against petritype-server itself, `--outside-api ORIGIN`
  with `--net-id ID` serves the page's origin alone (`PageAlone`), its
  policy naming that origin where the stand-in's API origin stands, and
  starts neither the API nor the runner; the address it prints carries
  `outside=1`, on which the page offers no Sign in, Sign out or rounds.
  `tests/test_server.rs` drives it with `HttpTransport` and over plain
  sockets.

### 3.5 Nested nets: the ring and the badge, and inner nets four ways

As built 2026-10-09: phase 4 of nets as tokens
(`Cyberpunk2020-Simulation/dev-docs/NETS_AS_TOKENS.md`, R9; "minimum for
v1: descend into one level over `RemoteNet`"), on protocol §12 as
`petritype-runner` sends it (`../petritype-rs/DESIGN.md` §19.3.11,
transcript `05_nested_nets.json`). Rebuilt 2026-10-10 as several views over
one connection, shown four ways (in place, a side panel, a window, a peek),
with the outer firings that touch an inner net shown from inside: Oleg
descended into a bus's cabin and could not tell what was going on, outer
firings touched the cabin and showed only as counts changing, and leaving
the cabin meant losing it.

- **What the wire gives.** A place may be `nested`, and then carries
  `stepping`, its stepping rule (protocol §12.3, version 2; until
  2026-11-21 a `passive` switch). A token entry in a state, a page or a
  `get_token` answer may carry `nets: [{name, nested_id, path, template?,
  count}]`; absent means none. A `path` is a list of steps from the loaded
  net down (§12.1), `[{"place": "Depot", "token": "17", "net": "cabin"}]`,
  a subnet's step naming its place alone, `{"place": "Level 3"}`; the
  viewer keeps it as `PathStep`s, every name as given, and never builds or
  reads a path as text (until 2026-11-21 it was text joined with `/`, and a
  name holding `/`, or a place name starting with `#`, could not be
  spelt). A path that does not read is one the viewer does not know: a
  warning, and the line is read without it. An
  event inside an inner net arrives as `nested {path, nested_id, event,
  marking_version, running}`, whose `event` is read exactly as a line's
  notification is (an inner method this version does not know skips the
  whole line, quietly). It is not a state notification of the outer net:
  it moves no outer version and is never a gap (protocol §7.2, §12.3). The
  `produced` entries of a firing, `added` and `mutated` carry no `nets`
  (§12.2).
- **The ring and the badge** (the ring since 2026-11-23, slice 21).
  `NetView::inner_count(place, token)` is the number of tokens in all the
  nets a token holds, `None` for a token that holds none;
  `NetView::inner_nets` lists them as `InnerNet` (name, nested id, path,
  template, count), and `PlaceSummary` says `nested` and `stepping`.
  `TokenView::inner_count` carries the count, set when the entity is
  spawned and refreshed with the label (`StaleLabel`). A token with a
  count is drawn with a thin ring round it, in every view (the canvas, the
  side panel, the inner windows), so that it reads as one that opens: an
  annulus 2 world units wide in the palette's `nets_ring()`, the badge's
  colour (the place outline's, opaque), its outer edge half a unit past
  the token's, which is half way to the nearest other token of the place
  (`token_room`: neighbours sit one diameter and a unit apart), and the
  rest over the token's own rim, so that nothing drawn for a token at rest
  covers another. The count itself is shown on demand, for the token
  hovered on the canvas (`Hovered`), the one selected there, the one
  selected in the side panel and the one under the pointer in a pane
  (`PaneHover`, the side panel's or an inner window's): the badge, a disc
  at the token's top-right above its neighbours, in the palette's
  `badge()` with `badge_text()` for the number and a thin outline, `99+`
  past 99. Its radius is the token's and three world units more, its
  digits 13 units tall: the transit city fits a 1280 by 720 window at
  about 1.6 units a pixel, where the disc is 11 pixels across and its
  digits as tall as a transition's name. The tooltip says the count after
  the label, `3 tokens inside`, as a subnet place's does, and the
  inspector `inside: 3 tokens`. A click on anything drawn for a token
  selects it, the badge included: `pick` takes each token with whether its
  badge is drawn (`CountShown`, kept with the badge), a token's disc and
  ring are picked within a unit of its radius and its badge within its
  disc and outline, and where two tokens' drawings both hold the click the
  token whose centre is nearer wins; a double-click there is a
  double-click on the token. Until slice 21 every token that held nets
  wore its badge at rest: in a place of several such tokens each badge
  covered most of its neighbour, and a click counted only within a
  token's own radius, so a click on a badge picked nothing or the wrong
  token. A net in process answers from `Net::nested` and the inner nets'
  place counts; a change inside comes out of its log as `Event::Nested`,
  which marks the token stale. A remote token keeps the `nets` its last
  full listing gave, and a `nested` for an id a known token holds moves
  that token's count: `added` +1, `removed` −1, `fired` +produced
  −consumed, `launched` −consumed, `distributed` +produced, a `failed`
  that restored +consumed; `mutated`, `toggled`, `param_changed` and
  `fireable` nothing; an inner `reloaded` (the net replaced wholesale)
  reads the token again. A
  `nested` for an id no known token holds is ignored, as is any while a
  whole state is on its way, which will say it. The remote mirror tells the
  view which tokens' counts moved, since no event of the outer net says so.
- **Reading a token's nets.** A token a firing or an `added` puts into a
  nested place is read with `get_token`, the request the selection makes,
  and its `nets` are taken from the answer; until then it has no count,
  and no ring. The answer is later than every `nested` read before it, so
  it simply replaces the count. While a body holds a token (from
  `launched` to the landing) the mirror does not have it, and the token's
  inner events are not counted:
  the read on landing covers them. A token a restoring `failed` puts back is
  read again, since what the body did inside stands (core DESIGN §6.6). A
  `nested` that touches a token also drops its fetched value, so that a
  selected token shows its inner marking as it is. The count is a hint, as
  the protocol says (§12.3): not versioned, and over HTTP, where answers and
  events travel apart, it may be an event out until the next read.
- **Several views over one connection** (as built 2026-10-10, replacing
  the swap of the mirror that descending did on 2026-10-09). `RemoteNet`
  keeps the outer mirror and any number of *inner views* beside it, each
  the mirror of one inner net: `open_inner(place, token)` opens one on the
  first net of a token of the loaded net (`nets[0]`), reads it once with
  `get_state {nested_id}` and keeps it from the `nested` notifications of
  that net. Each view has its own mirror and bookkeeping (token values,
  pages in the air, `distinct` and `query` answers), so its own
  `marking_version` drives the version rule for it alone (§4.1) and a gap
  in it resyncs it alone; the outer version keeps driving the outer
  mirror, which stays live whatever is shown. A request remembers which net
  it was about (the outer net, or a view by `InnerViewId`, never reused),
  and its answer goes into that net's mirror or, for a view that has
  closed, nowhere. The views are held: a second `open_inner` on the same
  net holds the view already open (one per inner net), and
  `close_inner` releases a hold, the view closing with the last.
  `inner_views`, `inner_status` (`Opening`, `Live`, `Gone(reason)`),
  `inner_address`, `inner_breadcrumb`, `inner_fired`, `outer_touch` and
  `inner_net_view` (a `NetView` of the view's net, which every system that
  reads a net can read) describe them; `shown_inner` says which one the
  canvas shows.
- **Routing.** A `nested {path, nested_id, event}` moves the count of the
  outer token holding that net (§ above), and of a token of an open view's
  net holding it (a second level); it marks a peek of that net out of date;
  and if a view of that net is open, its event is unwrapped and applied to
  that view's mirror as a top-level notification would be, its `path`
  becoming the view's address (the breadcrumb follows the bus from `Depot`
  to `In Transit`). A `nested` for a net no view has open only moves
  counts, as before. Every read made of a view names it by `nested_id`,
  never `path`: `get_state`, `get_place_tokens` and `get_token`. A view's
  events are read by whatever draws it in the frame they were applied,
  without draining them, since the canvas and several panes may draw one
  net; the canvas still drains the events of the net it shows.
- **Lifetimes.** A view closes when its net is gone, whoever holds it: an
  answer `unknown_net` to a read of it, an outer `reloaded` (a reset or a
  load: every view, `inner net gone: reset`), a `removed` of the token
  holding it (`inner net gone: its token was removed`), or, since slice 9,
  its parent view's going (below). A token an
  outer firing takes is followed up at the landing: if the mirror does not
  see it back holding the net (a restoring `failed` puts it back; a token
  put into a nested place is known only once its `get_token` answers), the
  net is asked after with `get_state {nested_id, token_limit: 0}`, whose
  `unknown_net` closes the view and whose answer otherwise gives the net's
  path now. A closed view's status is `Gone(reason)` until its holders let
  go; the presentations showing it say so and fall back (below). Any other
  error answering a view's `get_state` closes it too (`could not read the
  inner net: ...`).
- **The four presentations.**
  1. *In place*, the canvas, as on 2026-10-09: `Enter`, the Descend button
     or a double-click (two clicks on the same token within `DOUBLE_CLICK`,
     400 ms) on a token that holds nets show its net on the canvas, and
     `Backspace` or Up go back, one level at a time since slice 9 (below).
     `descend` opens (or holds) the view and the
     canvas switches to it once its state is in, at once if another
     presentation already holds it; `phase()` says `Syncing` until then and
     the net above stays drawn. `ascend` releases it and rebuilds the view
     from the mirror above, which was kept live: nothing is fetched. The
     epoch counts on across a change of net, as before. The Descend button
     is always there for a remote net: dim when nothing it could act on is
     hovered or selected, lit in the theme's active colour when a token that
     holds nets is (the hover is kept in `Hovered` by the tooltip), so that a
     user learns the net allows it. Controls stay outer-level (§10).
  2. *The side panel* (`SidePanel`), a second viewport on the right of the
     canvas, left of the inspector, `SIDE_PANEL_WIDTH` (420) wide at first
     and as wide as the line at its left edge is dragged since slice 33
     (below), folded at first; `P` (free: `ArrowRight`, `Backspace`,
     `Enter`, `Escape`, `F`, `I`, `K`, `R`, `T` and `Space` were taken)
     and the Panel button unfold and fold it, and the canvas's fit leaves
     room for it. Unfolded, it
     opens a view on the token selected on the canvas when that token holds
     nets and follows the selection, releasing the view when the selection
     moves on or the panel folds; while the token stays selected it stays on
     its net, which the view follows as the token moves. With no such token
     selected its status line says `Select a token that holds nets to see
     inside it.`; a refusal says why (over HTTP), and a view gone says that.
     Its drawing sits on `Palette::panel()`, the page a quarter darker,
     under a status line on the bar's colour: the panel wore the bar's
     colour throughout at first, which in the dark theme is the idle
     transition's fill, and the first look on screen (2026-10-13) found
     every box that could not fire gone into it.
     Since slice 9 the token may be one of an inner net the canvas shows,
     and the panel shows the net of it the inspector chose. It has its
     own `Pane`: its own index and layout (the defaults, with the inner
     net's own groups framed, no ghosts) and its own fit; the view filter
     and the token filter apply to the canvas only. Firings inside animate
     there as on the canvas (the outputs of a firing in one piece wait for
     its inputs). A click in
     it (`PaneClick`) selects within the inner net, `SidePanel::selection`,
     and the inspector shows that selection, asking `get_token {nested_id}`
     for a token, until the next click on the canvas.
  3. *A window* per inner net (`InnerWindows`): the Window button, beside
     Descend and lit by the same rule, sends `OpenInnerWindow` for the
     selected token, which opens a view and a pane of its own; a second ask
     for the same net focuses the window already open. `RenderPlugin`
     spawns the `Window`, titled with the breadcrumb (`transit >
     Depot/#1/cabin`, kept as the token moves), a camera rendering the pane
     into it, and a status line on that camera. It is read-only: no bar, no
     clicks, keys pressed in it are not the canvas's, and it stays fitted
     (`F` refits). It closes when the user closes it (its `Window` entity is
     gone) and by itself when its net is gone, its view and pane with it.
     Every open window holds its view, and the canvas and the panel may show
     the same net at the same time.
  4. *A peek*: for a token that holds nets selected on the canvas, the
     inspector lists its first net's places with their counts and its
     fireable transitions, from one `get_state {nested_id, token_limit: 0}`
     (`RemoteNet::peek`), asked again only when a `nested` of that net has
     moved its version past the answer's, one request in the air per net at
     most. The hover tooltip of a token that holds nets gives the counts
     when a current peek knows them: `holds cabin: Door 3 | Doors Open 1`,
     places with tokens only.
- **Panes.** The panel's and each window's drawing is a `Pane`: a root
  entity with the view drawn, its own `ViewIndex`, layout and dirty
  places, whose drawing's entities are its children marked `InPane`. The
  canvas's systems leave `InPane` entities alone (its tokens are still
  exactly the marking of the net shown); the pane systems keep each pane's
  entities equal to its view's mirror with the canvas's own functions
  (`spawn_view`, `Apply`, `place_tokens`, `transition_state`). Each pane
  sits far from the canvas and from the others (`PANE_SPACING`), its
  drawing on `PANE_LAYER` (by propagation from the root, labels, rings and
  badges included) and its edges on `PANE_EDGE_LAYER`, which only the panes'
  cameras see; the panel's camera renders after the canvas's into its
  viewport, and the canvas's camera is the default UI camera.
- **Outer firings seen from inside.** The runner writes what an outer
  firing does inside the tokens it holds next to that firing: between its
  `launched` and its landing (protocol §12.4), or, as the Rust runner's
  example binary reports a step's firing in one piece, before its `fired`.
  An inner `added`, `removed`, `mutated` or `param_changed` that is not one
  of the inner net's own firings is that outer firing touching the inner
  net: put down to the firing under way, or claimed by the next `launched`
  or `fired` that comes before any answer (one that comes first was a
  change from outside any firing, an `inject`). Each view keeps the last
  touch (`OuterTouch`: the transition, the inner places touched, a stamp)
  and the outer firings that touched it since it opened. Wherever the view
  is shown, the status line names the firing for `OUTER_NOTE_DURATION`
  (three seconds, `outer: Alight Central`, `OuterNotes`), and the touched
  inner places carry an `OuterFlash` for `OUTER_FLASH_DURATION`, drawn as a
  ring in the theme's firing colour (`Palette::firing`, the colour of the
  transition a step chose). The fired count of an inner view reads `fired:
  3 inner | 5 outer`: its own firings, and the outer ones that touched it.
- **Over HTTP** (slice 12, 2026-10-14; until then refused with `descend
  needs a direct runner`). petritype-server relays an inner net's address
  since 12 October 2026, so every inner view works over `HttpTransport` as
  over a pipe: the reads that name a view by `nested_id` carry it as a
  query parameter, an `inject` into an inner net carries it in its body
  (§3.4), and the `nested` notifications come on the event stream like any
  other, to be routed above. What a relay does not give, the transport
  restores: the answer to an `inject` into an inner net, at that net's
  version, waits for that net's `nested` event (the hold rule, §3.4). A
  transport that cannot name an inner net
  (`Transport::addresses_inner_nets` false) still refuses every inner view,
  with `descend needs a connection that can name an inner net`: `descend`
  and `open_inner`, the side panel (which says so), a window (the canvas's
  notice says so) and a peek (nothing is asked); the rings and the counts
  work without, as they need no address.
- **Controls and status.** The status line begins with the breadcrumb
  while the canvas shows an inner net, `transit > Depot/#17/cabin`, then
  the notice if there is one (`inner net gone: reset`, `descend waits for
  the inner net`), then the outer note, and says `fired: 0 inner | 1 outer`
  and `Backspace: up` before `F: fit`. The notice (`RemoteNet::notice`)
  stays until the next descend or ascend. `descend_blocker(place, token)`
  says why a descend, a window or the panel would do nothing; the inspector
  shows it in place of `Enter: descend`. The panel's and the windows' status
  lines say where the view is, the outer note, `fired: N inner | M outer`
  and the inner version.
- **Deeper than one level** (slice 9, 2026-10-12). A view may be opened on
  a net a token of another view's net holds, at any depth:
  `open_inner_net(within, place, token, net)` names the view whose net
  holds the token (`None` for the loaded net). The views form a tree
  (`inner_parent`): a child holds its parent open, since the parent's
  mirror is where the child's token is followed, and closes with it when
  the parent's net is gone, or by itself when its own token goes in the
  parent's net (a `removed`; a token a firing of the parent's net took is
  probed at that firing's landing, as at the top). A `nested` names the
  innermost net and carries the full path whatever the depth (protocol
  §12.4), so it is routed to the view of that net wherever it is in the
  tree, and moves the count of the token holding it in whichever mirror
  knows that token. The canvas keeps a stack: `descend` opens a view on a
  token of the net it shows, one level further down, and holds every level
  it went through; `ascend` (`Backspace`, Up) goes one level back up, to a
  mirror kept live, fetching nothing. While a level it asked for is not in
  yet, it stays on the one above and refuses another descend (`descend
  waits for the inner net`). The breadcrumb lists every level, `transit >
  Depot/#17/cabin > Door/#3/luggage`: the loaded net's name, then each step
  of the path, a token's net as its place, `#` and the token's id, and the
  net's name, and a subnet as its place's name (`world > Level 3`). It is
  display text the viewer builds from the steps (`PathStep`'s `Display`)
  and nothing reads it back; until 2026-11-21 it was the text path cut
  after its first segment into place, token and net. A touch is put down to the firing of the net
  just above (the loaded net's, or the parent view's, each remembered from
  its `launched` to its landing). The panel, a window and the peek work on
  a token of whatever net the canvas shows, over a pipe or HTTP alike.
- **A token's other nets** (slice 9). `descend_net`, `descend_net_blocker`
  and `open_inner_net` take the net's number in the token's own order;
  `Enter`, a double-click, Descend and Window take the first. The inspector
  lists each net (name, count, template) with Descend, Window and Panel
  buttons of its own, and Panel (or either of the others) chooses that net
  for the side panel (`SidePanel::choose`, `chosen`), which shows it while
  the token stays selected, the first by default; the peek is of the net
  chosen. The tooltip names them, `holds cabin, luggage`, then one line
  each. An `OpenInnerWindow` still names a token of the loaded net and its
  first net, as built; the buttons ask for a token of the net the canvas
  shows, and its net by number, through the window registry.
- **Inner views of a net in process** (slice 9). `NetRes` has the same
  views, with the same `InnerViewId`s and the same panes, kept in a
  resource of the crate's own (`LocalViews`) and reached, with the remote
  connection's, through one pair of system parameters (`InnerNets`,
  `InnerNetsMut`) that every presentation asks. A view finds its net with
  `Net::nested`, level by level, by the inner net's `NetId`, which stays the
  same while its token moves and changes id: where the token was last seen
  is tried first, and the nested places of the net above are searched when
  it is not there. It keeps a mirror of that net, the remote mirror's own
  type read whole from it (`Mirror::from_local`: topology, marking, keys,
  the nets its tokens hold) whenever its state counter has moved, so that
  it is drawn exactly as a remote inner net is, and can still be drawn
  while a body holds its token and the net is out of reach. Its events come
  from the outer log: the canvas's drain routes every `Event::Nested` to
  the view of the net it names, unwrapped once per level, kept for the
  frame, as a remote view's are; the panes of a net in process apply them
  after the canvas's drain, since the net logs as it is driven. While the
  canvas shows an inner net, its drain hands out that net's events and its
  reader that net's mirror; the epoch is the inner net's `NetId` and
  topology counter. A view whose net is not found while nothing is in
  flight above it is gone (`inner net gone`), and a reset (a new `NetId`)
  takes every view (`inner net gone: reset`). A change inside that is not
  one of the inner net's own firings is a touch, as remotely. The peek
  reads the net on the spot, so it is always current. The Panel, Descend
  and Window buttons are there for a net in process that has a nested place.
  Local tokens have no keys of the remote kind beyond `Net::keys`, and no
  colour.
- **Stepping inside, in process** (slice 9, revised in slice 15 on
  2026-11-21). The local run modes step by the core's deep step,
  `Net::step_deep_staged`, as the core's drivers and the protocol runner do
  (§5), so each place that holds nets fires its nets by its own stepping
  rule, inner first unless the net's definition says otherwise, at every
  level, and the viewer has no order of its own; an inner firing is one
  piece, inline, and its events are lifted into the outer log, which the
  counts, the views and the panes follow. (From slice 9 until then they
  called `Net::step_inside` when the net's own selector picked nothing, or
  nothing was fireable out here: the old order, outer first, written again
  in the viewer.)
- **Panning and zooming a pane** (slice 9). The side panel and each inner
  window pan and zoom as the canvas does: the wheel (and over the panel the
  pinch) zooms about the pointer, a left or middle drag pans, each through
  the pane's own camera and its own `ViewCamera` (a `PaneView` on the
  camera), with the canvas's limits, `ZOOM_RANGE` times the pane's fitting
  scale either way; either turns the pane's fit off. Where the pointer is
  decides which takes a wheel or a drag (`PaneAim`): the panel's drawing in
  its viewport, an inner window when the pointer is in it, the canvas
  otherwise, and the canvas's camera leaves alone what is aimed at a pane.
  `F` fits the pane under the pointer, or the inner window that has the
  focus, and the canvas otherwise. A click in the panel that moved less than
  `CLICK_SLOP` is still a `PaneClick`.
- **The widths of the side panel and the inspector** (slice 33). Left to
  right the window holds the filter bar while it is open, the canvas, the
  side panel while it is unfolded and the inspector while it is open. A
  line stands at the left edge of the side panel and of the inspector
  while each is on screen: a node 8 px wide over the edge (`Divider`),
  above the panels (`GlobalZIndex` 8, under the history's frame, the
  speed control, the key sheet and the tooltip), with `Interaction` and
  `FocusPolicy::Block`. Over it, or held, the edge is lit in the theme's
  active colour, drawn rightwards from the edge since the side panel's
  drawing is rendered over the UI left of the inspector, and the pointer
  takes `SystemCursorIcon::ColResize` on the primary window. A press on a
  line and a drag moves it with the pointer, the views on both sides
  following in each frame: the line at the side panel sets the side
  panel's width, the canvas taking up the difference; the line at the
  inspector sets the inspector's, and the side panel takes up the
  difference while it is unfolded, so that its left edge stays, as the
  line between two views in an editor does, or the canvas while the panel
  is folded. A second press within `DOUBLE_CLICK` of a click on the same
  line, one that moved less than `CLICK_SLOP`, puts the line back where
  it stands by default. `PanelWidths` holds the widths set,
  `SIDE_PANEL_WIDTH` and `INSPECTOR_WIDTH` at first, for the session and
  through folds. Each panel is drawn at its width where the window has
  room for it beside `LEAST_CANVAS_WIDTH` of canvas, 120 px, the closed
  player and its margins, and narrower where it has not, the side panel
  first, never below `LEAST_SIDE_PANEL_WIDTH` (200) or
  `LEAST_INSPECTOR_WIDTH` (220, a net's three buttons in a row); the canvas
  has the rest, so a window resized moves the canvas's edge and the panels
  come back to their widths when it has room again. A line held still
  leaves a width the window squeezed as it was set. The widths as drawn
  are worked out in one place, `Edges` in `camera.rs`, read through the
  `CanvasEdges` system parameter by the canvas's fit, the side panel's
  frame and viewport, the inspector, the player, the thumbnail stack with
  the settings window, the key sheet and the history's frame; the legend
  stands from the canvas's left edge, which no line moves. The drag runs in
  `PreUpdate`, after Bevy UI's focus, so that every view placed in
  `Update` follows the line in the frame it moves. A press on a line
  reaches neither the canvas nor a pane: the canvas's camera sees UI under
  the pointer (`UiPointer::over_ui`, which a held line keeps wherever the
  pointer goes), and the panes see no pane under it (`PaneAim` says the
  canvas, and the side panel's click asks for the panel aimed at), though
  the line reaches 4 px into the panel's drawing. Inner windows are windows
  of their own, with no lines.
- **Not yet.** Keys of inner tokens by path. The projection of a net a
  pane shows (the token filter is the canvas's).


**The side panel goes down and comes back up** (2026-11-23, slice 34). The
net the panel is opened on, for the selection on the canvas, is its
**root**; from there it goes down one level at a time and back up, never
above the root, the canvas where it was. It is built as a view with a root
and a path below it (`Drill` in `inner_views.rs`), each level held once and
opened in the net of the level above (`InnersMut::open_within`, or from
the history while a descent opens nets from it, `open_from_history` with
that level's net and history, `opening_in`, `open_kept` under that level),
so that an inner window could be given the same later. A double-click on a
token that holds nets (a disc that stands for one, while the history is
on) or on a subnet place's box in the panel, and `Enter` with the keys for
the panel (the pointer over it, `PaneAim`) on its selection, ask to go
down (`SidePanel::request_down`); `Backspace` with the keys for the panel
and the **Up** in its status line (`ControlButton::PanelUp`, dim at the
root with a tooltip saying so) ask to go up (`request_up`); `drill_panel`
makes the move in the next frame. At the root, Up stays and the status
line says `the side panel is at the net it was opened on`; with nothing to
open, it says why, as the canvas does. The status line names the path,
the breadcrumb of the level shown. A new selection on the canvas that
changes what the panel follows lets go of every level and opens the new
root. A level whose net goes takes the panel up one level, saying why; the
root's takes it to nothing, as before. The panel's pane, its picture in the
thumbnail row (a level it went down from has none), its selection, the
inspector's rows for a pick in it, `F`, `O`, `[` and `]` follow the level
shown. With the history off, a panel showing a net from the history shows
it live where it lives now, as its new root.
### 3.7 Token colours

As built 2026-10-12 (slice 9). A token entry's `color` (`"#rrggbb"`,
protocol §5.3), a produced entry's fourth element and an `added`'s are kept
by the mirror (§3.3), and so is a `mutated`'s should a runtime send one (the
protocol's has none; the reading is lenient). `NetView::colour` reads it as
a colour when it is six hex digits after `#`, and as nothing otherwise, so an
unreadable colour is ignored. A net in process gave none until 2026-10-16
(slice 14, §3.11); since then `NetView::colour` reads its token's style,
`Net::style(place, token)`, whose `Rgb` becomes `Color::srgb_u8`, for a
place declared with one (`NetBuilder::style` or `styled`), and an inner
view of a net in process carries the same colours. The mirror puts a
`TokenColour` on the token's entity as it spawns it and again whenever it
reads its label (`StaleLabel`), and takes it off when the colour goes.
`RenderPlugin` fills such a token with its colour (one material per colour,
shared, never repainted by the theme) and draws behind it a ring a little
larger in the theme's token colour, so that a dark colour reads on the dark
theme and a pale one on the light; a token without one keeps the theme's
colour.

### 3.6 Keys and the token filter

As built 2026-10-09: phase 4 of token keys
(`Cyberpunk2020-Simulation/dev-docs/TOKEN_QUERYING_AND_FILTERING.md`, R4,
and the decisions of its §7), on protocol §13 as `petritype-runner` sends
it (`../petritype-rs/DESIGN.md` §8.3, transcript `06_keys_query_filter.json`).

- **What the wire carries.** `topology.places[].key_names`; `keys` on a
  token entry (a state, a page, a `get_token` answer, a query match), on
  `added` and `mutated` (as they stand after the change) and as the fifth
  element of a `produced` entry, whose fourth is then `null` when the token
  has no colour; `take_where`, `mutate_where` and, since 2026-11-23,
  `read_where` edges with their `filter` (`{clauses, places?, prefix?}`,
  places by name); and `hidden {kind,
  place}`, which a connection under a projection receives in place of an
  `added`, `removed` or `mutated` about a token its filter hides. The
  reading is lenient as everywhere (§10): a key value that is not a string,
  an integer or a boolean is dropped with its key, `keys` that is not an
  object is none, a filter clause with neither `values` nor `param` accepts
  nothing, and a filter's place that the net does not have is dropped with
  a warning. `hidden` is a state notification: it moves the version by one
  and adjusts the place's count for `added` and `removed`, and nothing else,
  since the token is not described; no event reaches the view. `query`,
  `distinct` and `set_filter` are requests, their answers read as
  `{marking_version, count, matches: [{place, token, json?}]}`,
  `{marking_version, key, values}` and `{marking_version}`.
- **Where keys live.** A net in process derives them when asked
  (`Net::keys`). The remote mirror keeps each known token's keys from the
  last entry that listed it, as the core's `Keys`: in the order the place
  declares its key names, then any other the entry carried, by name.
  `Keys` holds `&'static str` names, and the wire's are strings, so each
  distinct name is interned, leaked once and kept for the life of the
  process; a net declares a handful and every token repeats them, so the
  set is as small as the nets watched. `NetView::keys(place, token)`
  answers from either source, and `PlaceSummary::key_names` lists a
  place's.
- **`TokenFilter`, beside `ViewFilter`.** `ViewFilter` (§10, §3.13) says
  which places and transitions are laid out, by group; `TokenFilter` says
  which tokens of the shown places are drawn, by their keys. It holds a core
  `Filter` (clauses by key and values; `places` and `prefix` unused by the
  bar, honoured for code that sets them), `tabs`, the key whose values are
  tabs, and `tab`, the chosen value (`None` is "all"). The effective filter
  is the clauses and, in tabs mode with a tab chosen, `tabs in {tab}`. A
  token is drawn iff its place is shown and it matches: `NetView::matches`
  asks `Filter::matches` of the token's keys, after the filter's `places`
  and `prefix`, so a token of a place without keys matches only a filter
  without clauses, and a `{key, param}` clause matches nothing, from either
  source: the viewer has no parameter values over the wire, and the same
  rule on both sources keeps a local and a remote view of one net alike.
- **Hidden is not absent.** A token the filter hides keeps its entity,
  marked `FilteredOut`: not drawn (nor its ring or badge), not picked by
  a click or the tooltip, and given no slot, so the drawn tokens pack from
  the centre and the hidden ones wait at it, as a token past the place's
  capacity does. The entities stay the mirror's tokens (the tests' invariant holds),
  and changing the filter rebuilds nothing. `HiddenTokens` counts the
  hidden tokens of every shown place. A place's count reads `matching /
  count` (`1 / 2 tokens`) while a filter is active and `2 tokens`
  otherwise; its tooltip adds `n hidden by the token filter`; the status
  line notes `filter: class in {Bird, Mammal}`; and a banner, a button
  before the status line in the theme's `banner()` colour, there only while
  a filter is active, reads `5 tokens hidden by filter | clear` and one
  click clears the clauses, tabs mode and the tab. Why: a filter that hid
  tokens silently would make a busy place look empty, and the spec's
  decision (§7) is that a hidden token must never be taken for an absent
  one. The inspector's place panel lists only the matching tokens and says
  `(n hidden)`; a selected token the filter hides is refused, cleared by
  `refuse_filtered_selection` whenever it is set by hand or becomes hidden
  while selected (a token that is gone stays selected, as before), so the
  inspector and the remote `get_token` never touch one.
- **When tokens are judged.** Every token is judged when the filter
  changes or the view is rebuilt; otherwise only the tokens that arrived
  in the frame and the ones a mutation touched (`StaleLabel`, which a
  `mutated` and a page that changed a token's keys set), so a frame costs
  what changed. A place whose marks changed is laid out again; a token
  shown again snaps into its slot, and after a change of the filter the
  tokens at rest snap too rather than slide. `HiddenTokens` is recounted
  from the marked entities when a mark comes or goes, a token leaves, the
  view changes or the filter does.
- **Tabs.** The filter bar (`K`, or the Filter button) is a column on the
  left, `FILTER_BAR_WIDTH` wide, which the camera's fit keeps clear while it
  is open. It lists the key names of the shown places, in order of first
  appearance, and under each its values as toggles: a value on is in the
  key's clause, and a key with no value on has no clause, so "all birds" is
  one click and "birds and mammals" two. Each key has a `tabs` switch:
  turned on, the key's clause goes and its toggles give way to `all` and
  one tab per value, one of them chosen; one key at a time. The values are
  `NetView::distinct(key)`. The bar is rebuilt when what it lists changes
  (the net, the shown part, a new value, a key in or out of tabs mode), and
  its buttons are lit from the filter every frame.
- **What `distinct` costs.** A net in process answers from its index
  (`Net::distinct_values`). The remote mirror knows the keys of the tokens
  it knows, which is every token unless a place holds more than its state
  listed (the capped prefix, §4.3); `NetView::distinct` gives the values of
  those in order of first appearance. When the mirror does not know every
  token (`RemoteNet::knows_every_token`), the bar asks `distinct` once per
  key as it opens, and again when the net shown changes while it is open,
  never twice for a key at one marking version; the answer is cached for
  the generation and the net shown, and `NetView::distinct` gives its
  values, then any value of a known token the answer lacks. The matching
  count of such a place is a lower bound (`1+ / 300 tokens`), and the
  banner's count likewise (`5+ tokens`): nothing is known of the keys of
  the unlisted tokens, which are not drawn either.
- **`query`.** `RemoteNet::query(filter, token_limit)` sends the filter in
  the protocol's shape (places by name) and keeps the answer, in the ids of
  the net shown, as `RemoteNet::query_answer`. The viewer does not use it
  itself; it is there for an app that wants the matching tokens' data. Both
  requests name the inner net shown by its nested id (§3.5). Over HTTP
  they are the server's `POST /query` and `POST /distinct` (§3.4) since
  slice 12, `distinct` the `GET` until 2026-11-24; until slice 12 the transport answered `unsupported` and the
  mirror's own values stood in. `distinct` is not projected; `query`
  without a filter is answered through the connection's.
- **The projection** (built 2026-10-12, slice 9; deferred on 2026-10-09,
  §10). `TokenFilter::projected`, off by default, has the connection
  project the net the canvas shows through the effective filter
  (`RemoteNet::project`, called every frame by a mirror system, sending only
  when what is wanted changes). On, or on a change of the filter, the viewer
  sends `set_filter {filter}`, places by name and an inner net by its
  nested id, then a whole `get_state`, whose answer lists only the matching
  tokens with each place's true `count` and its `matching`: the mirror is
  replaced and the view rebuilt, so a hidden token has no entity at all.
  Off, or with nothing left to project through (the filter cleared, which
  leaves the switch as it is), it sends `set_filter` without `filter`, then
  a whole `get_state`, which brings the hidden tokens back. When the canvas
  changes net, the old net's projection ends and the new one's begins; a
  load or a reset ends it in the process (protocol §13.4), and the next
  frame sets it again. A projection follows the view it was set on and is
  cleared when that view goes (slice 12): when the canvas ascends from a
  projected inner net and the net's view closes, the far end is told to
  drop the filter by the nested id the projection keeps (`set_filter
  {nested_id}`, nothing read back, since nothing follows that net any
  more), over a pipe and over HTTP alike, so that a later view of the same
  net, unprojected, reads it whole. A view held by another presentation
  stays open, and its net is cleared and read back as above; a view whose
  net is gone needs no clear, its filter having gone with it. A net in process has no connection, and a transport
  that says `Transport::sets_filters` false refuses it; every transport of
  this crate takes it. The filter stays the canvas's: a pane draws its net
  whole.
- **Over HTTP** (slice 12, 2026-10-14; until then refused). petritype-server
  never passes `set_filter` to the net process, whose one connection the
  worker's mirror, the notebook SDK and every viewer share; it keeps a
  filter per client and projects that client's reads and stream itself,
  as the protocol asks of a relay (§13.4; the server's
  `RUNTIMES_AND_PROTOCOL.md`, "Nested nets, keys and the projection through
  the relay"). The client is an opaque id: `HttpTransport` mints one at
  construction, a UUID, and sends it as `client=` on the event stream, on
  the reads the server projects (`get_state`, `get_place_tokens`,
  `get_token`, `query`) and on `POST /filter`, which `set_filter` becomes,
  `{filter?, path?, nested_id?}` in its body (§3.4). It sends it on every
  such read whether or not a filter is set, which the server answers as
  it would without (one id per connection, so two viewers of one net, or
  one viewer's two connections, are projected apart). The viewer's traffic
  is the pipe's: `set_filter`, then the whole `get_state`, which the
  filter gate (§3.4) keeps from reaching the server first. The projected
  reads answer as a process under a connection filter does, each place's
  `count` true and `matching` exact (the server pages the rest of a large
  place to count it), and the stream brings `hidden` in place of what the
  filter hides, so the counting rules below hold unchanged. What the
  server refuses: a filter with a `{key, param}` clause, `422
  invalid_params` (`a client's filter is applied by the relay, which
  projects by values only; ...`), since only the net process knows a
  parameter's value; a place the net does not have, `404 unknown_place`;
  past 256 filters a user, `429 too_many_filters`. The server may also
  lose a filter: it keeps them in memory, so a restart drops them, and it
  drops one an hour after its last use, a stream open with the client
  counting as a use. A stream opened with the client id therefore begins
  with exactly one `projection` line per net of the user on that worker,
  `{net_id, filters}`, listing every filter the server holds for the
  client on that net (`{filter}` for the net itself, first, and `{nested_id,
  filter}` for an inner net; `[]` when it holds none), seq 0, which the
  transport hands over as a notification of the net. `RemoteNet` reads the
  line for its net against the projection it holds. A filter at an address
  it does not project, which a restart or a lapse left there, or a clear
  that never arrived, is cleared at once, `set_filter {nested_id}` or
  `set_filter {}`, whether or not it projects anything (`projection
  cleared: the relay still held one on ...` in the log); a net it follows
  at that address is read again whole after it, the stream's reopen having
  read it before the line came and so perhaps through that filter. Then
  the same filter at the address it projects means the projection stands;
  none there, or another, means the server lost it, and it is set again at
  once and the state read again through it (`projection set again: the
  relay no longer held it`), superseding the read the stream's reopen
  asked for. The clears go first, so that the reads after them, which the
  filter gate holds, see the right filters.
- **A refused projection** (slice 12). A `set_filter` the far end refuses
  (over HTTP, a `{key, param}` clause; on either, a filter the far end
  cannot read, or an inner net gone meanwhile) ends the projection on the
  viewer's side: the net is not projected, so its counts are the view
  filter's again and the whole state read after it, which comes back
  unfiltered, is installed as such; the status line's notice and the log
  say `projection refused:` and the far end's message. The projection stays asked for, so that the same
  filter is not sent again every frame; a change of it is sent, and stands
  or falls on its own. Only the refusal of the latest `set_filter` for that
  net counts, so a refusal overtaken by a change does not undo it.
- **Counts under the projection.** The mirror keeps them true. A `hidden
  {kind, place}` moves the version by one and the place's `count` by its
  kind, `added` up, `removed` down, `mutated` neither, as before; `matching`
  is moved by the tokens the mirror itself learns or loses, all of which
  match. An `added` or a `removed` that no firing in flight explains (its
  token is not among the tokens a `launched` took) is a token crossing the
  filter, the process saying `added` for one that came to match and
  `removed` for one that stopped, although it did not move: its place's
  count is now one off. A firing whose lists are shorter than its edges
  (fewer `consumed` than its consuming input edges take, any count for a
  `take_all` or a `drain`, §3.10, fewer `produced` than its output edges,
  or a restoring `failed` short likewise) took or placed hidden tokens the
  lists leave out.
  Either leaves the counts in doubt, and the viewer reads them again with
  `get_state {token_limit: 0}` (of the inner net by its nested id): one
  read in the air per net, another after it if doubt came meanwhile, none
  while a whole state is on its way. The answer reflects every line read
  before it and none after (protocol §3), so on a pipe it is at the
  mirror's version, and each place's `count` and `matching` are taken from
  it. Over HTTP an answer can overtake the stream (slice 12): one ahead of
  the mirror is kept until the mirror reaches its version, taken then,
  and covers every doubt up to that version meanwhile, so a busy net is
  not asked again and again while the stream catches up; one behind the
  mirror is asked again, as before. `NetView::projected_matching`
  gives the matching count, `HiddenTokens` counts a projected place's
  hidden tokens as its count less its matching (there are no entities to
  count), recounted whenever the version or the connection's revision moves,
  and a place's label reads `matching / count`, exact rather than `1+`.
- **What it shows.** The filter bar has a Project button beside clear,
  always there: lit in the theme's active colour while projecting, dim when
  it would do nothing, with a tooltip saying why (`projecting needs a remote
  net: a net in process has no connection`, `projecting needs a connection
  that takes set_filter`, `set a token filter to project the net through
  it`); a dim one does nothing. The banner reads `5 tokens
  hidden by filter, projected | clear`, the status line `filter: class in
  {Mammal}, projected`, and the inspector's place panel `count: 1 of 2
  match, projected` and `Tokens (1 hidden)`.

### 3.8 Moves along the arrows

For either source and every drawing, every token move follows the arrow
the canvas draws for its edge, so that the two cannot disagree.

- **One geometry** (`src/route.rs`). `route::arrow` takes the two nodes'
  positions, their outlines (a place's or a ghost's circle, a
  transition's box), whether the layout set the edge aside, and its `Fan`,
  and returns the points the arrow runs through, from its start on one
  outline to its tip on the other: two for a lone forward edge;
  `CURVE_SEGMENTS` (20) samples of a quadratic and then the tip for a
  back-edge, through the bow's control point (`Layout::bow`, `bow_side`),
  and for each of several edges joining two nodes in one direction,
  through the control point `Layout::fan` gives it (the middle one of an
  odd count is the straight chord). The last segment is the arrowhead's,
  along the curve's tangent at the tip. The renderer draws every edge, the canvas's and the
  panes', through those points, computed from the nodes' own translations
  (`render::drawn_arrow`), which are their layout positions; the mirror
  asks for the same edge from the layout (`route::edge_arrow`, by its
  place, transition, side and place among the edges between them: through
  the place's ghost beside the transition when it has one, curved when the
  layout set the edge aside or fans it, exactly as `spawn_view` decides
  it). The inputs are the same numbers, so the points are; a test checks
  every edge of a drawn net to the bit.
- **Several edges between two nodes** (two take edges on one place). Each
  has its `Fan`, its place in declaration order among
  `Layout::edges_between` (over a connection, the order of `edges[]`). A
  firing names its tokens in the order of its consuming edges (protocol
  §5.1), so the `k`th token from a place went by the `k`th consuming edge
  (`ViewIndex::edges_travelled`, live and in the history). Ghosts and ports'
  circles fan as any node; several back-edges share their one bow, the
  layout giving no fan of one. A closed group's arrow is `Fan::LONE` and
  takes all its edges' kinds, so a keyed and a plain take draw it plainly.
- **The route.** A consumed token goes from where it is (its slot, or the
  ghost it leaves from) to the arrow's start on its place's outline, along
  the arrow to its tip on the transition's box, and on to the
  transition's centre, where it is absorbed (`route::route_in`). A
  produced token goes the other way: from the transition's centre to the
  arrow's start on the box, along it, to its tip on the place's outline,
  and into its slot (`route::route_out`). The slot is known only to the
  layout pass, so the mirror leaves the route on the new entity
  (`Inbound`) and `place_tokens` adds the slot. Through a ghost the token
  goes to the ghost's centre and snaps into its slot from there. A
  restoring failure's tokens go back along their input arrows, turned
  round. An edge the layout has no arrow for is crossed straight.
- **`Tween` is a path**: `from`, up to 30 corners, `to`
  (`Tween::MAX_POINTS`, 32 in all, held inline so that it stays `Copy`; a
  longer path keeps evenly chosen points). `Tween::new(from, to, duration)`
  is the two-point case; `Tween::along(points, duration)` makes a path. **Even pacing**: the entity is at the point
  `progress x length` along the path, so equal times cover equal lengths
  whatever the segments, and the smoothstep ease is over the whole move,
  not each segment. **Fixed time**: the duration is still
  `Pace::tween_for(mode)` whatever the path's length, so a long curve is
  covered faster than a short arrow.
- **Retargeting.** A token on its route whose slot moves (another token left
  the place) keeps its route and its time, and only the route's end moves;
  a straight move is made again from where the token is. A token
  consumed mid-route goes from where it is to its new arrow's start.
- **Panes.** The panes' tokens are moved by the same `Apply` and
  `place_tokens`, with the pane's own layout, in the pane's coordinates
  (their entities are children of the pane's root), and the pane renderer
  draws from its nodes' local translations shifted by the pane's origin,
  as a token's own position is. A test checks the side panel's tokens on
  the arrows of its own drawing, not the canvas's.
- **Defaults**: 700 ms a move under Repeat Step and while idle, 200 ms
  under Activate (`Pace::DEFAULT_STEP_TWEEN`, `DEFAULT_ACTIVATE_TWEEN`).

### 3.9 The speed control and the key tooltips

As built (slice 10, 2026-10-13).

- **Speed** is a button of the bar after Reset, next to the controls whose
  pace it sets, and there in a read-only view too, since tokens still
  travel. It opens and closes a panel dropped down under it
  (`SpeedPanel::open`; an absolutely placed child of the button, above the
  rest of the UI but the key sheet and the tooltip): `ms per move`, a `slower` button, a
  slider, a `faster` button and the time, `700 ms` by default. The slider is a track with a
  thumb, hand-rolled on `Interaction` and `RelativeCursorPosition` like
  the rest of the bar: a press on the track sets the time from the
  pointer, and the track stays pressed through a drag, wherever the
  pointer goes, until the button is released. No experimental widgets.
  The panel holds the pointer as the bar does: no pan, zoom or click of
  the canvas under it. It stays open until Speed is pressed again; Escape
  keeps its meaning, clearing the selection (or closing the key sheet
  while that is open, below), except while the time is typed in (below).
- **The time** is a step's move, from 5000 ms at the left end of the
  track to 100 at the right, so that further right is faster. The track is
  logarithmic (revised 2026-10-13, §10): equal distances are equal ratios,
  so halving the time is the same slide wherever the thumb is, and the
  middle is √(100 × 5000) ≈ 707 ms (`speed::slider_share`,
  `slider_value`). The slider snaps to 10 ms; `slower` and `faster` step
  100 ms from whatever the time is, clamped (`Pace::MIN_STEP_TWEEN`,
  `MAX_STEP_TWEEN`, `STEP_TWEEN_NUDGE`).
  `Pace::set_step_tween` sets it and Activate's move with it at the
  defaults' ratio, 2 : 7. `Pace` is the one source: the thumb and the
  number are read back from it every frame, so a change an app makes
  shows in the control. A change applies to the moves started afterwards;
  each `Tween` keeps the duration it was made with.
- **Typing the time** (2026-10-13). The time is a box to type in
  (`ControlButton::Millis`), hand-rolled on `Interaction` and Bevy's
  `KeyboardInput` messages, read by their `logical_key`. A press on it
  goes through `BarActions::press`, like any button's, and starts an edit
  (`speed::SpeedDraft`): the box shows the digits with a caret, `700|`,
  its border in the theme's active colour. A digit typed is added (six at
  most), `Backspace` takes the last one off, `Enter` sets the time through
  `Pace::set_step_tween` (so clamped to 100–5000, and Activate's with it;
  an empty draft leaves it alone), and `Escape` drops the edit. A press of
  a mouse button anywhere but on the box sets the time as `Enter` does,
  before the press does whatever it does there: a press on `faster` sets
  the typed time and then goes 100 ms faster from it. Anything else typed
  is ignored. The panel closed under an edit, which only an app can do (a
  press on Speed is a press elsewhere), drops it. Not being edited, the
  box shows what `Pace` holds, `700 ms`, its border in the idle colour.
- **The keys are off while typing.** While the box is edited the bar's
  keyboard does nothing: `Backspace` does not go up, `Enter` does not
  descend, `Escape` does not clear the selection, `-` and `+` do not nudge
  and no letter acts, and `F` frames neither the canvas nor a pane. The
  keyboard runs before the box reads what was typed, so that the `Enter`
  or `Escape` that ends an edit is not the bar's too; the bar's buttons
  and the slider run after the box, so that a press elsewhere sets the
  typed time first.
- **Keys.** `-` (`Minus`, `NumpadSubtract`) and `+` (`Equal`, `NumpadAdd`)
  do what the buttons do, with the panel open or not (except while the
  time is typed in): `-` is slower, 100 ms more per move, `+` faster, 100 ms
  less.
- **Keys bound once.** `controls::KEYS` binds each key to the button it
  stands for, with the name the button's tooltip shows. The keyboard reads
  it (Fit's `F` is read by the canvas's and the panes' cameras, through the
  same table) and presses the button through `BarActions::press`, the
  function a click goes through, so a key does exactly what its button
  does and a tooltip cannot name a key that is not bound. A test presses
  every key and its button and compares what changed. Each entry is a
  `KeyBinding` that holds the key sheet's words for it and its heading
  there, beside the binding.
- **The key sheet** (slice 23, 2026-11-23, Oleg). A button named `?`
  (`ControlButton::KeySheet`) stands at the bar's right end, after the
  status line. The bar's buttons and status line never wrap (§10) and the
  bar clips what does not fit, so a button in the row would be the first
  thing cut on a narrow window: `?` is out of the row instead, the bar's
  last child, positioned at its right end inside a node in the bar's
  colour that the rest runs under, so that however crowded the bar is `?`
  stays whole. A press opens the sheet (`KeySheet::open`), and a second
  press, `?` typed or `Escape` closes it; the button is lit while it is
  open. `?` is read from Bevy's `KeyboardInput` by its `logical_key`, the
  character typed, so it works on any layout, and the bar's keyboard
  reads it, so that it is off with the rest while the speed box or a
  legend row's box is typed in or an inner window has the focus; the
  messages are read every frame, so that a `?` typed into a box is never
  read later. `Escape` closes the sheet first and clears the selection
  only when the sheet is closed: one press, one thing. The sheet hangs
  under the bar at the window's right edge, over the inspector, or left
  of the side panel while that is unfolded, since the side panel's
  drawing is rendered by a camera of its own after the UI; it is above
  every other panel (`GlobalZIndex` 10) and under the tooltip alone, which
  moved to 11 so that the `?` button's own tooltip shows over it. It takes
  the pointer, so no click falls through it, and the wheel over it scrolls
  its rows. **Its rows** are every key of `KEYS` with the words beside
  its binding, under seven headings (running the net, the view, inner
  nets, history, groups, a net's own controls, the pointer), and what
  the table does not hold, each beside its reader: `Escape` beside the
  bar's keyboard (`ESCAPE_ROW`), the legend's digits beside the legend's
  (`DIGITS_ROW`), `?` and what the pointer does (click, double-click,
  drag, the wheel and a pinch, over a pane, a click on the thumbnail, a
  hover) in `key_sheet.rs`. A key at most 12 characters and its words at
  most 36 at 12 px, each line as wide as its characters at the bundled
  font's advance, so that the sheet's size is known before the text is
  measured: two columns of 355 px, 746 px wide with the padding, side by
  side where the window has room, 800 px included, and wrapped one under
  the other where it has not, at most as high as the room under the bar
  less a margin and scrolled past that. A test fails if a key is bound in
  `KEYS` and not on the sheet with its words, or named on the sheet and
  read nowhere: each row that is not the table's is pressed and must do
  what the sheet says.
- **Key tooltips.** With the pointer resting on a button that has a key
  for 400 ms (`KEY_TIP_DELAY`), the tooltip box names the key on its
  first line: Step `Right`, Repeat Step `Space`, Reset `R`, Light/Dark
  `T`, Fit `F`, Inspector `I`, Filter `K`, Descend `Enter`, Panel `P`, Up
  `Backspace`, and in the panel `slower` and `faster`, each with what it
  does (`-`, `100 ms more per move`); Speed names both, `- / +`. A dim Reset says
  why under its key. The time, which has no key, says after the same rest
  how to type in it: `type ms per move: Enter sets it, Escape cancels`.
  Moving off the button hides the tooltip at once.
  Activate and Window have no key and show nothing; the dim Project shows
  its reason at once, as before; a node's tooltip on the canvas comes at
  once, as before.

### 3.10 Edges on empty places

As built (slice 11, 2026-10-14), on petritype-rs slice 22
(`../petritype-rs/dev-docs/EDGES_ON_EMPTY_PLACES.md`, R7 and D5): the two
input edge kinds that read every token of their place, zero or more, and so
never hold their transition back. `Drain` takes them all, `Survey` reads
them all and leaves them where they are. Since 2026-11-23 a third,
`ReadAll`, lends them all to look at (§3.15).

Each has a conformance net of its own since 2026-10-16 (protocol §11,
slice 13 below): the `shop`'s `Price Order` surveys the promotions
running, and the `traffic-light`'s `Go` drains the cars waiting and,
beside the drain, reads the light through a plain snapshot. The light is
one place, `Light`, whose one token is its colour, and `Change`,
unguarded, moves it on. `Go` is guarded on green and someone waiting,
which the wire does not carry: a drain never holds its transition back,
so without the second half `Go`, declared first, would fire at every
green taking nothing. Until then the shop did both, its `Close Day`
draining the promotions.

- **What the wire carries.** `edges[].kind` `"drain"` and `"survey"`
  (protocol §5.1; transcripts `07_empty_place_edges.json`, the shop's
  survey, and `08_traffic_light.json`, the traffic light's drain); nothing else
  changed. The mirror reads them as `EdgeKind::Drain` and
  `EdgeKind::Survey`, with no filter, as every kind that is not keyed; a
  kind this version does not know is still a plain `Take`, which is how a
  viewer from before draws these two. A net in process gives the kinds
  itself. Nothing in the viewer reasons about presence: what can fire is
  the source's to say (`Net::fireable`, the `fireable` notification), so a
  transition whose drained or surveyed place is empty is lit as fireable
  when the source says it is.
- **Drawing.** Colour and dashes keep their rules: a non-consuming edge,
  an input edge that leaves its tokens in their place, is drawn in the
  palette's fainter `edge_read`, so a survey reads as a snapshot does and a
  drain as a take, and a keyed edge is dashed. New: an
  input edge that accepts an empty place, `!kind.requires_presence()`, has
  a hollow arrowhead (`render::Arrowhead`). It is the open head's two
  strokes, `TIP_LENGTH` back from the tip at 45 degrees either side, closed
  by a third across their ends; the line stops at that third stroke, and
  nothing is drawn inside. Gizmos fill nothing, so the inside of the head is
  whatever the edge is drawn on, the page, the side panel's backdrop or an
  inner window's, in either theme, without the renderer knowing which.
  That is D5's outline in the edge's colour filled with its backdrop, and
  it tells a drain from a `TakeAll` and a survey from a `Snapshot` at a
  glance. The head and the dashes are decided apart (`render::draw_edge`):
  a kind both keyed and accepting an empty place would be dashed with a
  hollow head, though none is (the proposal's D4). A dashed line still
  ends in a solid stretch into its head, as a curve's last segment does.
- **The projection.** A firing whose `consumed` is shorter than its edges
  take leaves the counts in doubt (§3.6). A drain takes any number, so,
  like a `take_all`, a firing with one always does: under a projection it
  may have taken hidden tokens its list leaves out: `Go` naming every car
  the projection shows still leaves the counts in doubt, its snapshot of
  the light taking nothing, where `Change`, whose one take is listed, does
  not.
- **The inspector** names the kind where it names the others, `Waiting
  (Drain)` among a transition's inputs and `Price Order (Survey)` among a
  place's readers, with no filter beside it.

### 3.11 Controls a net declares, and its styles

As built (slice 14, 2026-10-16), on the protocol's controls and styles
(protocol §5.1, §6.6; petritype and petritype-rs branches
`net-controls`). A net declares, as data, the buttons it wants and how its
tokens and places look; the viewer draws that with widgets it already has
and never names a net. A press names the control and carries the value its
widget gave, and the runtime that owns the net runs it, with code written
beside the net: the viewer never executes a control.

- **Reading.** `NetView::controls()` lists the controls, in declaration
  order, as `ControlInfo` (name, label, kind, node, action, initial), with
  the core's own `ControlKind`, `Action`, `Value` and `Node` for both
  sources. A net in process hands over `Net::controls`. A remote net's
  `topology.controls` is read one control at a time and its strings are
  mapped to the core's kinds: a control that does not read, or of a kind or
  an action this viewer does not know, is dropped with a warning, never a
  failed load, and a node the net does not have is no node (a name both a
  place and a transition have is read by the action: a transition for
  `fire` and `enable`). A slider without bounds runs from 0 to 100, and
  without a step takes a hundredth of its length. `NetView::place_style`
  reads `places[].style` (`{"fill": "token"}`, any other fill no style)
  or `PlaceInfo::style`. Colours, §3.7.
- **Pressing.** `NetEvents::press(name, value)`. In process it is
  `Net::press`, answered at once; whatever the control did is in the log,
  which the mirror drains as it drains a step's, so a press that fires
  plays as a firing does. Remote, it sends `press {control, value?}` (no
  `value` for a button; a slider's whole number as an integer; over HTTP
  `POST /press`, since 2026-10-19, refused as `unsupported` until then), whose
  answer, `Pending::Press`, becomes `Outcome::Press { control, status,
  reason }` (an error's code the status, its message the reason), handed
  over by `NetEvents::press_answers`. A press in process that the net
  refuses takes the protocol's codes (`unknown_control`, `invalid_params`,
  `internal`), so a `PressAnswer` reads alike from either source. Controls
  are the outer net's: `NetReader::outer` reads them whatever the canvas
  shows, and a press is never addressed to an inner net.
- **The place tint.** A place styled `fill: token` gets its own material,
  one per colour and shared as the tokens' are (`token_fills`), at the
  theme's place-fill opacity, while it holds exactly one token that has a
  colour, read from the source (`NetView::count`, `tokens`, `colour`); a
  firing's input or output highlight wins while it lasts; otherwise the
  theme's fill. The styled places are found once per epoch and looked at
  every frame; the others only when their highlight changes. The outline
  gizmo and the tokens are unchanged.
- **The legend** (`src/legend.rs`, `Legend { open }`), added by
  `RenderPlugin` with the bar. A floating panel under the bar at the
  canvas's left (`top: BAR_HEIGHT`, as the filter bar), shifted right by
  `FILTER_BAR_WIDTH` while the filter bar is open, above the canvas and
  below the speed control and the tooltip, there only while the net
  declares a control. Its header, `v Controls (2)` (`> Controls (2)`
  folded: the bundled font has no triangle), folds it, as `L` does; it is
  open at first. One row per control in declaration order: its key, `1` to
  `9` for the first nine, its label, its widget. A button is a bar
  button, and a toggle a button lit while on, each carrying the label; a
  slider is the speed control's track and box, linear, snapped to its
  steps, sent when the track is released or `Enter` is pressed in the box;
  a select is the filter bar's tab buttons, the option chosen lit; a text
  control is a box with its placeholder, faint, while empty, and a `send`
  button. A digit presses its row's button, flips its toggle, moves its
  select on to the next option, or starts typing in its box. While a box
  is typed in the keys are the box's and the bar's are off, `F` and the
  digits included (the speed box's rule): `Enter` sends (a text box keeps
  its text), `Escape` goes back to the last value sent, and a click
  elsewhere stops typing, a text box keeping what was typed for `send`, a
  slider's box dropping it. A `fire` row is lit while its transition is
  fireable and dim otherwise, and a press while dim is still sent; an
  `enable` row's toggle shows the transition's switch, read from the net,
  not the last value sent; every other row is lit; in a read-only view
  every row is dim and nothing is sent or typed. Resting on a row sets
  `Hovered` to its node and the canvas rings it (`legend::draw_lit_node`,
  in the theme's active colour); resting on a node lights the rows that act
  on it. Both only while the canvas shows the outer net, whose ids they
  are; descended, the legend stays and its presses still go to the outer
  net, as the bar's do.
- **The note.** An answer of `nothing`, and an error, is put on the status
  line for `OUTER_NOTE_DURATION`, with the control's label, `Change: Change
  is not fireable` (`OuterNotes::press_note`), after the breadcrumb and
  the notice, before the counts. A `pressed` says nothing: the net's events
  show what it did.

### 3.12 Subnet places

As built 2026-11-21 (slice 16), the viewer's first half of step 9 of
`../petritype-rs/dev-docs/subnet-place-spec.md` (§6.2 to §6.5), for a net
in process, and the remote side the same day (slice 17), its own bullet
below. A subnet place holds a separate net, its subnet, which the net
around it reaches only through the subnet's port places (protocol §12.7).

- **The model.** `PlaceSummary` says each place's `kind`, the layout's
  `PlaceKind`: `Ordinary`, `Subnet`, or `Port(subnet place)` for the place
  a net has for a port of one of its subnet places, and `port` for a place
  its own net's definition marks a port, the port seen from inside. The
  core lists a subnet place with a count of zero and its ports right after
  it, each under the port's own name, which is unique only among its
  subnet place's ports. `NetView::subnet` describes the subnet as an
  `InnerNet` (the subnet place's name, its nested id, its template, the
  count of tokens inside, ports included, the subnets inside it left to
  their own counts); `ports` lists a subnet place's ports, and `window_of`
  finds the place this net has for a port the subnet names in its own ids.
  The mirror (§3.3) keeps the same per place (`RemotePlace::kind`, `port`,
  `subnet`, a `NetRef` as a token's nets are kept, and `port_in`, the port
  in the subnet's ids when the source gives them), names a port by its
  pair (`Mirror::port_id`; its name alone finds nothing, so two subnet
  places built from one template never collide), and keeps a port's
  tokens apart from the net's own, by their subnet place and their id:
  the subnets mint their own ids, which may equal the net's, and every read
  and write of a token goes through the place it is in. `tokens_in`, the
  count a badge shows, leaves out the places a net has for the ports of
  its subnet places, whose tokens are counted in their subnets.
- **The layout** is given each place with its kind (`LayoutPlace`), on the
  canvas, in a pane, in the thumbnail's whole-net layout and in a group
  filter's part: a subnet place is one node, a box. Every place uses its
  own radius, `Layout::radius_of_place` (a port's circle's is a ghost's,
  smaller than a place's), for the arrows (`route::Shape::place`), the hit
  test, the outlines and every ring around a place (`render::place_outline`:
  the selection, a lit legend row, an outer touch, a subnet's flash).
- **Closed.** The subnet place's entity sits at its box's centre and is
  drawn as the box (`render::rounded_box_mesh`, a fan of its rounded
  outline, with the place's fill), its outline a rounded rectangle, its
  name as the title and `3 tokens` under it, the count inside, where the
  layout left room (`SubnetBox::title`, `count`). Each port's entity sits
  at its circle's centre, in front of the box, a circle of the port's
  radius with its count beside it as a bare number (`1/3` under a token
  filter), toward the middle of the box; a port has no name drawn, the box
  having no room for one, and the tooltip names it and its subnet place.
  The outer net's arrows end at the port circles. A port's tokens are the
  subnet's, under the subnet's ids, so the canvas draws no disc for them
  and keeps none in `ViewIndex::tokens`, whose keys stay the tokens of the
  net's own shown places (`ViewIndex::windows` lists the ports); a token
  put into a port travels the arrow into its circle and is despawned
  there (`Entering`), and one taken leaves from the circle as a
  `Departing` token, which a step waits for as for any. A firing inside
  the subnet, at any depth, comes out of the outer log as `Event::Subnet`:
  its box flashes (`SubnetFlash`, a rounded ring in the firing colour for
  `FLASH_DURATION`), and a port the inner event took from or put into
  lights up as a place a firing touches does. The counts read the net,
  which sees the ports.
- **Selection.** `selection::pick` tries, after tokens and transitions,
  every place by its own radius, then the ghosts, then the subnet places'
  boxes: a port's circle wins over its box, and anything else drawn over a
  box wins over it. A click on the box selects the subnet place, on a
  circle the port. The inspector shows a subnet place's template's name,
  its stepping rule, `inside: 3 tokens`, each port with its count, and its
  subnet with the Descend, Window and Panel buttons a token's net has, then
  `Enter: descend` or why not; a port as a place (`Port: Lobby`, `of: Level
  1`), its tokens listed under the subnet's ids; a port seen from inside
  says so (`port: yes, reached from outside this net`, §3.16).
- **Opened.** `Enter`, a double-click on the box, Descend, Panel and Window
  act on a selected subnet place as on a selected token that holds nets.
  Each entry point that took a place and a token has a form that takes a
  place alone: `RemoteNet::subnet_blocker`, `open_subnet`,
  `descend_subnet_blocker`, `descend_subnet`; `OpenSubnetWindow` beside
  `OpenInnerWindow`; and behind them the crate's `InnerNets` and
  `InnerNetsMut` forms, with a `Holder`, a token's net by its number or a
  place's subnet, for the side panel (`SidePanel::following_subnet`) and
  the windows. A net in process's view of a subnet reads `Net::subnet`
  (`LocalViews::open_subnet`): it is found by its place, never moves, and
  closes only when a reset builds a new net, so a subnet's view lives as
  long as its net. Inside, a port is drawn dotted (§3.17). A subnet place
  inside the subnet, or inside a token's net, opens the same way, at any
  depth, and the breadcrumb names a subnet's level by its place,
  `Level 1 > Floor`.
- **One place, two views** (protocol §12.7). A change of a port is told
  once, by the net whose transition made it. One the subnet tells reaches
  the net around it as `Event::Subnet`, whose reads see the port. One the
  net around tells, naming the port by the place it has for it (a firing's
  consumed and produced entries, a restoring failure, an `Added`,
  `Removed` or `Mutated`), the subnet's log never says: the local views
  hand each to the subnet's view, if one is open, as an `Added`, `Removed`
  or `Mutated` of the port in the subnet's own ids, a touch by the outer
  firing under way (the status line's note and the ring on the port
  inside, §3.5), and one more for the view's version, which is the
  subnet's state counter and the changes of its ports the net around told,
  so that each change moves it by one and the view's mirror is read again.
  A view opened late reads the subnet whole and follows from there.
- **A remote net** (slice 17, protocol §12.7) fills the same records, so
  that everything drawn for a net in process is drawn the same for it.
  - *The wire.* A subnet place is `{name, type_name, subnet: true, ports,
    stepping}` in the topology; the mirror numbers it at its place and the
    places for its ports right after it, in `ports` order, as the core
    lists a net in process's, each read from its entry there and named by
    its pair. A subnet's own topology marks its ports `port: true`, and
    since 2026-11-23 so does every net's, the loaded net's and a token's
    net's (§3.16). An
    edge, an `added`, `removed`, `mutated` or `hidden`, a page and a
    query's match name a port with `port` beside `place`; a positional
    entry (`consumed`, `produced`) names it by the object `{place, port}`
    (`wire::PlaceName`), and so does a filter's `places`, both ways. A
    subnet place's entry in the marking is `{subnet, ports}`: its
    `subnet`, the fields of a token's net, becomes `RemotePlace::subnet`
    (named by the subnet place), and each port's count and tokens fill the
    port's place. The requests that name a port name it by its pair: the
    page of a port (§4.3), a filter, a `query`, and over HTTP the page's
    route and an `inject` (§3.4). A port's token is never read through the
    net around it (`get_token` names a token by its id alone, and a port's
    ids are its subnet's): none of them has an entity out there, and in
    the subnet's view it is one of that net's own, read by the view's
    nested id.
  - *A subnet's view* is an inner view like a token's net's
    (`open_subnet`, `descend_subnet`), addressed by the nested id of the
    place's `subnet` entry, which lives until a reset or a load; nothing
    else closes it.
  - *One place, two views, and versions.* A change of a port is told once,
    and the notification that tells it gives the new version of both nets.
    One the net around tells (any of its state notifications, the loaded
    net's own or an inner view's) carries `subnet_marking_versions`: after
    it is applied there, each subnet named whose view is open takes the
    change of its port (`tell_subnets`), as its own `Removed`, `Added` or
    `Mutated` of the port's place by its name, at the version given for
    it (`Mirror::apply_told`), a touch by the firing under way above it;
    a token a failure put back comes with the label the net around keeps.
    One the subnet tells, in a `nested` wrapper, carries
    `outer_marking_version`: the net around it, found as the net whose
    mirror holds the subnet place with that nested id, the loaded net or a
    view's, takes the change of the place it has for the port, at that
    version (`tell_outer`). One notification may carry both, and each net
    moves once. Each is applied by the version rule of §4.1, net by net:
    stale applies nothing, beyond the next is a gap that reads that net
    alone again, and a net whose whole state is on its way takes nothing,
    since the state will hold it, which is how a view opened late reads
    its state at its own version and follows from there. So neither view
    reads its state again for a change it was told. The count inside a
    box, a hint as a token's nets' count is, moves with the tokens the net
    around puts into its ports or takes out of them, and with the
    subnet's own events by the rule a token's count is kept by (§3.5), an
    entry naming a port of the subnet's own subnet places left to that
    one's count; it agrees
    with the runners' `count`, which leaves out the places a net has for
    its subnets' ports.
  - *The box's flash and the ports' lights.* A remote mirror cannot build
    `Event::Subnet`, whose `NetId` only a net in process mints, so each
    mirror keeps, for the frame, what the subnets of its subnet places did
    (`SubnetActivity`: whether a transition fired, and the ports it took
    from and put into, by the places this net has for them), filled from
    the subnet's `nested` notifications for the net around it and, for a
    firing deeper inside, for every net up the path. The canvas, a pane
    and the thumbnail read it where it is kept, never draining it, and
    `Apply::subnet_activity` flashes the box and lights the ports, the
    same function a net in process's `Event::Subnet` goes through. A
    subnet's change of a port queues no event for the net around it,
    whose view draws no token in a port; its count reads the mirror.
- **The rest.** The thumbnail's whole-net layout is given the kinds, so a
  closed subnet place is one cell and its ports have none; a change at a
  port and an event inside light that cell in the live model
  (`Activity::mutated` on the subnet place; the record does not carry
  these hits). While the drawing follows the history, a port's circle
  counts the fold's tokens there, and holds no disc; a box counts the
  tokens inside now, which the record does not hold. The token filter
  treats a port as a place: its tokens, which have no entities to mark,
  are judged from the net whenever it moves (`HiddenTokens` counts them),
  and a port's count, its tooltip and its inspector panel read `matching /
  count`. The view filter puts a port in its subnet place's group (§3.13),
  and a part that shows a box or a port shows the box with every one of its
  ports. The keys, the help text and the side panel's idle line
  (`Select a token that holds nets, or a subnet place, to see inside it.`
  on a net that has one) say what they do on a subnet place. Nothing
  changes in how a net without subnet places is drawn.
- **Not yet.** Unfolding the box inside the outer drawing. A token's net
  inside a port, followed in a view below the subnet's, when the net
  around takes the token: it is asked after when that firing lands, as
  at any level, but its view stays below the subnet's.

### 3.13 Groups

As built 2026-11-22, in slices 18, 19 and 20, the viewer's three commits
for step 5 of `../petritype-rs/dev-docs/group-spec.md` (its §5). A group
is a named set of places and transitions of one net, set in its
definition, that only drawings read. It replaces the clusters by name
prefix, which went with their separator and the shortening of names
inside a frame. A group is drawn open, in a frame, or closed, as one box;
every group starts closed.

- **Reading.** `NetView::groups` lists the net's groups in declared order,
  and `PlaceSummary::group` and `TransitionSummary::group` say each node's;
  `layout_place` and `layout_transition` hand them to the layout. A net in
  process answers from `Net::groups`, `PlaceInfo::group` and
  `TransitionInfo::group`. The mirror (§3.3) keeps `Mirror::groups` and a
  `group` on each record, read from the topology's `groups` and `group`
  (protocol §5.1), or, for a mirror of an inner net in process, from that
  net. Every net's view reads its own: a subnet, or a net a token holds,
  has groups of its own. The place a net has for a port of one of its
  subnet places is in no group, from either source, since it goes where
  its box goes.
- **Laid out.** `spawn_view` gives the layout each node's group and the
  net's order (`compute_named`, `compute_subgraph`), so the canvas, every
  pane and the thumbnail's whole-net layout lay out groups with no setting
  to ask for them. It sets `Layout::closed` from the view's own closed set
  before it lays out. An open group is laid out on its own in a frame, and
  the nodes in no group come first, with no frame; a closed group is one
  node among them. A net with no groups lays out exactly as before.
- **Drawn.** Each open group is a `GroupView` entity just inside its
  frame's top-left corner, at `GROUP_Z` behind the nodes, listed in
  `ViewIndex::groups` in the layout's order; in a pane it is a child of
  the pane's root, as the rest of the drawing is. Its title is its name,
  whole, in `Palette::group_title` (`Paint::GroupTitle`). `draw_net` draws
  its frame, the layout's `group_bounds` with corners rounded to 14, with
  `dotted_rounded_rect` in `Palette::group_frame`, dotted as the libraries
  draw a group (§3.17). Every node is drawn under its whole
  name. An edge whose ends are in different parts of the layout, two
  frames or a frame and the nodes in no group, is `EdgeView::cross_group`
  and drawn at under half its opacity. The camera frames the frames and
  the nodes in no group with room for their labels (`framed_bounds`).
- **The view filter** names groups (`ViewFilter::Group`, `Groups`,
  `group`, `groups`, `includes`, `group_names`, `group_name`). Of each
  shown group it shows the transitions, the places and the places those
  transitions touch, a port in its subnet place's group. A group's name
  may be any string, the empty one included, so no name stands for the
  nodes in no group: they are shown where a shown transition touches them,
  as the part's layout draws them. One group alone is a plain drawing, and
  two or more keep their frames, as clusters did.
- **The thumbnail** packs the nodes in no group first and then each group,
  as the layout does, from a whole-net layout with every group open
  (`NetActivity::build` empties `closed` on its copy of the
  configuration); which groups a view closes is not part of the grid's
  `Shape`.
- **The closed state, per view.** A `ClosedGroups` per view: the canvas's
  is a resource of `MirrorPlugin`, and each pane, the side panel and every
  inner window, has its own (`Pane::closed_groups`). It holds the view's
  groups in declared order, as it last read them, and the closed ones; its
  `close`, `open`, `toggle`, `close_all` and `open_all` act on the view's
  groups only. It is the viewer's alone: not in the definition, not on the
  wire, not saved. `ViewIndex` keeps the set the view was built with, and
  a view is built again when its set differs, as for its epoch or the
  canvas's filter, so a change lays that view out again in place and leaves
  the others alone. Each build follows the view's net (`ClosedGroups::follow`):
  a net other than the last, by its epoch less a remote net's whole-state
  fetches (`sync`) and the inner view shown, starts every group as
  `GroupsAtStart` says, `Closed` by default, `Open` for all open, and so
  does a group the view had not read before (the remote canvas's first,
  empty view has none); a group the net no longer has is forgotten. So a
  reset, a reload, a descend or ascend, and a pane following another inner
  view start closed again, and a refetch of the same net keeps what was
  open.
- **Drawn closed.** A closed group's `GroupView` (`closed: true`) sits at
  its box's centre, with a fill as a place's and its name and count as
  children, where the layout left room for them; `draw_net` draws the box's
  outline with `dotted_rounded_rect` in `Palette::place_outline`, over the
  fill. The count is `NetView::group_count`: every token in the group's
  places, a subnet place's being those its ports hold, the token filter not
  applied; while the canvas follows the history, the fold's count of the
  same places. Its members have no entity: no place, port, transition,
  token or ghost of their own, the transitions skipped where they once
  landed at the origin. Each merged arrow of the layout is one `EdgeView`
  between the box's entity and the node's, the ghost beside the box of a
  ghosted place (`GhostView::beside` is `GhostBeside::Group`, in
  `ViewIndex::group_ghosts`), or the other box; it is drawn as the edges it
  stands for when they are all of one kind, and as `EdgeViewKind::Merged`,
  plainly, when not. `drawn_arrow` takes a box's shape from its size, and
  `route::merged_arrow` gives the same points from the layout.
- **Tokens and flashes.** A token crossing an edge with an end in a box
  travels the box's arrow (`route::merged_route_in`, `merged_route_out`):
  one taken from a drawn place by a hidden transition goes from where it is
  to the box's edge and vanishes there, a `Departing` token the step waits
  for; one taken from a hidden place by a drawn transition starts at the
  box's edge; one put into a drawn place by a hidden transition starts at
  the box's edge and goes on to its slot, through the place's ghost beside
  the box when it is ghosted; one put into a hidden place, or a port,
  travels to the box's edge or the port's circle as an `Entering` token. An
  edge wholly inside a box moves nothing. A `Launched`, `Fired` or `Failed`
  of a hidden transition puts a `GroupFlash` on its box, ringed in the
  firing colour for `FLASH_DURATION`, and so does a firing inside a subnet
  place hidden in a box, which has no box of its own to flash
  (`Apply::subnet_activity`, the one place the canvas and every pane go
  through, for a net in process's `Event::Subnet` and a remote mirror's
  `SubnetActivity` alike; `Apply::flash_group` takes the hidden node); the
  ports, hidden with it, light nothing. A rebuild despawns the canvas's
  `Entering` tokens with its `Departing` ones.
- **Selecting.** `Selection::Group(name)`, so `Selection` and `Hovered` are
  no longer `Copy`. `pick` ends with the groups, read from the layout: a
  closed box anywhere in it, an open frame's title along its top. A click
  on either selects the group, on the canvas and in the side panel; a
  second click on the same group within `DOUBLE_CLICK` opens or closes it
  in that view. `O` toggles the selected group, `[` closes every group and
  `]` opens every one, of the view the keys are for (`PaneAim::keys`, as
  `F`): the canvas, the side panel under the pointer, or the focused inner
  window, which takes no clicks and so has no selected group. They are in
  `KEYS`, read by `group_keys` rather than `keyboard`, and work in a
  read-only view. A selected node hidden in a closed box stays selected
  (`forget_hidden_selection`), and the box is ringed for it, so closing a
  group leaves a side panel following a subnet place in it as it was.
- **Shown.** The inspector, for a group: its name, how many places and
  transitions the definition puts in it (a subnet place one place), and the
  count inside. The tooltip over a box or a title: the name, the count and
  how to open or close it. The selection ring, the legend's lit node and a
  box's flash ring a box by its rounded outline, an open group by its
  frame (`group_outline`); a legend row's node hidden in a box lights the
  box.
- **Elsewhere.** The thumbnail and the activity grid take no notice of
  closed (`NetActivity::build` empties `closed`); a click on a hidden node's
  cell pans to its box. The history's discs are drawn in the places drawn
  and cross a box as the live tokens do (**The history**, below). The view
  filter's focused groups are drawn open whatever the view closes; another
  group of the part is a box if the view closes it.
- **The history** (slice 20). A step of the history by event moves its
  discs as the live drawing moves the tokens of the same event with the
  same groups closed, through the same functions: `route::through_box`
  says whether an edge is a box's arrow, `route::ghost_beside` which ghost
  a token comes through, and `history_view::leg_out` takes
  `route::merged_route_out` or `route::route_out` as they say, its way in
  the same way back. A disc a hidden transition takes from a drawn place
  leaves its slot, or the place's ghost beside the box, travels the box's
  arrow and vanishes at the box's edge as its leg in ends; one a hidden
  transition puts into a drawn place starts at the edge as the leg out
  begins and goes on to its slot, through the ghost when the place has
  one; one a drawn transition takes from a hidden place starts at the
  edge, and one it puts into a hidden place goes to the edge and is gone;
  between two boxes a disc goes from edge to edge; an edge inside one box
  moves nothing, and the box's count shows the change. `plan` goes through
  a `Through`: a drawn transition's centre (`through_centre`, the pairing
  of before) or a box (`through_box`), where no disc pauses or rests, so a
  launch through a box leaves no `InFlightDisc` and its distribution brings
  new discs out of the box, and a lost token stepped back comes out of the
  box. `Replay::in_flight` counts every transition, the hidden ones too,
  for a failure stepped over. Opening or closing a group while a step is
  shown lays the canvas out again, which ends every motion and draws the
  fold as it stands, with no disc on a transition; turning the history off
  leaves no disc. The history marks a transition by the fold's levels: it
  flashes and fades when it fires, and takes the running colour in flight.
  A closed box on the canvas takes the same mark from the transitions it
  hides (`Drawing::group_colour`, `restyle_group_boxes`): their brightest
  glow and freshest failure, the running colour while one is in flight,
  from a place's fill at rest, in a material of its own (`GlowFill`), and
  the shared place fill again when the history stops. The live decay under
  Activate leaves a box as it was, and a pane's boxes stay live, as the
  panes do. A net with no groups, or with every group open, moves exactly
  as before.

### 3.14 The history of every net

Asked for by Oleg on 2026-11-23, after rewinding `transit` and finding he
could not open a vehicle's net as it stood then. Three steps: every inner
net recorded, tokens as they were, and going inside one that still lives at
the moment shown (step 1); a net opened from the history whatever has
become of it since, alive where it was, alive elsewhere or gone (step 2);
the panes and inner windows following the same moment (step 3).

**Every net recorded, shown or not.** `Histories` (a resource of
`ThumbnailPlugin`, `histories.rs`) keeps an `EventLog` for the loaded net,
or the net in process, and for every inner net, a net a token carries or a
subnet, at any depth, from that net's first event, by the id that stays
with it while its token moves: its nested id, or in process its own
`NetId`. A net that never does anything has no history, and costs nothing:
no model, no log, no layout. Every inner net's events already reach the
viewer whole in every mode, so nothing changes on the wire. In process the
recorder reads the frame's whole drain (`LocalViews::tape`), walks each
`Nested` and `Subnet` wrapper into the net it names, and gives a change of
a subnet's port that the net around it told to the subnet as its own
`Added`, `Removed` or `Mutated`, as a view of the subnet takes it; it reads
a net by its id, where it was last seen or by a search (`find_deep`).
Remotely the connection keeps a record of each inner net it hears of
(`remote/record.rs`): at its first `nested` it asks once for its state with
`get_state {nested_id}` (or takes the mirror of a view already open on it,
which is that read), keeps what comes meanwhile, and from the state's
topology reads every later notification of that net into the core's events
in its ids, the per-net version settling the race with lines in flight; a
port change told by the net around is read for the subnet too. What each
notification meant for each net goes on a tape (`Taped`) the recorder reads
once a frame. A connection records only while the thumbnail's recording is
on (`RemoteNet::set_recording`, steered by `steer_recording`).

**The log's start.** An inner net is first read after its first events
came: in process at the end of the frame (or at the landing, when a body
holds its token: its entries wait), remotely when its state answers. Its
log begins on that state worked back through those entries
(`Standing::worked_back`, `Roster::worked_back` in `petritype-activity`),
so that its base is the state before its first event. A failure among them
is read as staged when a launch of its transition comes before it there,
as a firing in one go otherwise; a correction of a count keeps its count.

**One sequence.** Every entry of every net of a session takes a position
on one sequence: in process each event of the drain is one, and an inner
event takes its wrapper's; remotely each notification that moves a net is
one, in arrival order. A correction a view's state makes, a count or a
flight the log did not lead to, takes one of its own. Each net's recorder
marks its bins with the first and last positions its log took in the
frame. The `History` holds a moment on the sequence (`History::moment`):
by event the shown entry's position, at a log's base the position just
before its oldest entry, by time the last position the bin marks. When the
canvas goes into a net or back out with the history on, the history lands
at the same moment in the net it then shows: the last entry at or before
it (`EventLog::index_at`), or the base when every entry is after it
(`History::at_base`), and by time the last bin whose events start at or
before it. Landing never moves the moment; a step does.

**Tokens as they were.** Each logged entry carries the look of each token
it put down or changed (`Logged::looks`, a `Look`: the label cut to
`RecordSettings::label_cap`, 200 characters by default, with the wire's
`...`, and the colour), read off the net in process at the end of the
frame, or from the line that told it. A log's base carries a `Roster` of
the tokens named in each place with their looks, and `EventPlayer::tokens_at`
folds it to any entry. A token's full value is never kept. While the
drawing follows the history, a disc whose token the history names stands
for it (`HistoryToken`): drawn in the colour it had (`TokenColour`), ringed
when it held nets then, its label in the tooltip with its nets' count at
the moment where the histories tell it, picked by a click as a live token
is. A token past the first page of a place read by pages, or after a
correction of the place's count, is named by nothing: a plain disc, never
picked. The inspector shows a selected place or token of the canvas as the
history has it (`history_rows`), under a first row `history`, and says that
a token's full value is shown only for the live net.

**Which net a disc is.** Each net's history keeps which inner nets each of
its tokens holds (`NetHistory::carried`): from a read of the net in
process, from the outer mirror's reads of a token's nets remotely, and from
where an inner net's own events say it is (a `Nested` wrapper in process, a
`nested`'s path remotely). A token id is never reused within a net, so a
disc's token names its nets at any moment, across a drain and refill.

**Going inside, from what the history kept.** While the history is on and
the drawing follows it, a double-click on a disc, Descend and `Enter` open
the net its token held at the moment shown (`NetHistory::carried`), and a
double-click on a subnet place's box opens its subnet, each as it stood
then, whatever has become of it since. One path serves every such descent,
for a net that lives where it was, one that lives elsewhere and one that is
gone alike (`histories::opening`): the canvas shows a **kept view**, a view
of the net built from the shape the history kept of it and drawn from its
log, with no live net behind it. A live view for a net that lives and a
kept one for a net that does not would have been two paths through the
canvas, the inspector and the controls for the same thing, and a live view
of a net at another moment draws nothing live anyway.

- *The shape.* `Histories` keeps each inner net's shape (`Shape`, a
  `Mirror` cut to its places, transitions, edges, groups, subnets and
  counts by `Mirror::kept_shape`, with no token, control, event or
  flight) from its first event: in process read off the net when its
  history begins, its subnets' with it at any depth so that a gone net's
  idle subnet opens too; remotely the record's one read of its state
  (`Taped::Read`). A shape counts toward the budget and goes with its
  history. It is laid out only when shown, as any view is.
- *The kept view.* `LocalViews::descend_kept` and `RemoteNet::descend_kept`
  push it on the canvas one level down, its path the one the disc or box
  gave at the moment (the breadcrumb names the path as it was then). It is
  live at once, never read again, never found or followed, routed no
  event and no line, and nothing is asked of the net process about it
  (`RemoteNet::send` refuses a request scoped to it; the projection is
  off). The histories never correct its net's log to it. Its model on the
  canvas (`NetActivity`) is never recorded or kept, and never mixed with
  the live net's kept model (`NetKey::from_history`); so by time it has no
  bins and is shown by its log, a step moving it an entry along the log.
  It is drawn from the history whatever `RecordSettings::drawing` says,
  framed, and a descent inside it is again from the history, to any depth.
- *What needs the live net.* A token's full value, a window or the side
  panel on a token or subnet inside it, and anything that reads or writes
  the net say why not, `this net is shown from the history: nothing in it
  is live` (`FROM_HISTORY`); the inspector shows the net as a whole, a
  transition and a group under `history` by name. The legend's controls
  and the bar's run controls are the loaded net's or the net in process's,
  and work as ever while the history is on.
- *The ends of its log.* Stepped past its last entry, the moment holds
  (a step on at the newest never moves it), the drawing showing its last
  state; for a gone net the caption says `its last event: the net ended
  after it` (remotely, for a net no followed mirror holds, `its last event:
  nothing after it was heard`). Before its first entry, at its base, it
  shows its state when first seen, worked back through its first events,
  and the caption says `before its first event the net is shown as it
  began`; a moment before the net existed shows the same, there being
  nothing earlier to show. The session's positions start at 1, so that the
  moment before a first entry is never that entry's own.
- *Up and the history off.* Up and `Backspace` close the kept view and come
  back to the net above at the moment shown, live or kept. Turning the
  history off (`leave_kept_views`, which also runs when the recording goes
  off) takes the canvas off every kept level: the deepest whose net lives
  is shown live where it is now, in process down its whole path from the
  net in process (`local_views::path_to`), remotely one level down when the
  net shown holds it, else read by its nested id from the loaded net
  (`RemoteNet::descend_by_id`), Up then going to the loaded net; when none
  lives the canvas goes up to the nearest net that does, and the status line
  says `inner net gone: up to the nearest net that lives`.
- *A net the history kept nothing of*, one that never did anything, opens
  live where the canvas's net holds it, being as it was; anywhere else it
  does not open, and says `nothing of its net was kept, and it is not here
  to open`. A disc's tooltip says where its net is now when that is not
  the net shown: gone, elsewhere, or out of sight remotely, and that it
  opens as it stood then.

**The panes at the moment (step 3).** While the history is on and the
drawing follows it, every view beside the canvas (the side panel, each
inner window, and each level the canvas went down through) shows its net
as it stood at the moment, drawn from that net's own history as the
canvas's is (`pane_history.rs`). `fold_panes`, after the canvas's fold,
keeps one `EventPlayer` per net on screen and one fold of it at the moment
(`PaneFold`: counts and levels, the tokens it names with their looks, by
event its entry's highlights, where its log stands, and the caption's words
at its ends), however many views show the net, made again only when the
moment, the mode or the net's log moves; a view of a net with no history,
one that never did anything, has none and is drawn live, its status line
saying so. By time a pane is shown by its log at the moment, a pane having
no bins of its own to go by. `follow_pane_tokens` hides a pane's live
tokens and keeps a disc per token the fold counts, standing for the token
it names, with no motion; the pane's counts, its places' and transitions'
colours, its status line (`history: net event 3`, and the caption's words), the
inspector's rows for a place or token picked in the side panel and its
picture in the thumbnail row read the same fold. The veil over the panes
is gone, nothing on screen being at another time. While a descent opens a
net from the history, so do the side panel and the Window button
(`open_from_history`, the same `opening` as a descent): a kept view held by
the pane (`open_kept`), from a live canvas or a canvas shown from the
history alike. Turning the history off has each pane holding a kept view
show its net live where it lives now (`InnersMut::relive`: in process down
its path, `open_live`; remotely by its nested id), the side panel saying
`inner net gone` of one that lives no more and a window on one closing; a
pane on a live net is live again; and the canvas's selection, which named
a part of a net the canvas no longer shows, is cleared. A pane has no
descent of its own, so there is nothing of one to follow the moment; a
closed group's box in a pane keeps its live colour.

**One budget.** All histories share `RecordSettings::budget`, counted in
bytes with the labels (`EventLog::bytes`), 100 MB by default. Past it the
net whose last event is oldest loses its history, whole, never the net on
the canvas, and begins a fresh one at its next event (a remote record is
forgotten so that its state is read again). `RecordSettings::events` stays:
it bounds each log, the canvas's among them, which the budget never takes.
`RecordSettings::kept_nets` stays: it bounds the activity models and
records kept for nets the canvas left, which are not logs; the logs are the
histories', whatever it says. The settings window edits the budget and the
label cap and says what is in use.

**By time.** An inner net never on the canvas before has no bins from
before it was shown. By time, at a moment its bins do not reach back to,
the history shows it by its log instead (`History::by_log`): its counts at
the moment and its glow folded from its entries, until the history is
moved.

**A filtered connection.** Protocol §13.4 says a connection's filter
projects the net it names, and says nothing of the nets inside a token it
hides. Both runners send them whole: the Rust runner (0.2.1) tells every
event lifted out of an inner net as a `nested` line through that inner
net's own projection, "whatever the outer net's is" (`Loaded::lift`), and
the Python runner writes every `Nested` event of its drain as a `nested`
line, rendered by the inner net's own filter (`Owner._flush`). The path of
such a line names the hidden token's place and id, and neither runner's
addressing of an inner net by its nested id looks at the filter of the net
around it (read in the code, not run). So the viewer records the
net of a hidden token like any other; the hidden token itself has no disc
the history can name, the outer mirror never having listed it.

### 3.15 Read edges

As built on 2026-11-23, on step 2 of the edges spec (petritype-rs DESIGN
§8.4 and §19.3.21, protocol §5.1 and §11). Three input edges lend the body
tokens to look at, without taking or copying them: `Read` the front token,
`ReadWhere` the oldest token its filter accepts, and `ReadAll` every
token, zero or more. "Read edge" means these three. With the snapshot, the
survey, the mutate and the mutate-where they are the non-consuming edges,
the edges that leave their token in its place; the documents here said
"read" for that whole group until this step.

- **What the wire carries.** `edges[].kind` `"read"`, `"read_where"` (with
  its `filter`, as any keyed edge has it, a clause that chooses by another
  input among its clauses, §3.6) and `"read_all"`. The mirror reads them
  as `EdgeKind::Read`, `EdgeKind::ReadWhere` and `EdgeKind::ReadAll`; a
  filter sent on a read or a read-all is dropped, as on every kind that is
  not keyed. A kind name this version does not know reads as any other
  string, and the edge is drawn as a plain `Take` (protocol §5.1), the
  rest of the topology read as ever. A net in process gives the kinds
  itself.
- **Nothing moves.** A firing through a read edge names in `consumed` only
  what its other edges took, and no `mutated` comes for a token read, so
  the token keeps its place and its id in the view. A read edge does not
  consume, so under a projection it never leaves a firing's counts in
  doubt (§3.6). The Rust runner reports a firing with a read edge in one
  piece, `fired`, its body running inline; the viewer takes either shape
  (§4.4).
- **Drawing.** A read edge is a non-consuming edge, so it takes the
  palette's fainter `edge_read`, as a snapshot and a mutation do, and its
  own line tells it from both: dotted, `DOT` (2 world units) on and
  `DOT_GAP` (4) off, where theirs are solid. petritype-dot draws it dotted
  too, where a snapshot is dashed; the viewer keeps its dashes for keyed
  edges, so the dots are the read edge's own mark. The line and the head
  are decided apart (`render::Line`, `render::Arrowhead`) and combine: a
  read-all is dotted with the hollow head of an edge that accepts an empty
  place (§3.10), and a read-where, both keyed and a read edge, is drawn
  with a dash and a dot by turns, each followed by `DOT_GAP`. A broken line
  still ends in a solid stretch into its head, as a dashed one does.
- **The inspector** names the kind where it names the others, `Barracks
  (ReadAll)` and `Barracks (Read)` among a transition's inputs, and a
  read-where with its filter, `Barracks (ReadWhere leader =
  Inspections.leader)`, as a keyed edge's.
- **The conformance net** `roll-call` (protocol §11): `Barracks` holds two
  squads, each a net, keyed by `leader`; `Call the Roll` reads every squad,
  `Check the Front` the front one, and `Inspect` the one led by the leader
  the inspection it takes names. `tests/remote_process.rs` reads its edges
  from the Rust runner against the same net built in process, sees each
  read edge drawn with its kind, and calls the roll once over the pipe:
  the call alone taken, the squads where they were, ids and all, and no
  event naming one. The test runs under the Rust runner alone for now,
  the Python runner's twin of the net being built beside this step.

### 3.16 Ports on every net, and the ports an edge reaches

(petritype-rs DESIGN §8.5, protocol §5.1 and §11.) An input edge on a
place of net-carrying tokens may name the ports of those tokens' nets its
body reaches, petritype's `MutateEdge(field).reaching(["Orders In"])` on
any edge kind: the only ports of a closed net the body may write, so that
a reader of the outer drawing sees where the edge ends inside. The ports
it names are what every net shows.

- **Ports on every net (3a).** A place its own net's definition marks a
  port is drawn dotted (§3.17) wherever that net is drawn, the canvas, the
  side panel or an inner window: the loaded net and a token's net as well
  as a subnet. In process the core's `PlaceInfo::port` says so for any
  net; over a connection every topology shows `port: true` on its port
  places (`wire::Place::port`, `mirror::remote_place`,
  `RemotePlace::port`), given out as `PlaceSummary::port`. A port listed
  in a subnet place's `ports` is seen from out here, and its `port` stays
  off. The inspector's row, `port: yes, reached from
  outside this net`, holds for the loaded net too, which has no net around
  it but the program and the runner outside it. `tests/nested.rs` proves it over a scripted wire (the loaded net's
  port on the canvas, a token's net's after a descent and in the side
  panel), and `tests/remote_process.rs` under the Rust runner on `trays`.
- **What the wire carries (3b).** `edges[].reaches`, the ports an input
  edge names, written only when there are some. The mirror carries them
  on `EdgeInfo::Input`'s `reaches`, in the order written. The reading is
  lenient (§10): absent or `null` is none; a value that is not a list (a
  lone name, an object, a number) is none, with a warning; an entry that
  is not a string is dropped with a warning; and the edge, its kind and
  filter, and the rest of the topology read either way. An output edge
  has no reaches in the core, so any sent on one is dropped. A net in
  process gives them itself.
- **Drawing.** An input edge that names some has `EdgeReach` on its
  entity, and the drawing writes `reaches Orders In` beside it, `reaches
  Shots Out, Orders In` for two in their declared order, as petritype-dot
  writes its label's last line (`render::reach_text`). It is halfway along
  the arrow drawn for the edge, by length, so a back-edge's curve too;
  `REACH_GAP` (4 world units) to the right where the arrow runs more up
  and down than across, the text's left end there, and above it, centred,
  where it runs across (`render::reach_label_at`); in the label colour at
  `REACH_FONT` (11), level with the names beside the nodes. The text is a
  child of the edge's entity, so it goes with the edge when a view is
  built again. The canvas writes it (`render::attach_edge_reaches`) and a
  pane its own (`pane_render::attach_pane_visuals`), both through
  `render::reach_visuals`. The viewer writes no filter on the canvas, so
  the reach stands alone there. A closed group's arrow, which may stand
  for several edges, has no reach written; the inspector lists each
  edge's.
- **The inspector** writes the reach last, after the kind and a keyed
  edge's filter, as the canvas spells it: `Field (Mutate, reaches Orders
  In)` among a transition's inputs, `Hand Over (Mutate, reaches Orders
  In)` among a place's readers, and `Field (MutateWhere busy in {false},
  reaches Shots Out, Orders In)` for a keyed one.
- **The library holds a body to them.** The viewer shows the names as the
  net declares them and checks none against a token's net.
- **The conformance net** `trays` (protocol §11): `Field` holds one unit,
  a net from the template `Unit` with two ports, `Orders In` and `Shots
  Out`, and a transition `Fire` between them. `Hand Over` takes an order
  and mutates the unit, reaching `Orders In`; `Collect`, guarded on a shot
  waiting, mutates it reaching `Shots Out` and writes the shots to
  `Reports`. `tests/remote_process.rs` reads its edges from the Rust
  runner against the same net built in process, the two reaches among
  them, sees each drawn with its reach, opens the unit's net on the canvas
  and in the side panel, by its nested id as the viewer reads every
  token's net, with both ports dotted, and takes an order, `Hold the
  bridge`, through three steps to `Reports`: handed over, shot inside the
  unit, inner first, and collected. It runs under the Rust runner alone
  for now, the Python runner's twin of the net being built beside this
  step.

### 3.17 Closed nets

Every net is **closed** unless its definition declares it open
(petritype's `NetBuilder::open`; petritype-rs DESIGN §6.9, protocol §5.1,
§6.4 and §12.7): from outside it (the program and its drivers, a runner's
requests, a body of a net around it) tokens are put, taken, removed or
replaced only at its ports, so a net that marks none takes nothing from
outside. A closed net also keeps the program and the runner out of every
net inside it. A net declared open lets anyone outside write to any of its
places.

- **What the viewer reads.** In process, `Net::is_closed` and
  `Net::is_open`. Over a connection, the topology's optional `open`, read
  leniently (§10): `true` declares the net open; absent, `null` or
  `false` does not; any other value declares nothing, with a warning. A
  net is closed unless it shows `open` (`wire::Topology::is_closed`). The
  mirror and a kept shape keep both, and `NetView::is_closed` and
  `NetView::is_open` give them out. Each net says its own, a token's net
  and a subnet by their own topology.
- **How it is drawn** (the owner's decision, 2026-11-28), in the line
  vocabulary of the libraries' Graphviz drawings (README, Lines): one
  meaning per pattern, nothing that looks nested but a nested net, and a
  quiet default. `mirror::spawn_view` gives each place entity its
  `PlaceLine` from its `PlaceSummary` and the shown net's
  `NetView::is_open`, for the canvas and every pane, the history's drawing
  included; `draw_net` breaks an outline with the edges' dash and dot,
  fitted to a whole number of periods round it (`broken_round`).
- **Where it is shown.** The inspector's overview, right after the counts,
  in one of three rows: `closed: writes from outside land only at its
  ports`, `closed: it marks no port, so nothing from outside can be put
  into it`, or `open: declared open, writes from outside land at any
  place`. Whether a net marks a port is read from its own places
  (`PlaceSummary::port`, and for a peek `wire::Topology::marks_port` or
  the core's `PlaceInfo::port`); a port listed in a subnet place's `ports`
  is the subnet's. The same row stands in the overview of the side panel's
  net, in that of a net the canvas shows from the history (from its kept
  shape), and last in a peek into a token's net, so a token's net is told
  closed or open before it is opened. A subnet place's rows leave it out,
  since the net around a subnet does not say whether the subnet declares
  itself open, and so does the status line.
- **The shield row** (the owner's decision, 2026-11-28), after the own row
  of a net inside a closed one: `shielded by {net}, closed: the program and
  the runner write nothing into it`, the nearest closed net around, as
  `ClosedRefusal::Around` names it. With no public call for it in the
  library, `Inners::shield_of` walks the views' holders outward by its
  rule; where they cannot say, the row is `shield: not known, a net around
  it is not read`.
- **`inject`.** The viewer sends none of its own: its controls send
  `step`, `start`, `stop`, `reset` and `press`, its systems only reads and
  `set_filter`, and the inspector writes nothing (§6). A host program may
  send one through `RemoteNet::request`, which forwards any method; the
  answer, as any the viewer does not read for itself, is logged, an error
  at warning level, `` `inject` failed: closed_net: `` and the runner's
  message. A refused `inject` tells nothing, so the mirror stays as it
  was. A control's `press` is the net's own, and what it writes lands at
  any place of its net.
- **In process.** The viewer writes no token into a net in process: it
  fires (`step_deep_staged`, `launch`, `distribute`), presses the loaded
  net's controls, whose handlers are inside it, and rebuilds the net on
  Reset, a whole-state act. It calls none of `put`, `extend`, `set_tokens`
  and the rest, so no refused write can reach it.
- **The conformance net** `post-office` (protocol §11): `Posts` holds a
  `Post`, which marks its `Inbox` a port and so is closed, and an `Open
  Post`, the same declared open; the office marks no port of its own and
  declares itself open, so that a host's `inject` reaches the posts.
  `tests/remote_process.rs` drives it under both runners: each post shown
  and peeked into, a host's `inject` landing at the closed post's `Inbox`
  and refused at its `Ledger`, and `Forge` failing.

## 4. Applying the protocol

### 4.1 Order and the version rule

A net process writes every notification a request causes before that
request's response (protocol §3), from one thread. Two rules follow:

- A state notification is applied when its `marking_version` is the
  mirror's plus one, and the mirror moves to it. A higher one is a gap. A
  version at or below the mirror's is stale: it applies nothing and is not
  a gap. On a pipe it cannot arrive; over a relay a `get_state` answer can
  overtake the notifications it reflects (§3.4). The stale rule landed in
  slice 5, 2026-10-05.
- While a `get_state` of a net is outstanding, its state notifications are
  **not** applied to it: they are kept, and once the response is installed
  they are applied in the order they came, by the version rule (decided
  2026-11-25, on Oleg's word, for every transport). On a pipe every line
  read before the response is already reflected in it, so each kept one is
  at or below the state's version and applies nothing, as before. Over a
  relay the stream can bring an event the worker made after it read the
  state ahead of the read's answer; until then such an event was dropped,
  and the mirror stayed behind until the net next moved. A jump past the
  next version among them is a gap, read again. Told changes of a net's
  ports are kept the same way, by the version given for the net, and a
  `fireable` is kept and set only if its version is above the state's. A
  fresh read drops what was kept (it reflects all of it), so does a
  refusal, and past 10,000 kept for one net they are dropped and the state
  is read afresh, as after a gap. An inner view's read keeps what comes for
  its net in the same way, by that net's versions. The loaded net's kept
  notifications go on the history's sequence as they are applied, once
  each. The other notifications (`reloaded`, `execution_stopped`, `idle`,
  `heartbeat`, `load_progress`, and a `nested`'s count of its holder) are
  handled whenever they arrive, as before: a `reloaded` asks for a fresh
  state at once, which supersedes the read on its way. `src/remote/held.rs`
  has the rule, kind by kind, and its tests.
- **Whether the net runs** (decided 2026-11-25, on Oleg's word). Every
  notification carries `running`, and so do the answers to `start`, `stop`
  and `step`, and a whole state. On a transport that keeps the order the
  net process wrote its lines in (`Transport::keeps_order`: a pipe, a
  socket) each is believed as it comes, as before. Over a relay, where the
  answers and the stream travel apart, a notification's `running` is
  always believed, the stream's order being the worker's, and is the
  latest word; an answer's or a state's counts only when it is at least as
  new as the word held. A higher marking version is newer, a lower one
  older; at the same version, a word held from before the request was sent
  is older, a word the stream said since is not older when it says
  stopped (so the answer counts only if it says stopped too), and the
  answer to a request sent later is newer. An answer to a request sent
  before a `reloaded` the stream has since brought does not count (an
  answer names no generation, and a Python net keeps its version across a
  reset), and a stream gap forgets the word held. A stop heard while a
  state was read is therefore applied after it. At a tie believing
  "stopped" is the safe side: if the net runs, its next line says so (both
  runners write a `launched`, an `idle` or an `execution_stopped` after
  every start, and a worker sends heartbeats), while a wrong "running"
  could stand for ever. Until then a `start` answered after its run had
  ended said running for as long as nothing more came (outside test 4).
  Only the loaded net's `running` is shown and said by answers; an inner
  net's comes with its versioned events and states alone.
  `src/remote/running.rs` has the rule and its tests.

### 4.2 Resync

A `reloaded` notification, a version gap, or a `stream_gap` from a relay
each send a fresh `get_state`, and the phase goes back to `Syncing` until it
is answered; only the response to the most recent one counts, earlier ones
are discarded. (An earlier draft also refetched when a response's
`generation` differed from the mirror's; on a pipe that cannot happen
without a `reloaded` following, which refetches anyway, so it is not done.
Over a relay the same holds once no state is read ahead of the stream,
§3.4, since 2026-11-25: a `reloaded` the stream did not carry happened
before the marker, and the state read after the marker holds it.)
A state, a version or a name the mirror cannot read applies nothing and is
a gap too. As built (slice 5): `stream_gap {reason}` is a notification that
moves no version and says nothing of `running`, its reason `unknown` when
it gives none. It writes `stream gap: <reason>` to `RemoteNet::log` and,
while live or syncing, sends `get_state` and goes to `Syncing`; before the
net is loaded there is nothing to refetch. `HttpTransport` writes it
(§3.4); no net process does. The response **replaces the mirror wholesale and
bumps the epoch**, so `build_view` rebuilds the view from scratch and every
token snaps into its slot. Diffing the old marking against the new one to
keep tokens animating across a gap is possible and not done: gaps are rare
on a pipe (a reload, or a relay that fell behind) and a snap is honest about
what happened.

### 4.3 Gaps within a place: ids the mirror does not know

`marking.places[name].tokens` is capped (200 by default, protocol §5.3), so
a place holding more knows only its oldest tokens. Firings take from the
front, where the mirror knows the ids, and produce at the back, where it
learns them; the unknown ids are in between and surface the first time a
notification names one in `consumed`, `removed` or `mutated`. The mirror
then sends `get_place_tokens` for that place and, on the response, replaces
the place's token list with the page, emitting `Removed` and `Added` for
the difference so the view adjusts without a rebuild. The response's
`marking_version` is at least the version at the time of the request and
every line read before it is reflected in it, by the same argument as
§4.1, so the page is simply installed (a label that moved also emits
`Mutated`). Until the response, notifications naming that place are applied
to what the mirror knows, the count moving with each one, and the count is
then taken from the page. One page is asked per place at a time, and a page
that arrives while a `get_state` is outstanding is dropped, since the state
will cover it.

### 4.4 Both firing shapes

Both runners report a firing as `launched` then `distributed` (the Python
one since 2026-10-04); one `fired` is a one-piece runtime's shape, legal in
protocol version 1 and sent by neither runner, and still decoded
(protocol §6.3). The mirror translates each
to the `petritype::Event` of the same name and the view's existing match
does the rest: `fired` goes through `Apply::consumed` then
`Apply::produced`, exactly like a local inline firing. `failed` becomes
`Event::Failed` with `restored` and `consumed`, which the view already
animates. The protocol's `duration_ms` is kept for the inspector only.

Under Repeat Step the two shapes look different without help: a local or
Rust firing shows the consumed tokens travelling in, then the body running,
then the produced tokens travelling out, while a one-piece `fired` arrives
after the fact with both halves at once. **Decided:** a `fired` applied
while a step is under way (§5) delays the produced tokens' tween by the
consumed tokens' travel time, so the playback reads as in, then out. The
mechanism is a `delay` on `Tween`, counted within `elapsed`; zero
everywhere else, so nothing changes for the local source or under Activate.
**Settled in slice 3:** the delay applies to every token a remote firing
sends out of its transition while the stepper is `Requested` or
`Absorbing` (§5), not to a `fired` alone. A Rust body that returns at once
has its `launched` and `distributed` (or `failed`) read in the same frame,
the step's answer follows them on the same pipe, and without the delay its
outputs would leave while its inputs were still arriving. **Settled after
the first run on screen (slice 4a):** a token is not drawn while its tween
waits. Drawn, it sat on the transition's label with its inputs still on
the way in, which read as the output appearing before the input.
**Settled when a viewer first attached to a program that fires its own net
(2026-11-18):** outside Activate, the delay also applies to a remote `fired`
that no step here asked for. Such a net tells every firing in one piece,
and with no step under way both halves moved at once, which read as one
token drawn twice. Under Activate nothing waits, as before.

## 5. Driving the net process

The run modes keep their names and meaning; a remote source asks the net
process to do what the local source does itself. The local systems in
`run.rs` and `reset.rs` run only when `NetRes` exists, their remote
counterparts only when `RemoteNet` does.

| control | local (today) | remote |
|---|---|---|
| Step | one deep step, `Net::step_deep_staged`: a firing inside is made inline; the net's own turn, its selector's choice, is `launch`ed, its body on a thread, then `distribute`d | one `step` request; animate from what it causes |
| Repeat Step | as Step, waiting for each animation | `step`, wait for its response and the animation, then the next `step` |
| Activate | one deep step's turns a frame: a firing inside, inline, or the net's own turn, a sweep of launches of the net's choice | `start` on entering the mode; `stop` on leaving it; `execution_stopped` drops to idle |
| Reset | rebuild from `NetFactory` | one `reset` request; `reloaded` then `get_state` rebuild the view (§4.2) |
| Executor, Generation | as today | not used: bodies run in the net process; `generation` comes from the protocol |

How long a step's animation plays, which Repeat Step waits for, is the
speed control's to set, for either source (§3.9): every token move takes
`Pace`'s time, whatever its length.

**Inner nets, in process.** A net whose places hold nets (its tokens'
nets, or the subnet of a subnet place) moves inside too, as the core's
sequential driver moves it: every Step, and every step of Repeat Step, is
one deep step of the net,
`Net::step_deep_staged`, in the order each place's stepping rule gives
(protocol §12.3): the nets of the inner-first places first, the default,
then the net and the nets of its take-turns places in turn, then the nets
of its outer-first places; a passive place's nets are never entered. A
firing inside is inline and in one piece, its events lifted into the outer
log; Repeat Step then rests a step's tween before the next, since a firing
inside may have nothing on the canvas to wait for. The net's own turn hands
back its selector's choice, which the stepper launches and animates.
Repeat Step goes idle when the deep step finds nothing to fire. Activate
takes one deep step's turns a frame: a firing inside is that frame's,
inline, where the core's concurrent driver launches the inner nets'
firings beside the net's own (still to decide); the net's own turn is
that driver's launch sweep (the owner's decision, 2026-11-28), the deep
step's choice and then `Net::choose` after each launch until it chooses
nothing; and it goes idle when nothing is chosen and nothing is in
flight. A choice that cannot be made (a `NaN` priority, a selector's
answer it was not offered) fires nothing, and either mode goes idle on it
with a warning, as a runner answers such a `step` with an error and stops
a running net. A remote net moves inside in the process (protocol §12.3).

**Step and Repeat Step.** `StepPhase` gains a variant, `Requested`: a
`step` has been sent and the net process has not yet said which transition
it chose. From there a `launched` (either runner) or a one-piece `fired` names the
transition and moves to `Absorbing(t)`; a `distributed`, or the delayed
half of a `fired`, moves to `Settling(t)`; `failed` moves to `Settling(t)`
with the failure flash; a response saying `fired: false` goes back to
`Ready` and, under Repeat Step, to idle, as a deep step that finds
nothing to fire does locally. `derive_transition_states` already lights `Absorbing` and
`Settling` as `Selected`, so the chosen transition is shown as it is today.

As built (slice 3): the stepper learns the transition from the
`PetritypeEvent` messages the mirror emits, read by the remote step system
in the frame after they were applied, never from the `step` answer, which
only says whether anything fired. The messages read in the frame after the
request went out were emitted before the process could have answered it and
are ignored. A one-piece `fired`, or a `distributed` or `failed` read while
the inputs are still travelling, marks the step landed, and `Absorbing`
then goes straight to `Settling` without `Running`; otherwise `Running(t)`
ends on the `distributed` or `failed`, or on the mirror's in-flight flag
clearing, so a missed message cannot wedge it. An answer saying a
transition fired whose events never arrive (a resync rebuilt the view and
dropped them) goes back to `Ready`, but only once the frame after the
answer has been read: a runner writes a firing's notifications and the
answer together, and the events they became are read one frame later, so
giving up in the answer's own frame would abandon every step whose body
took longer than a frame. A connection that closes while a step is asked
goes back to `Ready` too. A `step` before the connection is live sends nothing and
drops the mode to idle.
Both runners show the transition while its body runs, as the local source
does: each sends `launched` as the body starts (the Python one since
2026-10-04; before that a Python firing was one notification afterwards).
The heartbeat's `executing_transition` is shown in the inspector and not
used to drive the view, at thirty seconds it is too coarse.
`python_slow_body_is_in_flight_at_once` in `tests/remote_process.rs` pins
this against the real Python runner.

**Activate.** Both runners fire one transition at a time under `start`, so
Activate on a remote net is sequential where the local Activate launches a
sweep every frame; what it looks like is the net process's pace. A `"24/7"` net emits `idle` and keeps running until the user leaves
the mode, which sends `stop`. Leaving a mode while a body is airborne lets
it land and be shown, as locally. When the mode drops to idle because the
process stopped on its own (`execution_stopped`) or refused to start, no
`stop` is sent; entering Activate before the connection is live goes
straight back to idle.

**Reset.** On a remote net, Reset is on whenever the connection is live:
the protocol's `reset` rebuilds from the net process's own factory and the
same parameters, and the protocol has no "resettable" flag to consult. The
local rule (declared resettable, and a `NetFactory` present) is unchanged.
Reset drops the mode to idle and the stepper to `Ready`, as today. Under
Activate the `stop` that leaving the mode sends follows the `reset`, which
has already stopped the old net; it is harmless and not worth ordering.

**Read-only** (2026-10-07). With `ViewMode::ReadOnly` none of the above is
driven: the four systems per source (`activate` and `step`, and the two
`reset`s) have a run condition that is off, so a remote net is never sent
`step`, `start`, `stop` or `reset`, whatever sets `RunMode` or calls
`request_step`. A small system drops a pending single step each frame, so
a request made read-only is ignored rather than fired later. Completions of
firings already launched are still distributed (a local net) and every
notification is still mirrored. The bar does not spawn Step, Repeat Step,
Activate or Reset, `Space`, `Right` and `R` are not read, and the status
line shows `mode: read-only`.

## 6. Inspector, status line, tooltip

- **Overview.** Counts of places, transitions and edges, then whether the
  net is closed or open (§3.17), `fired`, the mode, for both sources.
  Local only: tie-break, resettable, executor. Remote
  only: `source: remote`, the runtime and its version, the net's name,
  generation, version, the connection phase (with `, the net is busy`
  after it while a busy net's answer stands, §3.4), the last heartbeat's
  `executing_transition` and when its body started. The panel refreshes
  on `RemoteNet::revision`, which moves with what the version does not
  say: the phase, a busy net's words, a heartbeat, `running`, a token's
  value.
- **Place.** Name, type name, count, its key names, the tokens oldest
  first (up to 50, of the mirror's known prefix), readers and fillers from
  `edges()`, a keyed edge with its filter (`Migrate Forest Wetland
  (TakeWhere class in {Bird})`). Same for both. While the token filter is
  active the count says how many are hidden (`count: 2 (1 hidden by the
  token filter)`), and the tokens listed are the matching ones under
  `Tokens (1 hidden)` (§3.6). Under a projection the count is the
  process's, `count: 1 of 2 match, projected`.
- **Transition.** State, enabled, in flight, times fired (`FiringStats`,
  built from `PetritypeEvent`, which both sources emit), last failure,
  inputs (a keyed one with its filter, `Forest (TakeWhere class in
  {Bird})`; one that accepts an empty place by its kind alone,
  `Promotions (Drain)`, §3.10), outputs; `priority` when known; `detachable` and `params` when
  the source has them; the `detail` rows (Python's `function_name`,
  `signature`, `docstring`; Rust's `params`, `detachable`) as plain key
  and value rows, which the viewer shows and never depends on (protocol
  §5.1).
- **Token.** Place, its keys (`species: Robin`, one row each, in
  declaration order, above the label), its colour (`colour: #d94f4f`; for a
  net in process, inner nets included, `colour: the theme's, a net in
  process gives none` from slice 9 until 2026-10-16, when a net in process
  gained token styles: a token with a colour from either source says it,
  one without says nothing, slice 14) and label for both. A token the
  token filter hides is never shown: the selection refuses it, and the
  panel says `This token is hidden by the token filter.` in the frame
  before it does. Then: locally, the JSON through
  `local()` with the crate's `serde` feature, as today; remotely,
  `get_token`, requested when the selection lands on a token not yet in the
  cache and shown when its response arrives, `kind: "json"` pretty-printed
  under `JSON` or `kind: "text"` as it is under `Value`; `fetching the full
  value...` until then.
- **Status line.** `fired`, `state` (the version), the mode, `in flight`
  for both; a remote source that is not live shows its phase instead, then
  the mode (`loading   mode: idle   F: fit`, `closed: load failed: ...`).
  The phase is named without the net, which the overview shows. While an
  inner net is shown (§3.5) the line begins with the breadcrumb,
  `transit > Depot/#17/cabin`, then the notice if there is one (`inner net
  gone: reset`, `projection refused: ...`), then for a moment the
  outer firing that touched the inner net (`outer: Board Depot`), counts
  its firings `fired: 0 inner | 1 outer`, and says `Backspace: up` before
  `F: fit`. Since slice 9 the breadcrumb lists every level, `transit >
  Depot/#17/cabin > Door/#3/luggage`, and a net in process's starts at its
  first level, `Desk/#0/`. While the token filter is active the line says
  `filter: class in {Mammal}` before those last hints, with `, projected`
  while the connection projects the net, and the banner stands just before
  it (§3.6). For three seconds after a press the net did nothing for or
  refused, the line says so after the notice, `Change: Change is not
  fireable` (§3.11, slice 14).
- **Nested nets** (§3.5). The overview of an inner net adds `inside:` the
  outer net, `address:` its path, its steps as the breadcrumb writes them
  (`address: Depot/#1/cabin`), `nested id:`, `template:` and
  `Backspace: up`; a net in process's, `source: in process` and `inside:`
  its levels. A place that holds nets says `holds nets: yes` and, under it,
  its stepping rule in plain words, for a remote net and one in process
  alike (since slice 15; until then, for a passive place, that an outer
  body steps its nets): `stepping: inner first: its nets fire until they
  rest, then this net`, `stepping: take turns: its nets and this net fire
  in turn`, `stepping: outer first: its nets fire when this net has nothing
  to fire`, or `stepping: passive: only a body or the program steps its
  nets`. A remote rule this viewer cannot read shows no rule. A token
  that holds nets says how many tokens they hold under its place, `inside:
  3 tokens`, the number its badge shows (since slice 21), and lists them
  under `Inner nets`, one row each, `cabin: 3 tokens, template Cabin` (`(the panel's)`
  after the one the side panel shows, when there are several), each row
  with Descend, Window and Panel buttons of its own (slice 9: Descend shows
  that net on the canvas, Window opens it in a window, Panel unfolds the
  side panel on it; each chooses it for the panel; Descend and Window dim
  when they would do nothing), then `Enter: descend`, or why not: a
  transport that cannot name an inner net that it needs one that can, a
  token of the panel's net that it is descended into from the canvas. A token of an inner net the canvas shows
  is a token like any other, at any depth.
- **Peek** (§3.5). Under that, for a token the canvas could descend
  into, what the peek into the net the side panel shows for it (its first
  by default) found, under `Inside cabin`; a net in process is read on the
  spot: one
  row per place with its count (`Door: 3`, `Seats: 0`, ..., every place,
  in topology order), then `fireable: Sit, Stand` or `fireable: none`,
  then whether that net is closed or open, in the overview's words
  (§3.17); `peeking inside...` until the answer comes, and `inner net gone` if it
  was answered `unknown_net`. The rows refresh on `RemoteNet::revision`,
  which a peek's answer moves.
- **The side panel's selection** (§3.5). After a click in the side panel
  the inspector describes the panel's inner net: its overview (`Inner
  net`, places, transitions, whether it is closed or open, `inside:`, `address:`, `nested id:`, `fired: 3
  inner | 5 outer`, `Click a place or transition in the panel.`), or the
  place, transition or token selected in it, read from that view's mirror
  (a token's value asked with `get_token {nested_id}`; a transition notes
  that `times fired` counts the canvas's net). The canvas's token filter
  does not apply there. The next click on the canvas gives the inspector
  back to the canvas's selection.
- **Tooltip.** Names, counts and states come from `NetReader`; a token that
  holds nets adds the count its badge shows, `3 tokens inside` (since slice
  21), then `holds cabin (3 tokens)`, or while a current peek knows
  them the counts of the places with tokens, `holds cabin: Door 3 | Doors
  Open 1` (`|` for the brief's `·`, which the bundled font lacks); one that
  holds several names them, `holds cabin, luggage`, then a line each,
  `cabin: Door 3` or `luggage (2 tokens)`. Over the filter bar's dim
  Project button it says why the projection would do nothing. Over a
  button of the bar that answers to a key, once the pointer has rested on
  it for 400 ms, it names the key, and for a dim Reset why it is dim on
  the lines after (§3.9). A place reads
  `matching / count` and `n hidden by the token filter` while the filter is
  active; a hidden token is never under the pointer.
- **Overview.** While the token filter is active, `token filter: class in
  {Mammal}`.
- The inspector stays read-only. Enable and disable, `inject` and
  `set_param` are the same two requests or `Command`s on either source and
  are a separate change. Corrected 2026-10-16 (slice 14): a press of a
  control the net declares is the way a net is driven from the viewer
  beyond the bar (§3.11), the net's own code deciding what it does;
  `inject`, `enable`, `disable` and `set_param` from the inspector stay
  future.

## 7. What stays

- `NetRes(Net)` and the local path, unchanged for a Rust net compiled into
  the app; the parcel demo keeps running that way and its tests keep
  passing through slice 1 (§9) without edits beyond helper signatures.
- The layered layout, the camera, the theme, the token animation,
  `PetritypeEvent`, `FiringStats`, `Selection`.
- `MirrorPlugin` stays headless. The remote source is tested under
  `MinimalPlugins` against `ScriptedTransport` and the in-process `Owner`,
  so the tests need no child process; the process tests (§9, slice 4) run
  only when a runner is there, and pass with a message otherwise. The HTTP
  transport is tested against a fake control plane on a local socket (§9,
  slice 5).

## 8. What the remote state must carry, and does

Bevy shows things the server's version 0 contract never sent. Version 1
carried each of them, and version 2 (since 2026-11-21) carries them still,
an inner net's path as a list of steps and a place's `stepping` in place of
`passive`; the last two rows are what it does not.

| shown in Bevy | protocol field |
|---|---|
| disabled transition (grey, dashed) | `transitions[name].enabled`, `toggled` |
| fireable transition | `transitions[name].fireable`, the `fireable` notification |
| in-flight transition (gold) | `transitions[name].in_flight`, `launched` / `distributed` (both runners) |
| current priority (inspector) | `transitions[name].priority?` |
| failed firing (red flash, tokens travelling back) | `failed {restored, consumed}` |
| token identity across frames | stable token ids within a generation |
| token labels | `label` on `marking`, `fired`, `distributed`, `added`, `mutated` |
| token colour (its fill, ringed in the theme's token colour, §3.7) | `color?` on token entries, the fourth element of `produced`, `added` (and a `mutated`'s, read if sent); nothing local has one |
| a token's count (its badge, tooltip and inspector): the tokens its nets hold | `nets[].count` on token entries (`get_state`, `get_place_tokens`, `get_token`), kept from `nested` (§3.5) |
| a place whose tokens hold nets, and its stepping rule (inspector) | `topology.places[].nested`, `stepping` |
| the inner net shown, and where it is now | `get_state {nested_id}`: its own state with `path`, `nested_id`, `template`; `nested.path` as it moves |
| what fires inside the inner net shown | `nested` around `fired`, `launched`, `distributed`, `failed`, ..., with the inner `marking_version` |
| several inner nets followed at once (canvas, side panel, windows), each by its own version | one `get_state {nested_id}` per inner view; `nested` routed by `nested_id`, the inner `marking_version` per net |
| inner nets at any depth, and the breadcrumb of every level | `get_state {nested_id}` of a net a token of an inner net holds; one `nested` wrapper whatever the depth, with the innermost `nested_id` and the full `path` |
| a token's other nets (inspector rows, the panel's choice, the tooltip) | every entry of `nets` on a token entry |
| an inner net gone, and the views on it closing | `unknown_net` answering a read of it; an outer `reloaded`; an outer `removed` of its token; `get_state {nested_id, token_limit: 0}` after a firing took its token |
| a peek: an inner net's counts and fireable transitions | `get_state {nested_id, token_limit: 0}`: `marking.places[].count`, `transitions[].fireable`; asked again when a `nested` moves its version |
| the outer firing that touched an inner net, and where | an inner `added`, `removed`, `mutated` or `param_changed` between an outer `launched` and its landing, or before an outer `fired` in one piece; the inner place it names |
| a token's keys (inspector), the token filter, the filter bar's keys and values | `topology.places[].key_names`, `keys` on token entries, `added`, `mutated` and the fifth element of `produced` (§3.6) |
| a key's values over the whole net, when the mirror knows only some tokens | `distinct {key}` (§3.6) |
| a keyed edge (dashed) and its filter (inspector) | `kind: "take_where"` / `"mutate_where"` with `filter` |
| an edge that accepts an empty place (hollow arrowhead) and its kind (inspector) | `kind: "drain"` / `"survey"` (§3.10) / `"read_all"` (§3.15) |
| a read edge (dotted; a read-where a dash and a dot by turns) and its kind and filter (inspector) | `kind: "read"` / `"read_where"` with `filter` / `"read_all"` (§3.15) |
| a port dotted and the other places of a net declared open dashed, on any net drawn | `topology.places[].port` and `topology.open`, in each net's own topology (§3.16, §3.17) |
| the ports an edge reaches, written beside it and listed by the inspector | `edges[].reaches` (§3.16) |
| whether a net is closed or open (overview, the side panel's net, a peek) | `topology.open` and `topology.places[].port`, in each net's own topology (§3.17) |
| a projection: only the matching tokens told of, and every count true | `set_filter {filter}` and `set_filter` without one, each followed by `get_state`; `matching` on a place's marking and a page; `hidden {kind, place}`; `get_state {token_limit: 0}` when an `added`, a `removed` or a firing's lists leave the counts in doubt (§3.6) |
| over HTTP: inner nets, and this viewer's projection | `path` and `nested_id` on the server's routes; `client=` on the stream, the projected reads and `POST /filter`; the stream's `projection {net_id, filters}`, each `{nested_id?, filter}` (§3.4, §3.6) |
| tie-break, resettable, executor (overview) | local only |
| the chosen transition before its body runs | local and Rust only (§5) |

## 9. Order of work

Slices, each with tests, each approved before it starts:

1. **`NetReader` over the local source alone.** `Epoch`, `PlaceSummary`,
   `TransitionSummary`, `Layout::compute_from`, `ViewIndex::epoch()` in
   place of `topology_counter()`, the local systems gated on `NetRes`. No
   change in behaviour: the existing tests pass. `serde` and `serde_json`
   come with slice 2, which is the first to use them. Done 2026-10-03.
2. **The remote mirror.** `remote/wire.rs` (the client's lenient reading of
   the protocol: `detail` as a free value, `produced` entries of three or
   four elements, optional `color` and `type_name`, unknown fields
   ignored), `Transport`, `ScriptedTransport`, `RemoteNet` with the phases
   of §3.2 and the rules of §4, `NetReader` answering from it, the view
   built and kept from a remote net. Headless tests over the scripted
   transport and over the in-process `Owner`: connect, build, both firing
   shapes, failed, added, removed, mutated, toggled, the version gap, the
   reload, the capped place, a wrong protocol version, a failed load.
   Done 2026-10-04. Settled on the way: the startup check is a `Startup`
   system, `check_source`, ahead of the first pump and `build_view`; the
   `load` answer sends `get_state` only if the `reloaded` before it has not
   already; an error answering `get_state` closes the connection, since
   nothing can be mirrored without it; and `RemoteNet::request` sends any
   request by hand, reading the answers to `get_state`,
   `get_place_tokens` and `get_token` as the mirror's own, which is how the
   tests drive `step`, `reset` and `inject` before slice 3.
3. **Driving.** Step, Repeat Step, Activate and Reset over the protocol
   (§5), `StepPhase::Requested`, the `Tween` delay, `get_token` and the
   inspector and status line rows of §6. Headless tests for each mode's
   request sequence and phase sequence. Done 2026-10-04. Settled on the
   way: the stepper learns the transition from the mirror's events rather
   than the `step` answer (§5); the `Tween` delay covers every token a
   remote firing sends out while its inputs may still be travelling, so a
   fast Rust body is played in two halves too (§4.4); no `stop` follows a
   process that stopped by itself; and a failed `get_token` is not asked
   again in its generation (§3.3).
4. **The child process.** `ChildTransport`, `RemoteNet::spawn`, an
   `examples/remote.rs` that takes `--net NAME`, `--param k=v` and the
   command after `--`, and README sections for spawning the Python runner
   (`uv run --directory ../petritype python -m petritype.runner --module
   tests.protocol_nets.parcel_distribution`) and the Rust example binary
   (`../petritype-rs/target/debug/examples/parcel_runner`). Process tests
   run only when `PETRITYPE_RUNNER_BIN` or `PETRITYPE_PYTHON_RUNNER` is set,
   and skip with a message otherwise. This is the first watchable
   mix-and-match result. Done 2026-10-04. Settled on the way: the Rust
   runner's tests also run, without the variable, when
   `../petritype-rs/target/debug/examples/parcel_runner` has been built,
   so a plain `cargo test` in a checkout beside petritype-rs exercises a
   real child; the Python runner stays behind `PETRITYPE_PYTHON_RUNNER`,
   since `uv` and the Python checkout are not assumed. The process tests
   run the app in real time (`TimeUpdateStrategy::Automatic`, five
   milliseconds between updates, a minute's patience) and share one body
   per test between the runners: going live, Repeat Step and Activate to
   the end of the conformance net, Reset, and two single steps; the
   transport itself is tested against `cat` and `sh`, which need no
   runner. A process that exits at once usually closes the connection on
   the first `send` (a broken pipe) rather than on `receive`; either way
   the phase is `Closed` with the reason. Once in testing a `send` to a
   process that had exited succeeded: the likely cause is that on macOS
   the standard library makes a pipe close-on-exec only after making it, so
   a child spawned at that moment by another thread inherits the other's
   pipe ends. The process tests, which spawn in parallel, therefore assert
   nothing that depends on a pipe closing exactly when its process exits. The example's `--param` reads a
   value as JSON when it parses and as a string otherwise.
5. **HTTP and server-sent events** through petritype-server (§3.4), once
   the server speaks version 1. Done 2026-10-05: `HttpTransport` and
   `RemoteNet::connect_http` behind the `http` feature,
   `Transport::skips_handshake`, the `stream_gap` notification (§4.2), the
   stale rule (§4.1), and the `remote` example's second form, `--server URL
   --net NET_ID` with the token in `PETRITYPE_TOKEN`. Headless tests in
   `tests/remote_http.rs` against a fake control plane in the test crate
   (`tests/control_plane`: a `TcpListener`, a minimal HTTP/1.1 reader, a
   router each test scripts, a record of every request, and event streams
   the test writes into, closes or refuses; no dev-dependency): going live
   without a handshake, notifications over the stream, the hold rule, its
   limit and its baselines, the stale rule, error answers, the host's
   own events and other nets, reconnects and gaps, refusals, route shapes
   and percent-encoding, and a slow `step` beside a `get_token`. One more
   runs against a real server when `PETRITYPE_SERVER_URL`,
   `PETRITYPE_NET_ID` and `PETRITYPE_TOKEN` are set, and passes with a
   message otherwise. Settled on the way: the hold rule's two baselines,
   both the latest version rather than the highest (§3.4), with a test that
   an answer that changed nothing is handed over at once on a quiet stream
   and one that a step's answer is still held after the net's versions start
   over;
   the stream thread starts on the first `send` or `receive`, so
   construction sends nothing; the reconnect wait goes back to a second
   whenever the worker's events arrive, which gives both a second's wait
   after a dropped stream and the doubling while the worker is unavailable;
   a `worker_unavailable` is reported as a gap when the stream reopens, not
   when it arrives, since a refetch while the worker is unreachable would
   be refused `worker_unreachable` and close the connection; a 401 on any
   route ends the transport, while a 403 on a request is only its error;
   every state-changing answer, held or not, is handed over after the
   notifications read in the same call; a marker with no `current_seq` on a
   first connection leaves the cursor unknown, so the next connection skips
   the replay again; and a 2xx body that is not JSON is an `internal`
   error.

6. **Nested nets** (§3.5), phase 4 of nets as tokens. Done 2026-10-09:
   the wire's `nets`, `nested`, `passive`, the inner state's `path`,
   `nested_id` and `template`, and the `nested` notification; the badge
   from either source (`NetView::inner_count`, `inner_nets`, `InnerNet`,
   `TokenView::inner_count`, `PlaceSummary::nested` and `passive`), drawn
   in the theme's `badge()` colours; `RemoteNet::descend`, `ascend`,
   `address`, `outer_net_name`, `template`, `breadcrumb`, `notice` and
   `descend_blocker`; `Transport::addresses_inner_nets`; `Enter`,
   `Backspace`, the Descend and Up buttons, the breadcrumb, the inspector's
   rows and the camera's refit. Headless tests in `tests/nested.rs` (the
   count kept from `nested`, a landed token read for its nets, descend and
   ascend, what is applied and ignored inside, the inner gap, paging with
   the nested id, the ways back up, Step and Reset staying outer, the
   refusal over a transport that cannot address an inner net, the Rust
   runner's state machine in process over `transit`, the core's example
   included by path with `#[rustfmt::skip]` so that `cargo fmt` here never
   touches petritype-rs, and a net in process with a nested place),
   in-crate tests of the panel, the status
   line, the keys and buttons and the badge entity, one over HTTP against
   the fake control plane, and a process test against the Rust runner's
   `transit` (three boardings badged, a descent by the mirror's nested id, a
   `Sit` seen inside, back up, the badge at three). Settled on the way: the
   scope, so that answers asked of one net are never read as another's; the
   epoch's `sync` counting on across a change of net, since an inner net's
   generation is 1; a token arriving in a nested place read with `get_token`
   for its nets; a `nested` touching a token dropping its fetched value; a
   restored token read again; the inner `fireable` applied only once the
   inner state is in; and `>` in the breadcrumb.

7. **Keys and the token filter** (§3.6), phase 4 of token keys. Done
   2026-10-09: the wire's `key_names`, `keys` (token entries, `added`,
   `mutated`, five-element `produced`), keyed edges with their filters,
   `hidden`, and the `query` and `distinct` answers; `NetView::keys`,
   `distinct` and `matches`, `PlaceSummary::key_names`; `TokenFilter`,
   `FilteredOut`, `HiddenTokens`, `FilterBar` and `FILTER_BAR_WIDTH`;
   `RemoteNet::fetch_distinct`, `distinct_answer`, `knows_every_token`,
   `query` and `query_answer` (`QueryAnswer`, `QueryMatch`); the filter bar,
   `K` and the Filter button, the banner, the `matching / count` labels, the
   status line's `filter:`, the tooltip's and the inspector's rows, the
   dashed keyed edge, and the camera's fit beside the bar. Headless tests
   in `tests/keys.rs` (keys from a state, a `fired`, an `added` and a
   `mutated`; `hidden` moving the version and the count; keyed edges and
   their filters, drawn; the `Mammal` tab and its counts, toggles, `all`
   and clear; tokens judged as they arrive and change; the composition with
   a `ViewFilter`; the refused and the dropped selection; `distinct` from
   the mirror and from the process; a `query`; the Rust runner's state
   machine in process over `wildlife`, the core's example included by path,
   through a migration; and the same net in process), in-crate tests of the
   wire, the panel, the bar, the banner and its click, `K`, and the hidden
   token's visibility, and a process test against the Rust runner's
   `wildlife` (the spec's done-when), which skips when the example binary
   predates the keys or the net's second edition. Settled on the way: hidden tokens keep their entities;
   tabs mode drops the key's clause; the projection deferred; `|` for the
   banner's `·`.

8. **Inner views** (§3.5), four ways to look at an inner net. Done
   2026-10-10: the connection keeps the outer mirror and any number of
   inner views (`open_inner`, `close_inner`, `inner_views`,
   `inner_status`, `inner_address`, `inner_breadcrumb`, `inner_fired`,
   `outer_touch`, `inner_net_view`, `fetch_inner_token`, `shown_inner`,
   `InnerViewId`, `InnerStatus`, `OuterTouch`), with `nested` routed to the
   view of its net and the outer mirror live throughout; `descend` and
   `ascend` on top of them (ascend fetches nothing); `RemoteNet::peek`,
   `peek_answer`, `peek_is_current`, `peek_gone` and `Peek`; panes (`Pane`,
   `InPane`, `PANE_SPACING`, `PaneCamera`, `PANE_LAYER`, `PANE_EDGE_LAYER`,
   `PaneGizmos`, `PaneEdgeGizmos`), the side panel (`SidePanel`,
   `SIDE_PANEL_WIDTH`, `P`, the Panel button, `PaneClick`), inner windows
   (`InnerWindows`, `InnerWindow`, `OpenInnerWindow`, the Window button),
   the double-click (`DOUBLE_CLICK`), the lit or dim Descend and Window
   (`Hovered`), and the outer touches (`OuterNotes`, `OuterFlash`,
   `OUTER_NOTE_DURATION`, `OUTER_FLASH_DURATION`, `Palette::firing`).
   Headless tests in `tests/nested.rs` (two views following their own nets
   while the outer mirror stays live, a gap in one, holds; a view closing
   on `unknown_net`, an outer reset, a removal and a firing that keeps its
   token, with the panel and the window falling back; a token taken and put
   back keeping its view; the panel folded, unfolded, following the
   selection, its pane drawing the view and a click in it; the
   double-click; the peek's single request and its refresh; the window
   registry; the outer firing named and flashing in the panes and on the
   canvas, the split count, a firing in one piece and an inject; the
   refusals over a transport that cannot name an inner net), in-crate tests
   (the lit and dim buttons and `P`, the Window button's refusal, the
   status line, the inspector's peek and panel rows, the tooltip's counts,
   a window the user closes), one over HTTP against the fake control plane
   (every inner view refused), and four process tests against the Rust
   runner's `transit` (a descent by double-click, the panel showing the
   cabin while the city steps and naming `Board Depot`, the peek's counts
   for the bus, a window on the ferry while the canvas shows the bus).
   Settled on the way: the outer mirror kept live (ascend fetches
   nothing); pane entities reuse the canvas's components, marked `InPane`;
   panes far apart in the world and on layers of their own; a change of
   the inner net before a one-piece `fired` claimed by it, since the Rust
   runner's example binary reports a step that way; `param_changed` counts
   as a touch; `P` for the panel.

9. **Six follow-ups**, 2026-10-12. The projection (§3.6:
   `TokenFilter::projected`, `TokenFilter::projection`, `RemoteNet::project`,
   `is_projected`, `can_project`, `Transport::sets_filters`,
   `NetView::projected_matching`, the counting rules and the count read, the
   Project button and its tooltip, `projected` on the banner, the status
   line and the inspector). Inner views of a net in process (§3.5: the
   crate's `LocalViews` and the `InnerNets` parameters every presentation
   reads through, `Mirror::from_local`, the outer log's `Nested` events
   routed to the views, `Net::step_inside` in the local run modes, §5).
   Deeper than one level (`open_inner_net`, `inner_parent`,
   `inner_net_blocker`, the canvas's stack, `ascend` one level, the tree of
   views, routing and touches at any depth, the breadcrumb of every level).
   A token's other nets (`descend_net`, `descend_net_blocker`,
   `SidePanel::choose` and `chosen`, the inspector's rows and buttons, the
   tooltip). Panning and zooming the panes (`PaneAim`, `PaneView`, the wheel,
   the pinch, drags and `F` routed by the pointer). Token colours (§3.7:
   `NetView::colour`, `TokenColour`, a `mutated`'s colour read). Headless
   tests in `tests/keys.rs` (the `set_filter` traffic on toggle, change, off
   and clear; `hidden`, a crossing and a short firing under the projection,
   with the count reads; the projection on the Rust runner's own lines over
   `wildlife`, in process), `tests/nested.rs` (a net in process: the panel,
   a window, Repeat Step moving the net inside, a descent by double-click,
   two levels down with the panel a level below the canvas; two levels
   over the scripted runner with the breadcrumb, routing and the badge a
   level up, ascending a level at a time; a child view closing with its
   parent and with its own token; a token's second net chosen for the panel
   and descended into), `tests/remote.rs` (colours from a state, a produced
   entry, an `added`, a `mutated`, an unreadable one; none in process),
   `tests/remote_http.rs` (the projection refused over HTTP), in-crate tests
   (colour parsing and the drawn fill and ring, the pointer's choice of
   camera and the pane zoom and pan arithmetic, the Project button's lit
   rule and its reasons, the inspector's rows for several nets and for a
   projected place, the tooltip's lines, the local views following a token
   that moves, waiting while a body holds it, going on a removal and on a
   reset), and two process tests against the Rust runner (the projection
   over `wildlife` through a migration of the hidden robin; a second level
   of `transit`, which says that no cabin token holds a net and leaves the
   depth to the headless tests). Settled on the way: every change of the
   projection reads the whole state again (below); a firing's short lists
   doubt the counts as a crossing does; `OpenInnerWindow` keeps naming a
   token of the loaded net; the canvas is built again before the drain and
   at the end of a frame, so that a descend asked mid-frame is drawn in the
   same frame; Repeat Step rests a tween after a firing inside.

10. **Tokens on the edges, a speed control, key tooltips** (§3.8, §3.9),
   2026-10-13. `src/route.rs` (`arrow`, `edge_arrow`, `route_in`,
   `route_out`; `boundary`, `Shape` and `CURVE_SEGMENTS` moved there from
   the renderer), `render::drawn_arrow`, the mirror's `Inbound`; `Tween`
   as a path (`Tween::along`, `corners`, `points`, `is_straight`, `length`,
   `MAX_POINTS`); `Pace`'s doubled defaults and `Pace::set_step_tween`,
   with `DEFAULT_STEP_TWEEN`, `DEFAULT_ACTIVATE_TWEEN`, `MIN_STEP_TWEEN`,
   `MAX_STEP_TWEEN` and `STEP_TWEEN_NUDGE`; the Speed button and its panel
   (`src/speed.rs`, `SpeedPanel`), `slower` and `faster`, the key table
   (`controls::KEYS`), one press path for a button and its key
   (`BarActions`), and the key tooltips (`KEY_TIP_DELAY`, `button_tip`).
   Headless tests in `route.rs` (a forward edge straight between the two
   outlines; a back-edge's midpoint off its chord by the bow; a consumed
   token's route from its slot through the arrow's start and tip to the
   centre, a produced one's the reverse; a ghost's leg; an edge the layout
   lacks; the renderer's points for every edge of a drawn net equal to the
   mover's; a firing's tokens moving through them, the curve whole),
   `view.rs` (even pacing and the ease over the whole move, two points as
   before, a move's time whatever its length, a path over capacity),
   `run.rs` (the ratio kept, the clamps), `speed.rs` (the track's
   arithmetic), `controls.rs` (Speed opening its panel; `slower` and `faster`, their
   buttons and keys, by 100 ms within the bounds, read-only too, with a
   move under way keeping its time; the track by a click and a drag; the
   number and the thumb following `Pace`, a change from code included; the
   key tooltips' 400 ms, the dim Reset's reason under its key, Activate's
   nothing, moving off; every key named, and doing what its button does),
   `tests/mirror.rs` (a short straight move and a long curved one taking
   the same time; a change of pace applying to the moves after it) and
   `tests/nested.rs` (the side panel's tokens on the arrows of its own
   drawing). Settled on the way: the geometry in a module of its own; the
   renderer reading its nodes' local translations; `Tween` kept `Copy`; a
   route kept when its slot moves; Speed after Reset; right is faster; the
   slider rounding to 100 ms; one press path; Speed's tooltip naming both
   keys; the dim Reset's reason waiting with its key (below).

11. **Edges on empty places** (§3.10), on petritype-rs slice 22,
   2026-10-14. The mirror's `drain` and `survey`, a drain doubting the
   counts under a projection as a `take_all` does, the hollow arrowhead
   (`render::Arrowhead`, `draw_edge` and `edge_colour`, drawing into a
   `GizmoBuffer` so that a test can read the lines back), and the
   inspector's kind names. In-crate tests: the mirror reading both kinds,
   dropping a filter sent with a drain and reading an unknown kind as a
   plain edge; the head of a drain and of a survey closed with nothing
   inside, straight and along a curve, and every other kind's open, a
   take-all's and a snapshot's among them, the keyed edge still dashed; the
   head in its edge's colour in both themes; the inspector's rows for a
   place and a transition, in process and remote. `tests/empty_places.rs`
   runs the proposal's shop through its §2 script, checking its §6 table
   after every step, on the Rust runner's state machine in process and as a
   net in process: the kinds read and drawn, an order priced with no
   promotion running, `Price Order` waiting for an order however many run,
   the survey leaving `Promotions` as it was, ids and all, the drain taking
   both oldest first, and a close with nothing to drain taking its marker
   alone. A process test runs the same script against the Rust runner's
   `shop` over the pipe, and skips when the example binary predates slice
   22. Settled on the way: the head left empty rather than filled with a
   backdrop colour; the shop built in the tests with the builder rather
   than included by path, since the sibling checkout carries it only from
   slice 22 on; one script for the three tests (`the_shop_script`, in
   `tests/common`).

12. **Inner views and the projection over HTTP** (§3.4, §3.5, §3.6), on
   petritype-server's relay of both ("Relay inner nets, keys and queries;
   project per client", 14 October 2026), 2026-10-14. `HttpTransport`
   names an inner net on every route that takes one (`path` and
   `nested_id` as query parameters of the reads, fields of the `inject`,
   `query` and `set_filter` bodies), refuses one named to a method that
   acts on the outer net only, and gains `query` (`POST /query`),
   `distinct` (`GET /distinct`) and `set_filter` (`POST /filter`); it
   mints a client id and sends it on the event stream, the projected reads
   and the filter route; it holds an inner net's answers against that
   net's own versions; it keeps every request behind the `set_filter`s
   sent before it (the filter gate); and it hands over the stream's
   `projection` announcement, which moves no cursor. Both capabilities are
   true for it, and the refusal texts name the capability, not the
   transport. `RemoteNet` reads the `projection` line
   (`Notification::Projection`) and sets again a projection the server
   lost, ends a projection the far end refused (`projection refused: ...`
   on the status line and in the log), and keeps a count read that came
   ahead of the stream until the mirror reaches its version. In-crate
   tests of the routes (every address, the outer-only refusals, `query`,
   `distinct` and `set_filter`), the client id, the gate, the per-net hold
   and the `projection` line; the fake control plane (`tests/control_plane`)
   grows query-aware routes (`on_where`, `once_where`), routes answered from
   the request (`on_with`), arrival and answer times, the server's filter
   route and its refusal (`filter_route`), and the `nested` and
   `projection` envelopes; and `tests/remote_http.rs` covers a descent over
   HTTP with the cabin's events routed to its view, the peek, the side
   panel and a window sharing one view, an inject into the cabin by its
   nested id whose answer waits for the cabin's event, a projection set
   through the filter route with the state read after it, its exact counts,
   a hidden arrival, a crossing whose count read comes ahead of the stream
   and is taken when the stream catches up, and the projection cleared, a
   `{key, param}` clause refused and shown, and a stream that says the
   filter stands and one that lost it; `tests/keys.rs` adds, on the
   scripted runner, that only the latest `set_filter`'s refusal ends the
   projection. The two tests that checked the
   refusals over HTTP (slices 6, 8 and 9) gave way to these, and three
   tests of routes and reconnects now expect the client id. Settled on the way: the client id on
   every projected read, not only once a filter is set; the gate covering
   every request after a `set_filter`, not the reads alone; the
   announcement handled by `RemoteNet`, which owns the projection, rather
   than by the transport; a refused projection ending on the viewer's
   side; the parked count read; the outer-only methods refused by the
   transport rather than sent and dropped by the server. A follow-up on
   the branch: a projection keeps the nested id of the net it is on, and
   the view's closing (the canvas ascending from it) clears the filter by
   that id, on both transports; until then the clear was sent only for a
   net still followed, and the far end kept the filter of a closed view's
   net, through which a later unprojected view of that net was read
   (`a_projected_inner_net_is_cleared_by_its_nested_id_when_the_canvas_leaves_it`
   in `tests/nested.rs` and `tests/remote_http.rs`). A second follow-up on
   the branch, with the server: the `projection` line lists every filter
   the server holds for the client on a net (`{net_id, filters}`), and
   `RemoteNet` clears each one at an address it does not project, reading
   again a net it follows there, before setting again one the server lost;
   until then a line named one filter, and one held at an address not
   projected was ignored
   (`a_lost_inner_filter_beside_a_stale_outer_one_is_set_again_and_the_outer_one_cleared`
   and `a_filter_the_relay_holds_for_a_connection_that_projects_nothing_is_cleared`
   in `tests/remote_http.rs`).

13. **The shop reads, the traffic light drains** (§3.10), on the protocol's
   split of the shop's example (protocol §11; petritype and petritype-rs
   branches `traffic-light`), 2026-10-16. The viewer's code did not
   change: it already read, drew and named `drain`, `survey` and
   `snapshot`. Its tests follow the two conformance nets.
   `the_shop_script` (`tests/common`) is transcript 07's on the reduced
   shop: the survey read and drawn, an order priced with no promotion
   running, nothing fireable without an order however many run, and the
   survey leaving `Promotions` as it was, ids and all. The drain moved to
   `the_traffic_light_script`, transcript 08's from the seed: the drain
   and the snapshot read and drawn, both `Go`'s; `Change` alone fireable
   round the colours with nobody waiting, and with two cars waiting at
   amber and red; `Go` fireable beside it at green with cars waiting, and
   firing first, draining both, oldest first, the light only read, id and
   all; a car arriving at green going through alone; and the light still
   fireable at the end, since the net never quiesces.
   `tests/empty_places.rs` runs each script on the Rust runner's state
   machine in process and as a net in process, both nets built with the
   builder; `tests/remote_process.rs` runs each over the pipe under both
   runners (until now the shop's ran
   under the Rust runner alone), the Python one on
   `tests.protocol_nets.shop` and `tests.protocol_nets.traffic_light`, and
   skips with a message under a runner from before the split. A string's
   label is read back from either runner (`unquote`: the Rust runner's
   `"Car 1"`, the Python runner's `'Car 1'`). In-crate tests: the
   inspector's rows (`Price Order (Survey)` on the shop; `Go (Drain)`,
   `Waiting (Drain)` and `Go (Snapshot)` on the traffic light, in process
   and remote), the mirror's reading of the kinds (the survey on the shop;
   the drain with its filter dropped, the snapshot and an unknown kind on
   the traffic light), and, new, the drain's doubt under a projection, on
   the traffic light. Gone with `Close Day`: a close with nothing to drain
   consuming its marker alone, which the light built with `Go` guarded on
   green alone now covers in `tests/empty_places.rs`, its drain firing on
   an empty `Waiting` and taking nothing, in process and on the Rust
   runner's state machine.

   **2026-10-16, later: the traffic light is one place** (protocol §11,
   `08_traffic_light.json` recorded again). Its three places for the light,
   `Red`, `Green` and `Amber`, became one place, `Light`, whose token is
   its colour, and `Change` takes from and writes back to it. The viewer's
   code did not change again: guards are not on the wire, the edge kinds
   are the same, and the loop through `Light` is laid out as any cycle is,
   a back-edge curved. The tests follow: `TRAFFIC_LIGHT_PLACES` is
   `Light`, `Waiting` and `Passed`, and the script's table reads the colour
   in `Light`. The script checks what is fireable after every step and
   arrival, as the transcript does, and that the light's token is a new
   one after every `Change` and the same one after `Go` reads it. The
   light built in process in `tests/empty_places.rs` carries the guard,
   reading the front token of `Light` as petritype-rs's example does. The
   in-crate tests' hand-written topologies are the new shape.

   **2026-10-16, later still: two transitions** (`08_traffic_light.json`
   recorded again): the shape went three places → one place → two
   transitions, `Go` (guarded on green and someone waiting, the drain
   beside the snapshot) and `Change` (unguarded), and the viewer's code did
   not change.

14. **Controls a net declares, and its styles** (§3.11, §3.7), on the
   protocol's `topology.controls`, `places[].style` and `press` (protocol
   §5.1, §6.6) and the core's `control` and `style` modules (petritype and
   petritype-rs branches `net-controls`), 2026-10-16. The wire's
   `controls` and place `style`, read leniently; `Pending::Press` and
   `Outcome::Press`; `ControlInfo`, `NetView::controls`,
   `NetView::place_style`, `NetView::colour` for a net in process,
   `NetReader::outer`, `NetEvents::press` and `press_answers`,
   `PressAnswer`; the place tint (`restyle_places`, `place_fills`); the
   legend (`src/legend.rs`, `Legend`, `ControlButton::Legend` and `L` in
   `controls::KEYS`, the digits its own); the press note
   (`OuterNotes::press_note`); and `examples/traffic_light.rs`, the
   traffic light in process from petritype-rs's own file, laid out left to
   right, resettable (petritype-rs `a12e13c` declares it so), cars arriving
   by `+ Car` and the light changed by `Change` or by Step: no arrival
   timer, the controls are the input. Tests: in-crate under
   `MinimalPlugins` with `ScriptedTransport` (`legend.rs`: the controls and
   the place style read from `get_state` in order, an unknown kind and an
   unknown action dropped; every kind's `press` line by its widget and its
   key, with and without a value; a `nothing` and an error in the note, and
   gone after three seconds; a `fire` row lit from `fireable`, an `enable`
   toggle from `toggled`, read-only dimming every row and sending nothing;
   a row lighting its node and a node its rows; the legend staying while
   descended; no legend for a net without controls; `render.rs`: the tint
   following the light's one token and going with two or none, one
   material per colour, the highlight winning; `wire.rs`: controls read one
   by one), in process (`legend.rs`: a lamp declaring the five kinds
   pressed through the widgets and the digits, the view following, a
   `nothing` noted, a local token's colour, `L` and the header folding, the
   filter bar's shift), and over the pipe under both runners
   (`tests/remote_process.rs`, `presses_the_traffic_light`). Decisions:
   - **The viewer never executes a control.** It names the control and
     carries the value; the runtime that owns the net runs the code written
     beside it. `ControlInfo` keeps no handler, and the legend's lighting
     reads `action` for the lighting rule alone.
   - **The place tint is a viewer rule.** The net says only `fill:
     token`; which token, when and in what colour the place is filled is
     evaluated here from the marking the viewer already has, and no
     notification carries it.
   - **The legend is the single source**; the mirrors of the next slice,
     buttons at the nodes they act on, will be shortcuts to its rows, not a
     second place a control lives.
   - **Colour from a net in process.** `NetView::colour` reads the token's
     style, so a net in process colours its tokens, and fills its places,
     exactly as a remote one does; an inner view of a net in process
     carries the colours too.
   - **The status note.** An answer of `nothing` and an error go to the
     status line for three seconds with the control's label, through
     `OuterNotes`: the first general note from a request. The drive's step
     and reset refusals, logged only, may adopt it later.
   Settled on the way: the legend is added by `RenderPlugin`, as the filter
   bar and the inspector are, which `PetritypePlugin` adds, so an app
   changes nothing and `PetritypePlugin` stays `MirrorPlugin` +
   `RenderPlugin`; the bar owns `Legend` (its header is a `ControlButton`,
   so `L` is named in its tooltip after the rest, as every key is); a
   button and a toggle carry their label rather than a label beside them;
   the fold marks are `v` and `>`, the bundled font having no triangle; a
   click away from a text box keeps what was typed, for `send`, rather than
   sending it (a stray click must not press a control); a slider's whole
   number goes as an integer, which either runtime reads as a number; the
   rows start again from their initial values when the outer net is a new
   one, a reset, but not on a resync.

15. **Protocol version 2** (§3.2, §3.4, §3.5, §5, §6), the viewer's share
   of steps 2 and 3 of `../petritype-rs/dev-docs/subnet-place-spec.md`
   (§6.1, and the first point of §6.5), 2026-11-21, on the libraries'
   `subnet-places` branches. The viewer speaks version 2 only: a runtime
   that reports another version in `describe`, or in the state of the
   loaded net, is refused over every transport, with a reason on the
   status line that says which version it speaks and which this viewer
   needs. An inner net's path is a list of steps (protocol §12.1) wherever
   it is read: `PathStep` (a token's net, or a subnet by its place), kept
   whole in `Address::path`, `InnerNet::path`, the mirror's records and the
   inner views, every name as given; the breadcrumb, the inspector's
   `address:` row and the log build their text from the steps, and no path
   is built or read as text anywhere (`names_shown` compares a request's
   path step by step; the HTTP transport carries a path as its list in a
   body and as the JSON text of the list in a query). A place's `stepping`
   replaces `passive` (`PlaceSummary::stepping`, the core's `Stepping`,
   from the wire's names or `PlaceInfo::stepping`), and the inspector shows
   the rule in plain words. The local run modes step by
   `Net::step_deep_staged`, so each place's rule orders the firings, and
   the viewer's own outer-first order (its own selector's choice first,
   then `Net::step_inside`) is gone. Progress is per net (protocol §5.4):
   the loaded net's `step_count` counts its own firings, which is what the
   viewer counted on between reads already; nothing in the viewer read the
   inner firings out of it. The core's new variants for subnets are handled
   in the least way that does not fail, each a seam for the step that draws
   subnet places: `Event::Subnet` is applied to nothing, on the canvas or in
   an inner view of a net in process; `DeepStep::Subnet` is a firing inside,
   as `Inside` is; `PathStep::Subnet` is read, kept and shown by its
   place's name. A net in process with subnet places is shown and run: the
   subnet place as a place with no tokens, each port as a place of the net
   under its own name, the counts read from the net, the subnets stepped by
   the deep step under their places' rules; what a subnet does inside is
   not drawn, so the ports' token discs are not kept, and a port's tokens,
   which carry the subnet's ids, may share an id with one of the net's own.
   Tests: the wire's steps, names holding `/` and a leading `#` in a path
   and in a place, unreadable paths read as unknown, and a subnet's step
   (`wire.rs`); a descent into a token in `#Depot/North`, its breadcrumb,
   the view following the bus to `In/Transit`, and a read named by path
   (`inner.rs`); the routes' paths (`http.rs` then, `relay.rs` now); the
   inspector's rule for each name and in process (`inspector.rs`); the
   version refused in `describe`, in a piped state, in a state over HTTP
   and from a host attached over TCP (`tests/remote.rs`,
   `tests/remote_http.rs`, `tests/remote_attach.rs`); the five rules in
   process under Step, Repeat Step and Activate, and a world of two levels
   in process run to its end (`tests/nested.rs`); per-net progress over
   the Rust runner's state machine, its count read whole again
   (`tests/nested.rs`). Every fixture moved to version 2's shapes. The
   attached program's world in
   `tests/remote_attach.rs` states outer first on its machines, as the
   transit net does on its vehicles, so that its story holds.

16. **Subnet places, closed and opened, for a net in process** (§3.12),
   the first half of step 9 of the spec, 2026-11-21, on the libraries'
   finished core and layout crate and runners that refuse such a net. The
   model knows subnet places and ports (`PlaceSummary::kind` and `port`,
   `NetView::subnet`, `ports`, the mirror's records, ports by their pairs,
   their tokens apart); the layout is given the kinds and every place its
   own radius; the box, its title, its count inside, the port circles and
   their counts are drawn, the arrows end at the circles, no disc is drawn
   in a circle, and a firing inside flashes the box; a port's circle wins a
   click over its box; the inspector describes both. A selected subnet
   place opens on the canvas, in the side panel and in a window by the
   place alone, at any depth, with its ports ringed inside, and a port
   change told by either net shows in both views. The thumbnail, the
   history, the token filter and the view filter treat a port as a place
   and a box as one node. The interim test of slice 15 that ran a world of
   levels without drawing them is replaced by the new suite. The `levels`
   example shows the net. Choices: the library's `levels` net is built
   again in the example, since it lives in private functions beside the
   example's own `main`; a box's count reads `3 tokens`, as a place's does,
   and a port's a bare number, which is what the room the layout leaves
   beside a circle holds; a port draws no name; a token entering a port
   goes out of sight at its circle; the box's hits in the thumbnail are the
   live model's only; `tokens_in` leaves out the places for the ports of a
   net's own subnet places. Tests: `tests/subnets.rs` (the box and its
   circles, a token in and out of a port, the flash, a double-click into
   a subnet followed to the end, the two views of a port frame by frame,
   opened at once and late, the panel and a window until a reset, a subnet
   inside a subnet, the cluster filter, the token filter, the thumbnail's
   cell, the world under both modes); unit tests of the mirror's records
   (`remote/mirror.rs`), the hit test (`selection.rs`), the arrow on a port
   (`route.rs`), the box's mesh and counts (`render.rs`), the inspector's
   rows (`inspector.rs`), the local views of a subnet, their breadcrumb and
   a port change told by the net around (`local_views.rs`), and the remote
   view opened from a place's subnet record (`remote/inner.rs`).
17. **Subnet places over the wire** (§3.12, §3.3, §3.4), the second half
   of step 9 of `../petritype-rs/dev-docs/subnet-place-spec.md`, on the
   finished libraries (petritype-rs `ebe405d`, petritype `c45d304`). Done
   2026-11-21. The wire types read a subnet place, its ports and a port's
   pair wherever a place is named, and the two version fields; the remote
   mirror fills the model of slice 16, so a remote net's subnet places are
   drawn, opened, inspected, filtered and thumbnailed as a net in
   process's are; a change of a port is applied to both views at the
   version each notification gives, Python's and Rust's shapes alike (the
   Python runner tells every firing in two pieces, the Rust runner an
   inner firing in one, which may carry both fields). Choices: a subnet's
   activity is a list kept for the frame beside the mirror, since the
   core's `Event::Subnet` needs a `NetId` no remote net has; the change a
   subnet tells of a port queues no event for the net around it; a port's
   page names it by its pair on the net around, and over HTTP rides as
   `port=`. Tests: `tests/remote_subnets.rs` (the lines of the Python
   runner by hand: the topology and the marking, a change of a port told
   by either net at the versions given, a firing wholly inside, one firing
   between two subnets' ports, one notification carrying both versions
   three levels deep, a view opened late, a gap in one net, a failure that
   puts a token back, a page and a query by the pair, the canvas inside a
   level, a reload closing the views; and the Rust runner's state machine
   in process over `levels`, its registry included by path, through the
   whole story and on the canvas); `tests/remote_process.rs` (`levels`
   through both levels under the Python runner, and under the Rust runner
   ignored until its example binary carries the net);
   `tests/remote_attach.rs` (a hosted net with a subnet place, fired by
   deep steps); `tests/remote_http.rs` (a subnet place over the relay,
   both views of a port, and the routes by the pair); unit tests of the
   wire's names (`remote/wire.rs`) and the mirror's numbering, the told
   changes and the counts inside (`remote/mirror.rs`). `tests/common`'s
   invariant leaves the ports out, whose tokens have no entities, and
   checks both views of every port (`assert_ports_agree`).
18. **Groups in every view** (§3.13), the first of the viewer's two commits
   for step 5 of `../petritype-rs/dev-docs/group-spec.md`, on the finished
   libraries (petritype-rs `08f00a5`, petritype `d9bd178`). Done
   2026-11-22. The model reads each net's groups, from a net in process and
   from the wire, for the canvas, the side panel and the inner windows;
   every group is laid out and drawn open, in a frame with a dashed
   outline and its name as its title, and the nodes in no group with no
   frame. Clusters by name prefix are gone, with their configuration
   (`Layout::clustering`), the shortening of names and the unnamed
   cluster; `ClusterView` is `GroupView`, `ViewIndex::clusters` is
   `groups`, `EdgeView::cross_cluster` is `cross_group`, the palette's
   `cluster_frame` and `cluster_title` are `group_frame` and
   `group_title`, `Paint::ClusterTitle` is `Paint::GroupTitle`, and the
   view filter names groups. The `hike` example draws the core's hike net,
   two groups round the place they share; the `remote` example's help
   names the conformance net `groups` under both runners. Choices: the
   frame's dashes are twice a keyed edge's, since a frame is large; the
   camera frames the union of the frames and the nodes with room for their
   labels; the filter passes the names it holds to the layout as the
   part's focus, as before, so a set with one unmatched name keeps its
   frames; `spawn_view` empties `Layout::closed`, so that every group is
   open whatever the configuration says. Tests: `tests/groups.rs` (the
   conformance net `groups` built by the Rust runner's example nets: its
   frames on the canvas in declared order, the box inside its group's
   frame, `Inbox` in none and the crossing edges; the box's own group in
   the side panel, in a window and on the canvas inside the box; the
   filter; every group open; the same frames under the Rust runner's state
   machine in process, in the side panel and on the canvas inside the box;
   the `hike` example); `tests/remote_process.rs` (`groups` under both real
   runners, its frames those of the net laid out in process);
   `tests/mirror.rs` (a net with no groups laid out as before with no frame,
   one frame per group in declared order, the filter by one group and by a
   set, the empty name a group like any other); `tests/remote.rs` (groups
   read from a scripted topology and framed, a net with none); the moved
   filter tests in `tests/keys.rs`, `tests/inspect.rs` (and the camera
   framing the groups and the nodes in none), `tests/subnets.rs` and the
   legend's; `tests/thumbnail.rs` (the grid packing the nodes in no group
   first and each group apart, all open); unit tests of the frame's line
   and of whole names and titles (`render.rs`) and of the filter
   (`view.rs`).
19. **Closing and opening groups** (§3.13), the second and last of the
   viewer's commits for step 5 of `../petritype-rs/dev-docs/group-spec.md`,
   on the same libraries (petritype-rs `08f00a5`). Done 2026-11-22. Each
   view, the canvas, the side panel and every inner window, keeps its own
   `ClosedGroups`, every group closed at the start unless `GroupsAtStart::Open`
   asks for all open (the `remote` example's `--open-groups`); a change lays
   that view out again in place. A closed group is a box with its
   name and the count of the tokens in its places, its arrows standing for
   its members' edges, tokens vanishing at it and starting from it, and a
   flash when one of its transitions fires. `Selection::Group`, a click on a
   box or a title, `O` and a double-click to toggle, `[` and `]` to close
   and open all; the inspector, the tooltip, the legend's lit node and the
   history's count. Changed: `GroupView` gains `closed`; `GhostView`'s
   `transition` is `beside`, a `GhostBeside`, since a ghost may sit beside
   a box, and it is no longer `Copy`, nor are `Selection` and `Hovered`;
   `EdgeViewKind` gains `Merged`; `ViewIndex` gains `group_ghosts`;
   `Entering` stands for a token going into a box too. Choices: the keys
   `O`, `[`, `]`; the configuration `GroupsAtStart` and the flag
   `--open-groups`; a box counts every token of its places and its subnet
   places' ports, the token filter not applied; a merged arrow is drawn as
   its edges' one kind, or plainly; a refetch of the same net keeps the
   state and a reset or reload does not; a selected node hidden in a box
   stays selected; the box is filled as a place is and outlined in the
   places' outline colour. Tests: `tests/groups.rs` (closed at the start
   and all open by configuration, a reset closed again, the boxes and their
   arrows, a ghost beside a box, the counts and tokens into and out of a
   box, the flash, Repeat Step through a box, closing and opening with
   tokens in flight, a subnet place in a closed group, each view on its
   own, the clicks and double-clicks on the canvas and in the side panel,
   the filter, the Rust runner's state machine closed, the hike closed, and
   the `remote` example's flag); `tests/remote_process.rs` (`groups` under
   both real runners closed, a step counted in its box, then opened, on the
   canvas and in the side panel); `tests/remote.rs` (closed once the state
   is in, a refetch keeping what was opened, a reload closing again);
   `tests/inspect.rs` (the camera framing a box); the open-drawing tests of
   slice 18 ask for all open; unit tests of the closed state
   (`groups.rs`), the keys (`controls.rs`), the inspector's rows, the box's
   fill, title and count live and from the history (`render.rs`), the
   arrows and routes of a box (`route.rs`) and the picking of a box and a
   title (`selection.rs`).
20. **The history and inner firings at a closed box** (§3.13), a third
   viewer commit for step 5 of `../petritype-rs/dev-docs/group-spec.md`,
   on the same libraries
   (petritype-rs `89670d6`, petritype `d9bd178`). Done 2026-11-22. A firing
   inside a subnet place hidden in a closed group's box flashes the box, in
   the canvas, the side panel and the inner windows, for a net in process
   and a remote one. The history's discs cross a closed box as the live
   tokens do, and a box is lit as the history lights the transitions it
   hides. Changed: `Apply::through_box` moved to `route::through_box`, with
   `route::ghost_beside` beside it, both read by the mirror and the
   history; `Apply::flash_group` takes a node; `leg_out` takes an optional
   slot, and `leg_in` turns it round; `plan` goes through `Through`,
   `through_centre` and `through_box`; `Replay::in_flight` counts every
   transition; `glow_fill` takes a colour; `Motion::via` may be a point on
   a box's edge. Choices: through a hidden transition a disc going in is
   gone as its leg in ends and one coming out appears as its leg out
   begins, nothing being drawn during the pause, since tokens are not drawn
   inside a box; a disc from a hidden place shows from its start at the
   edge; a box's mark is the brightest glow and the freshest failure of
   the transitions it hides, and the running colour while one is in
   flight, mixed from a place's fill at rest so that a quiet box looks as
   before; the mark is the history's alone. Tests: `tests/groups.rs` (a
   firing inside the box hidden in `Packing` flashing its box on the
   canvas, and the box's own outline with every group open; in the side
   panel and a window on a crate holding the box, one of them opened; under
   the Rust runner's state machine; and the trip's history stepped back
   and forward through `Road`'s box, opened and closed under a step, and
   turned off); `tests/remote_process.rs` (`groups` under both real
   runners, sealed inside the hidden box, closed and open); unit tests of
   the discs' paths against the live tokens' paths on a depot with every
   kind of box arrow, forward and back, each kind of entry through a
   hidden transition, a firing inside one box, and the box's counts
   through the steps (`history_view.rs`), and of the box's mark
   (`render.rs`).
21. **A ring in place of the badge** (§3.5), on petritype-rs `bf8483d`,
   where the layout reckons a place's name 9 units a character and a
   transition's 8.4; no test here pinned a position or a size that moved
   with it. Done 2026-11-23. A game where every soldier is a token
   holding a net showed a place of five soldiers as five overlapping
   badges, each saying 3, over tokens that could be neither seen nor
   clicked. A token that holds nets is now drawn with a thin ring round it
   in every view, and its badge shows only while it is hovered or selected:
   on the canvas, in the side panel, and under the pointer in a pane, the
   side panel's or an inner window's. The tooltip says the count, `3
   tokens inside`, and the inspector `inside: 3 tokens`; a click or a
   double-click on a shown badge is one on its token. Changed: `pick` takes
   each token with whether its badge is drawn, and a token carries
   `CountShown` while it is; `PaneHover` keeps the token under the pointer
   in a pane; `badge_tokens` is `ring_tokens` and `show_badges`; the
   badge's own ring is its outline (`badge_outline`, `badge_outline_mesh`),
   and a coloured token's ring its outline mesh (`token_outline_mesh`), so
   that "ring" names the new ring alone; the badge's size moved beside the
   click (`badge_disc`, `BADGE_GROWTH`, `BADGE_OUTLINE` in `selection.rs`);
   `Palette::nets_ring`; `ViewAssets::new` builds the shared meshes and
   materials. Fixed on the way: a token without nets had an empty `holds `
   line at the foot of its tooltip. Choices: the ring is an annulus 2
   world units wide whose outer edge is half way to the nearest other slot
   of a place (`token_room`, 6.5 with the default token radius of 6), so
   it lies over the token's rim from 4.5 and reaches half a unit past it,
   above the token and under its badge; it is the badge's colour, the
   place outline's, opaque, which stands off the place's fill as the
   place's own outline does, in either theme; the badge keeps its size and
   place, at the token's top-right above its neighbours; a click on it is
   its token's unless the click is also on another token's drawing whose
   centre is nearer; an inner window takes no clicks, but its hover shows
   a badge. Tests: unit tests of the ring and the badge on hover, on
   selection, as the count moves, as the nets go and come back and as the
   token goes; of five ringed tokens in a place, the meshes as built within
   the room the layout gives a token and every two slots two rooms apart,
   each token picked at its centre and at its ring's edge; on a running
   yard of five ships, the badge for the hovered and the selected ship, a
   click and a double-click on the badge, a badge refused with a filtered
   selection and none on the history's discs; in the side panel, the ring,
   the badge for the panel's selection and for the pane's hover, and a
   click on it (`render.rs`); the pick on a badge and its outline and the
   nearer centre where two drawings meet (`selection.rs`); the tooltip's
   count for one net and two (`controls.rs`); and the inspector's count
   (`inspector.rs`). The tests of the count kept on a token's entity read
   it through `count_inside` where they said `badge` (`tests/nested.rs`,
   `tests/remote_http.rs`), and say count where they said badge
   (`tests/remote_process.rs`).
22. **The history player at the bottom left** (§10, "The history player
   at the bottom left"), on the same libraries. Done 2026-11-23. Oleg
   turned the history on with `H`, saw no player and took it for missing:
   the controls showed above the thumbnail panel only while the pointer was
   over it. Now one player stands at the canvas's bottom-left corner,
   shown without any hovering: open while the history is on, with
   everything the controls had, and closed while it is off, a `History`
   button and the cog. The thumbnail panel has no controls, and the
   pointer over it brings its pictures' tooltips alone; the settings
   window stands the margin above the panel, capped to the room between
   the bar and the panel. Changed: the controls, their glyphs and the
   glyphs' tests moved from `thumbnail_panel.rs` to `player.rs`;
   `ControlsBox` is `PlayerBox`, `CONTROLS_WIDTH` and `CONTROLS_HEIGHT`
   are `PLAYER_WIDTH` and `PLAYER_HEIGHT`, and `CONTROLS_ROW_GAP` is
   `ROW_GAP`; `ControlsRoot`, `InControls`, `CONTROLS_GAP`,
   `controls_shift` and the system that showed the controls on hover went;
   `ShownIn` says which form shows each part; `STACK_GAP` is the margin;
   `ControlButton::History` has a button, whose tooltip names `H`; the
   canvas picture's outline is a system of the panel's own,
   `outline_history`; the names of the player's nodes start `petritype
   history player` and `petritype player`. Tests: unit tests of the
   player's sizes, of where it stands beside the filter bar and a legend
   and of the room a narrow canvas leaves it, with the glyphs' and the
   slider's maths moved along (`player.rs`); in the crate beside the
   panels' other layout tests (`legend.rs`), the player whole in its corner
   with every `Interaction` none, closed and open, through `H`, the jump to
   the newest and `M`, nothing of one form left in the other; its rows
   open and closed; right of the filter bar, and of a legend made to reach
   down to it, and cut at the edge of an 80 pixel canvas on an 800 by 600
   window; the slider pressed and dragged past its end, the `History`
   button on at the newest, and `G` with the player open and closed; a
   press on it sending no click to the canvas, closed and open; both
   themes on it; the thumbnail panel's layout, with the pointer over the
   panel and over a pane's picture showing nothing more than that
   picture's tooltip, and the player left alone by a picture's tooltip; the
   tooltips and what each button does from the history off, the `History`
   button among them (`controls.rs`). The test that the controls showed on
   hover went with the hover; the corner test and the slider's test take
   its other checks.
23. **The key sheet** (§3.9, "The key sheet"), on the same libraries. Done
   2026-11-23. A `?` button at the bar's right end, and `?` typed, open a
   sheet under the bar at the right listing every key with a few words on
   what it does, under headings, and what the pointer does; a second
   press, `?` or `Escape` closes it. Changed: `KEYS` holds `KeyBinding`s
   (a button, its key codes, its name, and the sheet's words and heading
   for it) in place of tuples, in the sheet's order; `ControlButton`
   gained `KeySheet`; the bar's keyboard reads `?` from the typed
   characters, and `Escape` closes the sheet before it clears the
   selection; the bar's last child, `SheetEnd`, holds `?`; the tooltip's
   `GlobalZIndex` is 11; `KeySheet` is public; `ESCAPE_ROW` and
   `DIGITS_ROW` stand beside their readers. Tests: unit tests of the
   sheet's rows, every line within its width, the two columns within 800
   by 600, every bound key once with its words, and where it hangs beside
   the side panel and the inspector (`key_sheet.rs`); the `?` button's
   tooltip (`controls.rs`); in the crate beside the panels' layout tests
   (`legend.rs`), `?` whole at the bar's right end after the status line,
   at 1280 by 720 and 800 by 600, and where it was with a status line far
   wider than the bar; the button, `?` on two keys and `Escape` opening
   and closing it, lit while open, `/` not `?`, `Escape` leaving the
   selection while it closes the sheet, read-only too; `?` and `Escape`
   the box's while the legend's text box or the speed box is typed in;
   every bound key on the sheet as drawn with its words, and every key the
   sheet names pressed and doing what it says; the sheet whole under the
   bar at the right, above every node it meets with every panel open, two
   columns and every line whole at 1280 by 720 and 800 by 600, and left of
   the side panel at 800 wide in one column, scrolled by the wheel over it
   and left alone by the wheel elsewhere; both themes on it and its button;
   and a press on it sending no click to the canvas.
24. **The history with nothing to show** (§10, "The history with nothing
   to show"), on the same libraries. Done 2026-11-23. Oleg stepped
   `transit` in another process, went inside a vehicle and back, turned
   the history on by event, and read `event 23, 0:00.0`: `,` and `.` moved
   the number and nothing else, the slider's thumb sat at the right end,
   and the drawing showed the live net. The canvas's event log had started
   afresh on the way back (slice 25 is about that) and held no entry, and
   the history still named the position it stood at before, `seek` moving
   it unclamped. Now, while the history is on with nothing kept in the mode
   shown, it has no position: the player's line and the canvas's caption
   say `no bin recorded yet` or `no event recorded yet`, the slider has no
   thumb, the jump to the oldest, the steps and play are dim and do
   nothing, their tooltips saying why on a second line as a dim Reset's
   does, and a press on the slider does nothing; the first bin or entry
   kept puts the history at the newest, as turning it on does. Changed:
   `History::position` is an `Option<u64>`, `None` while off or with
   nothing to show, and never outside the range kept; `seek`, the steps,
   `jump_oldest` and `toggle_play` act only with something to show;
   `History::has_nothing_to_show` says so; `time_text` says what there is
   to say; `controls::history_blocker` says why a player's button is dim,
   read by the bar's colours and the key tooltips; `DIM` is the crate's.
   Tests: headless, by time and by event, a history turned on with nothing
   kept naming no position, the steps, the jump, play and a seek leaving it
   so at once and frames later, and the first bin or entry putting it at
   the newest (`tests/thumbnail.rs`); in the crate, the player by event
   with no step taken, its line, no thumb, the four buttons dim, each of
   them, `,`, `.` and a press along the slider leaving it so, and the first
   entry putting it at the newest with the thumb back and the buttons lit
   (`legend.rs`); the dim buttons' tooltips in both modes, and none off
   (`controls.rs`); the caption with no position before the first bin
   (`history_view.rs`).
25. **A net keeps its history while the canvas shows another** (§10, "A
   net keeps its history while the canvas shows another"), on the same
   libraries. Done 2026-11-23. The fault slice 24 made plain: a trip
   inside a vehicle and back threw away the record and the log of the net
   left, since the canvas's model was built afresh for every net it
   showed. Now the model of a net the canvas leaves is kept, fed while its
   events still come, and taken up again on the way back, so the history
   of the net shown again holds what it held with the times it had and
   goes on from there; a net nothing followed meanwhile shows the time
   away as a gap and its counts corrected. Changed: `Activities` keeps the
   nets left (`Activities::kept`), keyed by the run and the net shown, and
   `feed_kept` feeds those still followed; `NetActivity` stands at a time
   of its own (`at`), caught up over a time away; `RecordSettings::kept_nets`
   bounds them, 8 by default; `LocalViews` keeps the net in process's own
   events of the frame while the canvas is inside (`outer_events`), and
   finds an open view by its net's id for the thumbnail. Tests: in the
   crate (`thumbnail.rs`), in process: a trip inside a cabin of a yard and
   back, the yard stepping while the canvas is inside, the same entries at
   the same positions with the same times, the step made inside after them
   with nothing corrected, the history by event turned on after the trip
   from the same oldest at the newest, a step after the trip adding entries
   after them, and the history stepped back from the newest across the
   trip, the fold's counts and the drawing's discs those the log leads to
   at each entry; the history on as the canvas leaves, nothing to show in
   the cabin, and at the newest on the way back; the same through a subnet
   place, the world's own firing while inside taken as it came, and the
   level, unseen while the world fires on, taken up again with its entries
   from before and the changes meanwhile as corrections, its counts the
   level's own; a reset dropping every net kept and starting the recording
   afresh; the bound, the one left longest ago dropped, a net kept coming
   back with its record and the gap, one dropped starting afresh, and none
   kept at a bound of 0. Against `transit` in a process of the Rust runner
   (`tests/remote_process.rs`, skipping with a message when the runner is
   not built): a boarding, a trip inside the bus with a second boarding
   meanwhile, the way back up, the same entries with the same times and the
   second boarding's after them, the history by event from the same oldest
   at the newest, a third boarding's entries after them, and the history
   stepped back across the trip with the fold's counts the log's at each
   entry.
26. **The history's entry lights its places** (§10, "The history's entry
   lights its places"), on the same libraries. Done 2026-11-23. Oleg asked
   for the history by event to colour the places of the entry shown as a
   live firing colours them: until now every place took the activity
   scale from the fold in both modes. By event, the places the entry
   shown took tokens from take the theme's input colour and the places it
   put tokens into the output colour, for as long as that entry is shown,
   and the colours move on with each entry under play; every other place,
   the mode by time, the thumbnail and the transitions are as they were.
   Changed: `HistoryFold` carries beside the fold the highlight the entry
   shown gives each place it touched, made by `entry_highlights` in the
   live drawing's order; `DrawingSource::highlight` hands it out while the
   drawing follows the history; `restyle_places` fills such a place with
   the shared input or output material, and `restyle_ghosts` gives its
   ghosts the matching ghost material, every frame while the drawing
   follows the history. Tests: in the crate (`render.rs`), in both themes,
   a firing's entry with its place taken from in the input colour, its
   place put into in the output colour and the third from the fold, held
   while the history stands still, the next entry moving the colours to
   its places and clearing the last one's, by time every place from the
   fold, turning the history off giving the live colours back, and the
   thumbnail's pixels the fold's throughout; a place filled by its token's
   colour, both taken from and put into by the entry, in the output
   colour; the test of the colours at the newest entry now has the entry's
   two places lit; and (`thumbnail.rs`) the highlight of each kind of
   entry.

27. **The history of every inner net, step 1** (§3.14), on petritype-rs
   branch `inner-histories`, whose activity crate gains the tokens as they
   were (`Look`, `Roster`, `Logged::looks`, `EventLog::push_with`,
   `EventLog::with_tokens`, `EventPlayer::tokens_at`), one moment across
   logs (`EventLog::index_at`, `EventPlayer::index_at`,
   `EventPlayer::before_first`) and a log's start worked back
   (`Standing::worked_back`, `Roster::worked_back`), and counts a log's
   bytes. Done 2026-11-23. Every inner net is recorded from its first
   event, shown or not, keyed by its id, on one sequence with the outer
   net's; a disc of the history stands for its token as it was, label,
   colour and ring, and opens its net at the moment shown, across a drain
   and refill; Up comes back at that moment; one budget bounds every
   history; by time a net with no bins then is shown by its log. Changed:
   the event logs leave `NetActivity` for `Histories` (`histories.rs`),
   whose recorder reads the frame's tape of the source
   (`LocalViews::tape`; `RemoteNet::tape`, kept by `remote/record.rs`)
   and corrects each log to the views of its net; `NetActivity`'s recorder
   marks the session's positions; the `History` holds a moment, lands at
   it when the canvas changes net, and stands at a log's base
   (`at_base`), and by time shows a net by its log (`by_log`);
   `HistoryToken` on a disc, coloured, ringed (`ring_history_discs`),
   picked, and described in the tooltip (`history_token_tip`) and the
   inspector (`history_rows`); `opening` and `live_holder` for a
   double-click, Descend and `Enter`; `RecordSettings::label_cap` and
   `budget`, in the settings window with a line of use. Replaced tests: the
   history on as the canvas leaves a net now stands at the same moment
   when it comes back, not the newest; a level unseen while its world fires
   on is now recorded as it fires, its entries as they came and no
   correction; a disc that names a token is picked as that token. Tests:
   in the crate (`histories/tests.rs`), in process: a net never shown has
   a history from its first event, worked back to the state before it, with
   its tokens named and labelled, and an idle one none; every entry on one
   sequence, an inner one at its wrapper's position; a subnet never shown
   takes a port arrival its world told; a drain and refill keeps the net's
   history and the tokens' link to it; a reset drops every history; going
   in and out keeps the moment, a step inside moves it, the base before an
   inner net's first event; a disc with the label and the colour its token
   had; a label past the cap cut, and a mutation storing the new label
   once; a double-click on a disc opening its net at the moment across a
   drain and refill, and Up at the moment; a disc whose net is gone saying
   so and not opening; a disc's tooltip with its net's count at the moment;
   a subnet's box opening at the moment; two levels deep, a subnet inside a
   subnet; the budget taking the oldest first and never the canvas's net,
   a net taken beginning afresh, and the settings window's line; by time a
   net never shown shown by its log at the moment; (`inspector.rs`) the
   inspector's rows of the history while it is on and the live net's when
   it is off. Against real runners (`tests/remote_process.rs`, each
   skipping with a message when its runner is not there): under the Rust
   runner over `transit`, every cabin recorded unseen from its first
   boarding, read once, begun on the open door alone, each boarding at a
   position of its own, an idle ferry with none, the bus's token linked to
   its cabin; and the bus's disc rewound between two boardings, named and
   ringed, opening the cabin by a double-click at the same moment with the
   counts it had then, a step back inside moving the moment, and Up
   landing on the city there; under both runners over `levels`, the level
   recorded unseen from its world's port arrival and opened by its box at
   a moment of the history, the hero in its lobby then.

28. **The history turns on by event** (§10, "The history turns on by
   event"), on the same libraries. Done 2026-11-23. `HistoryMode`'s
   default is `Events`; the docs, the key sheet's words for `E` and the
   tests that assumed by time follow. Tests: the history turns on by event
   from `H`, the `History` button, play, the steps and the jumps, and `E`
   and the mode button flip it to by time and back, on and off
   (`controls.rs`, `legend.rs`, `tests/thumbnail.rs`); the tests of the
   mode by time flip to it first.

29. **The history of every inner net, step 2: a net opened from the
   history whatever has become of it** (§3.14, "Going inside, from what
   the history kept"), on the same libraries, petritype-rs unchanged.
   Done 2026-11-23. Each inner net's shape is kept from its first event
   (`Shape`, `Mirror::kept_shape`, `Taped::Read`'s shape), counted in the
   budget; a descent made while the history is on and the drawing follows
   it opens a kept view (`opening`, `descend_from_history`,
   `descend_kept` in `inner_nets.rs`, `local_views.rs`, `remote/inner.rs`)
   that nothing live reaches, for a net that lives where it was, one that
   lives elsewhere and one that is gone alike; the histories never
   correct a log to a kept view, its model is never recorded or kept
   (`NetKey::from_history`), and by time it is shown by its log, stepped
   along it (`History::step_log`); the frame and the caption show for it
   whatever the drawing setting, the caption saying when it stands before
   its first event or at its last (`kept_edge`); the inspector shows its
   net, transitions and groups under `history` (`kept_rows`); what needs
   the live net says why (`FROM_HISTORY`); the history off leaves every
   kept level (`leave_kept_views`, `InnersMut::leave_kept`), showing the
   deepest net that lives live where it is (`path_to`,
   `RemoteNet::descend_by_id`) or going up to the nearest that does
   (`UP_TO_LIVE`); a disc's tooltip says where its net is now
   (`where_line`, `whereabouts`). Also: a step on at a log's newest entry
   holds the moment, which may stand past it; in process the first
   frame's entries of a new history keep their tokens' looks; the
   session's positions start at 1. Replaced test: a gone net that did
   something now opens from the history; the step 1 test of a gone net
   now covers one the history kept nothing of, which still does not open
   and says why. Tests (`histories/tests.rs`, in process): a consumed
   net-carrying token's net opens at the moment, its counts, labels and
   the entry's colours as they were, stepped to its base and past its end
   with the caption's lines, refusing a window inside with the history's
   words, drawn from the history with the drawing set live, nothing
   written to the net in process, and Up at the moment; a net moved into
   another net's place opens the same, says it lives elsewhere, and the
   history off shows it live in that net, down its path; a gone ship's
   hold two levels down opens at the moment, Up twice at it, and the
   history off goes up to the harbour saying so; by time a kept net is
   shown by its log, stepped along it, and `E` keeps its moment; a step of
   the city while a cabin is shown from the history fires as ever, the
   canvas staying on the cabin at its moment. In
   `remote/inner.rs`: a kept view on a scripted connection asks nothing of
   the process however it is read, and its blockers say why. In
   `inspector.rs`: a kept net's rows. Against both runners
   (`tests/remote_process.rs`), on the conformance net `harbour`: the
   scrapped ship and its hold opened from the history at the moment,
   nothing asked of the runner, Up twice at the moment, and the history off
   taking the canvas up to the harbour.

30. **The history of every inner net, step 3: the panes and the inner
   windows at the moment** (§3.14, "The panes at the moment"), on the same
   libraries, petritype-rs unchanged. Done 2026-11-23. One fold per net
   beside the canvas (`PaneFolds`, `fold_panes`), discs in panes
   (`follow_pane_tokens`), pane counts, place fills and transition colours
   from the fold (`update_pane_counts`, `restyle_pane_places`,
   `restyle_transitions`), pane status lines (`inner_status_line`), the
   inspector's side panel rows, the thumbnail row's pane pictures
   (`painted`), the veil removed; the side panel and windows opened from the
   history (`open_from_history`, `open_kept`, `show_opened`), and on the
   history off made live again or said gone (`relive`, `open_live`,
   `open_by_id`); the side panel picks a pane's discs. Replaced test: the
   pane's veil at half opacity, now no veil at all, the panes following.
   Tests (`histories/tests.rs`, in process): a live side panel on a cabin
   boarded through a mutating edge shows it at each of the city's entries
   from its own log, discs for its tokens with their labels then, its live
   tokens hidden, the line on the history, and the live pane again with
   the history off; with the drawing set live a side panel and a window on
   one net stay live, and following again they fold that net once per
   move; a side panel and a window opened on a gone ship's hold from the
   ship shown from the history show it at the moment, the panel's line
   saying it ended, a step moving both, and the history off leaving the
   panel saying `inner net gone` and closing the window. Against the
   runners (`tests/remote_process.rs`): a live side panel on `transit`'s
   cabin at the moment and through a step (Rust), and a side panel opened
   from the history on `levels`' level and on `harbour`'s scrapped hold
   (both runners).

31. **The history says "net event"** (2026-11-23, asked for while testing
   slice 30). Done 2026-11-23. A step by event moves one entry of the log
   of the net on the canvas, and what its inner nets do falls between
   those entries; stepping is unchanged, and the words say so: the time
   text (the caption and the player's line) reads `net event 7` and `before
   net event 7`, by its log `by its log, net event 7`, a pane's line
   `history: net event 7`; by time is unchanged. The player's line is a
   control with no action (`ControlButton::HistoryLine`) whose tooltip, and
   the steps' by event, say in three lines what a step moves through,
   naming the net on the canvas (`net_event_tip`, `canvas_net_name`); a dim
   step keeps to why it is dim. The key sheet's words for `,` and `.`:
   `back one net event, or bin`. Tests: the tooltips' words and the line's
   (`controls.rs`), and the new words in every place that names the
   position (`histories/tests.rs`, `history_view.rs`, `legend.rs`,
   `tests/thumbnail.rs`).

32. **The inspector says where a token is when it is in flight**
   (2026-11-23). Done 2026-11-23. A token selected that the history does
   not name in its place at the moment said `The history does not name
   this token at this moment.`, whatever the reason; it said so of a token
   a launch had taken. The inspector now reads the net's log up to the
   moment (`token_fate`): in flight with the transition whose launch took
   it, until that transition lands or fails; taken by a firing, or removed,
   before then; put there only later; and the old words only for a token
   the log does not name, past a place's first page or after a correction
   (`fate_text`). Tests (`histories/tests.rs`): at a launch the token is in
   flight with its transition, with those words; after the landing it was
   taken; its landed token is not there yet before; one the log never names
   keeps the old words.

33. **The lines between the canvas, the side panel and the inspector can be
   dragged** (2026-11-23). Done 2026-11-23. The side panel's and the
   inspector's widths were constants; a line at each panel's left edge
   now sets them (§3.5, "The widths of the side panel and the
   inspector"). `PanelWidths`, the least widths, the lines and their drag
   are in `dividers.rs` (`DividerPlugin`, added by `RenderPlugin`); `Edges`
   and `CanvasEdges` in `camera.rs` take the place of
   `canvas_right_inset`, and `canvas_room`, `panel_viewport`, the side
   panel's frame, the inspector's, `place_player`, `place_stack`,
   `click_thumbnail`, `sheet_right` and `show_frame` read them; `fit_room`
   keeps the inspector's default width. The key sheet's pointer rows add
   `Panel's edge`, `drag to resize; double-click resets`. Changed test: the
   player cut at the edge of an 80 px canvas on an 800 by 600 window with
   both panels open is now cut at the edge of a 120 px one, the side panel
   drawn narrower so that the canvas keeps its least width. Tests
   (`dividers.rs`): the widths drawn in a window, the side panel giving way
   first; a line moved, the view beside it taking up the difference, and
   stopped at the least widths, beside the filter bar too; a line held
   still leaving a squeezed width as set; the double-click's widths, and a
   width set back coming whole with the room. In `key_sheet.rs` and
   `history_view.rs`, the key sheet and the history's frame at dragged
   widths. In `legend.rs`, with Bevy UI's layout: each line dragged, the
   views on both sides, the player and the thumbnail stack following in
   every frame of the drag, and the widths through a fold and an unfold;
   the least widths, the closed player whole on the narrowest canvas, and
   a window resized narrower and wider; the double-click on each line, and
   a slow second click or a drag followed by a click that is not one; the
   line stopping Bevy UI's focus above the panels, its lit part letting it
   through; a click and a drag on a line selecting and panning nothing on
   the canvas, the line lit and the pointer's shape set while it has the
   pointer, and the canvas clicked and panned as ever after; a press on
   the side panel's line over its drawing neither panning nor clicking in
   the pane, where a click and a drag still do.

34. **The side panel goes down and comes back up** (§3.5, "The side panel
   goes down and comes back up", 2026-11-23). Done 2026-11-23. `Drill`, a
   root and the levels below it, in `SidePanel` in place of its one view;
   `request_down`, `request_up`, `root`, `at_root` and `drill_panel`;
   `open_within`, `opening_in`, `held_net_in`, `live_holder_in` and
   `open_from_history` and `open_kept` taking the view to open within;
   `ControlButton::PanelUp` in the panel's status line; `Enter` and
   `Backspace` for the panel when the keys are for it; the thumbnail row
   leaves out the levels the panel went down from. Tests
   (`histories/tests.rs`, in process): a double-click on a subnet's box in
   the panel goes down, its line naming the path, Up comes back and stays
   at the root saying why, a place with no subnet and a token with no nets
   say so, and a new selection resets the root, the canvas unmoved; with
   the history on, the panel on a gone ship's disc goes down into its hold
   from the history at the moment and back, the canvas and the moment
   unmoved. Against both runners (`tests/remote_process.rs`): on `harbour`
   live, down into the ship's hold and back, never above the ship, and a
   new selection resetting it; on `harbour` with the history, the panel on
   the scrapped ship goes down into its hold at the moment and back; on
   `levels`, Up at the root stays and says why, and the other level's
   selection takes the panel to a new root.

## 10. Decisions of this pass

- **The history turns on by event** (2026-11-23, slice 28). Oleg found the
  mode by time confusing as the first thing a user meets: the picture
  moves and it is not clear what the controls do. `HistoryMode::Events` is
  the default, so `H`, the `History` button and every other way of turning
  the history on start by event; `E` and the mode button flip to by time
  and back, as before, on or off.

- **The panes follow the moment, one fold per net** (2026-11-23, §3.14,
  slice 30). The brief asked for one fold per net on screen, never one per
  pane: `PaneFolds` keys a player and its fold by the net's key in the
  histories and makes the fold again only when the moment, the mode or the
  log moves, so that a paused history costs a lookup per pane and frame,
  and moving it one fold per net shown, each as cheap as the canvas's (a
  player resumes from its checkpoints). Choices the brief left: by time a
  pane is shown by its log, as the canvas shows a net with no bins then;
  by event a pane lights its net's entry at or before the moment, as the
  canvas lights the entry it lands on; a pane's discs move at once, the
  canvas's being the ones that travel; a net with no history is drawn live
  and says so, there being nothing earlier to show of it; the veil is
  removed rather than kept for any case, since every pane now shows the
  moment or is unchanged since it; the side panel and a window open from
  the history whenever a descent would, so that the panes and the canvas
  never disagree about which net a disc stands for; when the history goes
  off and the canvas leaves a net shown from it, the selection, which
  named a part of that net, is cleared. Superseded: the panes staying live
  under a veil while the drawing follows the history, from "The drawing
  follows the history" (2026-10-21).

- **A net opened from the history is a kept view, one path for every
  descent** (2026-11-23, §3.14, slice 29). The brief preferred one path for
  every descent made while the history is on over a live path for a net
  that lives and another for one that does not. The canvas already draws
  a view from a mirror, so a view built from the kept shape and never
  followed was the smaller change, and it is the same for a net alive
  where it was, alive elsewhere or gone. Choices the brief left: a net
  the history kept nothing of (it never did anything) opens live where
  the canvas's net holds it, since it stands as it did; a moment before a
  net existed shows its first state, there being nothing earlier; a step
  on at a log's newest entry now holds the moment rather than pulling it
  back to that entry, so that coming out never jumps back in time; by time
  a kept view has no bins and is shown by its log, a step moving it an
  entry, and play waits for by event; with the history off, a net that
  lives is shown live where it is now, remotely read by its nested id
  from the loaded net (Up then goes to the loaded net), and the status
  line speaks only when the canvas had to go up past nets that are gone;
  the caption says a net ended after its last event only when the viewer
  sees it is gone now, the moment its token was consumed being something
  no log records.

- **The history of every inner net** (2026-11-23, §3.14, slice 27). Oleg
  agreed the spec the same day: every inner net recorded from its first
  event, one sequence across nets, labels and colours as they were capped
  at 200 characters a token, one budget of 100 MB, and going inside at the
  moment shown, in three steps with his test after each. Choices made in
  step 1: the history's position stays an entry's or a bin's index, beside
  which it holds the moment; a step back from a log's oldest entry goes to
  its base, the moment just before that entry; `RecordSettings::events`
  and `kept_nets` both stay, the first bounding each log, the canvas's
  among them, the second the activity models and records kept, which are
  not logs; a disc of the history is picked as its token; a net whose
  token went from the canvas's net, or that lives elsewhere, does not open,
  and says so.

- **The bar's text is 13 px and never wraps** (2026-10-13). On a laptop
  window at 15 px `Repeat Step` broke into two lines and bulged out of the
  bar, and the status line wrapped after it. Labels and the status line
  are one line each (`LineBreak::NoWrap`), the buttons' padding
  is a touch smaller, and the bar clips what still does not fit rather
  than letting it spill (`BAR_FONT_SIZE`). Bevy hands a node's clip to
  every descendant, whatever its `GlobalZIndex`, so from that day the
  speed control's panel, a child of the Speed button hanging below the
  bar, was laid out and shown but cut away whole: Speed lit and nothing
  dropped down. Found 2026-10-16 (slice 14); the panel now ignores the
  clip it inherits (`OverrideClip`), and a test lays the bar out with
  Bevy UI's own layout and clipping, headless, and checks the panel is
  shown whole under the button, not clipped and not covered. The `?` at
  the bar's right end (slice 23, §3.9) is out of the row, the bar's last
  child at its right end over what runs under it, so that the clip cuts
  the status line and the buttons before it and never `?`.

- **Own wire types, not `petritype_runner::protocol`.** The runner's types
  are the server's and strict where a client must be lenient: they would
  refuse a Python `detail` object and a four-element `produced` entry.
  Reading the spec twice is the cost; replaying the Rust runner through the
  in-process `Owner` in the tests keeps the two readings honest.
- **The remote source is always compiled**, no cargo feature: `serde_json`
  is small and one build is one thing to test. The `serde` feature keeps
  its meaning, JSON for a local token through `petritype/serde`. The HTTP
  transport is the exception, below.
- **The `http` feature** (2026-10-05). ureq with rustls and webpki roots
  (its defaults) is a large dependency set, rustls and ring among it,
  that the pipe path does not need, so `HttpTransport` is behind a cargo
  feature and the default build has no HTTP client (`cargo tree -e
  features` shows neither ureq nor rustls). Blocking ureq on `std` threads
  rather than an async client: no runtime to start, and the threads are
  few, one for the stream and one per request in the air.
- **The token comes from the environment** (2026-10-05): the example reads
  `PETRITYPE_TOKEN`, never an argument, which a shell keeps in its history,
  and `HttpTransport`'s `Debug` leaves the token out.
- **The transport restores protocol §3's order** (2026-10-05) with the hold
  rule (§3.4), rather than the mirror and the stepper tolerating disorder:
  they were built and tested against a pipe's order, and one place that
  restores it leaves them unchanged. The two-second limit trades a step
  whose notifications arrive more than two seconds after its answer, shown
  after the stepper has moved on, for controls that never wedge.
- **`describe` and `load` have no HTTP form** (2026-10-05): the server
  loads a net from its own page and serves no handshake, so the transport
  says it skips it and `RemoteNet` starts at `Syncing` (§3.2).
- **Nothing blocks at construction.** `describe`, `load` and the first
  `get_state` happen in systems, frame by frame, so a slow load is visible
  and a scripted test drives the whole sequence.
- **Resync is a rebuild** (§4.2); **a capped place is paged** (§4.3).
- **Remote Reset needs no factory and no flag** (§5).
- **A one-piece `fired` is played back in two halves** with a delayed
  tween (§4.4). Neither runner sends one since 2026-10-04; it is still
  decoded and played back so.
- **A view filter can show a set of clusters** (2026-10-07). `ViewFilter::Clusters`
  holds the set; `ViewFilter::clusters(iter)` normalises (none is `All`, one is
  `Cluster`), so the canonical forms compare equal and the camera's
  by-value refit (`refit_on_filter`) needs no change. One cluster is still
  laid out as one frameless drawing, exactly as before; two or more are laid
  out clustered so each keeps its frame, with the foreign places the shown
  transitions touch in one extra block that has no frame. The ghosting rules
  take the set as "inside": a ghosted place outside it has ghosts and no
  home, one inside keeps its home, and names are shortened only for
  members. An empty or unmatched set shows everything, as a typo in one name
  already did. `ViewFilter::cluster_name` stays (`None` for a set, said in
  its doc) rather than breaking callers; `Layout::compute_subgraph`'s
  `focus` became `Option<&[&str]>`, the one breaking change. Since
  2026-11-22 the filter names declared groups (§3.13): `ViewFilter::Group`,
  `Groups`, `group`, `groups`, `group_names` and `group_name`, and names
  are no longer shortened.
- **Read-only is a resource, checked every frame** (2026-10-07).
  `ViewMode` (default `Interactive`) is read by the controls, the drive
  systems and the stepper, rather than being a plugin option or a cargo
  feature, so one binary serves both and a test can flip it. It may change
  while the app runs: a system adds or removes the four buttons when it
  changes. Switching to `ReadOnly` *pauses* driving: a step or Activate under
  way stops where it is and is not undone (no `stop` is sent), which is why
  a viewer that must never drive sets it before the first frame. The
  controls are not hidden but not spawned, so there is nothing to press, and
  the keys and the button handler check the mode as well, so a button added
  by hand does nothing. Compiling the stepper out for wasm (item 9 of the
  game's requests) is not this change.
- **The fit margin is a resource added to `fit_room`** (2026-10-07).
  `FitMargin` (logical pixels per side, default zero) comes off the room
  `fit_room` returns, in `fit_camera`, rather than being a new argument of
  `fit_room`, which stays as it was for callers. The margin is part of what
  `fit_camera` compares to decide to reframe, so changing it refits while
  auto-fit is on. It only affects the fit: a pan or zoom can still go under
  the app's overlay, as it can under the control bar. Margins are clamped so
  the room never inverts.
- **Descending replaces the view in the same window** (2026-10-09), with
  a breadcrumb back. On 2026-10-10 it became one of four ways to look, all
  over one connection: the side panel, a window and a peek joined it, and
  a window is a pane of the same `RemoteNet`, not a second one.
- **Several views over one connection, the outer mirror kept live**
  (2026-10-10). Descending used to swap the outer mirror for the inner
  one, so the outer net was forgotten while descended and fetched again on
  the way up, and nothing else could look inside. One connection now keeps
  the outer mirror and a mirror per inner view, each with its own version:
  the panel and the windows need the outer net and an inner one at once,
  the protocol's versions are per net already (§12.3), and the way back up
  is a rebuild from a mirror that is current. `descend`, `ascend`,
  `address`, `breadcrumb` and `Transport::addresses_inner_nets` keep their
  names; what changed is that `ascend` fetches nothing, that the outer
  net's notifications are applied while descended, and that a net gone
  sends the canvas back up without a fetch.
- **Pane entities are the canvas's components, marked `InPane`**
  (2026-10-10), rather than a second set of components or a world apart:
  the meshes, badges, tweens, flashes and visibility rules apply as they
  are, and the canvas's systems skip `InPane`. A pane keeps its own index,
  layout and dirty places in its `Pane` component, where the canvas has
  them as resources; the public resources stay the canvas's. The cost is
  that a query of `TokenView` now meets pane tokens too: the canvas's are
  the ones `Without<InPane>`.
- **Panes far apart, on layers of their own** (2026-10-10). Each pane's
  drawing sits `PANE_SPACING` from the canvas and from the others, on
  `PANE_LAYER` (edges on `PANE_EDGE_LAYER`), which only pane cameras see:
  gizmo groups cannot be made per pane, so two groups serve every pane, and
  the distance keeps one pane's edges out of another's view.
- **The side panel is folded at first** (2026-10-10): the canvas keeps the
  whole window until the user asks for the panel, a net without nested
  places has no use for it, and folded it opens no inner view, so a viewer
  that never unfolds it sends nothing more than before.
- **Inner windows are read-only** (2026-10-10): no bar, no clicks, and keys
  pressed in one are not the canvas's. Every control acts on the outer net
  anyway (§12.3), the one control bar is where they are, and a second bar
  per window would drive the same net from several places. A window keeps
  its net fitted; selection and the inspector stay with the canvas and the
  panel.
- **Controls stay outer-level while descended**, and wherever an inner net
  is shown (2026-10-10, as on 2026-10-09 below): the protocol has no
  inner-only step, so a control that seemed to act on the inner net shown
  would act on the whole net all the same.
- **An outer touch is put down to the firing beside it** (2026-10-10). The
  protocol says the runner writes an outer firing's inner effects after its
  `launched` and before its landing; the Rust runner's example binary at
  `79a7778` reports a step's firing in one piece, its inner effects first
  and the `fired` last. Both are read: a change while a firing is under way
  is that firing's, and one that comes with none under way is claimed by
  the next `launched` or `fired` before any answer, or else counts as from
  outside (an `inject`). An inner `param_changed` counts as a touch, so that
  `Depart`, which only tells the cabin it is moving, is named too; it flashes
  no place.
- **`P` for the side panel** (2026-10-10): free, and the panel's initial.
- **The first inner net** (2026-10-09). `descend` takes `nets[0]`; every
  transit vehicle holds one net, and choosing among several is UI for a
  later version.
- **Inner nets are named by nested id, never path** (2026-10-09), in every
  read made while descended: the id survives the token's moves, which give
  the token a new id and so a new path. The path is kept for display only,
  updated from the inner state and from each `nested` line.
- **Driving stays outer-level while descended** (2026-10-09). The protocol
  has `step`, `start`, `stop`, `reset`, `enable` and `disable` act on the
  outer net alone (§12.3); hiding the controls while descended would leave
  a viewer that cannot move the net it shows. A Step fires whatever the net
  process picks, inside or out, and the inner view shows it when it is
  inside.
- **The badge counts tokens in the token's nets**, as `nets[].count` does
  on the wire: the inner nets' places, not anything nested deeper. It is
  kept from the `nested` events between full listings rather than read
  after each one, so a busy net costs no extra requests; a read replaces it
  whenever one comes.
- **The breadcrumb is ASCII** (2026-10-09): `transit > Depot/#17/cabin`.
  The brief asked for `›`, but Bevy's bundled font (FiraMono-subset) has no
  glyph past ASCII, which is also why labels are cut with `...`.
- **`TokenView` gained `inner_count`** (2026-10-09), a public field on a
  struct without `#[non_exhaustive]`: reading it is additive, and code
  outside the crate that builds a `TokenView` by hand (none here, the
  mirror spawns them) must add the field. `PlaceSummary` and the new
  `InnerNet` and `Address` are `#[non_exhaustive]`; `Palette` gained
  methods, not fields, and `Transport` a method with a default.
- **The token filter is separate from the view filter and composes with
  it** (2026-10-09, the spec's §7): `ViewFilter` decides the layout, which
  is rebuilt when it changes; `TokenFilter` decides which tokens of the
  shown places are drawn, which needs no layout. One resource for both
  would have rebuilt the view on every toggle.
- **A hidden token keeps its entity** (2026-10-09), marked `FilteredOut`,
  rather than being despawned as a hidden node is. The token entities stay
  exactly the mirror's tokens, which every animation path relies on (a
  hidden token consumed by a firing still departs, unseen, and one produced
  still arrives); a toggle marks and unmarks rather than rebuilding; and
  the hidden count is a count of marked entities.
- **Matching asks the keys alone** (2026-10-09): `NetView::matches` runs
  `Filter::matches` on the token's keys, after `places` and `prefix`, for
  either source. A `{key, param}` clause matches nothing in the viewer,
  which knows no parameter values over the wire; a net in process could
  read them (`Net::matches`), and a filter that differed by source would
  show one net two ways.
- **Tabs mode replaces the key's toggles** (2026-10-09): turning tabs on
  for a key drops that key's clause, so that the tab chosen is the whole
  of what the filter says about it and no toggle hides behind the tabs.
- **The banner is a button in the bar** (2026-10-09), before the status
  line, rather than a strip under the bar: the camera's fit already keeps
  the bar clear, and the Descend and Up buttons set the pattern of a button
  that comes and goes. Its text is `5 tokens hidden by filter | clear`: the
  brief's `·` is not in Bevy's bundled font, as `›` was not (above).
- **`K` toggles the filter bar** (2026-10-09): `F` is fit, and `K` (keys)
  was free. The bar is on the left, so that it and the inspector can be
  open together; the fit keeps it clear by adding its width to the left
  margin, and `fit_room` is unchanged for callers.
- **`distinct` is asked only when the mirror knows less than the net**
  (2026-10-09), once per key when the bar opens: otherwise the mirror's own
  values are all of them, and a request per key per open would be traffic
  for nothing.
- **Key names are interned** (2026-10-09): the core's `Keys` holds
  `&'static str` names, so a remote token's keys, to be the same `Keys` a
  net in process gives and to be asked with `Filter::matches`, need names
  that live for ever. Each distinct name is leaked once; the alternative, a
  second keys type of the viewer's own, would have made `NetView::keys`
  answer two ways.
- **The projection is deferred** (2026-10-09, §3.6): off by default as the
  brief asked, and not built, since it needs a refetch rule to keep counts
  true and is pipe-only. Built on 2026-10-12 with that rule (below).
- **`PlaceSummary` gained `key_names`, `ControlButton` two buttons, the bar
  a fourth always-there button (Filter)** (2026-10-09): `PlaceSummary` is
  `#[non_exhaustive]`, so the field is additive; the bar's tests count one
  more button. `TokenView` is unchanged: whether a token is hidden is a
  component of its own, `FilteredOut`, as `TokenOverflow` is.
- **A crossing is followed by a count read** (2026-10-12, §3.6). Under a
  projection the process tells of a token coming to match as `added` and of
  one ceasing to as `removed`, although it did not move, and leaves the
  hidden tokens a firing takes or places out of its lists; nothing on the
  wire tells those from a token arriving or leaving, or says how many a
  list left out. Rather than guess, an `added` or `removed` no firing in
  flight explains, or a firing whose lists are shorter than its edges, puts
  the counts in doubt, and one `get_state {token_limit: 0}` settles them:
  cheap (no tokens listed), exact on a pipe (it reflects every line before
  it and none after), one in the air per net. The alternative, keeping the
  previous filter's view of every token to tell a crossing from a move, is
  what the process's projection already keeps; and the counts between the
  doubt and the answer are off by the crossing, for a frame or two.
- **Every change of the projection reads the whole state** (2026-10-12):
  the process announces nothing on `set_filter`, and a widened filter shows
  tokens the mirror never saw, so turning it on, changing it and turning it
  off each send `set_filter` then `get_state`, and the view is rebuilt from
  the answer, as after a gap (§4.2). A narrowed filter could be applied
  locally; one rule for every change is simpler, and a change is a click.
- **`TokenFilter` gained a public field, `projected`** (2026-10-12), as
  `TokenView` gained `inner_count`: reading and setting it is additive, and
  code that builds a `TokenFilter` by hand adds `projected: false` (this
  crate's own tests did once). `clear` keeps the switch: it says how the
  filter is to be applied, not what it is.
- **The pointer picks the camera** (2026-10-12): a wheel, a pinch or a drag
  goes to the drawing under the pointer, the side panel's when it is in the
  panel's viewport, an inner window's when it is in that window, the
  canvas's otherwise, and `F` to the pane under the pointer or to the inner
  window that has the focus. A mode (a focused pane that takes every wheel)
  would need a way to tell which pane is focused that the canvas does not
  have, and the panel shares the canvas's window; the pointer is where the
  user is looking. Each pane keeps its own fit, limits and auto-fit, as the
  canvas does, so a pane fits by itself until the user pans or zooms it.
- **A coloured token keeps the theme's outline** (2026-10-12, §3.7): a
  runtime chooses a colour without knowing the theme, and a dark red token
  on the dark theme's place fill, or a pale yellow one on the light theme's,
  would vanish. The ring in the theme's token colour, which is chosen to
  read on the theme's place fill, keeps every token visible whatever its
  colour, and a token without a colour looks as before.
- **Inner views of a net in process are mirrors** (2026-10-12, §3.5): the
  remote mirror's own type read whole from the inner net whenever its state
  counter moves, rather than a view reading the inner `Net` each frame. A
  body that holds a token holds its nets out of reach, for as long as its
  firing is in flight, and a canvas or a pane descended into one would
  otherwise have nothing to draw; the mirror stands meanwhile, and every
  presentation draws a local inner net exactly as it draws a remote one.
  The cost is one read of an inner net per change of it, for the views open
  only.
- **`OpenInnerWindow` keeps naming a token of the loaded net** (2026-10-12):
  it is public and its meaning was "the loaded net"; the Window buttons,
  which act on the token selected on whatever net the canvas shows, ask the
  window registry directly, with the net's number.
- **The views form a tree, a child holding its parent** (2026-10-12, §3.5):
  the parent's mirror is where a child's token is seen to leave, so the
  parent stays open while a child is; a child's net goes with its parent's.
  The canvas holds every level it went through, so that `Backspace` goes up
  one level at a time to a mirror kept live.
- **A move takes a fixed time, whatever its length** (Oleg, 2026-10-13),
  as before the paths, not a constant speed. Repeat Step waits for each
  move, so a fixed time keeps every step's rhythm the same whichever edge
  it takes, and one number says how long a step plays; at a constant speed
  a long back-edge would crawl and a short arrow blink.
- **The speed control shows milliseconds per move as a number, with a
  slider, `-` and `+` buttons, and keys that do the same** (Oleg,
  2026-10-13). The number says exactly what is set, the slider gets there
  in one gesture, and `-`, `+` and their keys adjust it while watching
  without reaching for the panel.
- **The default pace halved** (2026-10-16): 700 ms a move under Repeat
  Step and while idle, 200 ms under Activate, from 1400 and 400, so the
  ratio, 2 : 7, and the one factor below stay as they were; the slider's
  range, 100 to 5000 ms, is unchanged, and 700 ms sits just past its
  middle (707 ms). An app that wants the old pace sets `Pace` at start-up.
- **One factor** (Oleg, 2026-10-13): Activate's quick moves scale with a
  step's, at the defaults' ratio, 2 : 7. One control with one meaning;
  Activate stays the quicker by the same proportion.
- **No settings file** (Oleg, 2026-10-13): the time lasts for the session.
  A library viewer writes no files of its own; an app that wants another
  default sets `Pace` (or calls `set_step_tween`) at start-up, and the
  control shows it.
- **Key tooltips after a 400 ms rest** (Oleg, 2026-10-13): one at once over
  every button would flicker as the pointer crosses the bar; a rest is a
  question. A node's tooltip on the canvas stays immediate: there the
  hover is the question.
- **The edge geometry is one function in a module of its own**
  (2026-10-13), `route.rs`, rather than `layout.rs`: the layout places
  nodes, and the arrow between two of them is drawing geometry (outlines,
  a curve's samples, the arrowhead's segment) that the renderer and the
  mirror share. The renderer reads the nodes' local translations rather
  than their global ones: they are the layout's positions to the bit, a
  pane's included, which is what the mirror computes from, and the pane's
  origin is added afterwards exactly as it is to a token's position.
- **`Tween` stays `Copy`** (2026-10-13): its corners are held inline, up to
  `Tween::MAX_POINTS` (32) points, rather than in a `Vec`, so that code
  that copies a `Tween` (this crate's tests do) still compiles; a route
  along a back-edge needs 23. `Tween::new` and `delayed` stand, and its
  public fields keep their meaning (`from` and `to` are the path's ends).
  The new fields are private, so a struct literal no longer builds one; it
  could not have without naming them anyway.
- **A route keeps its course when its slot moves** (2026-10-13): only its
  end moves, with its time, rather than a fresh straight move from where
  the token is, which would leave the arrow mid-flight under Activate; a
  straight move within a place is made again as before.
- **A token taken in flight keeps to the arrows** (2026-11-18): a token a
  transition takes while it is still on the arrow into its place goes the
  rest of that arrow, then the arrow into the transition, in one move and
  after whatever wait it had left, rather than straight from where it is to
  the start of the input arrow. A net fired by its own program, watched
  attached, does this whenever it fires faster than the view plays, and the
  straight move cut across the canvas. A token moving between slots, or
  standing in its place, departs as before.
- **Speed sits after Reset** (2026-10-13), not after Filter: next to the
  controls whose pace it sets. It stays in a read-only view, where tokens
  still travel; the bar's tests count one more button.
- **Right is faster, and the buttons read `slower` and `faster`**
  (2026-10-13). As first built the slider ran from 100 ms at the left to
  5000 at the right, so pushing a control called Speed to the right made
  the moves slower, and its `-` and `+` buttons could be read either way;
  Oleg found it backwards on the first look. Now the track runs the other
  way, the buttons say what they do, and the `-` and `+` keys follow the
  words, slower and faster, with the number still ms per move. (The
  brief's `−` would not have drawn anyway: the bundled font has no glyph
  past ASCII, as with `›` and `·` above.)
- **The slider rounds to 100 ms** (2026-10-13), the step of `slower` and `faster`, so
  that they go on from a round number; a track 160 pixels wide has about
  three pixels a step. (Replaced the same day: on the logarithmic track
  the slider snaps to 10 ms, below.)
- **One press path** (2026-10-13): a key and its button both go through
  `BarActions::press`, which replaced two copies of every action, so a key
  cannot drift from its button and the key table is the one place a key
  is bound.
- **Speed's tooltip names `-` and `+`** (2026-10-13): the keys work with the
  panel closed, and Speed is where a user looks for them. The brief named
  no key for Speed; it has none of its own.
- **A dim Reset's reason waits with its key** (2026-10-13): one tooltip per
  button, after the rest, its key first. Until now the reason showed at
  once. The dim Project, which has no key, still says why at once.
- **A logarithmic track** (Oleg, 2026-10-13, on trying the control on
  screen). On a linear track the fast settings sat crammed at one end:
  100 to 700 ms was an eighth of it, 2500 to 5000 half. What a viewer
  feels is the speed, the inverse of the time, so equal distances are now
  equal ratios: halving the time is the same slide anywhere, and 707 ms,
  √(100 × 5000), is the middle. The ends stay 5000 ms at the left and 100
  at the right, and `Pace` stays the one source; only the arithmetic
  between a share of the track and a time changed.
- **The slider snaps to 10 ms; the buttons keep 100** (Oleg, 2026-10-13).
  On the logarithmic track a 100 ms step is a fifth of it at the fast end
  (100 to 200 ms), so snapping to 100 would leave the fast settings out of
  reach again; at 10 ms every stretch of the track sets a time of its own
  (at the slow end, where a pixel is about 120 ms, the box and the buttons
  reach the times between). `slower`, `faster`, `-` and `+` keep their 100
  ms, a step a user can count, from whatever the time is (1325 goes to
  1425), so they no longer always land on a round number.
- **The number is a box to type in** (Oleg, 2026-10-13): a time known in
  advance is typed rather than slid to. It behaves as a text field does:
  a press starts the edit from the digits shown (a press and `Enter`
  change nothing), `Enter` and a press elsewhere set, `Escape` cancels.
  Hand-rolled on `Interaction` and `KeyboardInput` like the rest of the
  bar, with no experimental widget; its press goes through
  `BarActions::press`, and its tooltip through `button_tip` and the same
  400 ms rest. While it is edited the bar's keys are off, `F` included:
  every key it does not take as a digit (`Backspace`, `Enter`, `Escape`,
  `-`, `+`, the letters) would otherwise be a command too. It takes six
  digits at most, more than any time needs, so that it cannot grow
  without end; whatever is typed is clamped by `Pace::set_step_tween`.
- **One client id per connection, on every projected read** (2026-10-14,
  slice 12). The server keeps a filter per (user, net, inner net, client),
  so the id is what keeps two viewers of one net, or two connections of
  one viewer, from projecting each other. It is minted by the transport at
  construction and lives as long as it does: a reconnect of the stream is
  the same client, which is why the stream's `projection` line can say
  whether a filter still stands. It rides every read the server projects,
  filter or none: the server answers a client without a filter as it
  answers no client, and one rule needs no record in the transport of
  which nets, outer or inner, hold a filter.
- **The filter gate holds every request, not the reads alone** (2026-10-14,
  slice 12): a `set_filter` is a click, its answer is quick (the server
  reads the net's state with no tokens), and one rule (nothing overtakes a
  filter change) is simpler to hold than a list of the routes a filter
  projects.
- **`RemoteNet` reacts to the stream's `projection` line, not the transport**
  (2026-10-14, slice 12): the projection is `RemoteNet`'s, which knows what
  it set and on which net, and setting it again is its own `set_filter`
  then `get_state`, as after a load or a reset (§3.6). The transport
  passes the line on as it passes `stream_gap`. Since the follow-up on the
  branch the line lists every filter held on the net, so a filter missing
  from it is one the server lost, set again, and one at an address not
  projected is stale, cleared; until then the server sent a line per
  filter, and a missing one could only be told by the end of the list,
  which the stream did not mark.
- **A stale filter's net is read again after the clear** (2026-10-14,
  slice 12 follow-up), when the connection follows it, unlike the clear
  of a closed view, which nothing follows: the transport hands over the
  reopen's `stream_gap` before the stream's first line, so the read the
  gap asks for is sent before the clear and may come back through the
  stale filter.
- **A refused projection ends on the viewer's side** (2026-10-14, slice 12).
  The relay refuses a `{key, param}` clause it cannot evaluate; left as it
  was, the mirror would call its net projected and read every count as
  matching, while the reads came back whole. The net goes back to the view
  filter, and the status line says why. The same `set_filter` is not sent
  again; a change of the filter is.
- **A projection is cleared with the view it was set on** (2026-10-14,
  slice 12), in `close_inner`, when the view closes, rather than at the
  next frame's `project`: the view's address goes with it, so the
  projection keeps the nested id, and the clear does not depend on the
  token filter's system running again. `project` still clears a projected
  net no longer followed by that id, should a view go another way.
- **A count read ahead of the mirror waits for it** (2026-10-14, slice 12),
  rather than being asked again: over HTTP the answer often overtakes the
  stream on a running net, and asking again until the two met would poll
  for as long as the net ran. On a pipe an answer is never ahead.
- **The layout is a crate of its own** (2026-10-19): `petritype-layout`
  in petritype-rs, depending on the core alone, so that a renderer that is
  not Bevy draws with the same layout. The algorithm and its tests moved
  unchanged; before `src/layout.rs` went, the two gave the same positions,
  frames and ghosts to the bit on 48 nets under every setting. The crate
  speaks in its own `Point` and `Bounds`, and the orphan rule keeps a
  `From` impl to `Vec2` and `Rect` out of this crate, so the viewer
  converts with `ToBevy` where a value arrives. `Layout` is no Bevy
  resource there, so the viewer holds it in `LayoutRes`, a newtype as
  `NetRes` is, which derefs to it: a configured layout goes in as
  `insert_resource(LayoutRes(Layout::default()...))`.
- **The activity thumbnail** (2026-10-19, the activity thumbnail spec's
  step 3). `ThumbnailPlugin` keeps one `petritype-activity` model per net
  shown, the canvas's and each inner view's beside it, in `Activities`.
  The canvas's takes the frame's `PetritypeEvent`s, so a net in process
  and a remote net feed it the same core events, the remote mirror's
  translated from the wire; an inner view's takes the events its view
  applied in the frame. After the events, each place's count and each
  transition's in-flight state are read from the mirror whenever its
  version moved, which covers the counts the wire gives with no event and
  every resync, since a whole state read again moves the epoch and the
  model is built afresh from it. A model is built afresh whenever the
  net's `Epoch` moves (a rebuild for another net, a descend or ascend, a
  reload, a resync, a reset) and when the layout's direction or ghosting
  changes, and the frame's events are dropped then, since they
  may be the old net's. (Since slice 25, a descend or an ascend keeps the
  model of the net the canvas leaves and takes up the one kept of the net
  it shows: "A net keeps its history while the canvas shows another",
  below.) A change of the view filter alone keeps it: the
  thumbnail is of the whole net, from a whole-net layout each model keeps
  beside it, computed with `LayoutRes`'s configuration but never read
  from `LayoutRes`. A remote net has no core `Topology`, so the models and
  grids are built from ids and names (`Activity::named`,
  `Grid::from_layout_named`, added to the activity crate for this). One
  texture, the canvas's thumbnail, is painted every frame, and the panel
  shows it at a whole number of pixels a cell; the inner views' models
  are kept and fed but draw no thumbnail of their own until one is shown
  on the canvas, where it gets a model of its own. The panel and the
  settings window share one column at the canvas's bottom-right, so that
  they cannot overlap, and a test lays them out with the bar and the
  legend as the speed control's test does. `M` and `G` join the bar's key
  table; neither has a bar button, the bar being full, and the settings
  window's is in the panel's title. Under Activate the decay replaces the
  place highlights and the idle and fireable transition colours; the
  running, failed, chosen and switched-off colours stay, and so does a
  place filled by its token, which the traffic light's lamp needs.
- **The thumbnail panel, polished** (2026-10-20, after Oleg's first two
  looks). The title's word `Activity` goes, and with it the header: a
  header holding the button alone left an empty band over the thumbnail
  and kept the panel wide. The settings button lies over the thumbnail's
  top-right corner, positioned on its own inside the panel's padding,
  covering a few cells while shown and taking no room shown or hidden; it
  is displayed only while the pointer is over the panel, read from the
  `Interaction` the panel, the thumbnail and the button each carry, as the
  filter bar and the inspector read their roots'. The panel is the
  thumbnail and its padding, at least 112 by 40 pixels with the thumbnail
  centred: the button is 92.4 pixels wide and 19.6 high in the bundled
  font at 13 pixels, and a tiny net still has a panel to point at (the
  parcel net's thumbnail is 4 by 28). Bevy's bundled font, the FiraMono
  subset, maps printable ASCII alone (95 code points in its `cmap`), so
  the cog is a texture drawn at startup, 14 pixels square, a ring with
  eight teeth round a hole in the theme's button text colour, painted
  again when the theme changes. The word `settings` stays beside it: a cog
  alone would leave its name to the tooltip, which opens right of the
  pointer and at that corner would run off the window. (The button moved
  into the controls on 2026-10-21, below, and the cog is in the history
  player at the bottom-left corner since 2026-11-23, slice 22.)
- **The thumbnail's controls in one panel** (2026-10-21, after the record
  and the event log). The settings button, the history's bar and its play
  button were three things in three places; Oleg asked for one control
  panel above the thumbnail, shown while the pointer is over the panel or
  the controls, covering no cell: the slider on top, then a row of drawn
  buttons (to the oldest, one back, play or pause, one forward, to the
  newest, the mode as an hourglass or a ladder, the cog), then the line
  saying what is shown, `live` when the history is off. The controls are
  centred over the thumbnail with a 2 px gap and overhang both sides when
  wider, because thumbnails will stand side by side and cannot be asked to
  fit their controls; they slide left only to stay on the canvas. The
  controls turn the history on, and the jump to the newest turns it off,
  so `H` is a shortcut; a 1 px outline in the lit colour is the panel's one
  cue that it shows the history. The steps and ends are chevrons, single
  and double as in pagination, a different family from the solid play
  triangle. The settings window climbs to clear the controls and is capped
  to the room between the bar and the controls, scrolling with the wheel
  as the inspector does. The cog stands alone now, so the tooltip opens
  left of the pointer when there is no room to its right, and above it
  when there is none below. Since 2026-11-23 (slice 22, "The history
  player at the bottom left" below) these controls are the history player
  at the canvas's bottom-left corner, shown without hovering, and nothing
  shows above the thumbnail.
- **The drawing follows the history** (2026-10-21, after the controls).
  The thumbnail could show a past bin or entry while the canvas stayed
  live; Oleg wanted the review on the drawing itself, with its names and
  arcs. While the history shows a fold and `RecordSettings::drawing` is on
  (the default; the settings window's *Drawing follows history* row), the
  canvas's drawing takes everything from the fold, in either mode and
  whatever the run mode. Colours: the decay colours of the drawing palette,
  a transition in flight in the fold in the running colour, one whose
  failure is fresh in the failed colour, every other at its glow, so none
  draws fireable, which the fold does not know; the live place highlights
  (and the ghosts' copies of them), the step's chosen transition, the
  failure flashes and the outer flashes do not draw, and a place filled by
  its token takes its glow, the token being live. (Since slice 26, by
  event, the places the entry shown took from and put into take the input
  and the output colour, as a live firing gives them: "The history's entry
  lights its places", below.) Tokens: the live tokens
  hide with their entities, tweens and `Departing` state kept, so the step
  machine, which waits on tweens, is not held up; each place shown holds a
  `HistoryDisc` per token the fold counts, at the slots the live tokens take
  at rest, capped by the place's slots, in the theme's plain token colour,
  with no label, badge, tween or tooltip, since the log holds ids and
  counts and no values; the count text reads the fold's count plainly.
  Edges and names draw as ever and nothing moves along the edges: the pulse
  on the transition and the discs changing count show the order, and
  movement waits until it has been seen on the canvas. What stays live: the
  run controls, the speed, the filter and the record; the inspector, the one
  place with token values, its first row `live` in the frame's colour; a
  place's tooltip says the fold's count and a transition's its name alone;
  a click selects and, as ever, fires nothing, and a hidden token is not
  there to pick, so a click on its slot picks the place. The panes stay
  live and draw at half opacity meanwhile, a veil per pane camera in the
  page colour at half alpha over its drawing, so that the two times on
  screen are told apart. The cue: a frame round the canvas, under the bar,
  right of the filter bar while it is open and left of the inspector and
  the side panel while they are open, that takes no pointer, a 2 px inset
  border in the theme's active colour, and a caption centred under the
  bar (the legend has the top-left and the inspector the right) with the
  history's time text and, by event, a line saying what the entry at the
  position did, `fired dispatch: inbox -2, queue +1`, with the net's
  names, cut as a tooltip is. One accessor
  decides for the frame, `DrawingSource`: the fold while the drawing
  follows, the live model under Activate with the decay in the drawing,
  nothing otherwise; the colour systems, the discs, the counts, the veils,
  the tooltip and the inspector all ask it, while the frame and its caption
  show with the history and the setting on, before the first fold too, so
  that they come in the same frame as the thumbnail's outline.
  `History::fold` is
  called once a frame, after the history moves, and its model copied into a
  resource that the thumbnail paints and the accessor hands out, so that
  the systems reading it stay read-only. The discs are headless view
  entities kept by `ThumbnailPlugin`, as the mirror's are; `RenderPlugin`
  gives them the token disc. Tested headless: in `tests/drawing_history.rs`,
  each place's discs counting the fold at an entry with the live tokens
  hidden, and gone with the live tokens shown and the mirror exact when the
  history turns off; a step over a `Fired` entry moving a disc from the
  place taken from to the place put to; a live Repeat Step completing
  underneath while the discs hold until the history moves; a click
  selecting a transition and firing nothing, the history on or off; the
  setting off, the thumbnail the fold's and the drawing live. In the crate:
  the colours at the newest entry matching the live decayed drawing's
  within one dwell, a `Fired` entry's transition at its brightest, one in
  flight running and the counts reading the fold; the frame and its caption,
  one line by bin and two by event, absent with the history or the setting
  off, and the line for every kind of entry; a pane's veil at half alpha
  while the drawing follows and hidden after.
- **A thumbnail for every net on screen** (2026-10-23, after the controls
  centred on the panel so that it could grow). The viewer kept a model for
  each pane's net and drew none; the panel is now a row of pictures, the
  canvas's first, then one per pane in the order `Activities::views` gives,
  the order the views were opened, keyed by the `InnerViewId` it keys them
  by. `Activities` is the one source of which panes exist: a system after
  the thumbnail's spawns a column for a key newly there, despawns one gone
  and paints the rest each frame, so a pane opening or closing changes the
  row in that frame, and the row never asks the pane entities. Each pane's
  grid is the one its model already keeps beside it, computed when the
  model is built, so nothing is laid out a second time. The painter that
  filled the canvas's texture is one function of the model, the grid and an
  image, called for the canvas's texture by `ThumbnailPlugin` (the fold
  while the history shows one) and for each pane's by the panel (always
  the live model). Every picture has one cell size so that a small net is a
  small picture: with the default fit, the largest at which every grid fits
  the box of 160 by 100, so the canvas's picture shrinks when a larger net
  opens beside it. The pictures align at the top, 6 px apart; under each, a
  9 px label in the bar's text gives the net's name (the loaded net's, an
  inner net's within its token, `net` for one with none), cut as a tooltip
  is, its width its characters at the bundled monospace font's advance so
  that the panel's size, which placed the controls then and caps the
  settings window, is known before the text is measured; a label wider than its
  picture widens its column. The history is the canvas's, so the outline
  moves from the panel to the canvas's picture and the panes' pictures stay
  live. Hovering a picture showed the controls, as the panel did (until
  slice 22 moved them to the history player at the bottom left), and
  shows a tooltip at once with the net's name and, for a pane, `pane 1` by
  its place; a click on a pane's picture does nothing until a later round says
  what it should. `ThumbnailPanel::thumbnails_for_panes`, a viewer setting
  and none of the activity crate's, is on by default and flips in the
  settings window under *Decay in the drawing*; off, the panel is the
  canvas's picture alone, unlabelled, as before. Tested in the crate beside
  the panel's other layout tests, which need the bar and the UI layout:
  the canvas and two panes laid out in order at one cell size, a gap apart,
  aligned at the top and labelled, the panel the row and its padding and
  the controls centred on it (since slice 22, the pointer over a pane's
  picture showing its tooltip alone); a pane closing and opening changing the row
  in that frame; the outline round the canvas's picture alone with the
  history on, the canvas's texture the fold's and the panes' their live
  models'; the setting off; the tooltips. The earlier layout test runs with
  the setting off and on.
- **Tokens move with the entry during replay** (2026-10-23, after the
  thumbnail row). The drawing round left one thing open on purpose: by
  event, a step over a `Fired` entry showed the transition's pulse and the
  places' disc counts changing at once, the order without the motion. While
  `RecordSettings::motion` is on (the default; the settings window's
  *Replay moves tokens*, under *Drawing follows history*), a step of one
  entry by event, by a step or by play, moves the discs of the entry
  stepped over. `follow_tokens` keeps where the drawing stood last frame
  (`Replay`: the mode, the position, whether it played, the transitions in
  flight in the fold) and so tells a step of one entry from a jump; for a
  step it reads the entry with `EventPlayer::get` and plans a `Journey`:
  the discs that go in from their places, those already on the transition
  that join them, those that appear on it, the places they go out to, and
  what becomes of the rest, taken as the pause ends, held while in flight
  or faded. A `Fired` entry's go in along the input edges and out along
  the output edges; a `Launched` entry's go in and stay on the transition
  as `InFlightDisc`s, and its `Distributed` entry takes them on; a
  failure's go in, or start there when the transition was in flight, and
  come back along the input edges when restored or fade there when lost.
  Back is the same journey the other way, its sides exchanged. The discs
  that go in are each place's in its highest slots, paired in order with
  the slots they go to, each place's highest after the step, as many as it
  has room for beside the discs that stay. Discs are not conserved: an
  extra disc in is taken by the transition as the pause ends, and an extra
  slot gets a disc from the transition as the pause begins. Every slot
  gained or lost otherwise (an `Added`, a `Removed`, a `Count`, a place
  past its slots) fades in or out in place, and the discs on a transition
  the fold no longer has in flight fade there. Each disc on its way carries
  a `Motion { from, via, to, started, duration }` with its two legs, made
  with `Tween::along` through `route_out`'s points, the paths a live token
  takes, the way in being the way out reversed: in over the first two
  fifths, a pause on the transition's centre over the fifth between, out
  over the last two fifths, each leg eased as a live move is. It takes
  `STEP_MOTION`, 350 ms, for a step and the dwell under play, so that the
  discs arrive as the next entry begins. A new position finishes every
  motion at once before the next is planned, so the canvas never shows two
  entries; a jump, a step by bin, a change of mode and a new layout move
  nothing and draw the fold at once, with no disc on a transition, the fold
  counting no tokens in flight. While no motion runs the discs are kept to
  the fold's counts as before, so the fold stays the truth, and the count
  text reads the fold's count at once, as the caption and the colours show
  the entry at once, the discs carrying the motion. A fading disc takes a
  material of its own in `RenderPlugin`, the token colour at the motion's
  opacity, and the shared one again once whole; a disc not shown at all is
  hidden headless. The thumbnail does not animate. Tested headless in
  `tests/drawing_history.rs`: a step over a `Fired` entry, its disc between
  its place and the transition halfway along its leg in (a fifth of
  `STEP_MOTION`, since at half the pause holds it on the transition), on
  the transition at half, and every disc at rest with the fold's counts at
  the end; a step back, the same journey the other way, on the output side
  heading back; a jump moving nothing; play's motions taking the dwell; a
  second step finishing the first; a launch leaving its disc on the
  transition until its distribution takes it on; the setting off adding no
  motion. In the crate: each kind of entry's journey both ways, a motion's
  legs and pause and when a disc shows, the fades in place, and a fading
  disc's material.
- **A click on a pane's picture pans that pane** (2026-10-27, the question
  the thumbnail row left open). Every picture of the row is a map of its
  net, as a strategy game's minimap is, and a click on a map centres the
  view there, so one rule holds for every picture: a press on a cell pans
  the view the picture stands for to the cell's node, at the centre of
  that view's room, and that view stops framing its net by itself until
  its next Fit, as a drag does. For the canvas's picture that is what it
  did already. For a pane's, the view is the pane's own camera, the side
  panel's or the inner window's: the press finds the panes drawing the
  picture's `InnerViewId`, takes the node's place from the pane's layout
  and origin, and moves each one's `PaneCamera` so that the node sits at
  the centre of the room its fit frames the drawing in, the side panel's
  viewport or the window below its status line, less the pane's margin,
  turning its `PaneView`'s `auto_fit` off; `F` over the side panel, or in
  the focused window, frames it again. The side panel and an inner window
  on the same inner net share one view, and so one picture, and a press
  on it pans both. Panes have no view filter, so every node of a pane's
  grid has a place to pan to; an empty cell does nothing, as on the
  canvas's picture. The maths that puts a node at the centre of a room,
  from the target, the room, the view's size and the camera's scale, is
  one function for the canvas and the panes (`centre_in_room`), and the
  pane's room one function for the fit and the press (`pane_room`). Two
  other meanings were set aside: bringing the pane forward, since Bevy
  cannot ask for a window's focus on every platform and the side panel's
  picture shows only while the panel is unfolded; and selecting the net's
  token on the canvas, which for the side panel is circular and for a
  window would move the inspector and the side panel at once. Either can
  come later as a double-click or a modifier. Tested in the crate beside
  the row's tests: a press on the side panel's picture and on an inner
  window's, each putting the node at the centre of its pane's room, its
  fit off and the canvas's camera where it was; the side panel and a
  window on one net both panned by their shared picture; a press on an
  empty cell moving no camera; a Fit after the press framing the net
  again; and the centring maths on its own.
- **The history player at the bottom left** (Oleg, 2026-11-23, slice 22).
  The controls above the thumbnail, shown only while the pointer was over
  the panel, were taken for missing. One player now stands at the canvas's
  bottom-left corner, `MARGIN` (8 px) in from its left and bottom edges as
  the thumbnail stack is from the right and bottom ones, and is shown
  whatever the pointer does. Open while the history is on, 176 by 63 px,
  it is the old controls whole: the slider, the jumps to the oldest and
  the newest, the two steps, play and pause, the mode, the cog and the
  line, each behaving as before; the jump to the newest still turns the
  history off, which closes the player. Closed while the history is off,
  104 by 30 px, it is a `History` button, 68 px wide with its word at the
  bar's 13 px, which goes through the same press as `H`, the history on at
  the newest, and the cog; nothing else of the player shows. Play runs
  forward only; the steps go both ways. One box holds both forms, so that
  the cog is one entity: each part is marked with the forms it shows in
  (`ShownIn`) and the box takes the form's width. Where it stands: right
  of the filter bar while that is open, as the legend is; and the margin
  right of the legend when the legend, as laid out the frame before,
  reaches down to the margin above the player's top, which takes a short
  window or a net with many controls. It is never wider than the canvas
  less a margin each side and is cut there, its overflow clipped: the side
  panel's drawing is rendered by a camera of its own after the UI, so a
  node under it would be painted over, and the inspector is UI that the
  player would cover. The box carries `Interaction` and blocks the
  pointer, so no click falls through it. The settings window stays above
  the thumbnail panel, the activity's own corner, a margin over it; the
  panel keeps its floor of 40 by 40 px to point at. Left as it was: on a
  canvas narrower than the player and the thumbnail panel side by side,
  some 370 px, the two meet; `M` hides the panel.
- **The history with nothing to show** (Oleg, 2026-11-23, slice 24). The
  history's position is a bin's or an entry's absolute index, and there is
  none to stand at until the recorder has closed a bin or the log has
  taken an entry: a log started afresh, a record of long bins, a net that
  has not fired. The history then names no position, rather than the last
  one it stood at: `History::position` is `None`, and every reader shows
  that plainly, the line and the caption in words that name the mode by
  its unit (`no bin recorded yet`, `no event recorded yet`), the slider
  with no thumb, since a thumb drawn dim would still point at a place on a
  track that spans nothing. The buttons that move the position are dim,
  the way the bar dims a button that would do nothing, and their tooltips
  give the same words as the reason, so the cue is in one vocabulary; the
  jump to the newest, the mode and the cog act as ever. When the first bin
  or entry comes, the history stands at the newest, as turning it on puts
  it, and then holds still as the recording grows, as it always does.
- **A net keeps its history while the canvas shows another** (Oleg,
  2026-11-23, slice 25). Until now the canvas's model was built afresh
  whenever the epoch moved, and a descend or an ascend moves it, so a trip
  inside a vehicle threw away the record and the log of the net left.
  `Activities` now keeps the model of a net the canvas leaves, its record,
  its log and its clocks, keyed by the net: the run it belongs to (the net
  in process by its id, or the loaded net by its generation, which is 0
  before a connection's first state), and within it the outer net or an
  inner net by the id that stays with it while its token moves (its nested
  id, or for a net in process its own net id). They are kept for as long
  as the run holds: a reset, a reload and a new connection move it, and
  drop them, as they start the canvas's afresh; turning the recording off
  drops them too. Coming back, the kept model is taken up if it still fits
  the net: the same net in process at the same topology, or the same
  remote generation whatever the canvas's count of whole states read,
  which a descend or an ascend moves with nothing read again; and the same
  layout direction and ghosting. Otherwise one is built afresh, as before.
  Whether a net's events reach the viewer while the canvas is elsewhere:
  over a connection, in another process, over HTTP or attached alike, the
  loaded net's mirror stays live while the canvas is inside (§3.5) and its
  events stand for the frame they were applied in, so the kept model of
  the loaded net takes them each frame and misses nothing; in process the
  canvas's drain handed on the inner net's events alone and dropped the
  net in process's own, so `LocalViews` now keeps those for the frame
  while the canvas is inside, and the kept model takes them. An inner net
  the canvas left is followed only while a pane holds its view, and its
  kept model then takes the view's events as the pane's model does; once
  nothing follows it, nothing comes, and its model waits. Taken up again,
  a model that waited decays over the time away, its recorder takes that
  time at once as empty bins, a gap before the frame, and its counts and
  in-flight state are set from the view, each change a correction in the
  log at the time of the return, as the log takes the counts a resync
  gives: the entries from before stay, the gap shows, and the counts are
  right. In the frame the canvas changes net its events are dropped as
  before, the model taken up or built reading the state as it stands; an
  event of the net left in that frame, which a double-click's descend
  drains before the switch, reaches its kept model as a correction the
  next frame, its version having moved. At most
  `RecordSettings::kept_nets` are kept, 8 by default, the one left longest
  ago dropped first, the bound applied every frame so that lowering it
  drops at once, and 0 keeps none. Each is bounded as a net shown is, by
  the record's length and the log's count of events, so the default keeps
  at most some 120 MB of logs at the default count, and far less for nets
  that fire less; eight covers a net and a few of its vehicles, a level or
  two down, which is what a trip inside visits. The history turned on
  after the trip is at the newest, as ever. On when the canvas leaves a
  net, it follows the net shown, and on the way back it stands at the
  newest of the net shown again: its players follow the canvas's recorder
  and log, and those it comes back to are followed afresh, as a net shown
  for the first time is, which puts it at the newest, where the live net
  stands. Keeping a position per net would bring the history back to a
  moment chosen before the trip, with no sign of why it stands there, and
  the newest is one step from wherever the user wants to go. A pane's
  thumbnail is as before: its model is built when its view opens and
  dropped when it closes. The settings are as before: a new bin, length
  or count of events starts every recording afresh, a kept one's when it
  is next fed or taken up.
- **The history's entry lights its places** (Oleg, 2026-11-23, slice 26).
  By event the history shows one entry at a time, so it can light the
  places that entry touched as the live drawing lights the places of the
  event it applies: the places the entry took tokens from in the theme's
  input colour (`place_input`) and the places it put tokens into in the
  output colour (`place_output`). The live rule decides every case: the
  live drawing lights the places an event took from and then the places it
  put into, so a place both taken from and put into is in the output
  colour; a `Launched` entry lights the places it took from and a
  `Distributed` entry those it put into, a `Fired` entry both; a failure,
  an `Added`, a `Removed` and a `Mutated` light nothing, as their events do
  not, nor does a correction, which has no event. Live, a firing's
  highlight wins over a place's token fill, so in the history a place
  filled by its token takes the entry's colour too. Live, a place hidden in
  a closed group's box has no entity to light and the box takes no
  highlight; so too here, and the box keeps the colour the history gives
  the transitions it hides. A port's circle lights as a place does; a
  closed subnet place's box itself is touched by no entry of its net and
  keeps the history's colour, and what happened inside the subnet is not
  in the net's log, which keeps the net's own events, so its ports light
  only for the net's own firings. A ghost takes its place's highlight, as
  live it mirrors it. The colours hold for as long as the entry is shown,
  with no fade, since the entry is the moment shown and not an event that
  just happened; under play they move on with each entry. By time a bin
  covers many firings, so the places keep the activity scale, and the
  thumbnail and the transitions are unchanged in both modes.
- **Not in these slices:** enable and disable from the inspector;
  `inject`; position hints (the layout stays ours, protocol §5.1); the
  richer local token view (`local()` is where it would go); the
  projection of a net a pane shows; keys of inner tokens by path
  (`NETS_AS_TOKENS.md` R8); a search over labels (keys are the searchable
  surface, spec R7).
