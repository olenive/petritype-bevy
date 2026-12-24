//! A [Bevy](https://bevy.org) visualiser for [`petritype`] nets.
//!
//! A [`Net`](petritype::Net) goes in as a resource and comes out as entities:
//! one per place, transition, arc and token, laid out in ranks the way
//! Graphviz `dot` would. Systems launch firings when a [`RunMode`] asks for
//! them, their transition functions running off the main thread (an async
//! function as a task of the executor the program gave its net, else of
//! Bevy's task pool), land what has returned, drain the event log and
//! apply the changes to those entities, and animate tokens travelling
//! along the drawn arcs from place to transition to place. The event log
//! is what makes this cheap: a frame costs O(changes), never O(state).
//!
//! ```no_run
//! use bevy::prelude::*;
//! use petritype::{Lent, NetBuilder, TakeArc};
//! use petritype_bevy::{NetRes, PetritypePlugin};
//!
//! let mut b = NetBuilder::new();
//! let inbox = b.place::<u32>("Inbox");
//! let out = b.place::<u32>("Out");
//! b.seed(inbox, [1, 2, 3]);
//! b.transition(
//!     "Double",
//!     (TakeArc::new(inbox).named("n"),),
//!     (out.named("doubled"),),
//!     |n: Lent<u32>| (*n * 2,),
//! );
//! let net = b.build().expect("the net builds");
//!
//! App::new()
//!     .add_plugins((DefaultPlugins, PetritypePlugin))
//!     .insert_resource(NetRes(net))
//!     .run();
//! ```
//!
//! # Where things are
//!
//! - [`PetritypePlugin`] is the one to add. It is [`MirrorPlugin`],
//!   [`ThumbnailPlugin`] and [`RenderPlugin`].
//! - [`MirrorPlugin`] is the half that needs no window: [`NetRes`], the
//!   [`Layout`] (held in [`LayoutRes`]), the run modes ([`RunMode`],
//!   [`Pace`], [`Executor`], [`Stepper`]), and the systems that keep
//!   [`ViewIndex`], [`PlaceView`], [`TransitionView`], [`TokenView`] and
//!   [`ArcView`] equal to the net.
//!   It runs under `MinimalPlugins`, which is how it is tested. A token
//!   moves along the arrow drawn for its arc, a [`Tween`] through the
//!   arrow's own points, and every move takes the time [`Pace`] gives it
//!   whatever its length.
//! - [`Layout`] positions the nodes in ranks. It lays out each group the
//!   net declares (a named set of places and transitions of one net, set in
//!   its definition, that only drawings read) on its own, in a frame with a
//!   dotted outline and the group's name as its title ([`GroupView`]), and
//!   the nodes in no group together with no frame, in every view of every
//!   net. A group may be closed instead: one box with a dotted outline, its
//!   name and the count of the tokens in its places
//!   ([`NetView::group_count`]), ranked among the nodes in no group, whose
//!   arrows ([`MergedArrow`]) stand for its members' arcs, the members
//!   having no entity of their own. A token going in travels its arrow and
//!   vanishes at the box, one coming out starts there, and the box flashes
//!   when one of its transitions fires, or a transition inside a subnet
//!   place it hides ([`GroupFlash`]). Each view, the
//!   canvas, the side panel and every inner window, keeps its own
//!   [`ClosedGroups`], with every group closed at the start unless
//!   [`GroupsAtStart::Open`] asks for all open; a click on a closed box or
//!   an open frame's title selects the group ([`Selection::Group`]), and a
//!   change lays that view out again in place. With [`Ghosting`] it draws
//!   hub places as small ghosts beside each transition that uses them, or
//!   beside a closed box ([`GhostView`]). The [`ViewFilter`] resource
//!   narrows the view to one group, laid out on its own, or to a set of
//!   them, each in its frame and open. The layout is the `petritype-layout`
//!   crate, re-exported here, and gives positions as its own [`Point`] and
//!   frames as [`Bounds`]; [`ToBevy`] turns them into Bevy's `Vec2` and
//!   `Rect`.
//! - Every system reads the net through a [`NetReader`], which hands out a
//!   [`NetView`]: places, transitions and arcs as [`PlaceSummary`],
//!   [`TransitionSummary`] and [`ArcSummary`], counts, tokens, labels, which transitions are
//!   enabled, and an [`Epoch`] saying which net the ids belong to. The
//!   mirror drains the event log through [`NetEvents`], the one write it
//!   makes. [`NetRes`] is
//!   the in-process source and [`RemoteNet`] the other; the systems do not
//!   notice which one is present. Anything only a net in process can answer
//!   goes through [`NetView::local`], and anything only a remote one can
//!   through [`NetView::remote`].
//! - [`RemoteNet`] is a net in another process, reached through the shared
//!   protocol, version 4, and is inserted instead of [`NetRes`]. A runtime
//!   that reports another version is refused over every transport, and the
//!   status line says which version it speaks and which this viewer needs.
//!   [`RemoteNet::connect`] takes a [`Transport`] and the net to load; the
//!   first frames send `describe`, `load` and `get_state`, the view is built
//!   from the state when it arrives, and the process's notifications keep
//!   it, while [`Phase`] says how far the connection has got. The controls
//!   drive it as they drive a net in process: Fire and Repeat Fire send
//!   `fire`, Step sends `step`, and the [`Stepper`] follows the firings
//!   each answer names, Activate
//!   sends `start` and `stop`, and Reset sends `reset`. A selected token's
//!   full value is fetched with `get_token` and read as a [`TokenValue`].
//!   [`RemoteNet::spawn`] starts the process itself over a
//!   [`ChildTransport`], its stdin and stdout, and keeps its stderr in
//!   [`RemoteNet::log`]; the `remote` example spawns either runner from the
//!   command line. [`RemoteNet::attach`] reaches a net inside a program
//!   that is already running and hosts it with `petritype-runner`'s
//!   `HostServer`, over a [`TcpTransport`]: there is no `describe` or
//!   `load`, the program fires its own net and answers reads only, so the
//!   app makes the view [`ViewMode::ReadOnly`], as the `remote` example
//!   does. [`ScriptedTransport`] plays the
//!   process in a test. With
//!   the `http` feature, `RemoteNet::connect_http` reaches a net already
//!   loaded on a petritype-server worker over `HttpTransport`: requests
//!   become the server's HTTP routes, notifications arrive as server-sent
//!   events, and there is no `describe` or `load`. Inner views and the
//!   projection work over it as over a pipe: the server relays inner nets'
//!   addresses, and keeps the connection's filter under a client id the
//!   transport mints. With the `browser` feature on `wasm32`,
//!   `RemoteNet::connect_browser` reaches the same net from a page in a
//!   browser over `BrowserTransport`, signed in by the page's session
//!   cookie.
//! - A token that holds nets of its own is drawn with a thin ring round
//!   it, in every view, and while it is hovered or selected with a badge
//!   counting the tokens inside, which selects it when clicked; its
//!   tooltip and the inspector give the count too
//!   ([`NetView::inner_count`], [`NetView::inner_nets`], [`InnerNet`],
//!   [`TokenView::inner_count`]), from either source.
//!   A remote connection follows any number of inner nets beside the
//!   outer one, each in an inner view of its own ([`RemoteNet::open_inner`],
//!   [`RemoteNet::open_inner_net`] for a token's other nets or a token of
//!   an inner net, [`InnerViewId`], [`InnerStatus`]), named by its nested
//!   id so that it stays attached as the token moves; the views form a
//!   tree, at any depth. [`RemoteNet::descend`] shows one on the canvas in
//!   place of the net shown, one level down, and [`RemoteNet::ascend`] goes
//!   one level back; [`Address`] says where it is, its path a list of
//!   [`PathStep`]s from the loaded net down, never text. A net in process
//!   has the same views, read straight off the nets its tokens hold and
//!   kept from its log, and its run modes step it by the core's deep step,
//!   so the nets inside fire by each place's stepping rule. The
//!   [`SidePanel`] shows one beside the canvas and
//!   [`InnerWindows`] each in a window of its own, both drawn as a [`Pane`]
//!   whose entities are marked [`InPane`], each panned and zoomed by its
//!   own camera; [`RemoteNet::peek`] reads an inner net's counts for the
//!   inspector. An outer firing that touches an inner net shown anywhere is
//!   named on the status line ([`OuterNotes`]) and flashes the places it
//!   touched ([`OuterFlash`]).
//! - A subnet place, a place that holds a net of its own reached through
//!   its port places, is drawn closed: a rounded box from the layout's
//!   [`SubnetBox`], titled with its name and the count inside
//!   ([`NetView::subnet`]), with a circle for each port ([`PortCircle`])
//!   and its count, where the arrows end, and no token disc in it, since a
//!   port's tokens are the subnet's ([`Entering`] is one on its way in).
//!   Each place's [`PlaceSummary`] says its [`PlaceKind`]. The box flashes
//!   when a transition fires inside it ([`SubnetFlash`]). It opens as a
//!   token's net does, by the place alone ([`RemoteNet::descend_subnet`],
//!   [`RemoteNet::open_subnet`], [`OpenSubnetWindow`]), at any depth; a
//!   change of a port told by either net shows in both views. The same for
//!   a net in process and a remote one, whose notifications give the new
//!   marking stamp of each net a change of a port moves, so that neither view
//!   reads its state again.
//! - A place's outline follows the libraries' Graphviz drawings
//!   ([`PlaceLine`]): a port, a place its own net marks, is dotted in every
//!   view of that net, the loaded net, a token's net and a subnet alike, and
//!   the other places of a net declared exposed are dashed, in process and over
//!   a connection. An input arc on a place of nets may name the
//!   places its transition function changes in its tokens' nets
//!   ([`ArcSummary::Input`]'s `reaches`). The arc is drawn as any arc; the
//!   place that holds the nets has a cell for each place so named, drawn as
//!   a port in a box is, its name beside it ([`ReachCellView`], where
//!   [`Layout::reach_cell`] puts it; a port's cells in its box have none),
//!   and each entry an arrow from the transition into its cell for what the
//!   function puts and one out of it for what the function removes
//!   ([`ReachArrow`]). The inspector names the places, each with what the
//!   function removes there where its entry states it.
//! - A place's limits are read from either source, though not drawn: its
//!   capacity, minimum and holding ([`PlaceSummary`]), an output arc's
//!   number and the arc it passes on ([`ArcSummary::Output`]), whether an
//!   input arc cancels what is reserved in its tokens' nets, which the
//!   inspector says ([`ArcSummary::Input`]'s `cancels_reserved`), what a reach
//!   entry puts and removes ([`ReachSummary`]; only a removal's number is
//!   drawn, where an input arc has a tail for it), why a limit holds a
//!   transition back ([`TransitionSummary`]'s `held_back`), and the room a firing reserved
//!   and what it left behind ([`NetView::firing_limits`]).
//! - A token with a fill, a remote one's `#rrggbb` or the style its place
//!   is declared with in process, is drawn in it ([`NetView::fill`],
//!   [`TokenFill`]), ringed in the theme's token colour; a place whose
//!   style asks for it ([`NetView::place_style`]) is filled with the fill
//!   of the one token it holds.
//! - The controls a net declares ([`NetView::controls`], [`ControlInfo`])
//!   are drawn in the legend, a panel at the canvas's top-left ([`Legend`]),
//!   one row each with its digit key and a widget by kind. A press names the
//!   control and carries the value ([`NetEvents::press`]): the net runs it,
//!   in process or over the wire, and an answer of `nothing` or an error
//!   ([`PressAnswer`]) is said on a line of its own under the status line,
//!   until the next press ([`ViewerLog::refusal`]). The viewer never
//!   executes a control.
//! - [`ViewerLog`] keeps what the viewer has to tell beside what the nets
//!   do, headless too: the session's refusals with every reason, the
//!   connection's changes and the viewer's own warnings ([`LogLine`]), as
//!   [`LogSettings`] has it, the oldest dropped first past its size. The
//!   log window shows it ([`LogWindow`]), and [`SaveLog`] writes it.
//! - Tokens may carry keys ([`NetView::keys`], [`PlaceSummary`]'s `keys`,
//!   each a [`KeySummary`] with its kind and whether a token may lack it),
//!   and the [`TokenFilter`] draws only the tokens of the shown places whose
//!   keys it accepts, composing with the [`ViewFilter`]. An arc's filter is
//!   a [`FilterSummary`] and a transition's guard a [`GuardSummary`], which
//!   the inspector writes as a reader would, and the drawing writes the
//!   guard under its transition's name.
//!   A hidden token keeps its entity, marked [`FilteredOut`], and
//!   [`HiddenTokens`] counts them, so that counts read `matching / count`
//!   and a banner says how many are hidden. The [`FilterBar`] lists the keys
//!   and their values ([`NetView::distinct`]) as toggles and tabs. Over a
//!   remote net, [`RemoteNet::fetch_distinct`] and [`RemoteNet::query`] ask
//!   the process, and with [`TokenFilter::projected`] the connection is
//!   projected through the filter ([`RemoteNet::project`]): the process no
//!   longer tells of the hidden tokens, and the counts stay true.
//! - A transition's binding function is a [`BindingSummary`], a row of its
//!   box and of the inspector; each arc it decides ([`InputArc`]'s `chosen`)
//!   has a double outline round the number or square at its place, one of a
//!   single token having neither.
//! - [`ThumbnailPlugin`] keeps the activity of the nets shown, headless
//!   too: [`Activities`] holds a [`NetActivity`] for the net the canvas
//!   shows and one for each inner view open beside it, each the
//!   `petritype-activity` model of that net with a whole-net layout and
//!   grid of its own, fed the events the mirror drains and the counts it
//!   holds, ticked every frame, and started afresh whenever the net's
//!   [`Epoch`] moves. A net the canvas leaves keeps its model and record
//!   ([`Activities::kept`]), fed while its events still come, and the
//!   canvas takes it up again on the way back, so that the history goes on
//!   from where it was; a reset, a reload or a new connection drops them.
//!   The event logs are [`Histories`]': every net of the session, the
//!   loaded net or the net in process and every inner net at any depth,
//!   shown or not, has one from its first event ([`NetHistory`]), each
//!   entry on one sequence across nets with the labels and colours of the
//!   tokens it put down or changed, all within one
//!   [`budget`](RecordSettings::budget).
//!   With an `Assets<Image>` it paints the canvas's
//!   thumbnail, a pixel per cell, into [`ThumbnailImage`]. The render half
//!   shows that texture in the thumbnail panel at the canvas's bottom-right
//!   corner ([`ThumbnailPanel`]), first in a row with a picture beside it
//!   for each pane, painted by the same painter from the pane's live model,
//!   every picture at one cell size, labelled with its net's name, and
//!   named in the tooltip with its pane, `pane 1`, or
//!   `pane 1, side panel and window` for the picture the side panel and an
//!   inner window share;
//!   [`ThumbnailPanel::thumbnails_for_panes`], on by default, turns the
//!   panes' pictures off. A click on a cell of a picture pans the view the
//!   picture stands for, the canvas's camera or the pane's own, to its
//!   node, and that view stops framing its net by itself until its next
//!   Fit. The activity settings window stands above the
//!   panel ([`ActivityWindow`]), a control per field of the settings, capped
//!   to the room under the bar and scrolled by the wheel. The history
//!   player, at the canvas's bottom-left corner and shown whatever the
//!   pointer does, is closed while the history is off, a `History` button
//!   that turns it on at the newest, as `H` does, and a cog that shows and
//!   hides the window, as `G` does; open while it is on, it moves the
//!   history along a slider, steps it, plays it, jumps it to the oldest
//!   kept and back to the live thumbnail, which closes it, flips its mode,
//!   and has the cog too; while nothing is recorded yet in the mode shown it
//!   says so, `no bin recorded yet`, names no position
//!   ([`History::position`] is `None`) and its moves do nothing. Under
//!   Activate, with the settings' `decay_in_drawing` on, the drawing's
//!   places and transitions take their colours from the same levels. Each
//!   model is recorded while [`RecordSettings::on`], by default a ring of
//!   ten minutes at 100 ms a bin, and each net's event log keeps its last
//!   100 000 entries; [`SaveRecord`] writes the canvas's record and log
//!   as JSON ([`LastSave`] says where), and [`History`] replays either in
//!   the canvas's picture, outlined while it does, as the player moves it,
//!   the panes' pictures following the same moment, while the
//!   recording goes on: by event, an entry per [`RecordSettings::dwell`],
//!   as it turns on, or in [`HistoryMode::Bins`] by bin. While
//!   [`RecordSettings::drawing`] is on, as
//!   it is by default, the canvas's drawing follows the history too: the
//!   live tokens hide, their entities kept, and each place holds a
//!   [`HistoryDisc`] per token the history's fold counts there, standing
//!   for the token the history names in its slot ([`HistoryToken`]), in
//!   the colour it had, ringed if it held nets, its label in the tooltip,
//!   picked by a click and opening by a double-click the net it held as it
//!   stood at the moment shown, drawn from what the history kept of it
//!   whether that net lives where it was, lives elsewhere or is gone, its
//!   count text reads that count, and the
//!   places and transitions take their colours from the fold's levels, but
//!   by event the places the entry shown took from and put into, which
//!   take the input and the output colour as a live firing gives them. While
//!   [`RecordSettings::motion`] is on, a step by event moves the discs of
//!   the entry stepped over along the arrows, each with a [`Motion`] over
//!   [`STEP_MOTION`] or a dwell under play, a launch leaving
//!   [`InFlightDisc`]s on its transition. Across a closed group's arrow a
//!   disc goes as a live token does, vanishing at the box or starting from
//!   it, and none rests on a transition the box hides; a box is lit as the
//!   fold's levels light the transitions it hides. A frame in the
//!   theme's active colour runs along the canvas's edge, under the bar,
//!   right of the filter bar while it is open and left of the inspector and
//!   the side panel while they are open, with the history's position
//!   captioned under the bar, the inspector shows a selected place or
//!   token as the history has it, and the side panel and the inner windows
//!   show their nets at the same moment, each from its own history, with
//!   no veil. Going into an inner net or back out keeps the moment
//!   ([`History::moment`]): the net shown then is shown at it, by event
//!   before its first entry where that came later
//!   ([`History::at_base`]), and by time by its log where its bins do not
//!   reach back ([`History::by_log`]). A net opened from the history has no
//!   live net behind it: what needs one (a token's full value, a window on
//!   a net inside it) says why, the run controls work on the net in process
//!   or the loaded net as ever, and turning the history off shows it live
//!   where it is now, or takes the canvas up to the nearest net that lives.
//! - [`RenderPlugin`] is the half that draws: meshes, sprites, text, gizmo
//!   arcs, the control bar, the hover tooltip, the inspector panel, the
//!   mouse and the keyboard. It includes [`ThemePlugin`] and
//!   [`CameraPlugin`]. The bar's Speed button drops down the speed control
//!   ([`SpeedPanel`]), which sets [`Pace`] with `slower` and `faster`
//!   buttons, a logarithmic slider and a box to type the time in; a
//!   button's tooltip names its key once the pointer has rested on it for
//!   400 ms. The `?` at the bar's right end, which a crowded bar never
//!   pushes off, opens the key sheet ([`KeySheet`]) under the bar at the
//!   right, above every other panel: every key with a few words on what it
//!   does, under headings, and what the pointer does.
//! - [`CameraPlugin`] frames the net, and pans and zooms it: the wheel and
//!   the trackpad pinch zoom about the pointer (clamped to [`ZOOM_RANGE`]
//!   times the fitting scale either way), a left or middle drag pans, and a
//!   press and release that moved less than [`CLICK_SLOP`] is a click,
//!   sent as a [`CanvasClick`]. [`ViewCamera::auto_fit`] keeps the net
//!   framed until the first pan or zoom; `F`, the Fit button and Reset turn
//!   it back on. [`FitMargin`] reserves screen room, on top of the control
//!   bar and the inspector, for an app's own overlay. Neither the wheel nor a drag starts over the UI.
//! - The inspector is a read-only panel on the right, [`INSPECTOR_WIDTH`]
//!   wide at first: the net's overview, or the place, transition, token or
//!   group in the [`Selection`], a group with its places, transitions and
//!   the tokens inside. [`Inspector`] says whether it is open;
//!   [`FiringStats`] counts each transition's firings and keeps its last
//!   failure. All three are headless state kept by [`MirrorPlugin`], so
//!   they are tested without a window. With the `serde` feature, a token of
//!   a serializable place is also shown as JSON.
//! - The side panel, [`SIDE_PANEL_WIDTH`] wide at first, stands left of the
//!   inspector, and the canvas left of both. A line at each panel's left
//!   edge sets its width ([`PanelWidths`]): a press on it and a drag moves
//!   it, the views on both sides following, and a double-click puts it back
//!   where it stands by default. The line at the inspector moves the edge
//!   it shares with the side panel while that is unfolded, the panel's
//!   other arc staying. The widths hold for the session, through a fold
//!   and an unfold. The canvas keeps [`LEAST_CANVAS_WIDTH`] and each panel
//!   its own least width ([`LEAST_SIDE_PANEL_WIDTH`],
//!   [`LEAST_INSPECTOR_WIDTH`]); a window resized keeps the panels' widths
//!   where there is room and gives the canvas the rest. A press on a line
//!   reaches neither the canvas nor a pane, and everything placed from the
//!   canvas's edges follows it: the canvas's fit, the history player, the
//!   thumbnail stack and the settings window above it, the key sheet and
//!   the history's frame.
//! - [`NetFactory`] rebuilds the net for Reset ([`ResetNet`]); a
//!   [`Generation`] counts the resets and the firings in flight thrown away
//!   with the old net. A remote net needs no factory: Reset asks its
//!   process.
//! - [`MirrorSystems`] names the mirror's four stages, for ordering your own
//!   systems against them.
//! - [`PetritypeEvent`] re-emits each drained [`petritype::Event`] as a Bevy
//!   message.
//!
//! # Keys
//!
//! `Space` toggles Repeat Fire, `Right` fires one transition and `S` takes
//! one maximal step while idle, `T`
//! switches the theme, `R` resets, `F` frames the net, `I` shows or hides
//! the inspector, `K` the filter bar, and `Escape` clears the selection
//! (or closes the key sheet, below, while that is open).
//! `-` makes a move 100 ms longer (slower) and `+` (or `=`) 100 ms shorter
//! (faster), as the speed control's buttons do, open or not. While the
//! speed control's box is typed in, the keys are the box's: digits,
//! `Backspace`, `Enter` to set the time and `Escape` to drop what was typed.
//! `M` hides and shows the thumbnail panel, and `G` the activity settings
//! window, as the cog in the history player does. `H` turns the
//! thumbnail's history on and off, as the player's `History` button turns
//! it on, by event, and the drawing's with it while
//! [`RecordSettings::drawing`] is on, `E` flips it between the event log's
//! entries and the record's bins, on or off, and `,` and `.` step it a net
//! event (an entry of the canvas's net's log) or a bin back and on,
//! turning it on at the newest first: the keys of the player's mode button
//! and steps.
//! `L` folds and unfolds the legend, and `1` to `9` press its rows; while
//! a row's box is typed in, the keys are the box's, as the speed
//! control's.
//! `Enter` (or a double-click on the token) shows the selected token's
//! first inner net one level down, and the selected subnet place's subnet
//! (or a double-click on its box), `Backspace` goes one level back up, and
//! `P` unfolds or folds the side panel, read-only or not, for a remote net
//! and for a net in process alike. The side panel goes down from the net
//! it was opened on, its root, by a double-click on a token that holds nets
//! or a subnet place's box in it, or `Enter` over it for its selection, and
//! back up by the Up in its status line or `Backspace` over it, never above
//! its root; a new selection on the canvas takes it to that net, at a new
//! root ([`SidePanel::root`], [`SidePanel::request_down`],
//! [`SidePanel::request_up`]). Over the side panel or in an inner
//! window, the wheel and a drag zoom and pan that pane, and `F` fits it.
//! `O` (or a double-click on it) opens the selected group if it is closed
//! and closes it if it is open, `[` closes every group of the view and `]`
//! opens every one: of the view the keys are for, as `F` fits it, the
//! canvas, the side panel under the pointer or the inner window that has
//! the focus, which has no selected group for `O`.
//! `?`, read as the character typed on any keyboard layout, opens and
//! closes the key sheet, which lists all of these, and `Escape` closes it
//! before it clears the selection.
//!
//! # Read-only
//!
//! Insert [`ViewMode::ReadOnly`] to make the view a pure viewer, for a net
//! somebody else drives. The Fire, Step, Repeat Fire, Activate and Reset
//! buttons are not spawned and `Right`, `S`, `Space` and `R` do nothing; Speed, Theme,
//! Fit, Inspector, Filter, the thumbnail panel, the history player and the
//! settings window, their keys (`-`, `+`, `T`, `F`, `I`, `K`, `M`, `G`,
//! `H`, `E`, `,`, `.`), the groups' (`O`, `[`, `]`), the key sheet and
//! its `?`, `Escape` and the status line stay. [`RunMode`] never changes,
//! [`Stepper::request_fire`], [`Stepper::request_step`] and [`ResetNet`]
//! are ignored, and a [`RemoteNet`] is never sent `fire`, `step`, `start`,
//! `stop` or `reset`. The legend stays, and folds with `L`, but
//! every row is dim and nothing is pressed. The connection itself refuses
//! to send anything that changes the net, whoever asks
//! ([`RemoteNet::is_read_only`]), while reads go out. See [`ViewMode`] for
//! changing it at run time.
//!
//! # Drawing only on change
//!
//! Add [`DrawOnChangePlugin`] and a frame is drawn only when something
//! changed or still moves: an input on the window, a line from the
//! connection, which the transport wakes the event loop for
//! ([`Transport::set_wake`], [`Wake`]), or one of the viewer's animations
//! and waits ([`DrawOnChange`] says which). An idle net is drawn once a
//! second. Off unless added; the browser bundle adds it, and
//! [`page`] holds what a page's program needs besides.
//!
//! # Not here yet
//!
//! A control's button mirrored at the node it acts on: the legend is where
//! the controls live. The view writes to the net only through `fire`,
//! `step` and `catch_up_deep`, when a [`RunMode`], [`Stepper::request_fire`] or
//! [`Stepper::request_step`] asks it to and every frame, through `press`, when a control of the
//! legend is pressed, and by asking it to keep its record of events; the
//! inspector never writes to it.

#![warn(missing_docs, missing_debug_implementations, unreachable_pub)]
#![forbid(unsafe_code)]

mod abandoned;
#[cfg(test)]
mod activate_tests;
mod activity_window;
mod arcs;
#[cfg(test)]
mod batch_tests;
#[cfg(test)]
mod binding_tests;
mod camera;
mod clock;
mod clock_rate;
mod controls;
mod convert;
mod dividers;
#[cfg(test)]
mod failing_key_tests;
mod filter;
mod filter_bar;
mod groups;
mod histories;
mod history_view;
mod inner_nets;
mod inner_views;
mod inspector;
mod key_sheet;
mod legend;
mod local_views;
mod log_window;
mod marked;
mod mirror;
pub mod page;
mod pane;
mod pane_history;
mod pane_render;
mod player;
mod reader;
mod redraw;
mod remote;
mod render;
mod reset;
mod route;
mod run;
mod said;
mod selection;
mod speed;
mod theme;
mod thumbnail;
mod thumbnail_panel;
#[cfg(test)]
mod timed_tests;
#[cfg(test)]
mod tries_tests;
mod view;
mod viewer_log;
mod waiting;

#[cfg(test)]
mod gate;
#[cfg(test)]
mod prop;

/// The conformance net `levels` as petritype-rs defines it (protocol §11),
/// for the unit tests: a test build has petritype's `serde`, which it
/// needs, through the dev-dependency on petritype-runner. It belongs to
/// petritype-rs, so `cargo fmt` here leaves it alone.
#[cfg(test)]
#[path = "../../petritype-rs/petritype/examples/levels/net.rs"]
#[allow(dead_code, unreachable_pub)]
#[rustfmt::skip]
mod levels_net;

use bevy::prelude::*;

pub use activity_window::ActivityWindow;
pub use camera::{
    CLICK_SLOP, CameraPlugin, FitMargin, INSPECTOR_WIDTH, UiPointer, ViewCamera, ZOOM_RANGE,
    fit_room, fit_view, screen_to_world, zoom_about,
};
pub use controls::BAR_HEIGHT;
pub use convert::ToBevy;
pub use dividers::{
    LEAST_CANVAS_WIDTH, LEAST_INSPECTOR_WIDTH, LEAST_SIDE_PANEL_WIDTH, PanelWidths,
};
pub use filter::{FilterBar, HiddenTokens, TokenFilter};
pub use filter_bar::FILTER_BAR_WIDTH;
pub use groups::{ClosedGroups, GroupsAtStart};
pub use histories::{Histories, NetHistory, NetName};
pub use history_view::{HistoryDisc, HistoryToken, InFlightDisc, Motion, STEP_MOTION};
pub use inner_views::{
    Hovered, InnerWindow, InnerWindows, OpenInnerWindow, OpenSubnetWindow, PaneClick, SidePanel,
};
pub use key_sheet::KeySheet;
pub use legend::Legend;
pub use mirror::{LayoutRes, MirrorPlugin, MirrorSystems, NetRes, PetritypeEvent};
pub use pane::{
    OUTER_FLASH_DURATION, OUTER_NOTE_DURATION, OuterFlash, OuterNotes, PANE_SPACING, Pane,
};
pub use pane_render::{
    PANE_ARC_LAYER, PANE_LAYER, PaneArcGizmos, PaneCamera, PaneGizmos, SIDE_PANEL_WIDTH,
};
pub use petritype_layout::{
    ArrowEnd, Bounds, Direction, GhostSide, Ghosting, GroupBox, Layout, LayoutNode, LayoutPlace,
    LayoutTransition, MergedArrow, PlaceKind, Placement, Point, PortCircle, SubnetBox,
    TOKENS_DRAWN,
};
pub use reader::{
    AbandonedFiring, ArcSummary, BindingSummary, ControlInfo, Epoch, FilterSummary, FiringLimits,
    GuardSummary, HeldBackSummary, HoldingSummary, InnerNet, KeySummary, LeftBehindSummary,
    LimitPlace, LimitSummary, NetEvents, NetReader, NetView, PlaceSummary, PressAnswer,
    PressStatus, PrioritySummary, ReachSummary, RoomReservedSummary, ThreadLimit, TieBreakSummary,
    TransitionSummary,
};
pub use redraw::{DrawOnChange, DrawOnChangePlugin, EASED_FRAME, Redraw, SLOW_FRAME};
#[cfg(all(feature = "browser", target_arch = "wasm32"))]
pub use remote::BrowserTransport;
#[cfg(feature = "http")]
pub use remote::HttpTransport;
pub use remote::{
    Address, Heartbeat, InnerStatus, InnerViewId, LongestFiring, OuterTouch, PathStep, Peek, Phase,
    QueryAnswer, QueryMatch, RemoteNet, ScriptedHandle, ScriptedTransport, TokenValue, Transport,
    TransportError, Wake,
};
// A process to spawn and a socket to open: neither exists in a browser.
pub use clock_rate::ClockRatePanel;
pub use log_window::LogWindow;
#[cfg(not(target_arch = "wasm32"))]
pub use remote::{ChildTransport, TcpTransport};
pub use render::{ARC_LAYER, ArcCamera, ArcGizmos, HeldCount, HoldersLit, RenderPlugin};
pub use reset::{NetFactory, ResetNet};
pub use run::{Executor, FiringPhase, Generation, Pace, RunMode, Stepper, ViewMode};
pub use selection::{
    CanvasClick, DOUBLE_CLICK, FiringStats, Inspector, Landing, Selection, TransitionStats,
};
pub use speed::SpeedPanel;
pub use theme::{NODE_ALPHA, Paint, Palette, Theme, ThemePlugin};
pub use thumbnail::{
    Activities, History, HistoryMode, LastSave, NetActivity, RecordSettings, SaveRecord,
    ThumbnailImage, ThumbnailPlugin, ThumbnailSystems,
};
pub use thumbnail_panel::{CellSize, ThumbnailPanel};
pub use view::{
    ArcView, ArcViewKind, Departing, Entering, FLASH_DURATION, Fan, FilteredOut, Flash,
    GhostBeside, GhostView, GroupFlash, GroupView, HeldMark, InPane, InputArc, InputDoes,
    PlaceFlash, PlaceLine, PlaceState, PlaceView, ReachArrow, ReachCellView, SubnetFlash,
    TokenFill, TokenOverflow, TokenView, TransitionState, TransitionView, Tween, ViaGhost,
    ViewFilter, ViewIndex,
};
pub use viewer_log::{
    LOG_BYTES, LogKind, LogLine, LogSettings, MOST_LOG_BYTES, SaveLog, ViewerLog,
};

/// Mirror a net and draw it: [`MirrorPlugin`], [`ThumbnailPlugin`] and
/// [`RenderPlugin`] together.
///
/// Add this after `DefaultPlugins`, and insert a [`NetRes`] or a
/// [`RemoteNet`] before the app runs.
#[derive(Debug, Default, Clone, Copy)]
pub struct PetritypePlugin;

impl Plugin for PetritypePlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((MirrorPlugin, ThumbnailPlugin, RenderPlugin));
    }
}
