# petritype-bevy: design

Status: **design proposal, 2026-10-03, not yet implemented.** This document
covers one change: letting the visualiser show a net it does not own. The
first cut of the crate is described in `../petritype-rs/DESIGN.md` §15, the
interop decisions in §19 of the same file, and the protocol itself in
[`../petritype/PROTOCOL.md`](../petritype/PROTOCOL.md)
(<https://github.com/olenive/petritype/blob/main/PROTOCOL.md>), which is the
source of truth for every shape named here.

## 1. The goal

Today the visualiser owns its net: `NetRes(Net)` is a Bevy resource, the
mirror drains `net.drain_events()` every frame, and `run.rs` drives the net
itself through `select`, `launch`, `Firing::run` and `distribute`. That
covers a Rust net compiled into the app and nothing else.

**Decided 2026-10-03.** The mirror gains a **source**: either the net in
process, as today, or a **remote** net reached through the shared protocol.
A remote net may be Python (`python -m petritype.runner`) or Rust (a binary
built with `petritype-runner`). The view, layout, animation, inspector and
controls do not care which.

Why: the runtime is chosen per net and the viewer per session. A Python net
should be watchable in Bevy without porting it, and a Rust net served by
petritype-server should be watchable in Bevy as well as in the browser.

## 2. The source abstraction

```rust
pub enum NetSource {
    Local,                 // NetRes(Net) is present, as today
    Remote(RemoteNet),     // a protocol client and the mirror it keeps
}
```

- **`Local`** is today's code path, kept as it is. `NetRes(Net)` stays the
  public way to hand the plugin a net.
- **`RemoteNet`** holds a transport (§3) and a mirrored copy of what the net
  process last said: the topology, the per-transition state (`enabled`,
  `fireable`, `in_flight`, `priority`), the capped marking with labels and
  colours, the progress counters, `generation` and `marking_version`.
  It is kept equal to the net process by applying protocol notifications, and
  refetched with `get_state` on a version gap, a `reloaded` notification, or
  a `stream_gap`.

Every system that reads the net today goes through `Res<NetRes>` (nine
files: `mirror.rs`, `run.rs`, `render.rs`, `inspector.rs`, `selection.rs`,
`controls.rs`, `reset.rs`, `view.rs`, `lib.rs`). They move to one
`SystemParam`, `NetReader`, whose methods keep the read API's names (`places`,
`transitions`, `edges`, `label`, `count`, `tokens`, `is_enabled`,
`is_in_flight`, `fireable`, `priority_of`, `fired_count`, the counters) and
dispatch to the local net or the remote mirror. Methods that only a local
net can answer (`token::<T>`, `Net::id`) return `Option` or stay on the
local path.

**Identifiers.** The view is keyed by `PlaceId`, `TransitionId` and
`TokenId`, and `PetritypeEvent` wraps `petritype::Event`. The remote source
keeps those types rather than introducing a second set of keys: it numbers
places and transitions in topology order and parses token ids (decimal
strings) as `u64`, creating the ids through their public `serde` form,
which is why the remote source needs this crate's `serde` feature. So
`ViewIndex`, the view components, `FiringStats` and every
`PetritypeEvent` reader keep their types. Explicit constructors in the core
would be cleaner and are listed as a deferred question in
`../petritype-rs/DESIGN.md` §17.

## 3. Transports

### 3.1 First: spawn the net process and talk NDJSON

**Decided 2026-10-03.** `RemoteNet::spawn(command, net, params)` starts the
net process with piped stdin and stdout, reads `describe`, refuses a
`protocol_version` it does not speak, sends `load`, then `get_state`.

- A reader thread parses stdout lines and sends them into a channel; a
  system drains it each frame, as `collect_completions` drains body results
  today. Requests carry ids and their responses are matched to them.
- stderr is read on a second thread and shown as the net's log (a later
  panel; first cut prints it).
- Commands: `python -m petritype.runner --module <module>` for a Python net,
  the binary's path for a Rust one. Which nets exist comes from `describe`.
- Dropping the source sends `shutdown`, then kills the child if it has not
  exited.

### 3.2 Later: HTTP and server-sent events through petritype-server

A remote net already running on a worker, reached with a personal access
token (`petri_pat_...`, scope `read` to watch, `operate` to drive). Requests
become the server's HTTP routes and notifications arrive as server-sent
events (`PROTOCOL.md` §9). Native only, behind a cargo feature so the
default build gains no HTTP client. Not started until 3.1 works.

## 4. What changes in the mirror and in `run.rs`

### `MirrorPlugin`

- `build_view` reads the topology through `NetReader` and rebuilds when the
  topology counter changes (local) or when the generation changes (remote).
- `mirror_events` gets its events from the source: local drains
  `net.drain_events()` as today; remote translates notifications into
  `petritype::Event` values and feeds the same match. The mapping is direct
  because the protocol's state notifications are `Event`'s variants by
  name: `fired`, `launched`, `distributed`, `failed`, `added`, `removed`,
  `mutated`, `toggled`. `fired` carries consumed and produced pairs, which
  is exactly what `Apply::consumed` and `Apply::produced` take.
- `refresh_labels` reads the remote label from the `mutated` notification
  (or the next state fetch) instead of calling `net.label()`.
- `derive_transition_states` reads `enabled`, `in_flight` and the fireable
  set from the mirror; the `fireable` notification keeps the set fresh
  without a fetch per frame.
- `Layout::compute(&Net)` becomes `Layout::compute(&Topology)`, built from
  `net.places()` locally and from the protocol's topology remotely. The
  layout stays ours. Position hints in the topology are ignored at first; a
  later option may pin hinted nodes.

### `run.rs`

The run modes keep their meaning; the remote source asks the net process to
do what the local source does itself.

| control | local (today) | remote |
|---|---|---|
| Step | `select`, `launch`, body on a thread, `distribute` | `step` request; animate from the notifications it causes |
| Repeat Step | as Step, waiting for each animation | `step`, wait for its notifications and the animation, then the next `step` |
| Activate | launch everything fireable every frame | `start`; Idle sends `stop` |
| Reset | rebuild from `NetFactory` | `reset` request; rebuild the view on `reloaded` |
| Executor, Generation | as today | not used: bodies run in the net process, and `generation` comes from the protocol |

Repeat Step locally shows the chosen transition before its body runs (the
`Absorbing` phase). Remotely, a Python net reports the whole firing as one
`fired`, so the two stages are played back from that one event: consumed
tokens travel in, then produced tokens travel out. A Rust net process
reports `launched` and `distributed` separately and the phases follow them
as they arrive.

### Inspector

- Transition: state from the mirror; `detail` shown as plain key and value
  rows when present (Python's signature and docstring, Rust's parameter
  types); fired count from `FiringStats`, which is built from events and
  works for both sources.
- Token: `get_token`, answered asynchronously and cached by
  `(generation, id)`: an id is never reused within a generation, so the
  cache never needs invalidating otherwise.
- The inspector stays read-only. Enable and disable buttons become possible
  for both sources (`enable`, `disable` requests or `Command`s) and are a
  separate change.

## 5. What stays

- `NetRes(Net)` and the local path, unchanged for a Rust net compiled into
  the app. The parcel demo keeps running that way.
- The layered layout, the camera, the theme, the token animation and
  `PetritypeEvent`.
- `MirrorPlugin` stays headless. A remote source is tested under
  `MinimalPlugins` against a scripted transport that replays recorded
  protocol lines, so the tests need no child process.

## 6. What the remote state must carry, and does

Bevy shows things the server's version 0 contract never sent. Version 1
carries each of them:

| shown in Bevy | protocol field |
|---|---|
| disabled transition (grey, dashed) | `transitions[name].enabled` |
| fireable transition | `transitions[name].fireable`, the `fireable` notification |
| in-flight transition (gold) | `transitions[name].in_flight`, `launched` / `distributed`, `heartbeat.executing_transition` |
| current priority (inspector) | `transitions[name].priority` (optional) |
| failed firing (red flash, tokens travelling back) | `failed {restored, consumed}` |
| token identity across frames | stable token ids |
| tie-break, resettable, detachable (inspector overview) | local only; remote shows them only if a runtime puts them in `detail` |

## 7. Order of work

1. `NetReader` and `Layout::compute(&Topology)` over the local source
   alone, with no change in behaviour (the existing tests must pass).
2. `RemoteNet` over a scripted transport, headless tests.
3. The NDJSON child-process transport; a demo that spawns a Python net.
4. The same with a Rust runner binary once `petritype-runner` exists.
5. HTTP and server-sent events through petritype-server.
