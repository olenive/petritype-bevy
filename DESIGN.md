# petritype-bevy: design

Status: **design, 2026-10-03, revised the same day against protocol version
1 as built. Slice 1 of §9 (the `NetReader` over the local source) landed
the same day, slice 2 (the remote mirror) on 2026-10-04 and slice 3
(driving a remote net from the controls) the same day, and slice 4 (the
child process) on 2026-10-04 too, with slice 4a (hiding a token while
its tween waits, found on the first run on screen) the same day; slice 5
is not yet implemented.** This
document
covers one change: letting the visualiser show a net it does not own. The first cut of the crate is
described in `../petritype-rs/DESIGN.md` §15, the interop decisions in §19
of the same file, and the protocol itself in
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
- Tests also drive the Rust runner's `Owner` in process, behind the same
  trait, as a dev-dependency on `petritype-runner`: every request line goes
  to `Owner::handle` and its lines come back. That gives real Rust-shaped
  traffic with no child process; Python-shaped lines are written by hand
  from the protocol's examples. HTTP and server-sent events are a third
  implementation later (§3.4).

### 3.2 Connecting

```rust
RemoteNet::spawn(command, net, params)  // ChildTransport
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
- per place: `type_name`, `serializable`, the true `count`, and the known
  tokens oldest first (a prefix, §4.3);
- per token: its place, `label`, `color?`;
- per transition: `enabled`, `in_flight`, `priority?`, `detail` rows; and
  the fireable set, with a counter moved by each `fireable` notification,
  because that notification leaves `marking_version` alone and the view's
  fireable cache would otherwise not notice it;
- the tokens a `launched` took, by transition, so that a `failed
  {restored: true}` can put them back at the front with their labels;
- `edges` as `EdgeInfo` (an input `kind` this version does not know draws
  as `Take`, the plain edge the protocol asks for);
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
  every frame.

### 3.4 Later: HTTP and server-sent events through petritype-server

A remote net already running on a worker, reached with a personal access
token (`petri_pat_...`, scope `read` to watch, `operate` to drive). Requests
become the server's HTTP routes and notifications arrive as server-sent
events (protocol §9); `stream_gap` is a gap (§4.2). A third `Transport`
behind a cargo feature so the default build gains no HTTP client. Not
started until §3.1 works end to end.

## 4. Applying the protocol

### 4.1 Order and the version rule

A net process writes every notification a request causes before that
request's response (protocol §3), from one thread. Two rules follow:

- A state notification is applied when its `marking_version` is the
  mirror's plus one, and the mirror moves to it. Anything else is a gap.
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
a gap too. The response **replaces the mirror wholesale and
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

## 6. Inspector, status line, tooltip

- **Overview.** Counts of places, transitions and edges, `fired`, the mode,
  for both sources. Local only: tie-break, resettable, executor. Remote
  only: `source: remote`, the runtime and its version, the net's name,
  generation, version, the connection phase, the last heartbeat's
  `executing_transition` and when its body started. The panel refreshes
  on `RemoteNet::revision`, which moves with what the version does not
  say: the phase, a heartbeat, `running`, a token's value.
- **Place.** Name, type name, count, the tokens oldest first (up to 50, of
  the mirror's known prefix), readers and fillers from `edges()`. Same for
  both.
- **Transition.** State, enabled, in flight, times fired (`FiringStats`,
  built from `PetritypeEvent`, which both sources emit), last failure,
  inputs, outputs; `priority` when known; `detachable` and `params` when
  the source has them; the `detail` rows (Python's `function_name`,
  `signature`, `docstring`; Rust's `params`, `detachable`) as plain key
  and value rows, which the viewer shows and never depends on (protocol
  §5.1).
- **Token.** Place and label for both. Then: locally, the JSON through
  `local()` with the crate's `serde` feature, as today; remotely,
  `get_token`, requested when the selection lands on a token not yet in the
  cache and shown when its response arrives, `kind: "json"` pretty-printed
  under `JSON` or `kind: "text"` as it is under `Value`; `fetching the full
  value...` until then.
- **Status line.** `fired`, `state` (the version), the mode, `in flight`
  for both; a remote source that is not live shows its phase instead, then
  the mode (`loading   mode: idle   F: fit`, `closed: load failed: ...`).
  The phase is named without the net, which the overview shows.
- **Tooltip.** Unchanged: names, counts and states come from `NetReader`.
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
  only when a runner is there, and pass with a message otherwise.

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
   the server speaks version 1.

## 10. Decisions of this pass

- **Own wire types, not `petritype_runner::protocol`.** The runner's types
  are the server's and strict where a client must be lenient: they would
  refuse a Python `detail` object and a four-element `produced` entry.
  Reading the spec twice is the cost; replaying the Rust runner through the
  in-process `Owner` in the tests keeps the two readings honest.
- **The remote source is always compiled**, no cargo feature: `serde_json`
  is small and one build is one thing to test. The `serde` feature keeps
  its meaning, JSON for a local token through `petritype/serde`.
- **Nothing blocks at construction.** `describe`, `load` and the first
  `get_state` happen in systems, frame by frame, so a slow load is visible
  and a scripted test drives the whole sequence.
- **Resync is a rebuild** (§4.2); **a capped place is paged** (§4.3).
- **Remote Reset needs no factory and no flag** (§5).
- **A one-piece `fired` is played back in two halves** with a delayed
  tween (§4.4). Neither runner sends one since 2026-10-04; it is still
  decoded and played back so.
- **Not in these slices:** drawing token colours; enable and disable from
  the inspector; `inject`; position hints (the layout stays ours, protocol
  §5.1); the richer local token view (`local()` is where it would go).
