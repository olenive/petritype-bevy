//! The functions the engine abandoned that have not returned, which the
//! viewer says until they return (DESIGN §5). A firing past its
//! transition's real-time limit fails, and one cancelled, and a transition
//! function that has not returned then is abandoned, whether its thread
//! called it or not: until it returns, the net and every net inside it
//! launch nothing, and a reset does not lift that.
//!
//! [`Abandoned`] keeps them, read each frame from the outer net and the
//! nets inside it ([`track`]), each with why its firing ended and when it
//! was launched, as the net says, and what the status line says for a
//! moment when one returns. The status line, the bar, the legend, the
//! tooltip, the inspector and the canvas read it.
//!
//! A function that went wrong as it ended, once abandoned, is a fault the
//! net tells with its return ([`LateError`]): [`tell_late`] logs it as a
//! warning and the status line says it for a moment.

use std::time::Duration;

use bevy::prelude::*;
use petritype::{Event, FailureKind, FiringId, Net, TransitionId};

use crate::clock::LaunchTime;

use crate::inner_nets::{InnerNets, Inners};
use crate::pane::OUTER_NOTE_DURATION;
use crate::reader::{Epoch, NetReader, NetView};
use crate::remote::{InnerStatus, InnerViewId, PathStep, path_text};
use crate::viewer_log::ViewerLog;

/// Where the firing of an abandoned function was, seen from the outer net.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Within {
    /// The outer net: the loaded net, or the net in process.
    Outer,
    /// A net inside it, by its path, `Depot/#17/cabin > Door/#3/luggage`.
    Inner(String),
    /// A net inside a net the net in process replaced at a reset, which
    /// the net names by its transition's name alone.
    Replaced,
}

impl Within {
    /// Where the net of `view` is, or the outer net for `None`: the
    /// canvas's net, or an inner view's. `None` for a view closed.
    pub(crate) fn of(inner: Option<Inners>, view: Option<InnerViewId>) -> Option<Self> {
        let Some(view) = view else {
            return Some(Within::Outer);
        };
        let path = match inner? {
            Inners::Remote(remote) => remote
                .inner_address(view)
                .map(|address| path_text(&address.path)),
            Inners::Local { views, net } => views.breadcrumb(net, view),
        };
        path.map(Within::Inner)
    }

    /// Where the canvas's net is.
    pub(crate) fn canvas(inner: Option<Inners>) -> Option<Self> {
        Self::of(inner, inner.and_then(Inners::canvas_view))
    }

    /// What follows a transition's name to say where it is: nothing for
    /// the outer net, ` in Depot/#17/cabin` for a net inside it.
    fn words(&self) -> String {
        match self {
            Within::Outer => String::new(),
            Within::Inner(path) => format!(" in {path}"),
            Within::Replaced => " in a net a reset replaced".to_string(),
        }
    }
}

/// A function the engine abandoned that has not returned, as the viewer
/// says it.
#[derive(Debug, Clone, PartialEq)]
struct Running {
    within: Within,
    firing: FiringId,
    /// Its transition in its own net; none for one in a net replaced.
    transition: Option<TransitionId>,
    name: String,
    /// Its transition's real-time limit, where the net says it.
    limit: Option<Duration>,
    /// Why its firing ended, where the net says it.
    kind: Option<FailureKind>,
    /// When its firing was launched, by the wall clock, where the net
    /// says it: what its time so far counts from.
    launched_at: Option<LaunchTime>,
}

impl Running {
    /// Whether `listed` is this function.
    fn is(&self, listed: &Listed) -> bool {
        self.within == listed.within && self.firing == listed.firing && self.name == listed.name
    }
}

/// An abandoned function one read found.
#[derive(Debug, Clone, PartialEq)]
struct Listed {
    within: Within,
    firing: FiringId,
    transition: Option<TransitionId>,
    name: String,
    limit: Option<Duration>,
    kind: Option<FailureKind>,
    launched_at: Option<LaunchTime>,
}

/// What one frame read of the abandoned functions.
#[derive(Debug, Default)]
struct Read {
    /// Every abandoned function found, the one the net names first, first.
    listed: Vec<Listed>,
    /// For a net in process: the firing and transition's name of the
    /// function its refusal names, when it is in a net it replaced at a
    /// reset, which no list holds. Every function kept from before that is
    /// in a net inside, and not listed, is kept: the net names only that
    /// one.
    replaced: Option<(FiringId, String)>,
    /// Whether the read is of a net in process.
    local: bool,
    /// Whether a run ends for one of the functions, its transition not one a
    /// failure switches off, or not known to be: for a net in process as the
    /// library says ([`Net::function_ending_runs`]), for a remote one as each
    /// transition declares.
    ends_runs: bool,
    /// For a remote net: the inner nets read, by path. A function kept from
    /// one not read is forgotten, its view closed, rather than returned.
    inner_read: Option<Vec<String>>,
}

/// What becomes of a function kept from before that a read does not list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unlisted {
    /// It returned.
    Returned,
    /// It may run still, where the read did not look.
    Kept,
    /// Its net is no longer read.
    Forgotten,
}

impl Read {
    /// What becomes of a function in `within` this read does not list.
    fn unlisted(&self, within: &Within) -> Unlisted {
        match within {
            Within::Outer => Unlisted::Returned,
            _ if self.replaced.is_some() => Unlisted::Kept,
            Within::Inner(path) => match &self.inner_read {
                Some(read) if !read.contains(path) => Unlisted::Forgotten,
                _ => Unlisted::Returned,
            },
            Within::Replaced if self.local => Unlisted::Returned,
            Within::Replaced => Unlisted::Forgotten,
        }
    }
}

/// The functions the engine abandoned that have not returned, and what the
/// status line says for a moment when one returns.
#[derive(Resource, Debug, Default)]
pub(crate) struct Abandoned {
    /// The one the net names first, first.
    running: Vec<Running>,
    /// Whether a run of the net ends for one of them rather than wait for
    /// its return ([`Read::ends_runs`]).
    ends_runs: bool,
    /// What the status line says of the functions that returned last,
    /// while it lasts.
    returned: Option<(String, Timer)>,
    /// What the status line says of the last function that went wrong as
    /// it ended, while it lasts.
    late: Option<(String, Timer)>,
    /// The clock of the net, its tree's, as last read: what the time since
    /// a launch is counted on.
    clock: Option<crate::clock::NetClock>,
}

impl Abandoned {
    /// The net's clock's reading now, which the time since a launch is
    /// counted on (DESIGN §5); the wall clock's before the net is read.
    pub(crate) fn now(&self) -> LaunchTime {
        match self.clock {
            Some(clock) => clock.reading(crate::clock::now()),
            None => crate::clock::launch_now(),
        }
    }

    /// Whether the net refuses every launch while a function it abandoned
    /// has not returned, as far as the viewer knows.
    pub(crate) fn refusing(&self) -> bool {
        !self.running.is_empty()
    }

    /// Whether the net refuses to run on its own while a function it
    /// abandoned has not returned: one whose transition a failure does not
    /// switch off. For the others alone a run waits, and so Activate may be
    /// turned on.
    pub(crate) fn refusing_a_run(&self) -> bool {
        self.refusing() && self.ends_runs
    }

    /// What the status line says while a function the engine abandoned has
    /// not returned, `now` the net's clock's reading: `launches refused: Dry
    /// ran out of time (limit 0.05 s), and its function has not returned,
    /// 12 s`, or `... Dry was cancelled, ...`, the time counted from its
    /// launch; ` in Depot/#17/cabin` after the name for one in a net inside;
    /// ` (and 2 more)` with several. Where the net does not say why or
    /// when, the words are true either way and no time is said.
    pub(crate) fn standing(&self, now: LaunchTime) -> Option<String> {
        let first = self.running.first()?;
        let mut line = format!(
            "launches refused: {}{} {}, and its function has not returned",
            first.name,
            first.within.words(),
            ended_words(first.kind, first.limit)
        );
        if let Some(launched_at) = first.launched_at {
            line.push_str(&format!(
                ", {}",
                seconds(crate::clock::between(launched_at, now))
            ));
        }
        if self.running.len() > 1 {
            line.push_str(&format!(" (and {} more)", self.running.len() - 1));
        }
        Some(line)
    }

    /// What the status line says for [`OUTER_NOTE_DURATION`] after an
    /// abandoned function returned: `Dry's function returned after 0.6 s:
    /// the net launches again`.
    pub(crate) fn returned_note(&self) -> Option<&str> {
        self.returned
            .as_ref()
            .filter(|(_, left)| !left.is_finished())
            .map(|(text, _)| text.as_str())
    }

    /// What the status line says for [`OUTER_NOTE_DURATION`] after an
    /// abandoned function went wrong as it ended, a fault
    /// ([`LateError::text`]); the last one told.
    pub(crate) fn late_note(&self) -> Option<&str> {
        self.late
            .as_ref()
            .filter(|(_, left)| !left.is_finished())
            .map(|(text, _)| text.as_str())
    }

    /// Whether the note of a return, or of a function that went wrong as it
    /// ended, is still shown: one frame is needed when it goes.
    pub(crate) fn note_running(&self) -> bool {
        self.returned_note().is_some() || self.late_note().is_some()
    }

    /// What the tooltip and the inspector say of `transition` of the net
    /// in `within` while its abandoned function has not returned: `ran out
    /// of time (limit 0.05 s); its function has not returned`, or `was
    /// cancelled; ...`.
    pub(crate) fn not_returned(&self, within: &Within, transition: TransitionId) -> Option<String> {
        let running = self
            .running
            .iter()
            .find(|each| each.within == *within && each.transition == Some(transition))?;
        Some(format!(
            "{}; its function has not returned",
            ended_words(running.kind, running.limit)
        ))
    }

    /// The transitions of the net in `within` whose abandoned functions
    /// have not returned.
    pub(crate) fn transitions(&self, within: &Within) -> Vec<TransitionId> {
        self.running
            .iter()
            .filter(|each| each.within == *within)
            .filter_map(|each| each.transition)
            .collect()
    }

    /// Takes in what a frame read at `now`, by the wall clock: a function
    /// kept and listed again stays, under the id its transition has now;
    /// one newly listed is kept, with why and when as the net says; one no
    /// longer listed has returned, unless the read could not see it.
    fn update(&mut self, now: LaunchTime, read: Read) {
        let named = |each: &Running| {
            read.replaced
                .as_ref()
                .is_some_and(|(firing, name)| each.firing == *firing && each.name == *name)
        };
        let mut running = Vec::new();
        let mut returned = Vec::new();
        for each in std::mem::take(&mut self.running) {
            if let Some(listed) = read.listed.iter().find(|listed| each.is(listed)) {
                running.push(Running {
                    transition: listed.transition,
                    limit: listed.limit.or(each.limit),
                    kind: listed.kind.or(each.kind),
                    launched_at: listed.launched_at.or(each.launched_at),
                    ..each
                });
            } else if named(&each) {
                running.push(each);
            } else {
                match read.unlisted(&each.within) {
                    Unlisted::Returned => returned.push(each),
                    Unlisted::Kept => running.push(each),
                    Unlisted::Forgotten => {}
                }
            }
        }
        for listed in &read.listed {
            if running.iter().any(|each| each.is(listed)) {
                continue;
            }
            running.push(Running {
                within: listed.within.clone(),
                firing: listed.firing,
                transition: listed.transition,
                name: listed.name.clone(),
                limit: listed.limit,
                kind: listed.kind,
                launched_at: listed.launched_at,
            });
        }
        if let Some((firing, name)) = &read.replaced
            && !running.iter().any(named)
        {
            running.push(Running {
                within: Within::Replaced,
                firing: *firing,
                transition: None,
                name: name.clone(),
                limit: None,
                kind: None,
                launched_at: None,
            });
        }
        let first = match &read.replaced {
            Some(_) => running.iter().position(named),
            None => read
                .listed
                .first()
                .and_then(|first| running.iter().position(|each| each.is(first))),
        };
        if let Some(at) = first {
            let first = running.remove(at);
            running.insert(0, first);
        }
        self.running = running;
        self.ends_runs = read.ends_runs;
        if let Some(text) = returned_text(&returned, now, self.running.is_empty()) {
            self.returned = Some((text, Timer::new(OUTER_NOTE_DURATION, TimerMode::Once)));
        }
    }
}

/// What the status line says when `returned` returned at `now`, by the
/// wall clock, the first named and the rest counted, and whether the net
/// launches again: `Dry's function returned after 0.6 s: the net launches
/// again`, the time counted from its launch.
fn returned_text(returned: &[Running], now: LaunchTime, free: bool) -> Option<String> {
    let first = returned.first()?;
    let mut text = format!("{}'s function{} returned", first.name, first.within.words());
    if let Some(launched_at) = first.launched_at {
        text.push_str(&format!(
            " after {}",
            seconds(crate::clock::between(launched_at, now))
        ));
    }
    if returned.len() > 1 {
        text.push_str(&format!(" (and {} more)", returned.len() - 1));
    }
    if free {
        text.push_str(": the net launches again");
    }
    Some(text)
}

/// How the firing of an abandoned function ended, as the net says, `ran
/// out of time (limit 0.05 s)`, `had not landed by its net-time deadline`
/// or `was cancelled`; where it does not say, in words true either way, `ran out of
/// time (limit 0.05 s) or was cancelled`. Without the limit where it is not
/// known.
fn ended_words(kind: Option<FailureKind>, limit: Option<Duration>) -> String {
    let out_of_time = match limit {
        Some(limit) => format!("ran out of time (limit {})", limit_text(limit)),
        None => "ran out of time".to_string(),
    };
    match kind {
        Some(FailureKind::TimedOut) => out_of_time,
        Some(FailureKind::DeadlinePassed) => DEADLINE_PASSED.to_string(),
        Some(FailureKind::Cancelled) => "was cancelled".to_string(),
        _ => format!("{out_of_time} or was cancelled"),
    }
}

/// How a firing that had not landed when the net's clock read its
/// net-time deadline ended, as the words of a failure say it.
pub(crate) const DEADLINE_PASSED: &str = "had not landed by its net-time deadline";

/// A time as the status line says it: tenths of a second below ten
/// seconds, `0.6 s`, and whole seconds from there, `12 s`, each cut short
/// rather than rounded.
pub(crate) fn seconds(span: Duration) -> String {
    let tenths = span.as_millis() / 100;
    if tenths < 100 {
        format!("{}.{} s", tenths / 10, tenths % 10)
    } else {
        format!("{} s", span.as_secs())
    }
}

/// A real-time limit in seconds, with no trailing zeros: `0.05 s`, `300 s`.
pub(crate) fn limit_text(limit: Duration) -> String {
    let text = format!("{:.6}", limit.as_secs_f64());
    format!("{} s", text.trim_end_matches('0').trim_end_matches('.'))
}

/// A function the engine abandoned that went wrong as it ended, as the net
/// told it with its return: in process `Event::FunctionReturned`'s `error`,
/// on the wire `function_returned`'s. Its firing had already failed, and
/// nothing the function did lands.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LateError {
    /// Where its firing was, seen from the outer net.
    pub(crate) within: Within,
    /// Its firing, in its own net.
    pub(crate) firing: FiringId,
    /// Its transition's name.
    pub(crate) name: String,
    /// What went wrong, in the words a failure's error has.
    pub(crate) error: String,
}

impl LateError {
    /// What the log and the status line say of it, a fault as a failure
    /// is: `firing 4 of Dry: its abandoned function failed as it ended:
    /// panicked: Cracked bowl broke as it cooled`, with ` in
    /// Depot/#17/cabin` after the name for one in a net inside.
    pub(crate) fn text(&self) -> String {
        format!(
            "firing {} of {}{}: its abandoned function failed as it ended: {}",
            self.firing.get(),
            self.name,
            self.within.words(),
            self.error
        )
    }
}

/// Tells each function the engine abandoned that went wrong as it ended,
/// as the frame's events told it: a net in process's whole drain
/// (`LocalViews::tape`), its inner nets' through the events that carry
/// them, and what a remote connection read this frame
/// ([`RemoteNet::late_errors`](crate::remote::RemoteNet::late_errors)).
/// Each is logged as a warning, and the status line says the last for
/// [`OUTER_NOTE_DURATION`]. A return that went well tells nothing here.
/// After the mirror's last drain of each frame, the first's included.
pub(crate) fn tell_late(
    inner: InnerNets,
    mut abandoned: ResMut<Abandoned>,
    mut log: ResMut<ViewerLog>,
) {
    let Some(inner) = inner.get() else {
        return;
    };
    let late = match inner {
        Inners::Local { views, net } => late_in_process(net, views.tape()),
        Inners::Remote(remote) => remote.late_errors().to_vec(),
    };
    for each in &late {
        warn!("{}", each.text());
        log.warn(each.text());
    }
    if let Some(last) = late.last() {
        abandoned.late = Some((
            last.text(),
            Timer::new(OUTER_NOTE_DURATION, TimerMode::Once),
        ));
    }
}

/// The abandoned functions that went wrong as they ended among `events`,
/// what the net in process `net` logged: its own, and those of the nets
/// inside it, through the `Nested` and `Subnet` events that carry them,
/// named from `net` as it stands.
fn late_in_process(net: &Net, events: &[Event]) -> Vec<LateError> {
    let mut late = Vec::new();
    for event in events {
        late_in(Some(net), Some(&[]), event, &mut late);
    }
    late
}

/// What [`late_in_process`] finds in `event`, of the net `at`, `path` from
/// the outer net: `None` for either once a step can no longer be named, a
/// token's net gone since, when the function is said to be in a net inside.
fn late_in(at: Option<&Net>, path: Option<&[PathStep]>, event: &Event, late: &mut Vec<LateError>) {
    let place_name = |place: petritype::PlaceId| {
        at?.places()
            .find(|(id, _)| *id == place)
            .map(|(_, info)| info.name.to_string())
    };
    match event {
        Event::FunctionReturned {
            firing,
            transition,
            error: Some(error),
            ..
        } => {
            let name = at.and_then(|net| {
                net.transitions()
                    .find(|(id, _)| id == transition)
                    .map(|(_, info)| info.name.to_string())
            });
            let within = match path {
                Some([]) => Within::Outer,
                Some(steps) => Within::Inner(path_text(steps)),
                None => Within::Inner("a net inside".to_string()),
            };
            late.push(LateError {
                within,
                firing: *firing,
                name: name.unwrap_or_else(|| "a transition".to_string()),
                error: error.clone(),
            });
        }
        Event::Nested {
            place,
            token,
            net: name,
            event,
            ..
        } => {
            let inner = at
                .and_then(|net| net.nested(*place, *token))
                .and_then(|nets| nets.into_iter().find(|(each, _)| each == name))
                .map(|(_, inner)| inner);
            let step = place_name(*place)
                .map(|place| PathStep::token(place, token.to_string(), name.clone()));
            descend(inner, path, step, event, late);
        }
        Event::Subnet { place, event, .. } => {
            let inner = at.and_then(|net| net.subnet(*place));
            let step = place_name(*place).map(PathStep::subnet);
            descend(inner, path, step, event, late);
        }
        _ => {}
    }
}

/// [`late_in`] one level down, at `inner` through `step`.
fn descend(
    inner: Option<&Net>,
    path: Option<&[PathStep]>,
    step: Option<PathStep>,
    event: &Event,
    late: &mut Vec<LateError>,
) {
    let deeper = path.zip(step).map(|(steps, step)| {
        let mut steps = steps.to_vec();
        steps.push(step);
        steps
    });
    late_in(inner, deeper.as_deref(), event, late);
}

/// Reads the abandoned functions each frame and keeps them in
/// [`Abandoned`], ticking the note of a return. A net in process is read
/// when it changes, and every frame while a function is kept, so that a
/// return shows at the frame the net notices it; a remote net, every frame
/// while its connection is live, and not while it reloads, when its
/// mirror lists nothing yet.
pub(crate) fn track(
    time: Res<Time>,
    net: NetReader,
    mut abandoned: ResMut<Abandoned>,
    mut seen: Local<Option<(Epoch, u64)>>,
) {
    let notes = &mut *abandoned;
    for (_, left) in [&mut notes.returned, &mut notes.late].into_iter().flatten() {
        left.tick(time.delta());
    }
    let outer = net.outer();
    abandoned.clock = outer.clock();
    let read = match outer.local() {
        Some(local) => {
            let key = Some((outer.epoch(), outer.version()));
            if *seen == key && !abandoned.refusing() {
                return;
            }
            *seen = key;
            read_local(local)
        }
        None => match read_remote(&outer) {
            Some(read) => read,
            None => return,
        },
    };
    let now = abandoned.now();
    abandoned.update(now, read);
}

/// Reads a net in process: nothing when it launches, since every function
/// it abandoned has then returned; otherwise every one abandoned in it and
/// in every net inside it, the one its refusal names first, and that one
/// alone of a net it replaced, which no list holds.
fn read_local(net: &Net) -> Read {
    let mut read = Read {
        local: true,
        ..Read::default()
    };
    let Some(refusal) = net.function_still_running() else {
        return read;
    };
    read.ends_runs = net.function_ending_runs().is_some();
    walk(net, &mut Vec::new(), &mut read.listed);
    if refusal.around {
        read.replaced = Some((refusal.firing, refusal.name));
        return read;
    }
    let within = if refusal.path.is_empty() {
        Within::Outer
    } else {
        match core_path_text(net, &refusal.path) {
            Some(path) => Within::Inner(path),
            None => Within::Replaced,
        }
    };
    let at = read
        .listed
        .iter()
        .position(|each| each.within == within && each.firing == refusal.firing);
    let first = match at {
        Some(at) => read.listed.remove(at),
        // In a net the walk does not reach: a token a firing in flight
        // took.
        None => Listed {
            within,
            firing: refusal.firing,
            transition: Some(refusal.transition),
            name: refusal.name,
            limit: None,
            kind: None,
            launched_at: None,
        },
    };
    read.listed.insert(0, first);
    read
}

/// Every abandoned function of `net`, at `path` from the outer net, and of
/// every net inside it at rest: the nets of the tokens of its nested
/// places, and its subnets.
fn walk(net: &Net, path: &mut Vec<PathStep>, out: &mut Vec<Listed>) {
    let within = if path.is_empty() {
        Within::Outer
    } else {
        Within::Inner(path_text(path))
    };
    for each in net.abandoned() {
        let info = net.transitions().find(|(id, _)| *id == each.transition);
        out.push(Listed {
            within: within.clone(),
            firing: each.firing,
            transition: Some(each.transition),
            name: info
                .map(|(_, info)| info.name.to_string())
                .unwrap_or_default(),
            limit: info.map(|(_, info)| info.real_time_limit),
            kind: Some(each.kind),
            launched_at: Some(each.launched_at),
        });
    }
    for (place, info) in net.places() {
        if let Some(subnet) = net.subnet(place) {
            path.push(PathStep::subnet(info.name));
            walk(subnet, path, out);
            path.pop();
            continue;
        }
        if !info.nested {
            continue;
        }
        for (token, _) in net.tokens(place) {
            for (name, inner) in net.nested(place, token).unwrap_or_default() {
                path.push(PathStep::token(info.name, token.to_string(), name));
                walk(inner, path, out);
                path.pop();
            }
        }
    }
}

/// A path the core gives, from `net` down, as the viewer writes it:
/// `Depot/#17/cabin > Door/#3/luggage`. `None` where a step leads nowhere.
fn core_path_text(net: &Net, path: &[petritype::PathStep]) -> Option<String> {
    let mut net = net;
    let mut steps = Vec::new();
    for step in path {
        let place = step.place();
        let name = net
            .places()
            .find(|(id, _)| *id == place)
            .map(|(_, info)| info.name.to_string())?;
        match step {
            petritype::PathStep::Token {
                token, net: inner, ..
            } => {
                net = net
                    .nested(place, *token)?
                    .into_iter()
                    .find(|(name, _)| name == inner)?
                    .1;
                steps.push(PathStep::token(name, token.to_string(), inner.clone()));
            }
            petritype::PathStep::Subnet { .. } => {
                net = net.subnet(place)?;
                steps.push(PathStep::subnet(name));
            }
            _ => return None,
        }
    }
    Some(path_text(&steps))
}

/// Reads a remote net: the loaded net's abandoned functions and those of
/// every inner view live. `None` while the connection is not live, when it
/// reads nothing.
fn read_remote(outer: &NetView) -> Option<Read> {
    let remote = outer.remote()?;
    if !remote.is_live() {
        return None;
    }
    let mut read = Read {
        inner_read: Some(Vec::new()),
        ..Read::default()
    };
    list(outer, Within::Outer, &mut read);
    for view in remote.inner_views() {
        if remote.inner_status(view) != Some(InnerStatus::Live) || remote.is_kept(view) {
            continue;
        }
        let (Some(address), Some(net)) = (remote.inner_address(view), remote.inner_net_view(view))
        else {
            continue;
        };
        let path = path_text(&address.path);
        let paths = read.inner_read.get_or_insert_default();
        // Two views of one net read it once.
        if paths.contains(&path) {
            continue;
        }
        paths.push(path.clone());
        list(&net, Within::Inner(path), &mut read);
    }
    Some(read)
}

/// Lists the abandoned functions of a mirror's net, `within` from the
/// outer net.
fn list(net: &NetView, within: Within, read: &mut Read) {
    for each in net.abandoned() {
        let summary = net.transition(each.transition);
        read.ends_runs |= summary
            .as_ref()
            .is_none_or(|summary| !summary.switched_off_when_failed);
        read.listed.push(Listed {
            within: within.clone(),
            firing: each.firing,
            transition: Some(each.transition),
            name: summary
                .as_ref()
                .map(|summary| summary.name.clone())
                .unwrap_or_default(),
            limit: summary.and_then(|summary| summary.real_time_limit),
            kind: each.kind,
            launched_at: each.launched_at,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// The moment `n` milliseconds after the epoch, by the wall clock.
    fn at(n: u64) -> LaunchTime {
        LaunchTime::UNIX_EPOCH + ms(n)
    }

    /// `Dry`'s firing `firing`, in `within`, its limit 50 ms, run out of
    /// time, launched at `launched` ms.
    fn dry(within: Within, firing: u64, launched: u64) -> Listed {
        Listed {
            within,
            firing: FiringId::new(firing),
            transition: Some(TransitionId::new(0)),
            name: "Dry".to_string(),
            limit: Some(ms(50)),
            kind: Some(FailureKind::TimedOut),
            launched_at: Some(at(launched)),
        }
    }

    /// A read of a net in process listing `listed`.
    fn local(listed: Vec<Listed>) -> Read {
        Read {
            listed,
            local: true,
            ..Read::default()
        }
    }

    /// A read of a remote net listing `listed`.
    fn remote(listed: Vec<Listed>) -> Read {
        Read {
            listed,
            inner_read: Some(Vec::new()),
            ..Read::default()
        }
    }

    /// C4: a firing that had not landed by its net-time deadline is told
    /// so, in the words a failure is told with, not as one out of its
    /// real-time limit nor as a failing transition function; the status
    /// line says it so too.
    #[test]
    fn a_firing_past_its_net_time_deadline_says_so() {
        let mut late = dry(Within::Outer, 1, 0);
        late.kind = Some(FailureKind::DeadlinePassed);
        let mut abandoned = Abandoned::default();
        abandoned.update(at(0), local(vec![late]));
        assert_eq!(
            abandoned.standing(at(2_000)).as_deref(),
            Some(
                "launches refused: Dry had not landed by its net-time deadline, and its function \
                 has not returned, 2.0 s"
            )
        );
        assert_eq!(
            ended_words(
                Some(FailureKind::DeadlinePassed),
                Some(Duration::from_secs(300))
            ),
            "had not landed by its net-time deadline"
        );
        assert_eq!(
            ended_words(Some(FailureKind::TimedOut), Some(Duration::from_secs(300))),
            "ran out of time (limit 300 s)"
        );
    }

    /// In process, a function that went wrong as it ended is told by
    /// `FunctionReturned`'s `error`, in the net in process or, through the
    /// events that carry it, `Nested` and `Subnet`, a net inside: said by
    /// its firing, its transition, where it was, as an inner view's
    /// breadcrumb names it, and the error whole. One whose token's net has
    /// gone since is said where it was, its transition unnamed. A return
    /// that went well tells nothing.
    #[test]
    fn in_process_a_late_error_is_said_by_its_firing_where_it_was_and_its_error() {
        use petritype::{Lent, NetBuilder, TakeArc, TokenId};
        let drying = |name: &str| {
            let mut b = NetBuilder::new();
            let rack = b.place::<u32>("Rack");
            b.transition(
                name,
                (TakeArc::new(rack).named("pot"),),
                (),
                |_: Lent<u32>| {},
            );
            b.build().expect("the net builds")
        };
        let mut b = NetBuilder::new();
        let rack = b.place::<u32>("Rack");
        b.transition(
            "Glaze",
            (TakeArc::new(rack).named("pot"),),
            (),
            |_: Lent<u32>| {},
        );
        let kilns = b.place_nested::<Net>("Kilns");
        b.seed(kilns, [drying("Dry")]);
        b.subnet_place("Level", drying("Cool"));
        let net = b.build().expect("the net builds");
        let kilns = net.place_named("Kilns").expect("Kilns");
        let level = net.place_named("Level").expect("Level");
        let token = net.tokens(kilns).next().expect("a kiln").0;
        let kiln = net.nested(kilns, token).expect("its nets")[0].1.id();
        let subnet = net.subnet(level).expect("its subnet").id();
        let returned = |firing: u64, at, error: Option<&str>| Event::FunctionReturned {
            firing: FiringId::new(firing),
            transition: TransitionId::new(0),
            net: at,
            error: error.map(str::to_string),
        };
        let nested = |token, event| Event::Nested {
            place: kilns,
            token,
            net: String::new(),
            nested_id: kiln,
            event: Box::new(event),
        };
        let events = [
            returned(1, net.id(), Some("panicked: the glaze ran")),
            returned(2, net.id(), None),
            nested(token, returned(3, kiln, Some("the kiln; then its door"))),
            Event::Subnet {
                place: level,
                nested_id: subnet,
                event: Box::new(returned(4, subnet, Some("cooled too fast"))),
            },
            nested(TokenId::new(99), returned(5, kiln, Some("gone"))),
            nested(token, returned(6, kiln, None)),
        ];
        let said: Vec<String> = late_in_process(&net, &events)
            .iter()
            .map(LateError::text)
            .collect();
        let kiln_path = format!("Kilns/#{token}/");
        assert_eq!(
            said,
            [
                "firing 1 of Glaze: its abandoned function failed as it ended: panicked: the \
                 glaze ran"
                    .to_string(),
                format!(
                    "firing 3 of Dry in {kiln_path}: its abandoned function failed as it ended: \
                     the kiln; then its door"
                ),
                "firing 4 of Cool in Level: its abandoned function failed as it ended: cooled \
                 too fast"
                    .to_string(),
                "firing 5 of a transition in Kilns/#99/: its abandoned function failed as it \
                 ended: gone"
                    .to_string(),
            ]
        );
    }

    #[test]
    fn a_time_is_said_in_tenths_below_ten_seconds_and_a_limit_without_trailing_zeros() {
        assert_eq!(seconds(ms(0)), "0.0 s");
        assert_eq!(seconds(ms(650)), "0.6 s", "cut short, not rounded");
        assert_eq!(seconds(ms(9_999)), "9.9 s");
        assert_eq!(seconds(ms(12_700)), "12 s");
        assert_eq!(limit_text(ms(50)), "0.05 s");
        assert_eq!(limit_text(Duration::from_secs(300)), "300 s");
        assert_eq!(limit_text(ms(1_500)), "1.5 s");
    }

    /// A function is said by why its firing ended, as the net says it:
    /// out of time, with the limit, or cancelled; and with its time so
    /// far, counted from its launch, whether or not the viewer saw it end.
    /// Several are said by the first and a count; a return is said for a
    /// moment, with the time from its launch, and the net launches again
    /// once every one has returned.
    #[test]
    fn a_function_is_said_by_why_with_its_time_from_its_launch_and_when_it_returns() {
        let mut abandoned = Abandoned::default();
        abandoned.update(at(0), local(vec![dry(Within::Outer, 1, 0)]));
        assert_eq!(
            abandoned.standing(at(5_000)).as_deref(),
            Some(
                "launches refused: Dry ran out of time (limit 0.05 s), and its function has not \
                 returned, 5.0 s"
            ),
            "counted from its launch, at the first read too"
        );
        abandoned.update(at(5_600), local(vec![]));
        assert_eq!(
            abandoned.returned_note(),
            Some("Dry's function returned after 5.6 s: the net launches again")
        );
        assert!(!abandoned.refusing());

        abandoned.update(at(1_000), local(vec![dry(Within::Outer, 2, 1_000)]));
        assert!(abandoned.refusing());
        assert_eq!(
            abandoned.standing(at(13_500)).as_deref(),
            Some(
                "launches refused: Dry ran out of time (limit 0.05 s), and its function has not \
                 returned, 12 s"
            )
        );
        let mut glaze = dry(Within::Inner("Kiln".to_string()), 7, 1_100);
        glaze.name = "Glaze".to_string();
        glaze.limit = None;
        glaze.kind = Some(FailureKind::Cancelled);
        abandoned.update(
            at(1_100),
            local(vec![glaze.clone(), dry(Within::Outer, 2, 1_000)]),
        );
        assert_eq!(
            abandoned.standing(at(1_600)).as_deref(),
            Some(
                "launches refused: Glaze in Kiln was cancelled, and its function has not \
                 returned, 0.5 s (and 1 more)"
            ),
            "the one the net names first, first"
        );
        assert_eq!(
            abandoned
                .not_returned(&Within::Outer, TransitionId::new(0))
                .as_deref(),
            Some("ran out of time (limit 0.05 s); its function has not returned")
        );
        assert_eq!(
            abandoned
                .not_returned(&Within::Inner("Kiln".to_string()), TransitionId::new(0))
                .as_deref(),
            Some("was cancelled; its function has not returned")
        );
        assert_eq!(
            abandoned.transitions(&Within::Outer),
            [TransitionId::new(0)]
        );

        abandoned.update(at(1_600), local(vec![glaze]));
        assert_eq!(
            abandoned.returned_note(),
            Some("Dry's function returned after 0.6 s"),
            "Glaze has not returned: the net does not launch yet"
        );
        abandoned.update(at(2_000), local(vec![]));
        assert_eq!(
            abandoned.returned_note(),
            Some("Glaze's function in Kiln returned after 0.9 s: the net launches again")
        );
        assert_eq!(abandoned.standing(at(2_000)), None);
        let mut left = abandoned.returned.take().expect("the note");
        left.1.tick(OUTER_NOTE_DURATION);
        abandoned.returned = Some(left);
        assert_eq!(abandoned.returned_note(), None, "for a moment");

        // Where the net does not say why or when, the words are true
        // either way, and no time is said.
        let mut unsaid = dry(Within::Outer, 3, 0);
        unsaid.kind = None;
        unsaid.launched_at = None;
        abandoned.update(at(3_000), local(vec![unsaid]));
        assert_eq!(
            abandoned.standing(at(9_000)).as_deref(),
            Some(
                "launches refused: Dry ran out of time (limit 0.05 s) or was cancelled, and its \
                 function has not returned"
            )
        );
    }

    /// A remote net refuses a run for a function whose transition a failure
    /// does not switch off, and for a net inside the same; where every one is
    /// switched off, a run waits for them, as the runner's does.
    #[test]
    fn a_remote_net_refuses_a_run_for_a_function_no_failure_switches_off() {
        use crate::remote::testing::{answer, cabin, city, live_on};
        use serde_json::json;
        let told = |switched_off: bool, transition: &str| {
            json!([{"firing": 1, "transition": transition, "kind": "timed_out",
                    "launched_at": "2026-12-08T09:54:00.000Z"}])
            .as_array()
            .map(|list| (json!(switched_off), json!(list)))
            .expect("a list")
        };
        for (outer, inner) in [(true, true), (true, false), (false, true)] {
            let mut state = city(1);
            let (switched_off, list) = told(outer, "Board Depot");
            state["topology"]["transitions"][0]["switched_off_when_failed"] = switched_off;
            state["abandoned"] = list;
            let (mut remote, handle) = live_on(state);
            remote
                .open_inner(petritype::PlaceId::new(0), petritype::TokenId::new(1))
                .expect("the cabin opens");
            let mut inside = cabin(1);
            let (switched_off, list) = told(inner, "Sit");
            inside["topology"]["transitions"][0]["switched_off_when_failed"] = switched_off;
            inside["abandoned"] = list;
            answer(&handle, inside);
            remote.pump();
            let mut abandoned = Abandoned::default();
            assert!(!abandoned.refusing_a_run(), "none yet");
            let read = read_remote(&NetView::of_remote(&remote)).expect("live");
            abandoned.update(at(0), read);
            assert!(abandoned.refusing());
            assert_eq!(
                abandoned.refusing_a_run(),
                !(outer && inner),
                "{outer} {inner}"
            );
        }
    }

    /// A reset in process lists the old net's own functions under the new
    /// net's ids, and names one of a net inside the old net by its name
    /// alone: each keeps its place, why and its time, and every function
    /// kept in a net inside is kept while the net names one it cannot list.
    #[test]
    fn a_function_carried_over_a_reset_keeps_its_time() {
        let kiln = Within::Inner("Kiln".to_string());
        let mut abandoned = Abandoned::default();
        abandoned.update(at(0), local(vec![]));
        abandoned.update(
            at(100),
            local(vec![
                dry(kiln.clone(), 3, 100),
                dry(kiln.clone(), 4, 100),
                dry(Within::Outer, 1, 100),
            ]),
        );
        let mut moved = dry(Within::Outer, 1, 100);
        moved.transition = Some(TransitionId::new(5));
        let mut read = local(vec![moved]);
        read.replaced = Some((FiringId::new(4), "Dry".to_string()));
        abandoned.update(at(300), read);
        assert_eq!(abandoned.returned_note(), None, "nothing returned");
        assert_eq!(
            abandoned.standing(at(300)).as_deref(),
            Some(
                "launches refused: Dry in Kiln ran out of time (limit 0.05 s), and its function \
                 has not returned, 0.2 s (and 2 more)"
            ),
            "the one the net names first"
        );
        assert_eq!(
            abandoned.transitions(&Within::Outer),
            [TransitionId::new(5)]
        );

        // One the viewer did not see, of a net a reset replaced, which the
        // net names by its refusal alone.
        let mut fresh = Abandoned::default();
        let mut read = local(vec![]);
        read.replaced = Some((FiringId::new(9), "Fire".to_string()));
        fresh.update(at(0), read);
        assert_eq!(
            fresh.standing(at(500)).as_deref(),
            Some(
                "launches refused: Fire in a net a reset replaced ran out of time or was \
                 cancelled, and its function has not returned"
            )
        );
        assert!(fresh.transitions(&Within::Outer).is_empty());
    }

    /// A remote net: a function a state lists, whose end the viewer never
    /// saw, says why and its time from its launch as the state gives them.
    /// A function of an inner view closed is forgotten, not returned.
    #[test]
    fn a_remote_function_a_state_lists_says_why_and_counts_from_its_launch() {
        let cabin = Within::Inner("Depot/#1/cabin".to_string());
        let mut abandoned = Abandoned::default();
        let mut cancelled = dry(Within::Outer, 2, 200);
        cancelled.kind = Some(FailureKind::Cancelled);
        abandoned.update(
            at(300),
            remote(vec![dry(Within::Outer, 1, 100), cancelled.clone()]),
        );
        assert_eq!(
            abandoned.standing(at(1_000)).as_deref(),
            Some(
                "launches refused: Dry ran out of time (limit 0.05 s), and its function has not \
                 returned, 0.9 s (and 1 more)"
            ),
            "learned of from a state, counted from its launch"
        );
        let mut read = remote(vec![cancelled, dry(cabin.clone(), 1, 300)]);
        read.inner_read = Some(vec!["Depot/#1/cabin".to_string()]);
        abandoned.update(at(400), read);
        assert_eq!(
            abandoned.returned_note(),
            Some("Dry's function returned after 0.3 s"),
            "and others have not returned"
        );
        assert_eq!(
            abandoned.standing(at(1_200)).as_deref(),
            Some(
                "launches refused: Dry was cancelled, and its function has not returned, 1.0 s \
                 (and 1 more)"
            )
        );
        abandoned.returned = None;
        let mut cancelled = dry(Within::Outer, 2, 200);
        cancelled.kind = Some(FailureKind::Cancelled);
        abandoned.update(at(500), remote(vec![cancelled]));
        assert_eq!(abandoned.returned_note(), None, "the cabin's view closed");
        assert_eq!(abandoned.transitions(&cabin), []);
    }

    /// The command that runs `workshop` under `runtime`, from the
    /// environment `just test` gives the suite.
    fn workshop_runner(runtime: &str) -> Option<std::process::Command> {
        crate::remote::testing::runner_command(runtime, "tests.protocol_nets.workshop")
    }

    /// Updates `app`, napping between frames, until `done` holds; fails
    /// after half a minute.
    fn wait_for(app: &mut App, what: &str, done: impl Fn(&mut App) -> bool) {
        let started = std::time::Instant::now();
        while !done(app) {
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "{what} did not come"
            );
            app.update();
            std::thread::sleep(ms(5));
        }
    }

    /// `workshop`'s `Dry` under a runner, whose transition function runs
    /// far past its limit: once it times out, the viewer says so, by why as
    /// the net says it, counting from its launch, for as long as its
    /// function runs, a reset carrying it on, and that it returned once it
    /// has.
    fn says_dry_out_of_time(runtime: &str) {
        use crate::mirror::MirrorPlugin;
        use crate::remote::RemoteNet;
        use crate::run::{Pace, Stepper};
        let Some(command) = workshop_runner(runtime) else {
            eprintln!("skipping: no {runtime} runner in the environment");
            return;
        };
        let remote = RemoteNet::spawn(command, Some("workshop"), serde_json::json!({}))
            .expect("the runner starts");
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(MirrorPlugin)
            .insert_resource(remote)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            });
        fn connection(app: &App) -> &RemoteNet {
            app.world().resource::<RemoteNet>()
        }
        wait_for(&mut app, "the net", |app| connection(app).is_live());
        let rack = NetView::of_outer(connection(&app))
            .places()
            .into_iter()
            .find(|place| place.name == "Rack")
            .expect("Rack")
            .id;
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .request(
                "inject",
                serde_json::json!({"place": "Rack", "token": "pot"}),
            )
            .expect("sent");
        wait_for(&mut app, "the pot on the rack", |app| {
            NetView::of_outer(connection(app)).count(rack) == 1
        });
        app.world_mut().resource_mut::<Stepper>().request_fire();
        wait_for(&mut app, "Dry out of time", |app| {
            app.world().resource::<Abandoned>().refusing()
        });
        let line = app
            .world()
            .resource::<Abandoned>()
            .standing(crate::clock::launch_now())
            .expect("said");
        assert!(
            line.starts_with(
                "launches refused: Dry ran out of time (limit 0.05 s), and its function has not \
                 returned, "
            ) && line.ends_with(" s"),
            "{runtime}: why, as the net says, and its time from its launch: {line}"
        );
        // A reset does not lift it: the line goes on, with its time.
        let since = app.world().resource::<Abandoned>().running[0].launched_at;
        assert!(since.is_some(), "{runtime}: its launch said");
        let generation = connection(&app).generation();
        app.world_mut().write_message(crate::reset::ResetNet);
        wait_for(&mut app, "the reset", |app| {
            connection(app).is_live() && connection(app).generation() > generation
        });
        let abandoned = app.world().resource::<Abandoned>();
        assert_eq!(
            (
                abandoned.running.len(),
                abandoned.running[0].launched_at,
                abandoned.running[0].kind
            ),
            (1, since, Some(FailureKind::TimedOut)),
            "{runtime}: carried over the reset"
        );
        assert_eq!(abandoned.returned_note(), None, "{runtime}: not returned");
        wait_for(&mut app, "its return", |app| {
            !app.world().resource::<Abandoned>().refusing()
        });
        let note = app
            .world()
            .resource::<Abandoned>()
            .returned_note()
            .map(str::to_string)
            .expect("its return said");
        assert!(
            note.starts_with("Dry's function returned after ")
                && note.ends_with(" s: the net launches again"),
            "{runtime}: {note}"
        );
    }

    #[test]
    fn rust_says_dry_out_of_time() {
        says_dry_out_of_time("rust");
    }

    #[test]
    fn python_says_dry_out_of_time() {
        says_dry_out_of_time("python");
    }

    mod props {
        use std::collections::HashSet;

        use super::*;
        use proptest::prelude::*;

        const PATHS: [&str; 3] = ["Kiln", "Depot/#1/cabin", "Oven"];
        const NAMES: [&str; 3] = ["Dry", "Glaze", "Bake"];

        #[derive(Debug, Clone)]
        struct ReadStep {
            now_ms: u64,
            listed: Vec<Listed>,
            replaced: Option<(FiringId, String)>,
            local: bool,
            inner_read: Option<Vec<String>>,
            clear_note_first: bool,
        }

        fn within_strategy() -> BoxedStrategy<Within> {
            prop_oneof![
                2 => Just(Within::Outer),
                3 => (0usize..PATHS.len()).prop_map(|i| Within::Inner(PATHS[i].to_string())),
                1 => Just(Within::Replaced),
            ]
            .boxed()
        }

        fn name_strategy() -> BoxedStrategy<String> {
            (0usize..NAMES.len())
                .prop_map(|i| NAMES[i].to_string())
                .boxed()
        }

        fn failure_kind_strategy() -> BoxedStrategy<Option<FailureKind>> {
            prop_oneof![
                2 => Just(None),
                2 => Just(Some(FailureKind::TimedOut)),
                2 => Just(Some(FailureKind::Cancelled)),
                1 => Just(Some(FailureKind::DeadlinePassed)),
            ]
            .boxed()
        }

        fn listed_strategy() -> BoxedStrategy<Listed> {
            (
                within_strategy(),
                1u64..=4,
                prop::option::of(0u32..3),
                name_strategy(),
                prop::option::of(prop_oneof![Just(ms(50)), Just(Duration::from_secs(300))]),
                failure_kind_strategy(),
                prop::option::of(0u64..=10_000),
            )
                .prop_map(
                    |(within, firing, transition, name, limit, kind, launched)| Listed {
                        within,
                        firing: FiringId::new(firing),
                        transition: transition.map(TransitionId::new),
                        name,
                        limit,
                        kind,
                        launched_at: launched.map(at),
                    },
                )
                .boxed()
        }

        fn inner_read_strategy() -> BoxedStrategy<Option<Vec<String>>> {
            prop::option::of(prop::collection::vec(0usize..PATHS.len(), 0..=4).prop_map(
                |indices| {
                    let mut out = Vec::new();
                    for i in indices {
                        let path = PATHS[i].to_string();
                        if !out.contains(&path) {
                            out.push(path);
                        }
                    }
                    out
                },
            ))
            .boxed()
        }

        fn read_step_strategy() -> BoxedStrategy<ReadStep> {
            (
                0u64..=10_000,
                prop::collection::vec(listed_strategy(), 0..=6),
                prop::option::of((1u64..=4, name_strategy())),
                any::<bool>(),
                inner_read_strategy(),
                any::<bool>(),
            )
                .prop_map(
                    |(now_ms, listed, replaced, local, inner_read, clear_note_first)| ReadStep {
                        now_ms,
                        listed,
                        replaced: replaced.map(|(f, n)| (FiringId::new(f), n)),
                        local,
                        inner_read: if local { None } else { inner_read },
                        clear_note_first,
                    },
                )
                .boxed()
        }

        fn duration_strategy() -> BoxedStrategy<Duration> {
            prop_oneof![
                1 => Just(Duration::ZERO),
                1 => Just(Duration::MAX),
                1 => Just(Duration::from_millis(9_999)),
                1 => Just(Duration::from_millis(10_000)),
                1 => Just(Duration::from_nanos(1)),
                3 => (0u64..=20_000).prop_map(Duration::from_millis),
                3 => (0u64..=1_000_000_000, 0u32..1_000_000_000)
                    .prop_map(|(secs, nanos)| Duration::new(secs, nanos)),
                2 => (any::<u64>(), 0u32..1_000_000_000)
                    .prop_map(|(secs, nanos)| Duration::new(secs, nanos)),
            ]
            .boxed()
        }

        proptest! {
            #![proptest_config(crate::prop::config(128))]

            #[test]
            fn abandoned_update_stateful_invariants(
                steps in prop::collection::vec(read_step_strategy(), 1..=30),
            ) {
                let mut abandoned = Abandoned::default();

                for step in steps {
                    if step.clear_note_first {
                        abandoned.returned = None;
                    }
                    let prev_running = abandoned.running.clone();
                    let prev_note = abandoned.returned.as_ref().map(|(text, _)| text.clone());

                    let read = Read {
                        ends_runs: false,
                        listed: step.listed.clone(),
                        replaced: step.replaced.clone(),
                        local: step.local,
                        inner_read: step.inner_read.clone(),
                    };

                    let any_returned = prev_running.iter().any(|each| {
                        let in_listed = read.listed.iter().any(|l| each.is(l));
                        let in_replaced = read
                            .replaced
                            .as_ref()
                            .is_some_and(|(f, n)| each.firing == *f && each.name == *n);
                        !in_listed
                            && !in_replaced
                            && read.unlisted(&each.within) == Unlisted::Returned
                    });

                    let now = at(step.now_ms);
                    abandoned.update(now, read);

                    // 1. No duplicate (within, firing, name) entries.
                    let mut keys = HashSet::new();
                    for each in &abandoned.running {
                        let inserted =
                            keys.insert((each.within.clone(), each.firing, each.name.clone()));
                        prop_assert!(inserted);
                    }

                    // 2. Head matches `replaced`, or `listed[0]` when `replaced` is None.
                    if let Some((rf, rname)) = &step.replaced {
                        prop_assert!(!abandoned.running.is_empty());
                        prop_assert_eq!(abandoned.running[0].firing, *rf);
                        prop_assert_eq!(&abandoned.running[0].name, rname);
                    } else if let Some(first_listed) = step.listed.first() {
                        prop_assert!(!abandoned.running.is_empty());
                        let head_matches = abandoned.running[0].is(first_listed);
                        prop_assert!(head_matches);
                    }

                    // 3. Monotonic metadata retention: limit/kind/launched_at never
                    // overwritten with None.
                    for prev in &prev_running {
                        if let Some(curr) = abandoned.running.iter().find(|e| {
                            e.within == prev.within
                                && e.firing == prev.firing
                                && e.name == prev.name
                        }) {
                            if prev.limit.is_some() {
                                prop_assert!(curr.limit.is_some());
                            }
                            if prev.kind.is_some() {
                                prop_assert!(curr.kind.is_some());
                            }
                            if prev.launched_at.is_some() {
                                prop_assert!(curr.launched_at.is_some());
                            }
                            if let Some(matched) = step.listed.iter().find(|l| prev.is(l)) {
                                prop_assert_eq!(curr.limit, matched.limit.or(prev.limit));
                                prop_assert_eq!(curr.kind, matched.kind.or(prev.kind));
                                prop_assert_eq!(
                                    curr.launched_at,
                                    matched.launched_at.or(prev.launched_at)
                                );
                            } else {
                                prop_assert_eq!(curr.limit, prev.limit);
                                prop_assert_eq!(curr.kind, prev.kind);
                                prop_assert_eq!(curr.launched_at, prev.launched_at);
                            }
                        }
                    }

                    // 4. `refusing()` and `standing(now)` agree with `!running.is_empty()`.
                    prop_assert_eq!(abandoned.refusing(), !abandoned.running.is_empty());
                    let standing = abandoned.standing(now);
                    prop_assert_eq!(standing.is_some(), abandoned.refusing());

                    // 5. Forgotten entries never emit `returned_note`; returned entries always do.
                    if any_returned {
                        let note = abandoned.returned_note();
                        prop_assert!(note.is_some());
                        let note = note.unwrap();
                        let says_free = note.ends_with(": the net launches again");
                        prop_assert_eq!(says_free, !abandoned.refusing());
                    } else {
                        let after_note = abandoned.returned.as_ref().map(|(text, _)| text.clone());
                        prop_assert_eq!(after_note, prev_note);
                    }
                }
            }

            #[test]
            fn forgotten_inner_views_never_emit_returned_note(
                path_idx in 0usize..PATHS.len(),
                firing in 1u64..=10,
                now_ms in 0u64..=10_000,
                later_ms in 0u64..=10_000,
            ) {
                let path = PATHS[path_idx].to_string();
                let mut abandoned = Abandoned::default();
                let mut entry = dry(Within::Inner(path.clone()), firing, now_ms);
                entry.name = "Glaze".to_string();
                let mut first = remote(vec![entry]);
                first.inner_read = Some(vec![path.clone()]);
                abandoned.update(at(now_ms), first);
                prop_assert!(abandoned.refusing());
                prop_assert_eq!(abandoned.returned_note(), None);

                let others: Vec<String> = PATHS
                    .iter()
                    .copied()
                    .filter(|&p| p != path)
                    .map(str::to_string)
                    .collect();
                let mut second = remote(vec![]);
                second.inner_read = Some(others);
                abandoned.update(at(later_ms), second);
                prop_assert!(!abandoned.refusing());
                prop_assert_eq!(abandoned.returned_note(), None);
            }

            #[test]
            fn seconds_formatting_properties(span in duration_strategy()) {
                let formatted = seconds(span);
                prop_assert!(formatted.ends_with(" s"));
                let body = formatted.strip_suffix(" s").unwrap();

                if span < Duration::from_secs(10) {
                    let expected_whole = span.as_secs();
                    let expected_tenth = span.subsec_millis() / 100;
                    let expected = format!("{expected_whole}.{expected_tenth}");
                    prop_assert_eq!(body, expected);
                } else {
                    prop_assert!(!body.contains('.'));
                    let expected = span.as_secs().to_string();
                    prop_assert_eq!(body, expected);
                }
            }

            #[test]
            fn limit_text_formatting_properties(
                limit in duration_strategy(),
                whole_secs in 0u64..=100_000_000,
            ) {
                let formatted = limit_text(limit);
                prop_assert!(formatted.ends_with(" s"));
                let body = formatted.strip_suffix(" s").unwrap();
                prop_assert!(!body.is_empty());
                let valid_chars = body.chars().all(|c| c.is_ascii_digit() || c == '.');
                prop_assert!(valid_chars);
                let dot_count = body.chars().filter(|&c| c == '.').count();
                prop_assert!(dot_count <= 1);
                prop_assert!(!body.starts_with('.'));
                prop_assert!(!body.ends_with('.'));

                if let Some((_, frac)) = body.split_once('.') {
                    let valid_frac_len = (1..=6).contains(&frac.len());
                    prop_assert!(valid_frac_len);
                    prop_assert!(!frac.ends_with('0'));
                }

                let parsed = body.parse::<f64>();
                prop_assert!(parsed.is_ok());
                let parsed = parsed.unwrap();
                prop_assert!(parsed.is_finite());
                prop_assert!(parsed >= 0.0);
                if limit <= Duration::from_secs(1_000_000_000) {
                    let diff = (parsed - limit.as_secs_f64()).abs();
                    prop_assert!(diff <= 1e-6);
                }

                let whole_formatted = limit_text(Duration::from_secs(whole_secs));
                let expected_whole = format!("{whole_secs} s");
                prop_assert_eq!(whole_formatted, expected_whole);
            }
        }
    }
}
