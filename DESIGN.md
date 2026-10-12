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
that touch them shown from inside) on 2026-10-10.** This document covers one change:
letting the visualiser show a net it does not own. The first cut of the
crate is described in `../petritype-rs/DESIGN.md` §15, the interop
decisions in §19 of the same file, and the protocol itself in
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
    /// A request can name an inner net by `nested_id` (§3.5); false for
    /// `HttpTransport`.
    fn addresses_inner_nets(&self) -> bool { true }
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
- **`HttpTransport`**, with the cargo feature `http`: a net already loaded
  on a petritype-server worker, requests as the server's HTTP routes and
  notifications as server-sent events. As built (slice 5), §3.4.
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
Describing  --describe answered, version 1-->  Loading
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

`describe` is checked for `protocol_version == 1` and for the named net;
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
- per place: `type_name`, `serializable`, `nested`, `passive`,
  `key_names`, the true `count`, and the known tokens oldest first (a
  prefix, §4.3);
- per token: its place, `label`, `color?`, its `keys` as the last entry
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
  as `Take`, the plain edge the protocol asks for; a `take_where` or
  `mutate_where` carries its `filter`, places by id, §3.6);
- `generation`, `marking_version`, `running`, `progress` (its
  `step_count` and `fired_counts` counted on from each `fired` and
  `distributed`, since no notification carries them), `runtime`, the loaded
  net's name, the last `heartbeat` (`runtime_version` comes from `describe`
  and is kept beside the mirror);
- the queue of `petritype::Event` values the view has not drained yet,
  which is what `NetReader` hands `mirror_events` in place of
  `net.drain_events()`;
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
blocking, on `std` threads.

- **Requests.** Each request line becomes a route under `/api/nets/{net}`
  with `Authorization: Bearer <token>`: `get_state` is `GET
  /execution/state?token_limit=`, `get_log` `GET
  /execution/history?after=&limit=`, `get_token` `GET /tokens/{id}`,
  `get_place_tokens` `GET /places/{place}/tokens?offset=&limit=`, `step`,
  `start`, `stop` and `reset` `POST /execution/...`, `inject` `POST
  /inject` with `{place, token}`, `enable` and `disable` `POST
  /transitions/{name}/enable` or `/disable`. A query parameter the params
  lack is left out, and a path segment is percent-encoded as the server's
  `quote(text, safe='')` does. Each request runs on a thread of its own
  (connect timeout 10 s; read timeout 60 s for `start` and `reset`, 30 s
  otherwise), so a slow `step` does not hold up a `get_token` sent after
  it, and `send` never blocks. A 2xx body is the `result`. An error status
  whose body carries a string `reason` (a protocol error, or one of the
  control plane's own refusals: `worker_unreachable`, `not_loaded`,
  `not_assigned`, `net_not_found`, `timeout`) is an error with that code
  and the `detail` as its message; any other error status is
  `http_<status>` with the status line and up to 300 characters of the
  body; a request that got no answer (refused, timed out, TLS) is
  `unreachable`. `describe`, `load`, `set_param` and anything else without
  a route answer `unsupported`, and a name a path needs and the params lack
  `invalid_params`, without a request.
- **No handshake.** The net is loaded on the server's page and the server
  has no `describe` or `load`. `HttpTransport::skips_handshake` is true, so
  `RemoteNet` starts at `Syncing` and the first frame sends `get_state`
  (§3.2). `runtime()` comes from the state; `runtime_version()` stays
  `None`.
- **The stream.** One thread reads `GET /api/nets/{net}` for the net's
  `worker_id`, then the worker's stream, `GET
  /api/workers/{worker}/events?after=N` with `Accept: text/event-stream`
  and no read timeout, line by line. Each event's `data` is the worker's
  envelope `{seq, scope, net_id, kind, ts, data, marking_version,
  running}`. The net's own events (`scope: "net"` and its `net_id`) become
  notification lines `{method: kind, params: data}`, except
  `subprocess_output`, whose `text` goes to `Transport::stderr` and so to
  `RemoteNet::log`, and `memory_stats` and `log`, which are dropped. Other
  nets' events and the worker's own are dropped. The thread keeps
  `stream_version`, the envelope `marking_version` of the net's latest
  event, moved under the same lock as the line it came with.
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
  without a version are handed over at once.
- **The stale rule.** Over a relay a `get_state` answer can overtake the
  notifications it already reflects, so a state notification at or below
  the mirror's version applies nothing and is not a gap (§4.1).
- **A dead transport.** A token the server refuses (401 on any route), a
  net row that cannot be read or has no `worker_id`, or an event stream
  answered with an error status (401, 403, 404, the control plane's 400
  `Worker is ..., not ready`) ends the transport: `receive` hands over the
  lines already queued, then fails with one line (`the server refused the
  token: 401 Unauthorized: ...`, `net <id> is not on a worker`, `the event
  stream was refused: 403 Forbidden: ...`) and keeps failing, and `send`
  fails the same way. `RemoteNet` closes as it does for a pipe. A 403 on a
  route that changes the net (a `read` token driving it) is only that
  request's error.
- **Not yet.** The control plane does not relay `get_place_tokens` (the
  worker has the route; a server follow-up). Its plain 404 reaches
  `RemoteNet` as `http_404` and ends that place's paging, so a capped place
  knows only what the notifications tell it until the next resync. A
  transient worker outage is met only by the stream's reconnect: a
  `get_state` refused `worker_unreachable` meanwhile closes the connection,
  as any refused `get_state` does (§9, slice 2); riding out an outage is
  for a later slice. The worker is looked up once, so a net moved to
  another worker while connected is not followed.

### 3.5 Nested nets: the badge, and inner nets four ways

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

- **What the wire gives.** A place may be `nested` (and `passive`). A
  token entry in a state, a page or a `get_token` answer may carry `nets:
  [{name, nested_id, path, template?, count}]`; absent means none. An
  event inside an inner net arrives as `nested {path, nested_id, event,
  marking_version, running}`, whose `event` is read exactly as a line's
  notification is (an inner method this version does not know skips the
  whole line, quietly). It is not a state notification of the outer net:
  it moves no outer version and is never a gap (protocol §7.2, §12.3). The
  `produced` entries of a firing, `added` and `mutated` carry no `nets`
  (§12.2).
- **The badge.** `NetView::inner_count(place, token)` is the number of
  tokens in all the nets a token holds, `None` for a token that holds none;
  `NetView::inner_nets` lists them as `InnerNet` (name, nested id, path,
  template, count), and `PlaceSummary` says `nested` and `passive`.
  `TokenView::inner_count` carries the count, set when the entity is
  spawned and refreshed with the label (`StaleLabel`); the renderer draws
  it in a disc at the token's top-right, in the palette's `badge()` with
  `badge_text()` for the number and a thin ring, `99+` past 99. Its
  radius is the token's and three world units more, its digits 13 units
  tall: the transit city fits a 1280 by 720 window at about 1.6 units a
  pixel, where the disc is 11 pixels across and its digits as tall as a
  transition's name. A net in process answers from `Net::nested` and the
  inner nets' place counts; a
  change inside comes out of its log as `Event::Nested`, which marks the
  token stale. A remote token keeps the `nets` its last full listing gave,
  and a `nested` for an id a known token holds moves that token's count:
  `added` +1, `removed` −1, `fired` +produced −consumed, `launched`
  −consumed, `distributed` +produced, a `failed` that restored +consumed;
  `mutated`, `toggled`, `param_changed` and `fireable` nothing; an inner
  `reloaded` (the net replaced wholesale) reads the token again. A
  `nested` for an id no known token holds is ignored, as is any while a
  whole state is on its way, which will say it. The remote mirror tells the
  view which tokens' counts moved, since no event of the outer net says so.
- **Reading a token's nets.** A token a firing or an `added` puts into a
  nested place is read with `get_token`, the request the selection makes,
  and its `nets` are taken from the answer; until then it has no badge. The
  answer is later than every `nested` read before it, so it simply replaces
  the count. While a body holds a token (from `launched` to the landing) the
  mirror does not have it, and the token's inner events are not counted:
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
- **Routing.** A `nested {path, nested_id, event}` moves the badge of the
  outer token holding that net (§ above), and of a token of an open view's
  net holding it (a second level); it marks a peek of that net out of date;
  and if a view of that net is open, its event is unwrapped and applied to
  that view's mirror as a top-level notification would be, its `path`
  becoming the view's address (the breadcrumb follows the bus from `Depot`
  to `In Transit`). A `nested` for a net no view has open only moves
  badges, as before. Every read made of a view names it by `nested_id`,
  never `path`: `get_state`, `get_place_tokens` and `get_token`. A view's
  events are read by whatever draws it in the frame they were applied,
  without draining them, since the canvas and several panes may draw one
  net; the canvas still drains the events of the net it shows.
- **Lifetimes.** A view closes when its net is gone, whoever holds it: an
  answer `unknown_net` to a read of it, an outer `reloaded` (a reset or a
  load: every view, `inner net gone: reset`), or an outer `removed` of the
  token holding it (`inner net gone: its token was removed`). A token an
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
     `Backspace` or Up go back. `descend` opens (or holds) the view and the
     canvas switches to it once its state is in, at once if another
     presentation already holds it; `phase()` says `Syncing` until then and
     the outer net stays drawn. `ascend` releases it and rebuilds the view
     from the outer mirror, which was kept live: nothing is fetched. The
     epoch counts on across a change of net, as before. The Descend button
     is always there for a remote net: dim when nothing it could act on is
     hovered or selected, lit in the theme's active colour when a token that
     holds nets is (the hover is kept in `Hovered` by the tooltip), so that a
     user learns the net allows it. Controls stay outer-level (§10).
  2. *The side panel* (`SidePanel`), a second viewport on the right of the
     canvas, left of the inspector, `SIDE_PANEL_WIDTH` (420) wide, folded at
     first; `P` (free: `ArrowRight`, `Backspace`, `Enter`, `Escape`, `F`,
     `I`, `K`, `R`, `T` and `Space` were taken) and the Panel button unfold
     and fold it, and the canvas's fit leaves room for it. Unfolded, it
     opens a view on the token selected on the canvas when that token holds
     nets and follows the selection, releasing the view when the selection
     moves on or the panel folds; while the token stays selected it stays on
     its net, which the view follows as the token moves. With no such token
     selected its status line says `Select a token that holds nets to see
     inside it.`; a refusal says why (over HTTP, or a token inside the inner
     net the canvas shows: one level), and a view gone says that. It has its
     own `Pane`: its own index and layout (the defaults, no clusters, no
     ghosts) and its own fit; the cluster filter and the token filter apply
     to the canvas only. Firings inside animate there as on the canvas
     (the outputs of a firing in one piece wait for its inputs). A click in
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
     most. The hover tooltip of a badged token gives the counts when a
     current peek knows them: `holds cabin: Door 3 | Doors Open 1`, places
     with tokens only.
- **Panes.** The panel's and each window's drawing is a `Pane`: a root
  entity with the view drawn, its own `ViewIndex`, layout and dirty
  places, whose drawing's entities are its children marked `InPane`. The
  canvas's systems leave `InPane` entities alone (its tokens are still
  exactly the marking of the net shown); the pane systems keep each pane's
  entities equal to its view's mirror with the canvas's own functions
  (`spawn_view`, `Apply`, `place_tokens`, `transition_state`). Each pane
  sits far from the canvas and from the others (`PANE_SPACING`), its
  drawing on `PANE_LAYER` (by propagation from the root, labels and badges
  included) and its edges on `PANE_EDGE_LAYER`, which only the panes'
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
- **The HTTP limit.** petritype-server does not relay `nested_id` yet.
  `Transport::addresses_inner_nets`, true by default, is false for
  `HttpTransport`, and every inner view is refused with `descend needs a
  direct runner`: `descend` and `open_inner`, the side panel (which says
  so), a window (the canvas's notice says so) and a peek (nothing is asked).
  Badges work over HTTP: they need no address.
- **Controls and status.** The status line begins with the breadcrumb
  while the canvas shows an inner net, `transit > Depot/#17/cabin`, then
  the notice if there is one (`inner net gone: reset`, `descend needs a
  direct runner`), then the outer note, and says `fired: 0 inner | 1 outer`
  and `Backspace: up` before `F: fit`. The notice (`RemoteNet::notice`)
  stays until the next descend or ascend. `descend_blocker(place, token)`
  says why a descend, a window or the panel would do nothing; the inspector
  shows it in place of `Enter: descend`. The panel's and the windows' status
  lines say where the view is, the outer note, `fired: N inner | M outer`
  and the inner version.
- **Not in this phase.** Inner views of a net in process: the badge is
  there, and the inspector says descending needs a remote source (a local
  `NetRes` would read `Net::nested` directly). Nor do the local run modes
  fire inner nets: they `select` and `launch` the outer net's transitions
  (§5), never `Net::step_inside`, so a net in process moves inside only
  when an outer body or the app steps an inner net; the badge follows
  either way. Deeper than one level: a nested token inside an inner net
  shows its badge, and `Enter`, the panel and a window on it say `descend
  goes one level down for now`. A token's other inner nets: the first is
  taken. Inner views over HTTP, until the server relays `nested_id`.
  Panning and zooming a pane. Keys of inner tokens by path. Drawing token
  colours, as before.

### 3.6 Keys and the token filter

As built 2026-10-09: phase 4 of token keys
(`Cyberpunk2020-Simulation/dev-docs/TOKEN_QUERYING_AND_FILTERING.md`, R4,
and the decisions of its §7), on protocol §13 as `petritype-runner` sends
it (`../petritype-rs/DESIGN.md` §8.3, transcript `06_keys_query_filter.json`).

- **What the wire carries.** `topology.places[].key_names`; `keys` on a
  token entry (a state, a page, a `get_token` answer, a query match), on
  `added` and `mutated` (as they stand after the change) and as the fifth
  element of a `produced` entry, whose fourth is then `null` when the token
  has no colour; `take_where` and `mutate_where` edges with their `filter`
  (`{clauses, places?, prefix?}`, places by name); and `hidden {kind,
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
- **`TokenFilter`, beside `ViewFilter`.** `ViewFilter` (§10) says which
  places and transitions are laid out, by cluster; `TokenFilter` says which
  tokens of the shown places are drawn, by their keys. It holds a core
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
  marked `FilteredOut`: not drawn (nor its badge), not picked by a click or
  the tooltip, and given no slot, so the drawn tokens pack from the centre
  and the hidden ones wait at it, as a token past the place's capacity
  does. The entities stay the mirror's tokens (the tests' invariant holds),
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
  petritype-server has no route for either yet: the transport answers
  `unsupported`, which is logged, and the mirror's own values stand in.
- **The projection, off.** `set_filter` would have the process stop sending
  the hidden tokens' details. Not built (deferred, §10): one process may
  serve several viewers through petritype-server, whose HTTP transport has
  no `set_filter` route; and under a projection a token that stops matching
  arrives as a `removed` that is no removal, and one that comes to match as
  an `added`, so the mirror's counts would drift from the truth until the
  next `get_state`, where the filter on the view side keeps them exact. The
  wire shapes are read (`hidden`, `matching` on a place's marking and a
  page), so a projection set by hand through `RemoteNet::request` is
  followed as far as the counts allow. The next step is a switch on
  `TokenFilter`, off by default and only over a pipe, that sends
  `set_filter` and refetches the state after every `added` or `removed`
  the filter could explain.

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
- While a `get_state` is outstanding, state notifications are **not**
  applied: every line read before the response is already reflected in it,
  and every line after it carries a higher version. The response installs
  its version and normal application resumes. Non-state notifications
  (`reloaded`, `fireable`, `execution_stopped`, `idle`, `heartbeat`,
  `load_progress`) are handled whenever they arrive.

### 4.2 Resync

A `reloaded` notification, a version gap, or a `stream_gap` from a relay
each send a fresh `get_state`, and the phase goes back to `Syncing` until it
is answered; only the response to the most recent one counts, earlier ones
are discarded. (An earlier draft also refetched when a response's
`generation` differed from the mirror's; on a pipe that cannot happen
without a `reloaded` following, which refetches anyway, so it is not done.)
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

## 5. Driving the net process

The run modes keep their names and meaning; a remote source asks the net
process to do what the local source does itself. The local systems in
`run.rs` and `reset.rs` run only when `NetRes` exists, their remote
counterparts only when `RemoteNet` does.

| control | local (today) | remote |
|---|---|---|
| Step | `select`, `launch`, body on a thread, `distribute` | one `step` request; animate from what it causes |
| Repeat Step | as Step, waiting for each animation | `step`, wait for its response and the animation, then the next `step` |
| Activate | launch everything fireable every frame | `start` on entering the mode; `stop` on leaving it; `execution_stopped` drops to idle |
| Reset | rebuild from `NetFactory` | one `reset` request; `reloaded` then `get_state` rebuild the view (§4.2) |
| Executor, Generation | as today | not used: bodies run in the net process; `generation` comes from the protocol |

**Step and Repeat Step.** `StepPhase` gains a variant, `Requested`: a
`step` has been sent and the net process has not yet said which transition
it chose. From there a `launched` (either runner) or a one-piece `fired` names the
transition and moves to `Absorbing(t)`; a `distributed`, or the delayed
half of a `fired`, moves to `Settling(t)`; `failed` moves to `Settling(t)`
with the failure flash; a response saying `fired: false` goes back to
`Ready` and, under Repeat Step, to idle, as `select()` returning `None`
does locally. `derive_transition_states` already lights `Absorbing` and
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
Activate on a remote net is sequential where the local Activate launches
everything fireable every frame; what it looks like is the net process's
pace. A `"24/7"` net emits `idle` and keeps running until the user leaves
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

- **Overview.** Counts of places, transitions and edges, `fired`, the mode,
  for both sources. Local only: tie-break, resettable, executor. Remote
  only: `source: remote`, the runtime and its version, the net's name,
  generation, version, the connection phase, the last heartbeat's
  `executing_transition` and when its body started. The panel refreshes
  on `RemoteNet::revision`, which moves with what the version does not
  say: the phase, a heartbeat, `running`, a token's value.
- **Place.** Name, type name, count, its key names, the tokens oldest
  first (up to 50, of the mirror's known prefix), readers and fillers from
  `edges()`, a keyed edge with its filter (`Migrate Forest Wetland
  (TakeWhere class in {Bird})`). Same for both. While the token filter is
  active the count says how many are hidden (`count: 2 (1 hidden by the
  token filter)`), and the tokens listed are the matching ones under
  `Tokens (1 hidden)` (§3.6).
- **Transition.** State, enabled, in flight, times fired (`FiringStats`,
  built from `PetritypeEvent`, which both sources emit), last failure,
  inputs (a keyed one with its filter, `Forest (TakeWhere class in
  {Bird})`), outputs; `priority` when known; `detachable` and `params` when
  the source has them; the `detail` rows (Python's `function_name`,
  `signature`, `docstring`; Rust's `params`, `detachable`) as plain key
  and value rows, which the viewer shows and never depends on (protocol
  §5.1).
- **Token.** Place, its keys (`species: Robin`, one row each, in
  declaration order, above the label) and label for both. A token the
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
  gone: reset`, `descend needs a direct runner`), then for a moment the
  outer firing that touched the inner net (`outer: Board Depot`), counts
  its firings `fired: 0 inner | 1 outer`, and says `Backspace: up` before
  `F: fit`. While the token filter is active the line says
  `filter: class in {Mammal}` before those last hints, and the banner
  stands just before it (§3.6).
- **Nested nets** (§3.5). The overview of an inner net adds `inside:` the
  outer net, `address:` its path, `nested id:`, `template:` and
  `Backspace: up`. A nested place says `holds nets: yes` (and that an
  outer body steps them, if passive). A token that holds nets lists them
  under `Inner nets`, `cabin: 3 tokens, template Cabin`, then `Enter:
  descend`, or why not: a net in process says descending needs a remote
  source, an inner net that it goes one level down for now, HTTP that it
  needs a direct runner.
- **Peek** (§3.5). Under that, for a remote token the canvas could descend
  into, what the peek into its first net found, under `Inside cabin`: one
  row per place with its count (`Door: 3`, `Seats: 0`, ..., every place,
  in topology order), then `fireable: Sit, Stand` or `fireable: none`;
  `peeking inside...` until the answer comes, and `inner net gone` if it
  was answered `unknown_net`. The rows refresh on `RemoteNet::revision`,
  which a peek's answer moves.
- **The side panel's selection** (§3.5). After a click in the side panel
  the inspector describes the panel's inner net: its overview (`Inner
  net`, places, transitions, `inside:`, `address:`, `nested id:`, `fired: 3
  inner | 5 outer`, `Click a place or transition in the panel.`), or the
  place, transition or token selected in it, read from that view's mirror
  (a token's value asked with `get_token {nested_id}`; a transition notes
  that `times fired` counts the canvas's net). The canvas's token filter
  does not apply there. The next click on the canvas gives the inspector
  back to the canvas's selection.
- **Tooltip.** Names, counts and states come from `NetReader`; a token that
  holds nets adds `holds cabin (3 tokens)`, one line per net, or for its
  first net while a current peek knows them the counts of the places with
  tokens, `holds cabin: Door 3 | Doors Open 1` (`|` for the brief's `·`,
  which the bundled font lacks). A place reads
  `matching / count` and `n hidden by the token filter` while the filter is
  active; a hidden token is never under the pointer.
- **Overview.** While the token filter is active, `token filter: class in
  {Mammal}`.
- The inspector stays read-only. Enable and disable, `inject` and
  `set_param` are the same two requests or `Command`s on either source and
  are a separate change.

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
carries each of them; the last two rows are what it does not.

| shown in Bevy | protocol field |
|---|---|
| disabled transition (grey, dashed) | `transitions[name].enabled`, `toggled` |
| fireable transition | `transitions[name].fireable`, the `fireable` notification |
| in-flight transition (gold) | `transitions[name].in_flight`, `launched` / `distributed` (both runners) |
| current priority (inspector) | `transitions[name].priority?` |
| failed firing (red flash, tokens travelling back) | `failed {restored, consumed}` |
| token identity across frames | stable token ids within a generation |
| token labels | `label` on `marking`, `fired`, `distributed`, `added`, `mutated` |
| token colour | `color?`: kept in the mirror, not drawn yet (nothing local has one) |
| a token's badge: the tokens its nets hold | `nets[].count` on token entries (`get_state`, `get_place_tokens`, `get_token`), kept from `nested` (§3.5) |
| a place whose tokens hold nets (inspector) | `topology.places[].nested`, `passive` |
| the inner net shown, and where it is now | `get_state {nested_id}`: its own state with `path`, `nested_id`, `template`; `nested.path` as it moves |
| what fires inside the inner net shown | `nested` around `fired`, `launched`, `distributed`, `failed`, ..., with the inner `marking_version` |
| several inner nets followed at once (canvas, side panel, windows), each by its own version | one `get_state {nested_id}` per inner view; `nested` routed by `nested_id`, the inner `marking_version` per net |
| an inner net gone, and the views on it closing | `unknown_net` answering a read of it; an outer `reloaded`; an outer `removed` of its token; `get_state {nested_id, token_limit: 0}` after a firing took its token |
| a peek: an inner net's counts and fireable transitions | `get_state {nested_id, token_limit: 0}`: `marking.places[].count`, `transitions[].fireable`; asked again when a `nested` moves its version |
| the outer firing that touched an inner net, and where | an inner `added`, `removed`, `mutated` or `param_changed` between an outer `launched` and its landing, or before an outer `fired` in one piece; the inner place it names |
| a token's keys (inspector), the token filter, the filter bar's keys and values | `topology.places[].key_names`, `keys` on token entries, `added`, `mutated` and the fifth element of `produced` (§3.6) |
| a key's values over the whole net, when the mirror knows only some tokens | `distinct {key}` (§3.6) |
| a keyed edge (dashed) and its filter (inspector) | `kind: "take_where"` / `"mutate_where"` with `filter` |
| a hidden token's arrival or departure under a projection | `hidden {kind, place}`; the projection itself (`set_filter`) is not used (§3.6) |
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
   predates the keys. Settled on the way: hidden tokens keep their entities;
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

## 10. Decisions of this pass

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
  `focus` became `Option<&[&str]>`, the one breaking change.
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
  true and is pipe-only.
- **`PlaceSummary` gained `key_names`, `ControlButton` two buttons, the bar
  a fourth always-there button (Filter)** (2026-10-09): `PlaceSummary` is
  `#[non_exhaustive]`, so the field is additive; the bar's tests count one
  more button. `TokenView` is unchanged: whether a token is hidden is a
  component of its own, `FilteredOut`, as `TokenOverflow` is.
- **Not in these slices:** drawing token colours; enable and disable from
  the inspector; `inject`; position hints (the layout stays ours, protocol
  §5.1); the richer local token view (`local()` is where it would go);
  inner views of a net in process (they would read `Net::nested`
  directly), deeper than one level, of a token's other inner nets, or over
  HTTP (§3.5); panning and zooming a pane; the projection (`set_filter`,
  §3.6); keys of inner tokens by path (`NETS_AS_TOKENS.md` R8); a search
  over labels (keys are the searchable surface, spec R7).
