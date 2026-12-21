# petritype-bevy

A [Bevy](https://bevy.org) visualiser for [`petritype`](https://github.com/olenive/petritype-rs)
nets: typed, executable, observable Petri nets.

A `Net` goes in as a resource and comes out as entities: one per place,
transition, arc and token, laid out in ranks the way Graphviz `dot` would.
The app launches firings when you ask it to, runs their transition
functions off the main thread (an async function as a task of the net's
executor, Bevy's task pool unless the program gave it one), mirrors the
net's event log onto those entities, and animates tokens along the arcs
from place to transition to place. A frame costs O(changes), never
O(state).

```rust
use bevy::prelude::*;
use petritype_bevy::{NetRes, PetritypePlugin};

App::new()
    .add_plugins((DefaultPlugins, PetritypePlugin))
    .insert_resource(NetRes(net))
    .run();
```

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
must speak protocol version 4, the one this viewer reads: petritype-rs later
than 0.5.0 and petritype later than 0.7.0.

## The demo

```
cargo run --example parcel --features serde
```

A parcel distribution centre, petritype-rs's own example net: `Receiving ->
Sort -> Sorting -> Stage -> Staging Area -> Dispatch Truck -> Dispatched`,
seeded with seven parcels. A truck takes the whole platform once it holds
two, and `Dispatch Last Truck` what is left once `Receiving` and `Sorting`
are empty (its inhibitor arcs). Every fourth parcel misses its first truck,
back along the arcs curving up to Staging Area: parcel 4 goes on the last.
It starts idle, the seeded parcels in view.

`cargo run --example remote` shows the same net running in another process,
under the Python or the Rust runner ([Try it](#try-it)).

```
cargo run --example traffic_light --features serde
```

The traffic light, petritype-rs's own example net, in process and laid out
left to right: cars wait at a light that cycles red, green and amber, and
all go when it turns green. The net declares two controls, which the legend
at the top-left draws ([below](#a-nets-own-controls)): `+ Car` adds a car,
named as typed, and `Change` turns the light. The light's token is drawn in
its lamp's colour, and its place filled with it.

```
cargo run --example levels --features serde
```

A world of two levels, in process, with the Rust example's net: each level
is a subnet place, a place that holds a net of its own, built from one
template. Ada, Bram and Cato enter the first level by its lobby, fight in
its arena, climb from its exit hall into the lobby of the second, fight
again, and leave for outside. Each level is drawn closed, as a box with a
circle for each port; select one and press `Enter` to see inside it
([below](#subnet-places)).

```
cargo run --example hike
```

A hiker, in process, with the Rust example's net: walking, eating and
resting each take the one `Energy` token and put a new one back. The three
concerns are groups, `Walk`, `Eat` and `Rest`, and `Energy` is in none. Each
group starts closed, one box with a dotted outline, its name and the count
of the tokens in its places, with arrows between it and `Energy`; click a
box and press `O` (or double-click it) to open it into a frame of its own
with its name as the title, or press `]` to open them all
([below](#groups)).

```
cargo run --example bakery --features serde
```

The conformance net of timed transitions, in process, on a simulated clock
that stands still at 06:00: `Stir`, `Open` and `Rise` wait for the clock,
each with its due instant under its box. **Advance** (`A`) moves the clock
to what is next due, and **Clock** sets its rate
([below](#fire-step-and-the-two-modes)).

## Controls

Where things are on the screen:

- **Along the top**, the control bar: its buttons from the left, then the
  status line, and the **?** button at the right end, which a crowded bar
  never pushes off.
- **Under the bar at the right**, the key sheet, while it is open: above
  every other panel, over the inspector, and left of the side panel while
  that is unfolded.
- **Under the bar at the left**, the legend, while the net declares a
  control ([below](#a-nets-own-controls)), right of the filter bar while
  that is open; under the Speed button, the speed control while it is
  open.
- **Down the left edge**, the filter bar, while it is open.
- **Down the right edge**, the inspector, while it is open, 300 pixels
  wide at first, and the side panel left of it, while it is unfolded, 420
  wide at first. The line at the left edge of each is lit in the theme's
  active colour while the pointer is over it, and a drag on it sets the
  panel's width ([below](#camera-and-inspector)). The side panel's status
  line, at its top, starts with its **Up**, dim at the net the panel was
  opened on, and names the path the panel went down.
- **At the canvas's bottom-left corner**, the history player
  ([below](#the-activity-thumbnail)): closed to a **History** button and
  the cog while the history is off, open while it is on.
- **At the canvas's bottom-right corner**, the thumbnail panel, with the
  activity settings window above it while that is shown.
- **Round the canvas**, while the history is on, a frame in the theme's
  active colour, with the history's caption centred under the bar.
- **By the pointer**, the tooltip.

The canvas is the part of the window between these: under the bar, right
of the filter bar and left of the inspector and the side panel. Whatever
stands at its edges, the player, the thumbnail panel, the settings window,
the key sheet and the history's frame, moves with them when a line beside
a panel is dragged.

| Control | What it does |
|---|---|
| **Fire** button, or `Right` | One transition fires, the one the net chooses, animated, while idle. Ignored while a Fire or a Step is under way. |
| **Step** button, or `S` | Every transition that can fire now fires, at once (a maximal step), animated, while idle. Ignored likewise. |
| **Repeat Fire** button, or `Space` | Toggle Repeat Fire mode. |
| **Activate** button | Toggle Activate mode. |
| **Advance** button, or `A` | For a net on a simulated clock: move the clock to the next instant something is due, as `advance` with no instant does. On a clock that stands still the library refuses while something due has not happened, and the status line says so. There only for a simulated clock, in an interactive view, and not over petritype-server, which has no route for it. |
| **Clock** button | Beside Advance, under the same rule: drop down the clock rate's panel, `clock rate`, **stand still** (rate 0), **slower**, the rate, **faster**. Slower and faster step through 0, 0.5, 1, 2, 5, 10, 30, 60, 120, 300, 600 and 3600; click the rate to type any other, as the speed control's time is typed. Lit while open. |
| **Reset** button, or `R` | Rebuild the net from its `NetFactory`: the starting marking, counters at zero. Greyed out unless the net is resettable and a factory is present, its tooltip then saying why under its key. For a remote net, sends `reset` to its process, and is on whenever the connection is live. |
| **Speed** button | Drop down the speed control under it, or fold it away: `ms per move`, a **slower** button, a slider (click or drag along it; further right is faster), a **faster** button, and the time, `700 ms` by default. From 100 to 5000 ms. The slider is logarithmic, so that halving the time is the same slide anywhere along it (707 ms in the middle), in steps of 10 ms. Click the time to type it: it shows the digits with a caret (`700\|`), digits and `Backspace` edit them, `Enter` or a click anywhere else sets the time, `Escape` cancels; while you type, the bar's keys are off. Activate's moves follow at 2 to 7 of it (200 ms by default). A change applies to the moves started afterwards: one under way keeps its time. Lasts for the session. Lit while open. Works in a read-only view. |
| **slower** button, or `-` | 100 ms more per move. The key works whether the speed control is open or not, read-only too. |
| **faster** button, or `+` (`=`) | 100 ms less per move. |
| **Light** / **Dark** button, or `T` | Switch the theme (dark by default). |
| **Fit** button, or `F` | Frame the whole net again, and keep it framed until the next pan or zoom. Lit while the camera follows the net. With the pointer over the side panel, or in an inner window that has the focus, `F` frames that pane instead. |
| **Inspector** button, or `I` | Show or hide the inspector panel. |
| **Filter** button, or `K` | Show or hide the filter bar: the keys of the shown places and their values, which choose the tokens drawn ([below](#keys-and-the-token-filter)). Works in a read-only view. |
| **`5 tokens hidden by filter \| clear`** | There only while a token filter is active: how many tokens it hides (`, projected` while the net is projected through it). One click clears it. |
| **Project** button, in the filter bar | Remote nets only, on a pipe or on petritype-server: project the net shown through the token filter on the connection, so that the far end stops telling of the tokens it hides; again to stop. Lit while projecting; dim, with a tooltip saying why, for a net in process, over a connection that takes no `set_filter`, or while no filter is set ([below](#keys-and-the-token-filter)). |
| Click | Select a place, transition or token and open the inspector; on empty canvas, clear the selection. On a token's badge, select that token; where two tokens' drawings meet, the one whose centre is nearer. On a subnet place's box, select the subnet place; on a port's circle in the box, the port; on a cell, the place that holds it. On a closed group's box, or on an open group's title, select the group. In the side panel, select within the inner net it shows. While the drawing follows the history, a disc that stands for a token is selected as that token, as it was then. |
| Double-click | On a token that holds nets: descend into its first net, as `Enter` does. On a subnet place's box: descend into its subnet. On a group's box or title: open or close it, as `O` does, on the canvas or in the side panel. While the history is on, on a disc whose token held nets: open the net it held as it stood at the moment the history shows, drawn from what the history kept of it, whether it lives where it was, lives elsewhere or is gone; on a subnet place's box, its subnet at that moment. A net the history kept nothing of opens live where the net shown holds it, and otherwise the status line says why not. |
| Double-click in the side panel | On a token that holds nets (a disc that stands for one, while the history is on) or a subnet place's box: show that net in the panel, one level down from the net it shows, the canvas where it was; on a group's box or title, open or close it. Its status line names the path as it goes down. |
| `O` | Open the selected group if it is closed, and close it if it is open ([below](#groups)): on the canvas, or with the pointer over the side panel the group selected there. An inner window takes no clicks, so it has no selected group. Works in a read-only view. |
| `[` and `]` | Close every group, and open every group, of the view the keys are for: the canvas, the side panel with the pointer over it, or the inner window that has the focus. Each view keeps its own. Works in a read-only view. |
| `Escape` | Close the key sheet while it is open; otherwise clear the selection. |
| **?** button, at the bar's right end, or `?` | Show or hide the key sheet, under the bar at the right, above every other panel: every key, each with a few words on what it does, under headings (running the net, the view, inner nets, history, groups, a net's own controls), `Escape`, the digits of the legend's rows, and what the pointer does. The button is lit while it is open. `?` is read as the character typed, so it works on any keyboard layout. Two columns side by side where the window has room, one under the other where it has not, the wheel scrolling them. Not while a box is typed in. Works in a read-only view. |
| **Descend** button, or `Enter` | With a token that holds nets selected, show the first of its nets on the canvas in place of the net shown: one level further down, at whatever level the canvas is. With a subnet place selected, show its subnet the same way. While the history is on, a disc's token opens the net it held as it stood at the moment the history shows, whatever has become of it since. There for a remote net, and for a net in process with a nested place or a subnet place: dim, and lit in the theme's active colour while such a token, or a subnet place, is hovered or selected. Works in a read-only view. |
| **Window** button | Open the selected token's first inner net, or the selected subnet place's subnet, in a window of its own, titled with where it is and showing it read-only; a second press for the same net brings its window forward. Lit by the same rule as Descend. |
| **Panel** button, or `P` | Unfold or fold the side panel, which shows an inner net of the selected token beside the canvas (the one the inspector chose, the first by default), or the subnet of the selected subnet place, and follows the selection. Folded at first. Its drawing sits on a backdrop a shade darker than the canvas, under its status line. The net it is opened on is its root: from there it goes down by a double-click, or `Enter` with the pointer over it for its selection, and back up by the **Up** in its status line, or `Backspace` with the pointer over it, never above its root (Up is dim there, and says so). A new selection on the canvas takes it to that net, at its new root. With nothing to open there (a token with no nets), its status line says so. Live and with the history on, in process and for a net in another process. |
| **Up** button, or `Backspace` | One level back up after a descend; while the history is on, the net above at the moment the history shows. The button is there only while descended. Works in a read-only view. |
| Legend header, **`v Controls (2)`**, or `L` | Fold or unfold the legend: the controls the net declares, in a panel under the bar at the left (right of the filter bar while that is open). There only while the net declares a control; open at first. Works in a read-only view. |
| `M` | Hide or show the thumbnail panel at the canvas's bottom-right corner ([below](#the-activity-thumbnail)). Shown at first. The history player at the bottom-left corner stays. Works in a read-only view. |
| The cog in the history player, or `G` | Show or hide the activity settings window, above the thumbnail panel at the bottom right. Hidden at first. Lit while shown. The cog is in the player open or closed. Works in a read-only view. |
| Click on the thumbnail | Each picture is a map of its net. A click on a cell pans the view the picture stands for to that cell's node, at the centre of the view, and stops that view framing its net by itself until its next Fit, as a drag does. On the canvas's picture the view is the canvas; a node the view filter leaves out is not panned to. On a pane's picture it is that pane's own camera, the side panel's or the inner window's, which `F` over the side panel, or in the focused window, frames again. A click on an empty cell does nothing. |
| `H`, or the **History** button of the closed history player | Turn the thumbnail's history on, at the newest, or off ([below](#the-activity-thumbnail)), opening and closing the player: the canvas's thumbnail shows the net's record at a moment, or its event log at an entry, outlined in the theme's active colour, and the drawing follows it, framed in the same colour, while the recording and the net go on underneath. Off at first. Works in a read-only view. |
| `E`, or the mode button in the open history player | Flip the history between the record's bins and the event log's entries, one at a time in the order they happened ([below](#the-activity-thumbnail)), with the history on or off; while on, the position goes from a bin to its first entry, and from an entry to its bin. By event at first, however the history is turned on. Works in a read-only view. |
| `,` and `.`, or the steps in the open history player | One net event back and on: an event of the net on the canvas, an entry of its log, what its inner nets do falling between them; by time, one bin. Turns the history on at the newest first if it is off. |
| The history player, at the canvas's bottom-left corner | Shown whatever the pointer does ([below](#the-activity-thumbnail)). While the history is off it is closed: a **History** button, which turns the history on at the newest as `H` does, and the cog. While the history is on it is open: a slider across the top, which a click or a drag moves the history along; then seven buttons: **«** to the oldest kept, **‹** a step back, **play** (a triangle, two bars while playing, lit then) from where it stands, a bin by the replay speed or an entry a step, stopping at the newest, **›** a step forward, **»** to the newest, which is the live thumbnail, the history off and the player closed again, then the mode (an hourglass by time, a ladder by event) and the cog; and a line saying what is shown. Each symbol is drawn, the bundled font being plain ASCII. A click on the player never reaches the canvas. Works in a read-only view. |
| `1` to `9` | Press the legend's rows, in order: a button is pressed, a toggle flipped, a select moved on to its next option, and a slider's or a text control's box typed in ([below](#a-nets-own-controls)). Off while a box is typed in, and in a read-only view. |
| Inspector's **Descend**, **Window**, **Panel** | Under each net a selected token holds: show that net on the canvas, in a window, or in the side panel. Each chooses it for the panel. Under a selected subnet place, the same for its subnet. |
| Wheel or trackpad pinch | Zoom about the pointer, from 20 times closer to 20 times further than the fitted view. Over the inspector, or the activity settings window, the wheel scrolls it instead. Over the side panel's drawing, or in an inner window, it zooms that pane the same way. |
| Left or middle drag | Pan the canvas, or the side panel's drawing or an inner window when it starts there. A press and release that moves less than 4 pixels is a click. |
| Drag the line at a panel's edge; double-click it | The line at the left edge of the side panel, while it is unfolded, and of the inspector, while it is open, is lit in the theme's active colour while the pointer is over it, and the pointer takes the shape for resizing a column. A left press on it and a drag moves it, the views on both sides following as it goes: the line at the side panel sets the side panel's width, the canvas taking up the difference; the line at the inspector sets the inspector's, the side panel left of it taking up the difference while it is unfolded, so that its other edge stays, and the canvas while the panel is folded. A line stops where the canvas would be narrower than 120 pixels, room for the closed history player, the side panel narrower than 200 or the inspector narrower than 220. A double-click on a line puts it back where it stands by default. The widths hold for the session, through a fold and an unfold; a window made narrower or wider keeps them where it has room and gives the canvas the rest, drawing the side panel narrower first, then the inspector, where it has not. A press on a line never pans, selects, or reaches the canvas or a pane. Inner windows are windows of their own, with no such lines. Works in a read-only view. |
| Hover a button | After 400 ms, its tooltip names the key it answers to (`R`, `T`, `F`, `I`, `K`, `Enter`, `P`, `Backspace`, `-`, `+`, and `L` over the legend's header; Speed's names `-` and `+`), and a dim Reset says why under it. Fire, Step and Repeat Fire say what they do, in words for a reader who does not know Petri nets, their key in brackets: `Fire: one transition fires, the one the net chooses (Right)`, `Step: every transition that can fire now fires, at once (S)`, `Repeat Fire: Fire again and again, each once the last is drawn (Space)`. Activate and Window have no key. The history player's symbols say what they do, with the key in brackets: `oldest`, `back one (,)`, `play`, `forward one (.)`, `newest, live`, `by time (E)` or `by event (E)`, and `settings (G)`; its **History** button names `H`. By event, the steps add three lines on what a step moves through, and so does the player's line: `a step moves one net event: an event of transit, the net on the canvas`, `what happens inside its inner nets falls between its events`, `to step through those, go inside one, or watch the side panel's own line`; by time the line says a step moves one bin of the net's record. Over the speed control's time: `type ms per move: Enter sets it, Escape cancels`. Over **?**: `keys and the pointer (?)`. |
| Hover | A token's full label (and, for one that holds nets, its badge on the canvas or in a pane, the count of the tokens inside, `3 tokens inside`, then `holds cabin (3 tokens)`, or what is inside once the inspector has peeked, `holds cabin: Door 3 \| Doors Open 1`; for one that holds several, `holds cabin, luggage` and a line each), a transition's name and state (for one that is waiting, why: `waits for the clock, due 06:30`, `outranked by Dismiss (priority 1)` or `waiting for a free token`; `its timing failed`), then a line for each row of its box under the name, `x3: auto-concurrency, up to 3 firings in flight at once`, `after 5min: timing: due then, counted from the instant it became enabled, and firable no sooner` and the like, as petritype-dot's tooltip has them, or a place's name and count (and, while a token filter is active, how many of its tokens are hidden); a subnet place's name and the count inside, `Level 1` and `2 tokens inside`; a port's name, count and subnet place, `port of Level 1`; a cell's name and the place that holds it, `Shots Out` and `in the nets Field's tokens hold`; over a closed group's box or an open group's title, the group's name, the count of the tokens in its places and how to open or close it, `Walk`, `3 tokens inside` and `group: O or a double-click opens or closes it`. While the drawing follows the history, over a disc that stands for a token, the label that token had at the moment shown (`token #17` when the history kept none), and for one that held nets how many tokens they held then, where the histories tell it, and, when its net is no longer held in the net shown, where it is: `its net is gone: it opens as it stood then`, `its net lives elsewhere now: it opens as it stood then`, remotely `its net is not in this net now: it opens as it stood then`, or `nothing of its net was kept, and it is not here to open`. Over a picture of the thumbnail row, at once: its net's name, and for a pane's picture which pane, `cabin` and `pane 1` under it, or `pane 1, side panel and window` for the picture the side panel and an inner window share. |

The status line shows `fired`, the firings that landed, and beside it the
note the last landing's transition function handed back, as text
(`note: held for the parade`), the net's `state` counter, the mode, how
many firings are `reserved` and `between tries` while any is and how many
are `in flight`, the clock where there is something to say of it
(`clock 06:10 stands still` or `clock 06:10 x60` for a simulated one, `x`
standing for the `×` the bundled font lacks, and `next due 06:30` for any
clock while something is due), what the net waits for while nothing of
its own is in flight (`waiting: ` and the words of its library or runner,
cut where long), a refusal in the net's words, the token filter if one is active (`filter:
class in {"Mammal"}`, and `, projected` while the net is projected
through it), and that `F` fits the view. While
an inner net is shown it starts with where it is, every level
of it, `transit > Depot/#17/cabin`, names for a moment the outer firing
that just touched it (`outer: Board Depot`), and counts
`fired: 3 inner | 5 outer`: the inner net's own firings that landed, and
the outer ones that touched it since it was opened.

## Camera and inspector

Until you pan or zoom, the camera frames the whole net below the control bar
(right of the filter bar while it is open, and left of the inspector and the
side panel when they are open) and reframes when the window is resized or
any of them opens, closes or is dragged wider or narrower. The first pan or
zoom hands the camera to you; `F`, the Fit button or Reset hands it back.
`ViewCamera` holds that switch.

The inspector is 300 pixels wide at first and the side panel 420
(`INSPECTOR_WIDTH`, `SIDE_PANEL_WIDTH`). A drag on the line at the left edge
of either sets its width, and a double-click on the line puts it back
([above](#controls)). `PanelWidths` holds the widths for the session; an app
inserts its own to start the panels at other widths. A line stops at the
least widths: `LEAST_CANVAS_WIDTH`, 120 pixels, room for the closed history
player and its margins; `LEAST_SIDE_PANEL_WIDTH`, 200; and
`LEAST_INSPECTOR_WIDTH`, 220, room for a net's three buttons side by side.

The inspector is read-only. With nothing selected it shows the net: counts
of places, transitions and arcs, whether the net is encapsulated or exposed
([below](#encapsulated-nets)), `fired`, the firings that landed, the run
mode and, for a net in process, its tie-break, whether it is resettable,
whether a frame waits for the transition functions it launches (`executor`)
and, once an observer has failed, how many times and why
(`observers failed: 3 (what an observer draws may be wrong)`). For
a place: its name, its token type, its count, whether its net marks it a
port (`port: yes, reached from outside this net`), for a place that holds nets its stepping
rule in plain words, the tokens in it (oldest first, up to 50), and the
transitions that read or take from it and fill it. For a transition: its
guard, its placement function (`placement: soup_salad_soup`), its state,
current priority, whether it is switched on, how its function runs (on a
thread of its own, inline, or async using no thread), for a timed one since
when it has been enabled and when it is due (`enabled since 06:00, due
06:10`), its firings reserved, with a **Launch** button that launches the
oldest with no value, between tries (`firing 7, try 1 of 2 failed, next
due 08:00:01`) and in flight (`firing 4, try 2 of 3, 12 s, due 06:30, late
by 15s, lands by 06:35`, counted on the net's clock), a batch firing with
its times (`firing 4, 3 times`), the box's rows for its batch, reading
external state, its timing, its net-time deadline, its tries and its
switch-off with what each means, its four counts, its last landing with
the note its transition function handed back (`note: held for the parade`),
its last failure, its inputs, outputs and parameters. For a token: its
place, its keys, its full label, and, with this crate's `serde` feature,
its JSON if the place is serializable; for a token that holds nets, its
nets, each with Descend, Window and Panel buttons, and a peek inside the one
the side panel shows (`Inside cabin`: each place with its count, the
enabled transitions, then whether that net is encapsulated or exposed).
For a subnet place: its template's name, its stepping rule, the count of
tokens inside, each port with its count, and its subnet with Descend,
Window and Panel buttons. For a port: its name, the subnet place it belongs
to, and the rest as for any place, its tokens listed under the subnet's
ids. For a group: its name, how many places and transitions it has, and the
count of the tokens inside, a subnet place's being those its ports hold.
The selected node gets a ring in the theme's selection colour; a selected
group, its box or its frame, and a selected node hidden in a closed group,
the box that stands for it. While a token filter is active, a place lists
only its matching tokens and says how many are hidden, and a hidden token
cannot be selected.

`Selection`, `Inspector` and `FiringStats` are plain resources kept by
`MirrorPlugin`, so they work, and are tested, without a window. A click
reaches them as a `CanvasClick` message.

## The activity thumbnail

The thumbnail panel at the canvas's bottom-right corner (left of the
inspector and the side panel while they are open) shows each net on screen
in small, the canvas's first: one square cell per place and transition, laid out by rank and order the way the
drawing is, top down or left to right, with groups packed apart, and lit
by what the net is doing. A firing lights its transition, and every token
taken or added lights its place; a light fades fast (the *pulse*, a
half-life of 300 ms) and leaves a trace that fades slowly (the *ember*, 20
s), so a net that fires now and then still shows where. A transition in
flight holds full brightness until it lands, and one that failed takes
the theme's failed colour for a moment. A place holding tokens is lit by its
count too: half bright for one, three quarters for two. The thumbnail is
always of the whole net, whatever the view filter narrows the drawing to,
and of the net the canvas shows: an inner net's own once you descend into
it. The cells are the largest whole number of pixels, from 1 to 16, that
fits the grid in a box of 160 by 100 (`ThumbnailPanel::fit`, `CellSize::Fit`
by default, or `CellSize::Fixed` for a set size); a net too large for the
box at a pixel a cell still shows whole, and the panel grows. `M` hides it.

The panel is a row of these pictures, left to right: the canvas's net,
then the net of each pane (the side panel and each inner window) in the
order they were opened. A pane opening adds its picture in that frame, and
one closing takes it away. Every picture has the same cell size, the
largest at which every net's grid fits the box, so a small net is a small
picture and a large one a large picture, and the canvas's picture shrinks
when a larger net opens in a pane. The pictures align at the top, 6 pixels
apart, and under each a label in the bar's text at 9 pixels gives its net's
name on one line, cut as a tooltip is, centred under its picture: the
loaded net's name for the canvas (`transit`), or an inner net's name within
its token (`cabin`), and `net` for a net in process or a token that is
itself a net. A label wider than its picture widens its column. Hovering a
picture shows its net's name in the tooltip, and for a pane's picture which
pane, `cabin` over `pane 1`; the pointer over the panel brings nothing
else. The panel is the row and its padding, at least 40 by 40
pixels, the row centred when it is smaller. A click on a cell of a pane's
picture pans that pane to the cell's node, as a click on the canvas's
picture pans the canvas: the side panel's or the inner window's own camera
puts the node at the centre of the pane's drawing and stops framing the net
by itself until the pane's next Fit. The side panel and an inner window on
the same inner net share one picture, whose tooltip says
`pane 1, side panel and window`, and a click on it pans both.
*Thumbnails for panes* in the settings window (on by default) turns the
panes' pictures off, and with them the labels and the tooltips: the panel
then shows the canvas's picture alone, as it did before the row. The
history below moves them all: while it is on, the outline goes round the
canvas's picture only, and each pane's picture shows its net at the same
moment, as the panes do, while the drawing follows the history.

Everything that moves the history is in the history player at the
canvas's bottom-left corner, 8 pixels in from the canvas's left and bottom
edges as the thumbnail panel is from the right and bottom ones, and shown
whatever the pointer does. While the history is off the player is closed,
104 by 30 pixels: a **History** button, which turns the history on at the
newest as `H` does, and the cog. While the history is on it is open, 176
by 63 pixels: a slider across its top moves the history; under it the
buttons **«** (the oldest kept), **‹** (a step back), **play**, **›** (a
step forward), **»** (the newest: the live thumbnail), the mode (an
hourglass by time, a ladder by event) and the cog; and under them a line
saying what is shown. The slider, play, the steps and the jump to the
oldest turn the history on at the newest first, and the jump to the newest
turns it off and closes the player, so the way out is on screen. While
nothing is recorded yet in the mode shown, no bin closed or no entry
logged, the line and the canvas's caption say so, `no bin recorded yet` or
`no event recorded yet`, and name no position; the slider has no thumb,
and the jump to the oldest, the steps and play are dim and do nothing,
their tooltips saying why on a second line, until the first bin or entry
puts the history at the newest, as turning it on does. The
player stands right of the filter bar while that is open, and 8 pixels
right of the legend when the legend reaches down to it; on a canvas too
narrow for it, between the filter bar and the inspector and side panel, it
is cut at the canvas's right edge, less the margin. A click on it never
reaches the canvas.

Every net shown is recorded as it runs, by default: what its model did, in
bins of 100 ms, in a ring of the last ten minutes, with the range of events
behind each bin. Beside the records, every net of the session has an event
log of its own, shown or not: the loaded net or the net in process, and
every inner net, a net a token carries or a subnet, at any depth, from that
net's first event, whether a view shows it or not. A net that never does
anything has none and costs nothing. Each log keeps its net's events in
order, the last 100 000 of them, with the counts a view's state corrected,
and every entry of every log takes a position on one sequence, so that a
position in one net's history names the same moment in every other's. An
inner net's log begins on its state before its first event: read off the
net in process, or remotely with one `get_state` of it, worked back through
what came before the read. Each entry keeps the label and the colour of
each token it put down or changed, the label cut to 200 characters
(*label cap*), never a token's full value. All the logs share one budget,
100 MB by default (*history budget*): past it the net whose last event is
oldest loses its history first, never the net the canvas shows, and
begins a fresh one at its next event. A net keeps its record while the
canvas shows another: go inside a vehicle and back up, by any way there
is, and the net you come back to holds what it held, with the times it
had, and goes on from there. While the canvas is inside, the net above it
keeps taking its own events, and so does an inner net a pane still shows;
an inner net that nothing follows any more takes up its record again when
the canvas shows it once more, the time away as empty bins. The last eight
nets left keep their records (`RecordSettings::kept_nets`), the one left
longest ago dropped first. A reset, a reload or a new connection starts
every recording afresh, as turning the recording off does. `H` turns the
history on by event, as every other way of turning it on does, to read the
order in which things happened rather than how long they took: the
canvas's thumbnail shows the event log folded to its newest entry,
outlined in the theme's active colour while it does, and the player's
slider scrubs the entries kept (click or drag along it), each entry shown
for the event step (300 ms) whatever the real gaps between them, so the
entry shown is at full brightness and those before it have faded by whole
steps, and the line reads `net event 5678, 0:12.3`, the entry and when it came
from the start of the log: a net event, an event of the net on the canvas,
whose inner nets' events fall between its own, so that one step of a city
may move a cabin in the side panel by several of its own (the panel's line
says where the cabin's log stands; going inside the cabin steps through
those). `,` and `.` step an entry back and on, and play
moves on an entry a step and stops at the newest. `E` or the mode button
flips the history to the record by time: the thumbnail shows the record at
a bin, the line saying `bin 1234, 0:12.3`, the bin and the moment it ends,
as `m:ss.t` from the start of the recording; `,` and `.` then step a bin,
and play moves on by the replay speed, bins per bin width. `E` again goes
back to the entries. The position goes from a bin to the first entry of its
range and from an entry to the bin that holds it, or to the newest when
there is none; flipped with the history off, the mode holds until it is on,
at the newest. The recording goes on underneath, so the range grows and
the rings drop behind it; the position holds still, and moves to the oldest
kept when that drops past it. `H` again, or the jump to the newest, gives
the live thumbnail back.

The drawing follows the history while it is on, as the thumbnail does, so
that you review what happened on the drawing itself, with its names and
arcs, in the order it happened. Each place holds a plain disc per token the
history counts there, at the slots its tokens take at rest, and its count
reads that count, `3 tokens`. The places and transitions take the decay
colours from the history's levels: a transition that fired flashes and
fades, one in flight takes the running colour and one whose failure is
fresh the failed colour, and none draws as enabled, which the history does
not know; the live highlights, the step's chosen transition and the failure
flashes do not draw. By event, the places the entry shown took tokens from
are filled in the input colour and those it put tokens into in the output
colour, as a live firing fills them, for as long as that entry is shown,
and play moves the colours on with each entry: a launch lights the places
it took from (not those it only reads), a landing those it put into, a
place filled by its token's fill takes the entry's colour too, and a
failure, a token added or removed from outside and a corrected count light
nothing, as live. A place hidden in a closed group's box lights nothing,
as live, and the box keeps the colour the history gives it; a port's
circle lights as a place does. By time the places keep the history's
levels, a bin holding many firings. A disc stands for the token the
history names in its slot at that moment, drawn in the colour it had and
ringed if it held nets then; hovering it gives the label it had and, for
one that held nets, how many tokens they held then where the histories
tell it; a click selects it as that token. A token the history cannot name,
past the first page of a place a remote net lists by pages, or after a
correction of the place's count, is a plain disc that nothing picks. By event, each step moves the discs
of the entry stepped over along the arrows, as live tokens travel: a
launch's leave their places and gather on the transition while it is in
flight, the landing of that firing takes them on to the places it put
to, a failure's come back, and a disc
that appears or disappears otherwise fades in place. Across a closed group's box a disc goes as a live token of the same
event does: one going in travels the box's arrow and vanishes at its edge,
one coming out starts there, one between two boxes goes from edge to edge,
a firing wholly inside a box moves nothing and changes its count, and no
disc waits on a transition the box hides. The box takes the colour the
history gives the transitions it hides: it flashes and fades when one
fires, and takes the running colour while one is in flight. A step's motion takes 350 ms, and under play each takes the event
step, so that the discs arrive as the next entry begins and a played log
reads as one replay; a step back plays the entry the other way, a new step
finishes the motion before it at once, and a jump, by the slider or to an
end, draws the new moment at once. *Replay moves tokens* in the settings
window, off, changes the counts at once instead. A frame in the theme's
active colour runs along the canvas's edge meanwhile, under the bar, right
of the filter bar while it is open and left of the inspector and the side
panel while they are open, and a caption centred under the bar says where
the history is, `bin 1234, 0:12.3` or `net event 5678, 0:12.3`, and by event
what that entry did: `launched dispatch: inbox -2`, `launched Throw, 3
times: Clay -6` for a batch firing, `landed dispatch:
queue +1`, a landing's note after it, `landed hold: holds +1, note: held for
the parade`, `count inbox = 3` and the like. A reserved token leaves its
place at the reservation in the history, where the live drawing keeps it
until the launch: the activity record does not tell where it stood.
The live tokens are hidden with the net running on underneath: the run
controls, the speed, the filter and the record work on it. The inspector
shows a selected place or token of the canvas as the history has it, under
a first row reading `history` in the frame's colour: a place's count and
the tokens it held with the labels they had, a token's label and fill
then and the nets it held, and a last line saying that a token's full value
is shown only for the live net. A token selected that its place did not hold
at the moment says where it was: `In flight at this moment, with Sit: taken
from Door and not yet put down.`, that a firing took it or it was removed
before then, or that it is put there later; only one the history cannot
name (past the first page of a place read by pages, or after a correction
of counts) says `The history does not name this token at this moment.` The net as a whole, a transition and the
side panel's net it shows live, its first row reading `live`, except in a
net opened from the history, as the next paragraphs tell, where they read
`history` too. A place's
tooltip gives the history's count and a transition's no state, and a
click selects and fires nothing, as ever.

While the history is on, go inside: a double-click on a disc whose token
held nets, or Descend and `Enter` with it selected, opens the net it held
as it stood at the moment shown, and a double-click on a subnet place's box
opens its subnet at that moment, at any depth. The net is drawn from what
the history kept of it, its shape from its first event and its log, so it
opens whatever has become of it since: living where it was, living in
another net (a vehicle drained into a new token, or parked inside another
net's place), or gone, its token consumed. The status line's path is the
one it had then. Up and `Backspace` come back to the net above at the
moment then shown, whether that net is live or itself shown from the
history. A step inside moves the moment, so going in, stepping and coming
out never jumps in time: by event, a step back past an inner net's first
entry shows it as it stood when first seen, `before net event 0`, the caption
adding `before its first event the net is shown as it began`, and a step on
at its last entry holds, the caption adding `its last event: the net ended
after it` for a net that is gone (remotely, for one the connection follows
nothing holding, `its last event: nothing after it was heard`). By time, a
net with no bins of that moment, an inner net shown for the first time and
every net opened from the history among them, is shown by its log, `by its
log, net event 12`: its counts then, and its glow worked out from its entries;
a net opened from the history has no bins at all, so a step moves it an
entry along its log, and play waits for by event.

A net opened from the history has no live net behind it. Its tokens' full
values, a window or the side panel on a token or a subnet place in it, and
the filter's projection are not there, and the inspector and the status
line say `this net is shown from the history: nothing in it is live`; the
inspector shows the net as a whole, a transition and a group under
`history` by name alone. Nothing is asked of the net or the net process
about it. The run controls, the speed and the record go on working on the
net in process or the loaded net, as ever while the history is on. A net
the history kept nothing of, one that never did anything, opens live where
the net shown holds it, and otherwise the status line says `nothing of its
net was kept, and it is not here to open`. Turning the history off while
the canvas shows a net from the history shows that net live, where it is
now: down its whole path from the net in process, or remotely read again
by its nested id from the loaded net, so that Up goes back to the loaded
net. When it no longer lives, the canvas goes up to the nearest net above
it that does, and the status line says `inner net gone: up to the nearest
net that lives`.

The side panel and every inner window follow the same moment, each drawn
from its own net's history as the canvas is: discs standing for the
tokens as they were, with their labels (in the inspector, for a token
picked in the side panel) and colours and rings, the counts, and the places'
and transitions' colours, by event lit for that net's entry at the moment.
A step, a jump, play and the slider move every view together, and nothing
is veiled, nothing on screen being at another time. A pane's status line
says where its net stands in its own log, `history: net event 3`, and, as the
caption does, when the net had not begun then (`before its first event the
net is shown as it began`) or ended at its last event (`its last event: the
net ended after it`); a net the history kept nothing of, one that never did
anything, is shown live, being as it was, and its line says `the history
kept nothing of this net: shown as it stands`. Its picture in the
thumbnail row shows the same moment. While the history is on, the side
panel and a window open as a descent does, on the net a token or a subnet
place held at the moment, from what the history kept of it, whether it
lives where it was, lives elsewhere or is gone, and from a net the canvas
shows from the history too. Turning the history off shows each such pane's
net live where it lives now; the side panel says `inner net gone` of one
that lives no more, and a window on one closes, as a window whose net is
gone does. A pane open on a live net is live again. A closed group's box in
a pane keeps its live colour.

Turning the history off shows the live tokens where they are and gives
the live colours back; *Drawing follows history* in the settings window,
off, keeps the drawing and every pane live while the thumbnail shows the
history, though a net opened from the history is drawn from it whatever
the setting says.

The cog in the history player (or `G`) opens the activity settings window
above the thumbnail panel, at the bottom right. Its height is capped to the
room between the bar and the panel, less a margin each side, so that it
covers neither, and its
rows scroll under the wheel when they do not fit, as the inspector's do. A
row per setting: sliders for
each layer's jump and half-life, on the wall clock in seconds or on the
firings clock in firings of the net, the landing hit, the count curve's
half-count and cap, the flow gain and the staleness dim's half-life and
floor; and buttons, lit while on, for *Glow adds up* (the pulse and the
ember added rather than the larger taken), *Decay in the drawing*,
*Thumbnails for panes* (the panes' pictures beside the canvas's, on by
default), the hue
(by kind, or by flow: a place filling turns warm and one draining cold),
each layer's clock, the count curve (halving, or log to a cap) and the
staleness dim, which fades a net stalled under the firings clock toward a
floor. Under them, the record's rows: **Record**, lit while recording and
logging; the record's bin (10 ms to 10 s) and length (10 s to an hour),
either of which starts the record anew when changed, and the events each
log keeps (1 000 to 1 000 000; an entry takes some 150 bytes, so the
default 100 000 take some 15 MB a net and a million some 150 MB), which
starts the logs anew, as a note under them says; the replay speed (0.1 to
100); the event step (50 ms to 5 s), how long the history shows each entry
of the log; **Drawing follows history**, lit while the drawing follows the
history as the thumbnail does (on by default); **Replay moves tokens**, lit
while a step by event moves the discs of the entry stepped over (on by
default); the **history budget** (10 MB to 2 000 MB, 100 MB by default),
the memory every net's history takes between them; the **label cap** (20
to 1 000 characters, 200 by default), how much of each token's label a
history keeps; and **Save record**, which
writes the canvas's record as JSON
under `records/` (made if need be), named `<net>-<YYYYMMDD-HHMMSS>.record.json`
by the start in UTC, and its event log beside it under the same stem,
`.events.json`, and shows the record's path beside it for a few seconds. A
net
in another process is named as it was loaded, one in process `net`. Saving
needs the `serde` feature; without it the note says so. Under it a line
says what the histories hold, `histories: 1.2 MB of 100 MB, 7 nets`. They hold for the
session; `Activities`, `RecordSettings` and `ThumbnailPanel` hold them for
an app that sets its own, the directory included.

Under **Activate**, with *Decay in the drawing* on (the default), the
drawing's places and transitions take their colour from the same levels: a
place brightens as its tokens come and go and, under the flow hue, tints by
its flow; a transition brightens when it fires and fades after. In flight it
keeps the running colour, failed the failed colour, switched off the
switched-off colour, and a place filled by its token keeps its token's
colour. Fire, Step and Repeat Fire draw as they always did, the highlights
lasting until the token moves end. With the setting off, Activate draws as it
always did.

## Fire, Step and the two modes

- **Fire** launches one firing, the net's choice (`Net::fire` given no
  transition): for a net whose places hold nets, the place's stepping rule
  says whether its nets fire before the net, in turn with it or after it
  ([below](#tokens-that-hold-nets)); the net's own turn is its choice among
  its firable transitions, those of the highest priority, by its selector
  if it was built with one, otherwise by its tie-break. The chosen
  transition and its input places light up and its transition function
  starts, on a thread of its own, inline within the launch, or, for an
  async function, as a task of the executor the program gave the net
  (`Net::set_spawner`, a Tokio runtime say), which the viewer keeps, or of
  Bevy's task pool, which it gives a net that has none, while the consumed
  tokens travel into the transition. The net lands the firing once the
  function has returned; the output places light up and the produced tokens
  travel out, a token passed on as itself, under its id, never before the
  consumed tokens could have arrived. A failed firing's tokens reach the
  transition, which then flashes red, and travel back to where they stood.
  A failed try with tries left is drawn alike, but its tokens stay held
  there, ringed as a reserved firing's are, and its transition is drawn
  reserved until the next try sends them in again.
- **Step** launches a maximal step of the net's own transitions
  (`Net::step`): every firing that can start now, drawn as one Fire is,
  together.
- **Repeat Fire** is for watching: Fire again and again, each waiting for
  the last one's animation. Click the button again to stop after the
  current firing.
- **Activate** is for running. Every frame fires the net's choice as a
  step does: a firing in a net inside is that frame's, and with one of the
  net's own it launches a maximal step of the net's own transitions
  (`Net::step`). Both are held to the thread limit, 16 by default, which
  an async function does not use. Tokens travel faster, and nothing
  waits for them.

Both go back to idle by themselves when nothing can launch and nothing is
in flight (Repeat Fire counts only the net's own firings; Activate on a
net in process sleeps instead, taking no frames, wherever the library's
run sleeps for a clock that moves), when
a firing fails (the net would choose it again; Repeat Fire
once the failure is drawn), but not one whose failure switched its
transition off, or, with a warning, when the net cannot choose (a priority
that is not a finite number, or a selector that declines). Firings in
flight when you stop a mode still land: every frame the viewer lands what
has returned and launches the tries that are due, in the net and every net
inside it (`Net::catch_up_deep`).

A transition that could fire now is lit. One that is enabled and not
launching, timed and not yet due, outranked by one of higher priority,
waiting for a free token or waiting for a thread (its transition function
does not fit the thread limit until a function on a thread returns), is
*waiting*: filled as an idle one, outlined in the lit colour, with the
reason on hover and in the inspector, which also shows the thread limit
and what of it is in use. One that waits for the clock has
`due 06:30` under its box, and is lit from that instant, with or without an
event to say so; one whose timing failed is idle, as one whose priority
function failed is. One with a firing reserved or between tries, and none
in flight, is drawn *reserved*, in a fill of its own outlined in dashes;
that firing's tokens stay in their places, ringed as every token a firing
holds is (a read arc's while its firing runs), and the place's count says
how many are held, `2 tokens (1 held)`. One switched off takes the
switched-off colour.

Under its name a transition's box has a row for each thing it declares
away from the default, as petritype-dot's drawing has: `x3`, its
auto-concurrency; `batch 5..10`, a batch firing, which does the transition
as many times as fit, here 5 to 10, as one firing, its arcs' numbers being
for one time; `10 per thread`; `priority 5`; its guard; `reads external
state`; its timing, `after 5min`; `lands by` its net-time deadline; `tries
3, waits 1s doubling`; `switched off when failed`; and `waits for launch`.
Its placement function, which petritype-dot draws after the guard, is in
the inspector alone for now. Every box of a net is sized for the widest row
and the most rows, and the hover says what each row means.

Every instant of a net is on its clock (`Net::now`, or the state's
`clock`, carried forward by the viewer's own time at the rate told), and so
is every time counted since one: a firing reserved or in flight, the
heartbeat's longest, an abandoned function. On a clock that stands still
they stand still. An instant is written as a time of day in UTC, `06:10`,
its seconds and milliseconds where they are not whole, its date where it is
not the reading's. The animations go by the viewer's own time. A net that settles a tie
otherwise than by the first declared has a line under its drawing: `ties:
last declared`, `ties: round robin`, or `selector: prefer_urgent` for a
net with a selector.

Every transition has a real-time limit, counted from its firing's launch
until its transition function returns, so the animation does not use it. A
firing past it fails as any failure does. A function on a thread that has
not returned then is abandoned (an async function is stopped), and until
it returns the net launches nothing, even after a reset: a Fire or a Step
is refused and a mode goes back to idle. Until then the viewer says so:
the transition is outlined in the failure colour with `not returned`
under it, in a pane too, the status line starts `launches refused: Dry
ran out of time (limit 0.05 s) or was cancelled, and its function has not
returned, 12 s` (`had not landed by its net-time deadline` for one that
had not), the controls that would launch (the
legend's fire rows among them) are dim, say why and send nothing, and the
tooltip and the inspector say the same; when it returns, the status line
says so for a moment, and one that went wrong as it ended is a fault, logged
as a warning and said first: `firing 1 of Dry: its abandoned function failed
as it ended: panicked: ...`. A launch for which no thread can be had is
refused too, and so is one of an async function with no executor to run it,
or a wait for one that only the thread the viewer draws on could run, as in
a browser; a Step that waits (`Executor::Blocking`) is refused before it
launches anything wherever such a function is firable.
A transition can be enabled and unable to launch, every token it would
take being read by a firing in flight or carrying a net with one in
flight; with nothing of the net's own in flight, the status line says
what it waits for (`waiting: ` and the library's words, a net inside
named as a runner names it, `the net with nested_id 9`). A remote net
says what its runner last told, in a state, a stop or an `idle`, until
something it hears may change it.

A token travels along the arrow drawn for its arc, around the curve of a
back-arc too: from its slot to where the arrow leaves its place, along the
arrow, and into the transition's centre; a produced token the same way out,
to its slot (through a ghost, to the ghost and then into its slot). Every
move takes the same time whatever its length, so a long curve is covered
faster than a short arrow: 700 ms under Fire, Step, Repeat Fire and while
idle, 200 ms under Activate, by default. The speed control sets both
(`Pace::set_step_tween`, which
keeps that ratio); an app can set `Pace` itself, and the control shows it.

## Reset

A `Net` cannot be cloned and a run consumes its seed tokens, so Reset builds
the net again. Whether that really is a reset only the author knows (a
transition function may write files, call a service or draw random
numbers), so it takes two things:

- the net declares it, with `NetBuilder::resettable()` in its definition;
- the app inserts a `NetFactory` beside the `NetRes`, usually the same
  function that built the first net, failing with a `BuildError` or any
  error of its own that can be boxed:

```rust
.insert_resource(NetRes(build()?))
.insert_resource(NetFactory::new(build))
```

Without both, the button is greyed out and hovering it says what is missing.
A build that fails keeps the current net, and the log says why.

Reset drops the mode to idle, abandons any animation, replaces the net and
rebuilds the whole view (an identical net lays out identically). The old
net cancels its firings in flight (`Generation` counts them): an async
function stops, and one on a thread runs on, its result thrown away with
the old net. The new net's
firing ids go on from the old one's, and a function the old net abandoned
keeps the new one from launching until it returns, as at a runner's reset,
and is still shown.

A remote net needs neither the flag nor a factory: Reset asks its process,
which rebuilds the net from its own factory with the same parameters
([below](#a-net-in-another-process)).

## A net's own controls

A net may declare, as data, the buttons it wants and how its tokens and
places look (protocol §5.1, §6.6; `petritype::control` and
`petritype::style` for a net in process). The viewer draws them with the
widgets it already has and never names a net: a press names the control and
carries the value, and the runtime that owns the net runs it, with code
written beside the net. In process that is `Net::press`; over the wire, the
`press` request. Either way, what the control did comes back as the net's
own events, drawn as a step's are.

- **The legend**, a panel at the top-left under the bar, lists the controls
  in the order the net declares them, each with its key (`1` to `9`), its
  label and its widget: a button; a toggle, lit while on; a slider, the
  speed control's track and box; a select, one tab button per option; a
  text box with a `send` button. Click a widget or press its digit. A
  slider's or a text control's box takes typing, `Enter` sends, `Escape`
  goes back to the last value sent, and while you type the bar's keys are
  off. A control that fires a transition is dim while it is not firable,
  held back by one of higher priority included (a press is still sent, and
  the net says it did nothing or refuses it, `outranked`), and until a
  function the net abandoned returns, when it sends nothing; one that
  launches is lit only while its transition, switched on, has a firing
  reserved, and one that cancels while it has one; a switch shows the
  transition's switch; a read-only view dims every row and sends nothing.
  Resting on a row rings the place or transition it acts on, and resting on
  a node lights its rows. A press that fires is answered at its launch,
  its transition function running as a Fire's does, or refused with the
  reason it cannot launch. When the net does nothing for a press, refuses
  it, or its firing fails (once drawn), the status line says so for three
  seconds with the control's label and the net's words,
  `Change: transition "Change" is not enabled: no binding`. The legend
  stays while an inner net is shown: the controls are the outer net's.
- **Token fills.** A token whose place declares a style is drawn in its
  fill, ringed in the theme's token colour, as a remote token with a
  `fill` is.
- **A place filled by its token.** A place styled `fill: token` is filled
  with the fill of the one token it holds, while it holds exactly one
  that has a fill; a firing's highlight wins while it lasts.

The traffic light (`examples/traffic_light.rs`, and the conformance net
`traffic-light` under either runner) declares `+ Car`, a text box that adds
a car to `Waiting` named as typed, or `Car N` when nothing is, and
`Change`, a button that fires `Change`; its light is coloured as its lamp,
and `Light` is filled with it. In the example the controls are the only
input: cars arrive by `+ Car`, and the light changes by `Change` or by
Step.

## Subnet places

A subnet place holds a net of its own, its subnet, which the net around it
reaches only through the subnet's port places (`NetBuilder::subnet_place`,
`port_of`). The `levels` example shows two.

- **Closed.** The subnet place is drawn as a box with rounded corners: its
  name as the title, the count of tokens inside under it (its ports
  included), and a small circle for each port with that port's count beside
  it, on the side of the box that faces the transitions it joins. The net's
  arrows on a port end at its circle. A port's tokens are the subnet's, so
  no disc is drawn in its circle: a token put into a port travels the arrow
  into the circle and goes out of sight, and one taken leaves from it. The
  box flashes when a transition fires inside it, and a port a firing inside
  took from or put into lights up. A click on the box selects the subnet
  place; one on a circle, the port. The tooltip names a port.
- **Opened.** With the subnet place selected, `Enter`, a double-click or
  **Descend** shows the subnet on the canvas, **Window** in a window and
  **Panel** in the side panel, as for a token that holds nets; `Backspace`
  goes back up. Inside, each port is drawn dotted, as every net's ports
  are ([Lines](#lines)). A subnet place inside the subnet opens the same
  way, at any depth, and the breadcrumb names each level by its subnet
  place, `Level 1 > Floor`. A subnet lives as long as its net, so its view
  closes only on a reset.
- **Both views of a port.** A port is in both nets. A change of it is told
  once, by the net whose transition made it, and the viewer applies it to
  both views: a hero the net around puts into a lobby shows inside the
  opened level at once, and one the level takes out leaves the lobby's
  count outside.
- **The rest.** The thumbnail gives a closed subnet place one cell, lit by
  what happens at its ports and inside it; the history shows counts at the
  ports' circles. The token filter treats a port as a place, its count
  reading `1/3` under a filter, and a group filter shows a box with all
  its ports.

A remote net's subnet places are drawn and opened the same way, over every
transport. The conformance net `levels`, under the Python runner and under
the Rust runner's example binary:

```text
cargo run --example remote -- --net levels -- uv run --directory ../petritype python -m petritype.runner --module tests.protocol_nets.levels
cargo run --example remote -- --net levels -- ../petritype-rs/target/debug/examples/parcel_runner
```

Its view of a subnet is the subnet's own, read once by the subnet's nested
id and kept from the subnet's events. The net around a subnet and the
subnet each tell a change of a port once, and each notification of such a
change gives the new version of both nets, so the viewer applies it to
both views and neither of them reads its state again (protocol §12.7).

## Encapsulated nets

Every net is encapsulated unless its definition declares it exposed
(petritype's `NetBuilder::exposed`): from outside it (the program, a
runner's requests, a transition function of a net around it) tokens land
only at its ports, so a net that marks none takes nothing from outside. The
inspector says which, in the overview right after the counts, for the
canvas's net and the side panel's alike, and last in a peek into a token's
net:

| row | the net |
|---|---|
| `encapsulated: writes from outside land only at its ports` | marks a port |
| `encapsulated: it marks no port, so nothing from outside can be put into it` | marks no port |
| `exposed: declared exposed, writes from outside land at any place` | declares itself exposed |

A net in process answers itself (`Net::is_encapsulated`, `Net::is_exposed`),
a remote one by its own topology, encapsulated unless it shows `exposed`;
`NetView::is_encapsulated` and `NetView::is_exposed` give either. An
encapsulated net also keeps the program and the runner out of every net
inside it, so a net inside one has a second row, `shielded by
Depot/#1/cabin, encapsulated: the program and the runner write nothing into
it`, naming the nearest encapsulated net around as the breadcrumb does. A
subnet place's own rows leave the rule out, since the net around a subnet
does not say whether the subnet declares itself exposed.

The viewer writes no token itself. An `inject` a host program sends
through `RemoteNet::request` that the rule refuses is answered
`encapsulated_net`, which the viewer logs as a warning, and nothing in the
view changes. The conformance net `post-office` shows an encapsulated post
beside an exposed one:

```text
cargo run --example remote -- --net post-office -- ../petritype-rs/target/debug/examples/parcel_runner
cargo run --example remote -- --net post-office -- uv run --directory ../petritype python -m petritype.runner --module tests.protocol_nets.post_office
```

`Posts` holds a `Post`, which marks its `Inbox` a port, and an `Open
Post`, the same declared exposed; the office declares itself exposed, so
that a host reaches the posts. `Deliver` puts a letter into the front post's
`Inbox`; `Forge` writes a forgery into its `Ledger`, which the encapsulated
post refuses, and the firing fails.

## A net in another process

A net whose transition functions are Python, or a Rust net built into a
runner binary, can be watched without being compiled into the app. Insert a
`RemoteNet` instead of a `NetRes`:

```rust
.insert_resource(RemoteNet::connect(transport, Some("parcel-distribution"), json!({})))
```

`connect` takes a `Transport` (a line-by-line connection to the net
process), the net to load (or `None` for the first one the process
describes) and its load parameters. Nothing blocks: on the first frames the
app sends `describe`, `load` and `get_state` in turn, and `RemoteNet::phase`
says how far it has got. The view is built from the state when it arrives
and kept from then on by the process's notifications, the same way a local
net's event log keeps it. A notification that skips a version, or a reload,
fetches the whole state again and rebuilds the view; a place holding more
tokens than the state listed is paged when a notification names one of the
rest. The protocol is `../petritype/PROTOCOL.md`, version 4, the only one
this viewer reads: a runtime that reports another version, in `describe`
or in its state, is refused over every transport, and the status line says
which it speaks and which the viewer needs (`closed: the runtime speaks
protocol version 3, and this viewer needs version 4`). Until the connection
is live the status line shows how far it has got (`loading`, `syncing`, or
`closed:` and why) in place of the counts, and the inspector's overview
shows the runtime, the net, the generation and the connection.

The controls drive a remote net as they drive one in process. Fire and
Repeat Fire send `fire` and Step sends `step`, each answered at launch with
the firings it launched, and the animation follows what the process
reports. A press the net refuses is said on the status line with the
refusal's reason.
Both runners report every firing as it launches and as it lands or fails,
the two paired by the firing's id, and the transition is shown running
between them. A firing whose landing or failure arrives with its launch
still has its consumed tokens travel in, and then its produced tokens
travel out, or the same tokens back. Activate sends `start`,
leaving it sends `stop`, and the mode goes back to idle when the process
stops on its own. Reset sends `reset`, and
the view is rebuilt from the fresh state. Selecting a token fetches its full
value with `get_token`, shown in the inspector as JSON or as the runtime's
own rendering of it.

### Tokens that hold nets

A token may hold Petri nets of its own (protocol §12): a bus carrying a
cabin with its passengers. Such a token is drawn with a thin ring round it,
in the colour of the places' outlines, on the canvas, in the side panel and
in an inner window, so that it reads as one that opens, and the ring stays
within the room the layout gives the token, so that a place full of them
shows every one. Hover over it or select it, and a badge at its corner
counts the tokens inside, kept up to date as the inner nets fire; a click
or a double-click on the badge does what one on its token does. The
tooltip says the same count, `3 tokens inside`, and the inspector
`inside: 3 tokens`, then lists its nets with their templates. There are
four ways to look inside, for a remote net all over the one connection,
which follows the whole net throughout, and for a net in process straight
off the nets its tokens hold:

- **In place.** Select the token and press `Enter` (or **Descend**), or
  double-click it, to show its inner net on the canvas in place of the
  whole one: the status line says where you are, the view follows the
  inner net's own events, and it stays attached as the bus moves from
  station to station. A token in there that holds a net of its own is
  descended into the same way, as deep as the nesting goes, and the status
  line lists every level (`transit > Depot/#17/cabin > Racks/#3/luggage`).
  Those levels are the inner net's path, which the protocol gives as
  a list of steps, and the viewer writes this text from them for display
  only, so a place may be called anything, `/` and a leading `#` included.
  `Backspace` (or **Up**) goes one level back at once: every level above
  was kept up to date meanwhile.
- **Beside the canvas.** `P` (or **Panel**) unfolds the side panel on the
  right, which shows the inner net of whichever token that holds nets is
  selected, with its own layout and fit, and follows the selection. Firings
  inside play there as on the canvas. The wheel and a drag zoom and pan it
  as they do the canvas, and `F` with the pointer over it fits it again. A
  click in the panel selects within the inner net, and the inspector shows
  that until the next click on the canvas. The view filter and the token
  filter are the canvas's only.
- **In a window.** **Window** opens the selected token's inner net in a
  window of its own, titled with its path (`transit > Depot/#1/cabin`),
  read-only, which zooms and pans as the panel does. Several may be open,
  one per inner net; the canvas and the panel may show the same net at the
  same time. Close it as any window.
- **A peek.** With such a token selected, the inspector lists its inner
  net's places with their counts and its enabled transitions, read once
  and again only when something inside moves (a net in process is read on
  the spot); hovering the token then shows the counts too.

A token that holds several nets (a bus with its cabin and its hold) lists
each in the inspector, with **Descend**, **Window** and **Panel** buttons
of its own; `Enter`, a double-click and the bar's buttons take the first,
and the side panel shows the one the inspector chose last. A net in process
moves inside as well as out: Fire, Repeat Fire and Activate step it by the
core's deep step, as its drivers and both runners do, so each place that
holds nets fires them by its own stepping rule: inner first, the default,
before the net around them; take turns, in turn with it; outer first, when
it has nothing to fire; passive, never, leaving them to the program. The
inspector shows a place's rule in plain words, for a net in
process and a remote one alike (`stepping: inner first: its nets fire
until they rest, then this net`).

Fire, Step, Repeat Fire, Activate and Reset still act on the whole net, so
a Fire may fire outside or inside. When a firing of the outer net touches an inner
net that is shown anywhere (a passenger boarding the bus, the bus arriving
and opening its doors), the status line of whatever shows it names that
firing for a moment (`outer: Board Depot`) and the inner places it touched
flash. If the token is consumed, removed or the net is reset, whatever
showed its inner net says the inner net is gone, and the nets below it go
with it: the canvas goes back up, the panel says so, a window closes. All
of it works over HTTP as over a pipe ([below](#a-net-on-petritype-server)).
`RemoteNet::descend`, `descend_net`, `ascend`, `open_inner`,
`open_inner_net`, `close_inner` and `peek` do the same from code; DESIGN.md
§3.5 has the rules.

A token whose runtime gives it a fill (`fill`, `#rrggbb`, protocol §5.3;
Python's `.fill`) is drawn in it, ringed in the theme's token colour so
that it reads on either theme; a fill that is not `#rrggbb` is ignored,
and a net in process keeps the theme's colour.

To start the net process yourself and connect to it over its stdin and
stdout, hand `RemoteNet::spawn` the command that runs it:

```rust
.insert_resource(RemoteNet::spawn(command, Some("parcel-distribution"), json!({}))?)
```

`command` is a `std::process::Command`; an error means it could not be
started at all, and anything that goes wrong after that (a net it does not
carry, an early exit) closes the connection and shows why. The process's
stderr is logged at `info` level and the last thousand lines are kept in
`RemoteNet::log`. Dropping the `RemoteNet`, which closing the window does,
closes the process's stdin, which is how the protocol tells it to exit; one
that has not exited two seconds later is killed. `ChildTransport` is the
transport underneath, for use with `connect`.

### Try it

The conformance net under the Python runner, then under the Rust runner's
example binary (built first), then the Rust runner's city, plain and with
every vehicle bound for the harbour:

```
cargo run --example remote -- --net parcel-distribution -- uv run --directory ../petritype python -m petritype.runner --module tests.protocol_nets.parcel_distribution
cargo build --manifest-path ../petritype-rs/Cargo.toml -p petritype-runner --example parcel_runner
cargo run --example remote -- --net parcel-distribution -- ../petritype-rs/target/debug/examples/parcel_runner
cargo run --example remote -- --net transit -- ../petritype-rs/target/debug/examples/parcel_runner
cargo run --example remote -- --net transit --param destination=Harbour -- ../petritype-rs/target/debug/examples/parcel_runner
```

Everything after `--` is the command; `--net` picks the net (the first one
the process describes by default) and each `--param KEY=VALUE` is one load
parameter, read as JSON when it is JSON (`delay_s=0.5` is a number) and as
a string otherwise (`destination=Harbour`). `--open-groups`, before the `--` and in every form of the
example (`--server` and `--attach` too), starts every group of every view
open, where by default each starts closed ([Groups](#groups)). The same net runs under either runtime, and the viewer
does not care which. The city is the nets-as-tokens conformance net, whose
vehicles carry cabins. Every cabin has `Doors Open` and `Doors
Closed` places holding one token per door (`Front` on the bus, `Bow` and
`Stern` on the ferry), so a vehicle's state is where its doors are, and the
bus's badge, hovered or selected, reads 1 before anyone boards. Select the bus and press `P`:
the side panel shows its cabin, and each Fire that boards a passenger is
named there (`outer: Board Depot`) as the passenger appears at the `Door`.
Repeat Fire runs the whole journey on its own: the city fires what it can,
a cabin gets its turn when the city cannot (passengers sit or stand, the
doors close one by one), the bus departs, arrives with its doors opened and
an announcement up, and its passengers alight; after 45 firings all seven
passengers are in `Arrived`, and the vehicles go round empty. Double-click
the bus (or press `Enter`) to follow its cabin on the canvas, or **Window**
to watch the ferry's deck in a window of its own while you do.

The conformance net of groups, which both runners carry, starts with its
two groups, `Sorting` and `Packing`, closed: a box each, counting the tokens
in its places, beside `Inbox`, in no group, the letter in it. A Fire takes
the letter into `Sorting`'s box, whose count says so, a second into
`Packing`'s, and a third seals it inside the subnet place `Box`, hidden in
`Packing`, whose box flashes for it; `]` opens both into their frames, and
`--open-groups` starts them open. Select the subnet place
`Box` (open `Packing` first, or start open) and press `P` to see the box's
own group, `Sealing`, in the side panel, closed there too until you open it
with the pointer over the panel ([Groups](#groups)):

```
cargo run --example remote -- --net groups -- uv run --directory ../petritype python -m petritype.runner --module tests.protocol_nets.groups
cargo run --example remote -- --net groups -- ../petritype-rs/target/debug/examples/parcel_runner
cargo run --example remote -- --net groups --open-groups -- ../petritype-rs/target/debug/examples/parcel_runner
```

`ScriptedTransport` records what the app sends and hands back whatever a
test pushes through its `ScriptedHandle`, which is how `tests/remote.rs` and
`tests/remote_drive.rs` play both runtimes; they drive the Rust runner's own
state machine in process too.

### A net on petritype-server

petritype-server is a separate product that hosts nets for remote viewers.
It is not part of this repository and the viewer does not need it: its
client here is behind the `http` feature, and `browser` for a page
([below](#the-viewer-in-a-browser)), both off by default. With `http`, the
viewer shows a net already loaded on a petritype-server worker instead of
spawning one: requests go to the server's HTTP routes and notifications
arrive as server-sent events.

```
PETRITYPE_TOKEN=petri_pat_... cargo run --example remote --features http -- --server https://petritype.example --net NET_ID
```

`NET_ID` is the net's id on the server. The personal access token is read
from `PETRITYPE_TOKEN`, never from the command line, which a shell keeps in
its history. Scope `read` is enough to watch; Fire, Step, Repeat Fire,
Activate, Reset and the legend's controls need `operate`. With a `read` token they
are refused: the mode goes back to idle, and a refused press is said on the
status line. What differs from a spawned process: the net must
already be loaded on the server's page (there is no `describe` or `load`,
so there is no command and no `--param`), Reset rebuilds it on the server
for everyone watching it, and the process's stderr reaches the log as the
server relays it. In code:

```rust
.insert_resource(RemoteNet::connect_http(server, net_id, &token))
```

`HttpTransport` is the transport underneath. Each request goes to the
server's route for its method: the reads, `fire`, `step`, `start`, `stop`, `reset`,
`inject`, `switch_on`, `switch_off`, `query`, `distinct`, the filter, and
`press`, a legend's control. These are the routes of the server's
version 2 build, where no name is part of a route's path: a place's tokens
are read at `/place-tokens` with the place as a query value, `switch_on` and
`switch_off` go to `/enable` and `/disable` with the transition in the body,
and `distinct` is always a `POST` with a body, so that a port is named by
its pair. A refusal is read by its `reason`, the protocol's code, whatever
its status. The net's state is read once the event stream has reached the
net's worker, so that no event falls between the two, and an event that
comes while a state is being read is kept and applied once the state is in,
unless the state holds it already. Whether the net runs is the latest word:
an answer or a state older than what the stream last said, a `start`
answered after its run has ended among them, does not say it runs. A dropped
event stream is reopened, and the state fetched again since what was missed
is unknown; a refused token, a net that is not on a worker, or a refused
event stream closes the connection and the status line says why. A token
refused on any request closes it with `the server refused the token`, and
the event stream closes at once. A place holding more tokens than the state
lists is paged through the server as through a pipe.

The server may answer a request `timeout` (it took the request and the net
did not answer in time) or `net_busy` (enough requests already wait, and
this one was not sent). Neither is a failure. The viewer keeps the state it
has, and the status line and the inspector say `the net is busy` until the
next answer or event of the net, a `heartbeat` aside, which counts what is
reserved, in flight and between tries. An answer of the net is a success or a refusal that
carries a `reason`; a refusal with none, which the viewer can name only by
its status, is the server's own word, such as the `409` it gives a `fire` or
`step` while another of the net is in progress, and leaves the words and
every wait as they were. Every read a busy net refused is asked again no
sooner than five seconds after its refusal, and meanwhile the viewer begins
no other read of its own accord, since each waits on the server as a
request of its own: after a gap in the stream it asks the loaded net's
state, and the inner nets' wait. What a person asks for goes at once. When
the busy time ends, everything that waited is asked at once. A `fire`,
`step`, press, start or stop answered `timeout` goes on and is not sent
again: what it does arrives on the event stream. One answered `net_busy` was
not sent, and may be pressed again.

Tokens that hold nets work over HTTP as over a pipe: descend, the side
panel, a window and the peek, at any depth. The server relays an inner
net's address, and the viewer names each inner net by its nested id on the
server's routes, so a view stays attached as its token moves. So does the
token filter's **Project**: the server keeps a filter for each viewer, not
the net process, which every viewer shares, and applies it to that
viewer's reads and event stream. The transport mints an id for the
connection, a UUID, and sends it with every request the server projects;
a `read` token is enough, since a filter changes only what this viewer is
shown. The server cannot apply a filter that names a net parameter, which
only the net process can evaluate: it refuses one, and the status line says `projection refused:` and why, the
filter staying the view's own. If the server forgets a filter (it
restarted, or the stream was closed for an hour), its event stream says so
when it reopens, and the viewer sets it again; a filter it still holds that
the viewer does not project is cleared. DESIGN.md §3.4 to §3.6 have the
routes and the rules.

### A net inside a running program

A program that builds a net and fires it from its own code, a game or a
simulation, can host it with `petritype-runner`'s `HostServer`, which
listens on a TCP port. The viewer attaches to it while it runs:

```
cargo run --example remote -- --attach 127.0.0.1:7878
```

The program fires its net itself, so the view is read-only: there is no
Fire, Step, Repeat Fire, Activate or Reset, and the legend's controls are dim.
Everything that only reads works as over a pipe, tokens that hold nets
included: descend, the side panel, a window and the peek. The token filter
works on what the view holds; **Project** is not offered, since a host
takes no `set_filter`. There is no `describe` or `load`: the first request
is `get_state`, so a view attached late starts from the state as it is.
Closing the window leaves the program running; if the program exits, the
status line says the connection closed. In code:

```rust
.insert_resource(ViewMode::ReadOnly)
.insert_resource(RemoteNet::attach("127.0.0.1:7878")?)
```

`TcpTransport` is the transport underneath. Several viewers may attach to
one program at once.

### The viewer in a browser

With the `browser` feature the viewer builds for `wasm32-unknown-unknown`
and runs on a page, where it shows a net already loaded on a
petritype-server worker, signed in by the page's session cookie. The
feature changes nothing on the desktop. In code:

```rust
.insert_resource(RemoteNet::connect_browser(api_origin, net_id))
```

`BrowserTransport` is the transport underneath, on the browser's `fetch`. It
speaks to the server by the same rules as `HttpTransport`, with these
differences: requests carry the page's cookie and no token, so a 401 anywhere
closes the connection with `the session has ended`, whichever request was
refused first; the event stream closes while the page is hidden and opens
again when it is shown, and the state is fetched again then; and dropping
the transport ends its stream at once.
Several things are left out there: the pipe and TCP transports, so a page
spawns no net process and attaches to no program; saving the activity
record to a file, whose button is not offered there, nor the bar's Window
button, since a page opens no window of the operating system's; and a net in
process, whose stepper needs a thread. The viewer draws through WebGL2,
Bevy's default graphics path on the web. What a transport holds unread is
bounded, on both carriers: past twenty thousand events of the stream, or
16 MiB of them, it drops them and says there is a gap, so the state is
fetched afresh.

**The bundle a page holds** is the example `browser`, built by `just
build-browser` into `target/browser-bundle`: `browser.js`, `browser_bg.wasm`
and `manifest.json`, which gives the contract's version, the viewer's
commit, the protocol version and each file's size and SHA-256. The build
writes the bundle's paths without the build machine's folders and fails if
the home folder's path is left in it. A bundle belongs to one commit: the
page recipes refuse one built at another commit or older than the code, and
`just handover`, run after a commit, runs the gates, builds the bundle and
tests the page against it. Its functions are a contract with the
hosting page, `web/EMBEDDING.md`, which is all a page's author needs:
`contract_version`, `start` with an object of options (the canvas, the API
origin, the net, the theme, read-only), `stop`, `shutdown`, `set_theme`,
`set_read_only`, `status` and `facts`, a `petritype-status` event on the
canvas whenever the status changes, and a closed set of status words. It
draws only on change (`DrawOnChangePlugin`). Without WebGL2 it starts
nothing and says `failed: ` and why, leaving the canvas to the page, and a
panic later says `failed: ` too. Its logic is the library's
`petritype_bevy::page`; the example keeps only what the page's functions
must hold between calls.

The test page is `web/test-page`, a hosting page as the contract describes
one: its script reads `api`, `net` and the rest from its own address and
passes them to `start`.
The example `test_server`, a stand-in for petritype-server on the loopback
address, serves both: the page under the content security policy the server
intends to send, and the server's routes with the Rust runner behind them,
holding `post-office`. Building the page needs the `wasm-bindgen` command at
exactly the version of the `wasm-bindgen` crate in `Cargo.lock`, 0.2.128;
`just build-browser` says so and stops when it is missing.

```
just build-browser
just page-server
just page-server --net traffic-light
```

`just page-server` prints the address to open; `&theme=light`, `&read_only=1`
and `&stream_hidden=1` on it pass those options. There **Sign in** sets the
stand-in's cookie and comes back to the page, which connects again with it.
The page's buttons stop the viewer and start it again on the same page,
shut the app down and start a fresh one, and run twenty-five rounds of stop
and start against the stand-in's count of event streams; `breach.html`
holds an inline script the policy must refuse. `--net traffic-light` holds
a net that never runs dry. The stand-in prints a bearer token too, so the
desktop viewer can watch the same net with `--server`. It answers the
server's version 2 routes, and can be told to answer as a busy net: `POST
/busy?answer=net_busy&count=3` on its API origin, from the loopback address,
makes the next three routes it would pass to the runner answer `503
net_busy`, and `answer=timeout` makes them answer `504 timeout` and go on.
A step while a step of the net is still in progress, one answered
`timeout` among them until its runner has answered it, is refused `409`
with no `reason`, as the server refuses it.
`POST /hold-streams?on=1`, likewise, holds every event stream opened from
then on before the worker's marker, as one waits whose worker the server
has not yet reached, until `on=0`; and `POST /slow-states?ms=N&count=K`
answers the next `K` whole state reads of a viewer `N` ms after the state
was read, so that what the net does meanwhile reaches the viewer's stream
first.
It differs from the server in places, its filter above all:
`examples/test_server/stand_in/mod.rs` says where. The page and its
program are built and checked for the target, the stand-in is tested on the
desktop (`tests/test_server.rs`), and the page in browsers by the tests
below.

**The page for petritype-server itself.** With `--outside-api` and the
API origin of a server outside it, the stand-in serves the page alone, on
the loopback address and port 8770 as before, its policy naming that
origin in `connect-src` where the stand-in's own API origin stands
otherwise. Neither the stand-in's API nor its runner starts, so it offers
no sign-in of its own. `--net-id`, the net's id on that server, is needed:

```
just build-browser
just page-server --outside-api http://localhost:8000 --net-id NET_ID
```

It prints the address to open,
`http://localhost:8770/?api=http://localhost:8000&net=NET_ID&outside=1`.
`outside=1` tells the page that the API is not the stand-in's: it offers
no Sign in, Sign out or rounds button, the rounds counting the stand-in's
event streams, and Shutdown and start again counts none. Sign in on the
server in the same browser first, so that the browser holds the session
cookie for its API origin. The server must answer the page's origin,
`http://localhost:8770` (`--page-port` moves it), with the cross-origin
headers `web/EMBEDDING.md` asks for under Fetches.

#### The test page's tests

The page's tests are Playwright tests in `web/test-page-tests`, a small Node
project of its own beside the page. They run headless, each test against a
stand-in of its own on free ports of the loopback address, and they stop
everything they start.

```
just build-browser
(cd web/test-page-tests && npm ci)
just page-test
just page-measure
```

`npm ci` installs Playwright 1.65.1 and downloads no browser. The tests
drive Chromium through the installed Google Chrome, drawing through Metal,
and Playwright's own WebKit and Firefox builds, which
`npx playwright install webkit firefox` in `web/test-page-tests` downloads once
into `~/Library/Caches/ms-playwright`. `PAGE_ENGINES=chromium`, `webkit` or
`firefox` runs one engine.

They check that the page loads under its policy and draws a net, that the
policy refuses an inline script, that Step, Reset, Start and Stop change the
net and the viewer follows, that the viewer stops and starts again on one
page and shuts down and starts a second app with a clean console, that the
canvas may leave the document and come back under another parent, stopped,
parked under a hidden parent, running, or after a shutdown not waited for,
and is drawn at its new parent's size, that a
hidden page holds no stream, that an ended session ends the viewer without
retries, that a busy net is waited out with the drawing kept and no ask
faster than every five seconds, and asked at once when a step's events end
the wait, that without WebGL2 the status says so and
the canvas is left to the page, and a later start goes live, that a panic
says `failed: `, that a read-only view sends nothing that changes the net
whatever is pressed or clicked, the contract's functions and their refusals,
that with `outside=1` the page offers none of the stand-in's own buttons,
that a net the account does not hold closes the viewer with the server's
reason, that a reset made while the stream waits for the worker, at the
start or when a hidden page is shown again, is in the state the viewer
reads after the worker's marker, that a step made while the state is read,
its events ahead of the read's answer, is applied once the state is in,
that Backspace on the canvas leaves the
page where it is (WebKit goes back a page otherwise, so the page keeps
that default from the
canvas), and whether a cross-site cookie works on loopback. A hidden
page is emulated, since headless browsers keep every page visible: the
tests make the page say it is hidden and hold its animation frames back, as
a browser does for a background tab. `just page-measure` takes the numbers
of the measurements report (time to the first net, memory, processor use,
the time from a step to the frame that shows it, a long hidden spell) into
`web/test-page-tests/measurements`. Neither is part
of `just check`, since CI has no browsers.

#### Against petritype-server itself

`just page-outside` runs the page against a real server, by the tests in
`web/test-page-tests/tests-outside`, kept apart so that `just page-test` needs
no server. The environment names the server: `PETRITYPE_OUTSIDE_API` its
API origin, `PETRITYPE_OUTSIDE_LOGIN` its own sign-in page,
`PETRITYPE_OUTSIDE_ACCOUNT` a file holding the account's email and
password, and `PETRITYPE_OUTSIDE_NET` a net loaded there and stopped (one
with subnet places shows the most). Three more name nets for the tests that
need them, which skip without: `PETRITYPE_OUTSIDE_SLOW_NET` a net whose step
outlasts the server's bound of 15 seconds; `PETRITYPE_OUTSIDE_SILENT_NET` a
Rust net whose transition function runs about 40 seconds, whose tests
(`07-silent`) each wait one out, one viewer at a time; and
`PETRITYPE_OUTSIDE_RICH_NET` a Rust net with keys, controls, a subnet place
and a place holding more tokens than a state lists, laid out as the
server's `controls-rust` is (`08-rich`). It refuses to run unless the first
four are set and the server answers. Each
engine signs in once on the server's page, the session held in memory only;
the page is served alone on port 8770 (`PETRITYPE_OUTSIDE_PAGE_PORT` moves
it), an origin the server must allow; and every request the page makes is
printed with its method, path, query names, the names of a body's fields
and its status, and a refusal's `reason` and `detail`, never a header, a
value or a body. Canvas screenshots go to
`web/test-page-tests/outside-results/shots`, and each test's findings, as JSON,
to `outside-results/findings`. The tests click the canvas where its pixels
show a place, a token, a subnet place or a bar button (`lib/drawing.js`),
in the light theme, so they need a net of a handful of nodes drawn whole. A
test that changes a net resets it before it ends, and leaves it stopped.

`just desktop-outside` does the same reads and commands over the desktop's
carrier, headless (`tests/outside_server.rs`), with
`PETRITYPE_OUTSIDE_TOKEN_FILE`, a file holding a personal access token of
scope `operate`, in place of the account, and the same variables for the
nets. One thing it sends only when asked: with `PETRITYPE_OUTSIDE_INJECT`
set to `1`, one `inject` of a parcel straight to the rich net, which a
server's owner may not allow. Without the variables each of its tests
skips, saying so, which is all `just check` sees of it.

## Layout

Places and transitions are ranked top to bottom by their longest path from a
source; arcs that close a cycle are set aside as back-arcs and drawn as a
curve bowing to the right. Within a rank, nodes are ordered to reduce
crossings. To change it, insert a `LayoutRes` holding a `Layout` before the
app runs: set `direction`, `rank_sep` or `node_sep` on a `Layout::default()`,
or use `Layout::default().with_direction(Direction::LeftRight)`.

The layout is petritype-rs's `petritype-layout` crate, which depends on the
core alone so that a renderer that is not Bevy can use it too. It gives
positions as its own `Point` and frames as `Bounds`, and `ToBevy` turns them
into Bevy's `Vec2` and `Rect`: `layout.position_of_place(id)?.to_bevy()`.

### Lines

The lines are those of the libraries' Graphviz drawings (`petritype-dot`):
one meaning to each pattern in every drawing, nothing that looks nested but
a nested net, and a quiet default that lets firings and moving tokens stand
out. A port of its own net is dotted, another place of a net declared
exposed dashed, and every other place solid, a subnet place's box and its
ports' circles among them; a group's frame and box are dotted, and a ghost
is a thin, faint, solid circle.

### Arcs

No words are written on an arc, and at most one number. Each part of the
arrow says one thing of what the arc declares (`InputArc`, read from either
source):

| Part | Drawn | Says |
|---|---|---|
| head, at the transition | a filled arrowhead | the arc takes or reads (every output arc and a closed group's arrow have one too) |
| | a small hollow circle | an inhibitor arc: its transition is enabled only while the place holds fewer than its count of tokens its filter accepts |
| | `?` | an arc whose `does` this viewer does not know |
| line | solid, in the arc colour | the arc takes its tokens |
| | dotted, in the fainter `arc_read` | its tokens stay: a read, survey or inhibitor arc |
| | dashed, or a dash and a dot by turns where dotted | it has a filter |
| | solid and grey | an arc this viewer does not know |
| tail, at the place | nothing | one token, or an inhibitor arc's count of 1 |
| | a number | a list of that many (`.list_of(n)`, the arc weight, a 1 included, since the transition function gets a list), or an inhibitor arc's count above 1 (`InhibitorArc::count`) |
| | a small square, hollow | every token, none needed (`ResetArc`, `SurveyArc`) |
| | a small square, filled | every token, at least one (`at_least(1)`) |
| | a number in a filled box, in the page's colour | every token, at least that many |

A bare number is exact and a number in a box a least, so the two cannot be
mistaken. An arc that takes tokens holding nets and reaches into them
(`TakeArc::reaching`) is drawn as any arc; its reach is drawn at the place
that holds the nets, in the same parts (`ReachCellView`, `ReachArrow`):

| Drawn | Says |
|---|---|
| a small circle by the place, as a port in a subnet place's box, its name beside it on a plate of the page's colour, which breaks an arc passing under it | a cell: a place of the nets its tokens carry that a reach of an arc at it names, in the order first named, on the side of the transitions that name it, or beside the circle where they are on both sides; a port that holds nets holds its cells in its box, unnamed there |
| an arrow from the transition into a cell, as an output arc | the transition function may put tokens there |
| an arrow out of a cell to the transition, as an arc that takes, its number at the cell | the transition function removes tokens there: nothing for exactly one, the number for exactly more, the square or the boxed number for a least |

An entry that does both has both arrows, bowed apart, and the inspector
says each removal.

Every arc also shows where it stands in the layout:

| Drawn | Arc |
|---|---|
| curved | a back-arc, set aside to break a cycle |
| two or more arrows curving apart | as many arcs of one transition on one place in one direction, a take and an inhibitor arc among them (`cargo run --example remote -- --net ballroom -- ../petritype-rs/target/debug/examples/parcel_runner`, whose `Form a Set` takes twice from one place): the middle one of an odd count straight, several back-arcs each bowing further out, and each token a firing moves travels the arrow of the arc its event names (protocol §5.1) |
| at under half its opacity | an arc that crosses a group's frame |
| from or to a closed group's box, ending at its edge | one arrow of the box: every arc in one direction between the box and one node, or another box, drawn as those arcs are when they are all alike, and plainly when they are not: solid, in the arc colour, with a filled arrowhead and nothing at its tail |

The inspector says each input arc in words from what it declares, its name
first: among a transition's inputs `order from Orders: takes one where
priority = "routine"`, among a place's arcs `urgent to Serve Routine:
inhibits at 2 where priority = "urgent"`, then `takes 3`, `reads all, at
least 1`, `takes one, reaches Orders In`, `takes one, reaches Shots Out
(removes 1 or more)`, `takes one, cancels reserved` (not drawn yet), or
`does what this viewer does not know`. No token travels an arc this viewer
does not know. The protocol has a conformance net for each:

```
cargo run --example remote -- --net shop -- ../petritype-rs/target/debug/examples/parcel_runner
cargo run --example remote -- --net traffic-light -- ../petritype-rs/target/debug/examples/parcel_runner
cargo run --example remote -- --net roll-call -- ../petritype-rs/target/debug/examples/parcel_runner
cargo run --example remote -- --net trays -- ../petritype-rs/target/debug/examples/parcel_runner
cargo run --example remote -- --net kitchen -- ../petritype-rs/target/debug/examples/parcel_runner
cargo run --example remote -- --net depot -- ../petritype-rs/target/debug/examples/parcel_runner
```

In the shop, `Price Order` takes an order and reads every promotion
running, none needed, through a survey arc, which leaves them running; it
gives a receipt and a saving per promotion that applies. It starts empty
and is hosted 24/7. In the traffic light, the light is one place, `Light`,
whose one token is its colour, and `Go` takes every car waiting, none
needed, through a reset arc and reads the light; `Change` takes the light
and writes the next colour back. `Go` is guarded
by `green_and_waiting`, written under its name. The light cycles by itself,
so Repeat Fire and Activate run on until stopped.

In the roll call, `Barracks` holds two squads, each a net, keyed by
`leader`. `Call the Roll` reads every squad, `Check the Front` the front
one, up to two checks at once (`x2` under its name), `Inspect` the one
led by the leader the inspection it takes names, by its guard
`[inspection.leader = squad.leader]`, and `Dismiss` takes one. The
squads read stay in the barracks, ids and all.

In the trays, `Field` holds one unit, a net with two ports, `Orders In`
and `Shots Out`. `Hand Over` hands an order into the unit's `Orders In`,
`Collect` takes the shots from `Shots Out`, and `Change Order` swaps the
order in `Orders In` for a change. Each takes the unit and passes it on
back to `Field`, whose cells are `Orders In`, beside it, since `Hand Over`
above and `Change Order` below name it, and `Shots Out`, under it: an
arrow from `Hand Over` into `Orders In`, one out of `Shots Out` to
`Collect` with a filled square, and two between `Change Order` and
`Orders In`. The inspector says `reaches Orders In`, `reaches Shots Out
(removes 1 or more)` and `reaches Orders In (removes 1)`.

In the kitchen, `Cook` takes 3 eggs and reads 2 recipes, while `Closed`
holds no sign; `Serve Routine` takes a routine order while fewer than 2
urgent ones wait; `Clear Crates` takes every crate, at least 2; `Compost`
every scrap of food, at least 1; `Brief Staff` takes a notice and reads
every member of staff, at least 1; and `Line Up` passes two soups and a
salad on into `Counter` as its placement function, `soup_salad_soup`,
places them.

In every one, tokens reach the net through the protocol's `inject` at its
ports, which the viewer's controls do not send.

### Groups

A net with several subsystems is unreadable as one layered drawing: each
subsystem is stretched over the full height and the arcs between them cross
everything. A *group* is a named set of places and transitions of one net,
set in its definition, that only drawings read: `NetBuilder::group(name)`,
`in_group` and `TransitionBuilder::group` in the core, `group=` on a node in
Python, and `groups` and `group` in the topology on the wire. A node is in
one group or in none, and a subnet, or a net a token holds, has groups of
its own. The engine never reads them: the net fires, steps and saves as it
would with none.

The groups come with the net, so every view draws them, with no setting to
turn them on: the canvas, the side panel and the inner windows, for a net in
process and for a remote one alike. An open group is laid out by the layered
algorithm over only its own arcs, in a frame with a faint dotted outline
and the group's name as its title, under the nodes. The nodes in no group
are laid out together first, with no frame, and the groups follow in the
order the net declares them, packed in rows into the shape that fills a
landscape window best, `Layout::group_gap` apart. An arc that crosses a
frame is drawn straight, fainter, and plays no part in ranking. A subnet
place in a group is drawn inside its frame as anywhere else. Every node is
drawn under its whole name: no character in a name means anything. The nodes
of a rank are spaced so that the name beside each fits between it and its
neighbour; `Layout::fit_labels` set to `false` spaces them evenly.
`Layout::group_names`, `group_bounds` and `group_of` expose the result, and
each framed group is a `GroupView` entity. `cargo run --example hike` shows
three groups round the place they share.

A group is drawn **closed** or **open**, and every group starts closed, so
that a large net first shows as a few named boxes and the nodes in no group.
Closed, a group is one box with a dotted outline in the places' outline
colour, its name, and the count of the tokens in its places (a subnet
place's being those its ports hold; the token filter is not applied),
ranked among the nodes in no group as a place would be. Its members are not
drawn and have no entity, a subnet place among them with its ports. An arc
between a member and a node outside is drawn as one of the box's arrows,
ending at its edge, one per direction and node however many arcs it
stands for, and an arc wholly inside the group is not drawn. A token going
in travels its arrow and vanishes at the box, one coming out starts at the
box, and a firing wholly inside shows as the box's flash, in the firing
colour, and its changed count. A subnet place hidden in the box has no box
of its own, so a firing inside it flashes the group's box too, in every
view.

A click on a closed box, or on an open frame's title, selects the group; `O`
or a double-click opens or closes it, `[` closes every group of the view and
`]` opens every one. Each view keeps its own: the canvas, the side panel and
each inner window, the keys acting on the view they are for as `F` does (an
inner window takes no clicks, so `O` has nothing selected there). Closing or
opening lays that view out again in place, and the others stay as they are;
tokens in flight in it are dropped, as for a change of the view filter. The
state is the viewer's alone, not in the definition, not on the wire and not
saved: a view of another net, or of its net after a reset or a reload,
starts closed again, while a whole-state fetch of the same net (a gap in
its notifications, a reopened event stream) keeps what was open. A selected
node hidden in a closed box stays selected, and so a side panel following a
subnet place in it stays where it is. Insert `GroupsAtStart::Open` before
the app runs to start every group open, as the `remote` example's
`--open-groups` does. `ClosedGroups` is the canvas's state, a resource, and
`Pane::closed_groups` a pane's; `GroupView::closed` says how a group's
entity is drawn, `GroupFlash` is its flash, `NetView::group_count` its
count, and `Selection::Group` a selected group. While the drawing follows
the history, a box counts what the history's fold has at the moment shown,
the history's discs cross it as the live tokens do, and it is lit as the
history lights the transitions it hides.
The thumbnail takes no notice of closed: it packs every group open, and a
click on a hidden node's cell pans to its box.

### Ghosts

A hub place that dozens of transitions read or write puts a long arc across
the drawing for each one. Name it in `Layout::ghosting` (or ghost every place
with at least some number of arcs) and those arcs are not drawn to it.
The place keeps one home node, in its group's frame if it is in one,
holding its tokens and count; each transition it is joined to gets a small,
faint ghost of it instead, above the transition for an input arc and below
for an output one (left and right in a left-right layout), and the arc
runs between the two; joined to a closed group, it gets one ghost beside
the box on each side it needs, and the box's arrow runs from or to it.
Ghosts and their arcs are left out of ranking and ordering, so a hub no
longer distorts the layout, and the layout leaves room for them.

```rust
Layout::default().with_ghosting(Ghosting::named(["Events", "Dice"]))
```

A ghost shows its home place's highlight, and hovering or selecting it is
hovering or selecting that place (the ghosts of a selected place are ringed
too). Tokens stay in the home place: one taken through a ghosted arc flies
from the ghost to the transition, and one put through a ghosted arc flies
from the transition to the ghost and then snaps into its slot, so nothing
crosses the screen. `Layout::is_ghosted`, `ghosts` and `ghost_position`
expose the result, and each ghost is a `GhostView` entity.

### Filtered views

The `ViewFilter` resource says which part of the net the view shows. The
default is everything; `ViewFilter::group("Def")` shows one group's
transitions, the places of that group, and the places those transitions
touch (other groups' places and the places in no group are drawn like any
other, and ghost rules still apply). That part is laid out on its own, with
no other groups packed around it, and the camera frames it again.
`ViewFilter::groups(["Def", "Board"])` shows a set of groups together, each
in its frame. A group the filter shows is drawn open whatever the view
closes; another group a shown transition touches is drawn as its box when
the view closes it. The filter names groups only: the nodes in no group are shown
where a shown transition touches them. Set it from any system:

```rust
fn show_def(mut filter: ResMut<ViewFilter>) {
    // Writing an equal filter is harmless, but `set_if_neq` says so.
    filter.set_if_neq(ViewFilter::group("Def"));
}
```

The view is rebuilt when the filter changes, as for a new net, so a hidden
node has no entity: it cannot be drawn, hovered or picked, and nothing else
had to learn about the filter. A firing of a hidden transition does not
animate across the view: the tokens it adds to or removes from a shown place
just appear or vanish. Tokens in flight at the moment of a switch are
dropped, and a selection the filter hides is cleared. In a filtered view a
ghosted place that belongs to another group has no home node of its own:
its ghosts stand for it. A group name the net does not have shows
everything. The filter is the canvas's: the side panel and the inner
windows show their nets whole.

Tokens are small circles packed inside their place: one in the centre, a ring
of 6, then a ring of 12. A place holding more than 19 draws 19 and its count
says the rest.

## Keys and the token filter

A place may declare *keys*, named attributes its tokens carry, each of a
kind, and some a token may lack (`NetBuilder::key` in the core, a key
function returning an `Option` for one that may be absent; `keys` on the
wire, protocol §13): a habitat holding species keys each by `species`,
`class` and `diet`. The inspector lists a place's keys, one that may be
absent marked so, and a token's above its label, none for a key it lacks;
the token filter draws only the tokens whose keys you choose.

Press `K` (or **Filter**) for the filter bar, on the left. It lists the
keys of the places shown and, under each, its values as toggles: one click
on `Mammal` draws only mammals, a second on `Bird` birds and mammals too
(`class in {"Mammal", "Bird"}`). A key's **tabs** switch turns its values into tabs, `all` and one per value,
one of them chosen. A key that is a number with a fraction is compared by
order only, so it offers no values, and the bar says so under it. Tokens
the filter hides are not drawn and cannot be
selected, but they are never taken for absent: a place's count reads
`matching / count` (`1 / 2 tokens`), its tooltip says how many are hidden,
the status line names the filter, and a banner before the status line reads
`5 tokens hidden by filter | clear`, one click clearing it. The token filter
composes with the [view filter](#filtered-views): a token is drawn when its
place is shown and it matches.

It is a resource, `TokenFilter`, which any system can set:

```rust
fn mammals_only(mut filter: ResMut<TokenFilter>) {
    filter.set_tabs(Some("class".into()));
    filter.select_tab(Some("Mammal".into()));
}
```

or with `toggle(key, value)`, `clear()`, or a core `Query` in its `query`
field: any standard filter (`Filter::absent("courier")`,
`Filter::greater_than("weight", 20.0)`), and the `places` and `prefix` the
bar leaves alone. The viewer judges a token by its keys alone, so a
comparison with a net parameter and a designer's filter keep nothing until
the net is projected through them. `HiddenTokens` says how many tokens of
each shown place it hides, and a hidden token's entity carries
`FilteredOut`. It works the same for a net in process and for a remote
one. For a remote place holding more tokens
than its state listed, the viewer knows the keys of the listed ones only:
its count reads `1+ / 300 tokens`, and when the filter bar opens the
process is asked for each key's values over the whole net (`distinct`).
`RemoteNet::query` asks the process for every token a query keeps, with
its data. An arc with a filter is drawn dashed, or with a dash and a dot
by turns where its tokens stay, and the inspector writes its filter as
petritype-dot and the Python drawing do: `weight > $limit`, `class =
"Bird"`, `zone in {7, 9}`, `courier absent`, `even_zone` for a designer's
filter, `two_heaviest over all` for a filter over all, and `name =
Orders.courier` for one that chooses by another input of the same firing,
a source on a port named by its pair, `name = Yard/Bay.courier`.

For a remote net, on a pipe or on petritype-server, **Project** in the
filter bar (or `TokenFilter::projected`) has the far end apply the filter
itself (`set_filter`, protocol §13.4; the server keeps it for this viewer
alone): it stops telling of the hidden tokens, which then have no entities
at all, and the view is read afresh. Each place's count stays the truth:
the far end says how many match, the inspector reads `count: 1 of 2 match,
projected`, and when a token crosses the filter, or a firing moves tokens
the projection hides, the viewer reads the counts again (`get_state
{token_limit: 0}`). Off, the hidden tokens are read back. Project is dim,
and its tooltip says why, for a net in process, over a connection that
takes no `set_filter`, or while no filter is set. A filter refused by the
far end (over HTTP, one that names a net parameter) is said on the status
line, and the filter stays the view's own. A projection hides tokens of the
net it is set on and nothing of the nets inside them: both runners go on
telling every event of a hidden token's inner net, whole, through that
inner net's own projection if one was set on it, and the history records
it as any other (DESIGN §3.14).

```
cargo build --manifest-path ../petritype-rs/Cargo.toml -p petritype-runner --example parcel_runner
cargo run --example remote -- --net wildlife -- ../petritype-rs/target/debug/examples/parcel_runner
```

shows the keys' conformance net: species in habitats, with `class`, `diet`
and `species` to filter by. Repeat Fire runs the autumn: the birds of the
forest and the tundra migrate to the wetland, the egret spreads there from
the savanna, the deer and the lemmings decline to a floor; nineteen
firings, and the zebra never leaves the grass.

## The plugins

`PetritypePlugin` is `MirrorPlugin` + `ThumbnailPlugin` + `RenderPlugin`.

- **`MirrorPlugin`** needs no window. It owns `NetRes`, the `Layout` in `LayoutRes`, the
  run modes (`RunMode`, `Pace`, `Executor`, `Stepper`), the `ViewIndex`, the
  canvas's closed groups (`ClosedGroups`, and `GroupsAtStart` for how every
  view starts), and
  the systems that keep `PlaceView`, `TransitionView`, `TokenView` and
  `ArcView` equal to the net and move tokens with `Tween`s. They are named
  by the `MirrorSystems` set, so your own systems can order against them.
  Each drained event is also re-emitted as a `PetritypeEvent` message.
  Systems read the net through `NetReader`, a `NetView` of whichever source
  is present: `NetRes` for a net in process, `RemoteNet` for one in another
  process. It asks the net in `NetRes` to keep its record of events, at
  startup and again in any frame that finds it not keeping one, and reads
  that record, so an app that also drains the record takes the viewer's
  events.
- **`ThumbnailPlugin`** needs no window either. It keeps `Activities`: the
  activity model of petritype-activity for the net the canvas shows and for
  each inner view open beside it, fed the events the mirror drains (the
  remote mirror's translated from the wire), its counts read from the
  mirror's state, and ticked every frame, and a whole-net layout and grid
  for each. Each is recorded by `RecordSettings`, a `Recorder` and an
  `EventLog` of petritype-activity beside the model; `SaveRecord` saves the
  canvas's record and its log (the outcome in `LastSave`), and `History`
  plays either back, by bin or by entry (`HistoryMode`). With an
  `Assets<Image>` it also paints the canvas's thumbnail into a texture,
  `ThumbnailImage`, a pixel per cell: the history's moment while it is on.
  While the history is on and `RecordSettings::drawing`, it hides the
  canvas's live tokens, their entities kept, and keeps a `HistoryDisc` in
  each place for every token the history counts there; with
  `RecordSettings::motion`, a step by event gives the discs of the entry a
  `Motion` along the arrows, a launch leaving `InFlightDisc`s on its
  transition. Its systems are the
  `ThumbnailSystems` set, after the mirror's.
- **`RenderPlugin`** needs `DefaultPlugins`. It draws the entities, the arcs
  (as gizmos), the control bar, the legend, the thumbnail panel and the
  activity settings window, the history player, the key sheet, the
  history's frame, the tooltip and the inspector panel, the lines at the
  inspector's and the side panel's left edges with the widths they set
  (`PanelWidths`), and reads the mouse and the keyboard. The arcs are drawn
  under the nodes, by an `ArcCamera` it adds as a child of each `Camera2d`
  (filter it out of your own camera queries with `Without<ArcCamera>`); node
  fills and labels are slightly see-through (`NODE_ALPHA`) so an arc under a
  node still shows. It includes **`ThemePlugin`** (`Theme::Light` or
  `Theme::Dark`, each with a `Palette`; dark is the default) and
  **`CameraPlugin`** (framing, panning and zooming).
- **`DrawOnChangePlugin`**, not part of `PetritypePlugin` and off unless
  added, draws a frame only when something changed, where Bevy otherwise
  draws one as often as the display shows one. The windowing library's
  loop then waits for an input on the window (the pointer, a key, a
  resize), a line from the connection, which every transport wakes the loop
  for (`Transport::set_wake`), or the viewer's own animations and waits,
  which ask for every frame while they run (tokens moving, flashes, the run
  modes, a request waiting for its answer, notes on the status line, a key's
  tooltip, the history playing, the thumbnail's pulse) and a frame a quarter
  of a second at a time for the slow ones (the thumbnail's ember, the
  history's newest bin); an idle net is drawn once a second.
  `DrawOnChange` says what each frame asked for and why. The frame after a
  wait is given one frame of the clock, so that an animation it starts
  begins at its start, and the virtual clock counts a wait whole, so that a
  double-click is told from two clicks a second apart. The browser bundle
  adds it; the desktop viewer and the games that embed it draw as before.

Splitting them is what makes the mirror testable: `tests/mirror.rs` runs
`MinimalPlugins` + `MirrorPlugin` with time stepped by hand, each frame
waiting for the transition functions it launches (`Executor::Blocking`),
zero-length moves (`Pace`), and checks after every frame that the set of
token entities *is* the net's marking. `tests/inspect.rs` does the same
for the selection, the firing statistics and the camera (with a window and
a camera spawned by hand), and `tests/remote.rs` and
`tests/remote_drive.rs` for a remote net,
`tests/nested.rs` for tokens that hold nets and the inner views (the side
panel, the windows' registry, the peek, the outer firings seen from inside,
two levels down, a token's other nets, and a net in process's views and its
steps inside), `tests/keys.rs` for keys, the token filter and the
projection, `tests/thumbnail.rs` for the activity of the net shown, in
process and over the scripted transport, its texture, its record, its
event log and the save, `tests/drawing_history.rs` for the drawing
following the history (the discs, the live tokens hidden and shown again,
a live step underneath, a click, the setting off, and the discs moving
over a step by event, back, under play, through a launch and its
landing, a jump and the motion off; the colours, the counts, the
frame, each kind of entry's journey and the fades, and
the discs crossing a closed box along the live tokens' paths, are tested
in the crate, beside the systems that draw them),
`tests/empty_places.rs` for the survey and reset arcs, by the shop's and
the traffic light's scripts and on a light whose `Go` is guarded on green
alone, so that its reset arc fires on an empty `Waiting`; `tests/groups.rs`
for groups open and closed in every view (boxes, arrows, counts, flashes
and ghosts, a hidden subnet place's firing flashing its group's box in
every view, tokens into and out of a box, the history's discs through one
opened and closed under them, closing and opening per view with tokens in
flight, the clicks, the filter, a subnet place in a closed group, the Rust
runner's state machine and the examples); `tests/subnets.rs` and
`tests/remote_subnets.rs` for subnet places; `tests/reserved.rs` and
`tests/tries.rs` for a firing reserved and one that tries again; and
`tests/remote_attach.rs` for a program's `HostServer`. In the crate,
`src/timed_tests.rs`, `src/tries_tests.rs` and `src/batch_tests.rs` test
timed transitions, tries and batch firing, and `src/legend.rs` the legend,
on a scripted remote net and on a net in process, with the tests that lay
out the bar, the legend, the thumbnail panel, the history player and the
settings window with Bevy UI's own layout and check that none covers
another, the settings window capped and scrolled on a 720 pixel window, the
player open and closed in its corner with the pointer away, its rows, where
it stands beside the filter bar and a legend that reaches down to it, and
where a narrow canvas cuts it, a click on it never reaching the canvas,
what each button does, and the history's keys; and the `?` at the bar's
right end however crowded the bar, the key sheet opened and closed by it,
by `?` and by `Escape` and left alone while a box is typed in, every bound
key on it and every key it names bound, and its layout at 1280 by 720 and
800 by 600 and beside the side panel; and the lines beside the panels
dragged, the views on both sides, the player and the thumbnail stack
following in each frame of the drag, the least widths, a window resized,
the double-click, and a press on a line reaching neither the canvas nor
the side panel's drawing. A pane's entities (the side panel's and the
windows' drawings) are marked `InPane`; the canvas's are the ones without
it.
`tests/remote_process.rs` spawns the real runners and drives them in real
time: the Rust runner from `PETRITYPE_RUNNER_BIN`, or from
`../petritype-rs/target/debug/examples/parcel_runner` once that is built,
and the Python runner from `PETRITYPE_PYTHON_RUNNER`, a whole command line
such as `uv run --directory ../petritype python -m petritype.runner
--module tests.protocol_nets.parcel_distribution`. The slow-function test
derives its module from the same variable, swapping the value after
`--module` for `tests.protocol_nets.slow_function`, and the shop's and the
traffic light's, under both runners, for `tests.protocol_nets.shop` and
`tests.protocol_nets.traffic_light` (its reset arc fired by Step, and its
controls pressed), and the post office's, for
`tests.protocol_nets.post_office` (each post shown encapsulated or exposed,
and a host's `inject` landing at the encapsulated post's port and refused at
its `Ledger`), and the kitchen's arcs, read and drawn as they declare, and
its placement function, for `tests.protocol_nets.kitchen`, and the reaches of `trays`, the unit's
ports dotted and an order taken through to `Reports`, for
`tests.protocol_nets.trays`. The filtered arcs of `couriers` and the read
arcs of `roll-call`, a roll called among them, run under the Rust runner
alone. A test whose runner is
not there says what to set and passes, as do the token filter's and the
projection's, on `wildlife`, under an example binary built before the keys
or before `wildlife` had twenty species, and the survey's, on `shop`, under
a runner whose shop is not yet the priced one.
`tests/remote_http.rs`, with `--features http`, runs the HTTP transport
against a fake control plane on a local socket (inner views, the projection
through the relay and a press among it), and against a real server when
`PETRITYPE_SERVER_URL`, `PETRITYPE_NET_ID` and `PETRITYPE_TOKEN` are set: a
step and a reset, and a press of the net's first button when it declares
one.

The same gate runs on GitHub Actions on every push to `main` and every pull
request. A weekly advisory audit and Dependabot cover the dependencies.

## Housekeeping

`just housekeeping` looks at the checkout and prints one line per check: the free space on
the disk, the size of `target`, how much of `target` was built by an earlier Rust and so can
never be used again, Time Machine's local snapshots, newer versions of the dependencies
(`cargo update --dry-run`), whether rustup knows of a newer Rust, and the advisory audit
when `cargo audit` is installed. It deletes nothing and changes nothing. It exits with 1 when
something needs attention and with 0 otherwise. `just housekeeping --offline` skips the
checks that need the network.

This crate's build folder grows fast, since every test binary and example links all of Bevy
with its debug information, and cargo never deletes old build output. The limits are in the
recipe: attention below 50 GB free, above 60 GB in `target`, and above 5 GB built by an
earlier Rust.

`just housekeeping-clean` lists the build output in `target` that the active Rust can never
use, with its size, and deletes nothing. `just housekeeping-clean --yes` deletes it. Adding
`--older-than-days N` also takes the per-variant folders,
`target/<profile>/build/<crate>/<hash>/`, whose newest file is older than N days; cargo
builds them again when it needs them. The clean stops while cargo or rustc is running with
the build folder. Time Machine snapshots are yours to delete: the report prints the command
when it counts some.

Both recipes run `scripts/housekeeping.py`, which needs Python 3.9 or newer and nothing
else. It is the same file as in petritype-rs.

## Not here yet

- Marks petritype-dot draws, which this viewer reads and does not draw: a
  place's capacity and minimum (`capacity 5`, `keeps 2`); an output arc's
  number and the arc it passes on (`3`, `passes on parcels`); for a reach,
  the number a transition function puts, what it passes on and a removal
  with a most, drawn as one token; and an input arc's `cancels reserved`,
  which the inspector says.
- A mark on a transition's box for how its function runs, on a thread,
  inline or async: the inspector says it in words.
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
- A control's button mirrored at the node it acts on, a badge on the canvas
  that unfolds its rows there: the legend stays where the controls live.
- Running until an instant (`start {until}`).
- Routes for the clock over petritype-server, `advance` and
  `set_clock_rate`, and so the clock's controls in a page.

## Licence

MIT. See `LICENSE-MIT`.
