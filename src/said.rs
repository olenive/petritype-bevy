//! What a net in process says in words for people, each net named as a
//! runner names it on the wire (PROTOCOL.md §3), so that the viewer shows
//! the same words for a net whichever source it reads: a net inside by the
//! template that built it and its nested id, `net "Ship" (nested_id 9)`, or
//! by its nested id alone, `the net with nested_id 9`; a net that is in no
//! place of the tree, `net "Ship" (not loaded)` or `a net that is not
//! loaded`; and the net the viewer was given, which no `load` named, `the
//! net in process`. Every place and transition is named by its name alone
//! and a token by its number, as the library says them for a reader outside
//! the process.
//!
//! A failed firing's text is the library's, written with these names
//! ([`Net::drain_events_naming`]). A refusal's words are the library's too
//! ([`NetError::message_naming`]), which names every net but two by the
//! library's own name, `net "NetId(9)"` or `net "Ship"`, and what a net
//! waits for has the library's words alone ([`Waiting::words`]): there each
//! net is found by the way the answer's fields give, and its name written
//! in place of the library's, as the Rust runner does.

use std::fmt;

use petritype::{
    DueFirst, Event, FreeTokenWaiting, HolderState, Net, NetError, NetId, NotEnabledReason,
    PathStep, PressError, Waiting, WaitingHolder,
};

use crate::reader::local_template;

/// How text for people names a net.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Named {
    /// The net the viewer was given.
    InProcess,
    /// A net inside it: the template that built it, if one did, and its
    /// nested id, which in process is its [`NetId`].
    Inner {
        template: Option<String>,
        nested_id: NetId,
    },
    /// A net in no place of the tree, one a transition function built
    /// itself, say.
    NotLoaded { template: Option<String> },
}

impl Named {
    /// `net`, of the tree `outer` heads.
    fn of(net: &Net, outer: NetId) -> Named {
        if net.id() == outer {
            return Named::InProcess;
        }
        Named::Inner {
            template: local_template(net),
            nested_id: net.id(),
        }
    }

    /// A net a failed firing's text names, known by `id` where the failure
    /// knew it, and by `name`, the library's name for it: the template that
    /// built it, or its id's `Debug` form.
    fn of_mention(outer: &Net, id: Option<NetId>, name: Option<&str>) -> Named {
        let unnamed = |core: &str| match id {
            Some(id) => core == format!("{id:?}"),
            None => core
                .strip_prefix("NetId(")
                .and_then(|rest| rest.strip_suffix(')'))
                .is_some_and(|number| number.parse::<u64>().is_ok_and(|n| n.to_string() == number)),
        };
        let template = name.filter(|core| !unnamed(core)).map(str::to_owned);
        match id {
            Some(id) if id == outer.id() => Named::InProcess,
            Some(id) => match way_to(outer, id) {
                Some(way) => Named::Inner {
                    template: way.last().and_then(|net| local_template(net)).or(template),
                    nested_id: id,
                },
                None => Named::NotLoaded { template },
            },
            None => Named::NotLoaded { template },
        }
    }

    /// How a sentence names this net once it has named it: in full again,
    /// but `that net` for one with nothing to tell it by.
    fn again(&self) -> String {
        match self {
            Named::NotLoaded { template: None } => "that net".to_owned(),
            other => other.to_string(),
        }
    }
}

impl fmt::Display for Named {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Named::InProcess => f.write_str("the net in process"),
            Named::Inner {
                template: Some(template),
                nested_id,
            } => write!(f, "net {template:?} (nested_id {nested_id})"),
            Named::Inner {
                template: None,
                nested_id,
            } => write!(f, "the net with nested_id {nested_id}"),
            Named::NotLoaded {
                template: Some(template),
            } => write!(f, "net {template:?} (not loaded)"),
            Named::NotLoaded { template: None } => f.write_str("a net that is not loaded"),
        }
    }
}

/// The nets on the way from `net` down to the net `id` inside it, the last
/// of them that net: through a subnet place, a token of a nested place, or
/// a token a firing reserved, in flight or between tries took. `None` for
/// a net that is in none of them.
fn way_to(net: &Net, id: NetId) -> Option<Vec<&Net>> {
    /// The way to the net `id` that begins with `inner`.
    fn from(inner: &Net, id: NetId) -> Option<Vec<&Net>> {
        let mut way = vec![inner];
        if inner.id() != id {
            way.extend(way_to(inner, id)?);
        }
        Some(way)
    }
    let through = |inner| from(inner, id);
    for (place, info) in net.places() {
        if let Some(subnet) = net.subnet(place) {
            if let Some(way) = through(subnet) {
                return Some(way);
            }
        } else if info.nested && info.port_of.is_none() {
            let found = net
                .tokens(place)
                .flat_map(|(token, _)| net.nested(place, token).unwrap_or_default())
                .find_map(|(_, inner)| through(inner));
            if found.is_some() {
                return found;
            }
        }
    }
    let reserved = net.firings_reserved().into_iter().map(|each| each.tokens);
    let between = net
        .firings_between_tries()
        .into_iter()
        .map(|each| each.tokens);
    net.firings_in_flight()
        .into_iter()
        .map(|each| each.tokens)
        .chain(reserved)
        .chain(between)
        .flatten()
        .filter_map(|token| net.taken_token(token.place, token.id)?.nested())
        .flatten()
        .find_map(|(_, inner)| through(inner))
}

/// The net one step of the library's way down leads to from `net`: a
/// subnet place's subnet, or the net of that name a token of a place
/// carries, one a firing took from there included.
fn step_into<'a>(net: &'a Net, step: &PathStep) -> Option<&'a Net> {
    match step {
        PathStep::Token {
            place,
            token,
            net: named,
        } => net
            .nested(*place, *token)
            .or_else(|| net.taken_token(*place, *token)?.nested())?
            .into_iter()
            .find(|(name, _)| name == named)
            .map(|(_, inner)| inner),
        PathStep::Subnet { place } => net.subnet(*place),
        _ => None,
    }
}

/// The net each step of the library's way down `steps` leads to from `net`,
/// in order; `None` where a step leads to no net.
fn along<'a>(net: &'a Net, steps: &[PathStep]) -> Option<Vec<&'a Net>> {
    let mut at = net;
    steps
        .iter()
        .map(|step| {
            at = step_into(at, step)?;
            Some(at)
        })
        .collect()
}

/// The nets the library's words for a way down `path` from `asked` name, as
/// they name them, each with the words just before it: the net it leads
/// to, ` in net "Worker"`, and for a way of more than one step the net its
/// first step leads to, `, a net inside net "Middle"`. None for an empty
/// way, and for one that leads to no net.
fn way_nets<'a>(asked: &'a Net, path: &[PathStep]) -> Vec<(&'static str, &'a Net)> {
    match along(asked, path).as_deref() {
        Some([only]) => vec![("in ", *only)],
        Some([first, .., last]) => vec![("in ", *last), ("inside ", *first)],
        _ => Vec::new(),
    }
}

/// The way down `path` from `asked`, as the wire writes one: each place by
/// its name in the net the step leaves, and a token by its number. `None`
/// where a step names no place there or leads to no net.
pub(crate) fn wire_path(asked: &Net, path: &[PathStep]) -> Option<Vec<crate::remote::PathStep>> {
    let mut at = asked;
    let mut steps = Vec::with_capacity(path.len());
    for step in path {
        let (_, info) = at.places().find(|(id, _)| *id == step.place())?;
        let place = info.name.to_string();
        steps.push(match step {
            PathStep::Token { token, net, .. } => {
                crate::remote::PathStep::token(place, token.get().to_string(), net.clone())
            }
            PathStep::Subnet { .. } => crate::remote::PathStep::Subnet { place },
            _ => return None,
        });
        at = step_into(at, step)?;
    }
    Some(steps)
}

/// The net `id` of the tree `outer` heads, `outer` itself among them.
pub(crate) fn net_by_id(outer: &Net, id: NetId) -> Option<&Net> {
    by_id(outer, id)
}

/// How a runner names `net`, of the tree `outer` heads, on the wire:
/// `net "Ship" (nested_id 9)`, or `the net in process` for `outer`.
pub(crate) fn wire_name(outer: &Net, net: &Net) -> String {
    Named::of(net, outer.id()).to_string()
}

/// The net `id` of the tree `outer` heads, `outer` itself among them.
fn by_id(outer: &Net, id: NetId) -> Option<&Net> {
    if outer.id() == id {
        return Some(outer);
    }
    way_to(outer, id)?.pop()
}

/// The nets the library's words for `error` name by its own name for each,
/// in the order they name them, each with the words just before it:
/// `error` a refusal of `asked`, a net of the tree `outer` heads. Those of a
/// way down from `asked`, to a firing that holds or reads a token, to a
/// transition that found no thread or no executor, or to an abandoned
/// function; the net around `asked` whose transition holds it still; the net
/// whose transition or firing has nothing to launch; and the carried net with
/// too little room for a reach. None for a refusal that names no net, and for
/// one of a write or of an advance, which [`write_refusal`] and
/// [`advance_refusal`] word.
fn refusal_nets<'a>(
    outer: &'a Net,
    asked: &'a Net,
    error: &NetError,
) -> Vec<(&'static str, &'a Net)> {
    let one = |lead, id| by_id(outer, id).map(|net| (lead, net));
    match error {
        NetError::CarrierBusy { path, .. } | NetError::TokensBeingRead { path, .. } => {
            way_nets(asked, path)
        }
        NetError::FunctionStillRunning(refused) => way_nets(asked, &refused.path),
        NetError::ThreadUnavailable(refused) => way_nets(asked, &refused.path),
        NetError::NoSpawner(refused) => way_nets(asked, &refused.path),
        NetError::WaitWouldBlock(refused) => way_nets(asked, &refused.path),
        NetError::NetHeld(held) => one("of ", held.net).into_iter().collect(),
        NetError::NotReserved(refused) => one("of ", refused.net).into_iter().collect(),
        NetError::NotEnabled { reason, .. } => match &**reason {
            NotEnabledReason::NoRoomInCarriedNet { net, .. } => {
                one("of ", *net).into_iter().collect()
            }
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// `words`, the library's, with each net of `nets`, in the order the words
/// name them, named as the wire names it: where the library writes
/// `{lead}net "NetId(9)"`, or its template in place of the id, `lead` the
/// words just before, the sentence says `lead` and the wire's name. A net
/// not found after the one before it keeps the library's name, and so does
/// every net after it.
fn renamed(words: &str, nets: &[(&str, &Net)], outer: NetId) -> String {
    let mut said = String::with_capacity(words.len());
    let mut rest = words;
    for (lead, net) in nets {
        let core = local_template(net).unwrap_or_else(|| format!("{:?}", net.id()));
        let written = format!("{lead}net {core:?}");
        let Some(at) = rest.find(&written) else {
            break;
        };
        said.push_str(&rest[..at]);
        said.push_str(lead);
        said.push_str(&Named::of(net, outer).to_string());
        rest = &rest[at + written.len()..];
    }
    said.push_str(rest);
    said
}

/// What `error` says, a refusal the net `asked` of the tree `outer` heads
/// gave: the library's words for a reader outside the process, each net
/// they name named as the wire names it. A choice that could not be made in
/// a net inside names that net so too, and so does each thing due that an
/// advance would pass.
pub(crate) fn refusal(outer: &Net, asked: &Net, error: &NetError) -> String {
    if let NetError::DueFirst(first) = error {
        return advance_refusal(outer, first);
    }
    if let NetError::SelectionFailed(failed) = error {
        match failed.nested_id() {
            Some(id) => {
                return failed
                    .message_naming(&Named::of_mention(outer, Some(id), None).to_string());
            }
            None if failed.path.is_empty() => return failed.message_naming(""),
            None => {}
        }
    }
    renamed(
        &error.message_naming(None, None),
        &refusal_nets(outer, asked, error),
        outer.id(),
    )
}

/// What an advance of the net `outer` is refused for: `first`, the earliest
/// thing due that it would pass, then each other after `; also, `, the first
/// three and how many more, as a runner says them. Something due in `outer`
/// itself is said without its net, as the library says it, where a runner
/// names the loaded net.
fn advance_refusal(outer: &Net, first: &DueFirst) -> String {
    petritype::told_together(advance_reasons(outer, first))
}

/// Each thing due that an advance of `outer` refused for `first` would pass,
/// in its words: the one that leads, then each other as it follows.
fn advance_reasons(outer: &Net, first: &DueFirst) -> Vec<((), String)> {
    let said = |due: &DueFirst, follows| {
        let nets = match way_to(outer, due.net).as_deref() {
            Some([only]) => vec![("in ", *only)],
            Some([first, .., last]) => vec![("in ", *last), ("inside ", *first)],
            _ => Vec::new(),
        };
        ((), renamed(&due.words_alone(follows), &nets, outer.id()))
    };
    let others = first.also.iter().map(|due| said(due, true));
    std::iter::once(said(first, false)).chain(others).collect()
}

/// What `error`, a refusal `outer` gave, says with every reason in it, where
/// [`refusal`] says the first three of a kind and counts the rest; `None`
/// where that leaves nothing out.
pub(crate) fn refusal_in_full(outer: &Net, error: &NetError) -> Option<String> {
    match error {
        NetError::DueFirst(first) => in_full(advance_reasons(outer, first)),
        _ => None,
    }
}

/// The same of a press of a control of `outer`, beside [`press_refusal`].
pub(crate) fn press_refusal_in_full(outer: &Net, error: &PressError) -> Option<String> {
    match error {
        PressError::Write(refused) => in_full(write_reasons(outer, refused)),
        PressError::Fire(refused)
        | PressError::Launch(refused)
        | PressError::Cancel(refused)
        | PressError::Switch(refused)
        | PressError::SetParam(refused) => refusal_in_full(outer, refused),
        _ => None,
    }
}

/// `reasons` in one sentence, all of them, as the library tells the first
/// three of a kind ([`told_together`](petritype::told_together)): `None`
/// where that tells them all.
fn in_full<K: PartialEq>(reasons: Vec<(K, String)>) -> Option<String> {
    let counted = reasons
        .iter()
        .any(|(kind, _)| reasons.iter().filter(|(other, _)| other == kind).count() > 3);
    counted.then(|| joined(reasons.iter().map(|(_, words)| words.as_str())))
}

/// `reasons` in one sentence, `; also, ` between them, each but the last
/// less a full stop that ends it, as the libraries write them.
pub(crate) fn joined<'a>(reasons: impl IntoIterator<Item = &'a str>) -> String {
    let mut text = String::new();
    for reason in reasons {
        if !text.is_empty() {
            text.truncate(text.strip_suffix('.').unwrap_or(&text).len());
            text.push_str(ALSO);
        }
        text.push_str(reason);
    }
    text
}

/// What the libraries write between the reasons of one refusal.
pub(crate) const ALSO: &str = "; also, ";

/// What `error` says, a press of a control of `outer` refused: the net's
/// refusal as [`refusal`] says it, and a control's own in its own words.
pub(crate) fn press_refusal(outer: &Net, error: &PressError) -> String {
    match error {
        PressError::Write(refused) => write_refusal(outer, refused),
        PressError::Fire(refused)
        | PressError::Launch(refused)
        | PressError::Cancel(refused)
        | PressError::Switch(refused)
        | PressError::SetParam(refused) => refusal(outer, outer, refused),
        other => other.to_string(),
    }
}

/// What a control's write into `outer` is refused for, every reason, the
/// first in the words it has alone and each other after `; also, `, of one
/// kind the first three and how many more, as a runner says them: each net
/// they name named as the wire names it.
fn write_refusal(outer: &Net, refused: &NetError) -> String {
    petritype::told_together(write_reasons(outer, refused))
}

/// Each reason of a write into `outer` refused, with its kind, in its words:
/// the first in the words it has alone.
fn write_reasons(outer: &Net, refused: &NetError) -> Vec<(petritype::ReasonKind, String)> {
    let mut name = |mention: petritype::NetMention<'_>| {
        let named = Named::of_mention(outer, mention.id, mention.name);
        if mention.again {
            named.again()
        } else {
            named.to_string()
        }
    };
    refused
        .reasons()
        .enumerate()
        .map(|(at, reason)| {
            let words = reason.reason_naming(at > 0, (outer.id(), None), &mut name);
            (reason.reason_kind(), words)
        })
        .collect()
}

/// What a launching call, `act`, says where the net's own code panicked
/// before any launch, a guard, a filter or a priority function, whose panic
/// the library lets go on: the Rust runner's words, which it answers
/// `net_function_failed` with, or stops its run with. `act` is the runner's
/// name for the call: `a firing`, `a step`, `the run's next firing`, `a
/// launch`, or a press's ([`press_act`]).
pub(crate) fn panicked(act: &str, payload: &(dyn std::any::Any + Send)) -> String {
    format!(
        "{act} met an error before any launch: the net's own code panicked: {}",
        panic_words(payload)
    )
}

/// What the catch-up of a frame says where the net's own code panicked as
/// it landed what had returned, an observer's say: the Rust runner's words,
/// which it stops its run with.
pub(crate) fn landing_panicked(payload: &(dyn std::any::Any + Send)) -> String {
    format!(
        "the net's own code panicked landing a firing: {}",
        panic_words(payload)
    )
}

/// The runner's name for a press of the control `control` that fires,
/// launches or cancels, for [`panicked`].
pub(crate) fn press_act(control: &str) -> String {
    format!("a press of {control:?}")
}

/// What a press of the control `control` says where its own function
/// panicked, or a call that function's command made and that launches and
/// cancels nothing: the Rust runner's words, which it answers `internal`
/// with.
pub(crate) fn press_panicked(control: &str, payload: &(dyn std::any::Any + Send)) -> String {
    format!("control {control:?} panicked: {}", panic_words(payload))
}

/// A panic's words, as the Rust runner reads them.
fn panic_words(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(words) = payload.downcast_ref::<&'static str>() {
        (*words).to_owned()
    } else if let Some(words) = payload.downcast_ref::<String>() {
        words.clone()
    } else {
        "panic payload of unknown type".to_owned()
    }
}

/// The nets the library's words for `free`, a token in use that `holder`
/// holds, name, each with the words just before it: where the holder is a
/// firing in flight, reserved or between tries in a net the token carries,
/// that net, ` in net "NetId(9)"`, and where it is deeper, the net the token
/// carries, `, a net inside net "Ship"`; where it reads the token across a
/// port, the subnet, ` of net "Desk"`. None where the holder is in the net of the
/// transition that waits, or where no path, or one to no net, leads to it.
fn holder_nets<'a>(
    asked: &'a Net,
    free: &FreeTokenWaiting,
    holder: &WaitingHolder,
) -> Vec<(&'static str, &'a Net)> {
    let here = free.path.len();
    let Some(path) = holder.path.as_deref() else {
        return Vec::new();
    };
    let Some(nets) = along(asked, path).filter(|nets| nets.len() > here) else {
        return Vec::new();
    };
    match holder.state {
        HolderState::InFlight | HolderState::Reserved | HolderState::BetweenTries => {
            let busy = nets[nets.len() - 1];
            // The net the token carries is the one its token's step leads
            // to, after a step into a subnet where the token is at a port.
            let carrier = path[here..]
                .iter()
                .position(|step| matches!(step, PathStep::Token { .. }))
                .map(|at| nets[here + at])
                .filter(|carrier| carrier.id() != busy.id());
            std::iter::once(("in ", busy))
                .chain(carrier.map(|carrier| ("inside ", carrier)))
                .collect()
        }
        _ => vec![("of ", nets[here])],
    }
}

/// What the net `asked` waits for, in words: the library's, each net that
/// they name named as the wire names it: the net a free token's holder is
/// in, and the net of a firing that holds the net something is due in.
pub(crate) fn waiting(asked: &Net, waiting: &Waiting) -> String {
    let words = waiting.words();
    let nets = match waiting {
        Waiting::FreeToken(free) => match &free.holder {
            Some(holder) => holder_nets(asked, free, holder),
            None => Vec::new(),
        },
        Waiting::Clock(clock) => clock
            .holder
            .as_ref()
            .and_then(|holder| along(asked, holder.path.as_deref()?))
            .map(|nets| vec![("of ", nets.last().copied().unwrap_or(asked))])
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    renamed(words, &nets, asked.id())
}

/// Where a failure's text has a net yet to be named: these two around the
/// net's number among those the drain met, from the Unicode private use
/// area, which no message is written with.
const MARK: (char, char) = ('\u{e000}', '\u{e001}');

/// Every event `outer` has logged since the last drain, the text of each
/// failure written for a reader outside the process, each net it names
/// named as the wire names it ([`Net::drain_events_naming`]). The net is
/// not to be read while it drains, so each net is marked there and named
/// once the drain has ended: one that has left the tree by then is said
/// not loaded.
pub(crate) fn drain(outer: &mut Net) -> Vec<Event> {
    let mut met: Vec<Met> = Vec::new();
    let mut events = outer.drain_events_naming(|mention| {
        met.push((mention.id, mention.name.map(str::to_owned), mention.again));
        format!("{}{}{}", MARK.0, met.len() - 1, MARK.1)
    });
    if met.is_empty() {
        return events;
    }
    let names: Vec<String> = met.iter().map(|met| met_name(outer, met)).collect();
    for event in &mut events {
        if let Some(error) = failure_text(event) {
            *error = filled(error, &names);
        }
    }
    events
}

/// One net a failure's text names, as the drain met it: its id, where the
/// failure knew it, the library's name for it, and whether the text has
/// named it already.
type Met = (Option<NetId>, Option<String>, bool);

/// How the text names the net `met`, of a failure of the tree `outer`
/// heads: in full, or as a net named already is named again.
fn met_name(outer: &Net, (id, name, again): &Met) -> String {
    let named = Named::of_mention(outer, *id, name.as_deref());
    if *again {
        named.again()
    } else {
        named.to_string()
    }
}

/// The error text of the failure `event` is, or wraps at any depth.
fn failure_text(event: &mut Event) -> Option<&mut String> {
    match event {
        Event::Failed { error, .. } | Event::TryFailed { error, .. } => Some(error),
        Event::FunctionReturned { error, .. } => error.as_mut(),
        Event::Nested { event, .. } | Event::Subnet { event, .. } => failure_text(event),
        _ => None,
    }
}

/// `text` with each mark ([`MARK`]) written as the name of that number
/// among `names`.
fn filled(text: &str, names: &[String]) -> String {
    let mut said = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(MARK.0) {
        let after = &rest[at + MARK.0.len_utf8()..];
        let name = after
            .split_once(MARK.1)
            .and_then(|(number, tail)| Some((names.get(number.parse::<usize>().ok()?)?, tail)));
        match name {
            Some((name, tail)) => {
                said.push_str(&rest[..at]);
                said.push_str(name);
                rest = tail;
            }
            None => {
                said.push_str(&rest[..at + MARK.0.len_utf8()]);
                rest = after;
            }
        }
    }
    said.push_str(rest);
    said
}

// With `serde`, which the templates these tests build nets by need.
#[cfg(all(test, feature = "serde"))]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    use petritype::control::{Control, Value};
    use petritype::{Clock, Launch, Lent, NetBuilder, Priority, TakeArc, Timing};
    use petritype_runner::{Input, NetEntry};
    use serde_json::json;

    use super::*;
    use crate::gate::Gate;
    use crate::reader::{NetView, PressAnswer, PressStatus};
    use crate::remote::testing::{SharedRunner, live_on};
    use crate::remote::{Outcome, RemoteNet, Transport, TransportError};

    /// How long a test waits for a transition function's return before it
    /// gives up.
    const PATIENCE: Duration = Duration::from_secs(20);

    /// Where the clocks of these tests stand.
    const START: &str = "2030-01-01T00:00:00.000Z";

    /// [`START`] as an instant.
    fn start() -> petritype::SystemTime {
        crate::clock::parse(START).expect("an instant")
    }

    /// `build`'s net, built by the template `template` where one is given,
    /// which names it, and else bare.
    fn from(
        template: Option<&'static str>,
        build: impl Fn() -> Net + Send + Sync + 'static,
    ) -> Net {
        let Some(template) = template else {
            return build();
        };
        let mut templates = petritype::Templates::new();
        templates.register(template, move |_: &petritype::Params| {
            Ok::<_, petritype::BuildError>(build())
        });
        templates
            .build(template, &petritype::Params::new())
            .expect("the template builds")
    }

    /// How the wire names the inner net `nested_id` that `template` built,
    /// or none did.
    fn wire_name(template: Option<&str>, nested_id: &str) -> String {
        match template {
            Some(template) => format!("net {template:?} (nested_id {nested_id})"),
            None => format!("the net with nested_id {nested_id}"),
        }
    }

    /// The nested id of the net the one token of `place` carries, as the
    /// viewer reads it from either source.
    fn carried(view: &NetView, place: &str) -> String {
        let place = view
            .places()
            .into_iter()
            .find(|each| each.name == place)
            .expect("the place")
            .id;
        let token = view.tokens(place)[0];
        view.inner_nets(place, token).expect("its nets")[0]
            .nested_id
            .clone()
    }

    /// The net the one token of `place` of `net` carries.
    fn carried_net<'a>(net: &'a Net, place: &str) -> &'a Net {
        let place = net.place_named(place).expect("the place");
        let token = net.tokens(place).next().expect("its token").0;
        net.nested(place, token).expect("its nets")[0].1
    }

    /// `act` on the net the one token of `place` of `net` carries.
    fn within<R>(net: &mut Net, place: &str, act: impl FnOnce(&mut Net) -> R) -> R {
        let place = net.place_named(place).expect("the place");
        let token = net.tokens(place).next().expect("its token").0;
        net.nested_scope(place, token, |nets| act(&mut *nets[0].1))
            .expect("the net inside")
    }

    /// The Rust runner's state machine, its `load` asking for a clock that
    /// stands still at [`START`].
    struct StandingStill(SharedRunner);

    impl Transport for StandingStill {
        fn send(&mut self, line: &str) -> Result<(), TransportError> {
            let mut value: serde_json::Value =
                serde_json::from_str(line).map_err(|error| TransportError(error.to_string()))?;
            if value["method"] == "load" {
                value["params"]["clock"] = json!({"kind": "simulated", "start": START});
            }
            self.0.send(&value.to_string())
        }

        fn receive(&mut self) -> Result<Vec<String>, TransportError> {
            self.0.receive()
        }
    }

    /// A net loaded as `twin` on the Rust runner's state machine, on a
    /// clock standing still at [`START`], and the remote net live on it.
    struct OnRunner {
        runner: SharedRunner,
        heard: Receiver<()>,
        remote: RemoteNet,
        asked: u64,
    }

    impl OnRunner {
        /// The runner carrying what `build` builds.
        fn carrying(build: impl Fn() -> Net + Send + Sync + 'static) -> OnRunner {
            let entry = NetEntry::new("twin", move |_: &petritype_runner::Params| Ok(build()));
            let (runner, heard) = SharedRunner::carrying(vec![entry]);
            let mut remote =
                RemoteNet::connect(StandingStill(runner.clone()), Some("twin"), json!({}));
            for _ in 0..5 {
                remote.pump();
            }
            assert!(remote.is_live(), "{}", remote.status());
            OnRunner {
                runner,
                heard,
                remote,
                asked: 0,
            }
        }

        /// Sends `method` through the remote net and reads what it brings.
        fn ask(&mut self, method: &str, params: serde_json::Value) {
            self.remote.request(method, params).expect("sent");
            self.remote.pump();
        }

        /// The runner's answer to `method`, a request that changes nothing,
        /// sent beside the remote net: its result, or its error's code and
        /// message.
        fn answer(
            &mut self,
            method: &str,
            params: serde_json::Value,
        ) -> Result<serde_json::Value, (String, String)> {
            self.remote.pump();
            self.asked += 1;
            let id = format!("beside-{}", self.asked);
            let mut pipe = self.runner.clone();
            pipe.send(&json!({"id": id, "method": method, "params": params}).to_string())
                .expect("the runner takes it");
            let answer = pipe
                .receive()
                .expect("the runner writes")
                .iter()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .find(|answer| answer["id"] == id.as_str())
                .expect("its answer");
            match answer.get("error") {
                Some(error) => Err((
                    error["code"].as_str().expect("a code").to_owned(),
                    error["message"].as_str().expect("a message").to_owned(),
                )),
                None => Ok(answer["result"].clone()),
            }
        }

        /// What the runner's net waits for, as a reader that joins now
        /// reads it from its state: the status line's words.
        fn waits_for(&mut self) -> Option<String> {
            let state = self.answer("get_state", json!({})).expect("its state");
            let (joined, _handle) = live_on(state);
            joined
                .waiting_at(crate::clock::now())
                .map(|waits| waits.words)
        }

        /// The reason a press of `control` is refused with, and its code.
        fn press_refused(&mut self, control: &str) -> (String, String) {
            self.ask("press", json!({"control": control}));
            let answered = self
                .remote
                .take_outcomes(|outcome| matches!(outcome, Outcome::Press { .. }));
            match answered.as_slice() {
                [
                    Outcome::Press {
                        status: PressStatus::Error(code),
                        reason: Some(reason),
                        ..
                    },
                ] => (code.clone(), reason.clone()),
                other => panic!("not one press refused: {other:?}"),
            }
        }

        /// The text of the one failure among the events the remote net has
        /// for the view.
        fn failure(&mut self) -> String {
            failure_of(self.remote.drain_events())
        }

        /// Waits for a transition function's return and tells the runner
        /// of it, as its loop does.
        fn returned(&mut self) {
            self.heard
                .recv_timeout(PATIENCE)
                .expect("a transition function returns");
            self.runner.feed(Input::Returned);
            self.remote.pump();
        }
    }

    /// The text of the one failed firing among `events`.
    fn failure_of(events: Vec<Event>) -> String {
        let mut failed = events.into_iter().filter_map(|event| match event {
            Event::Failed { error, .. } => Some(error),
            _ => None,
        });
        let error = failed.next().expect("a failed firing");
        assert_eq!(failed.next(), None, "one failure");
        error
    }

    /// `Yard`, whose token carries a ship, built by `template` where one is
    /// given, and `Unload`, inline and due twenty seconds on, which would
    /// take it and which the control `unload` fires. The ship's `Inspect`
    /// takes its hold in two tries twenty seconds apart, declining the first
    /// and waiting at `gate` in the second, so that a firing stays in
    /// flight inside between a runner's requests.
    fn harbour(template: Option<&'static str>, gate: &Gate) -> Net {
        let gate = gate.clone();
        let ship = from(template, move || {
            let mut b = NetBuilder::new();
            let hold = b.place::<u32>("Hold");
            b.seed(hold, [1]);
            let (called, gate) = (AtomicBool::new(false), gate.clone());
            b.transition(
                "Inspect",
                (TakeArc::new(hold).named("hold"),),
                (),
                move |_: Lent<u32>| {
                    if !called.swap(true, Ordering::SeqCst) {
                        return Err(std::fmt::Error);
                    }
                    gate.wait();
                    Ok(())
                },
            )
            .tries(2)
            .wait_between_tries(Timing::after(Duration::from_secs(20)));
            b.build().expect("a ship")
        });
        let mut b = NetBuilder::new();
        b.clock(Clock::simulated(start()));
        let yard = b.place_nested::<Net>("Yard");
        b.seed(yard, [ship]);
        let unload = b
            .transition(
                "Unload",
                (TakeArc::new(yard).named("ship"),),
                (),
                |_: Lent<Net>| (),
            )
            .inline()
            .timing(Timing::after(Duration::from_secs(20)))
            .id();
        b.control(Control::fire("unload", "Unload", unload));
        b.build().expect("a yard")
    }

    /// A net in process and on the Rust runner with the second try of a
    /// firing in flight in a net a token carries says the same of it,
    /// whichever the viewer reads: what the net waits for, and why a press
    /// that would take the token is refused, the runner's after the press it
    /// names. Each names the net as the wire does, by its nested id, with
    /// the template that built it where one did.
    #[test]
    fn a_firing_in_flight_in_a_tokens_net_is_said_alike_in_process_and_by_the_runner() {
        for template in [None, Some("Ship")] {
            let gate = Gate::default();
            let mut net = harbour(template, &gate);
            let held = gate.clone();
            let mut runner = OnRunner::carrying(move || harbour(template, &held));

            // In process: a deep step's first try declines within the call,
            // the clock moves to the second, and the catch-up launches it.
            net.fire_with(None, Launch::WAIT)
                .expect("a deep step")
                .expect("Inspect's first try");
            net.advance().expect("the second try's instant");
            net.catch_up_deep().expect("the second try is launched");
            // On the runner: the same, the second try launched by a tick.
            let ship = carried(&NetView::of_remote(&runner.remote), "Yard");
            runner.ask("fire", json!({}));
            runner.ask("advance", json!({}));
            runner.runner.feed(Input::Tick);
            runner.remote.pump();

            let waits = |net: &str| {
                format!(
                    "transition \"Unload\" waits for a free token: a firing of transition \
                     \"Inspect\" is in flight in {net}, which a token it would take at place \
                     \"Yard\" carries, until it lands, and every arc passes over a token whose \
                     net, at any depth, has a firing in flight, so that the firing lands in a \
                     net no firing of the net around it has. Fire it again once that firing has \
                     landed"
                )
            };
            let local = carried(&NetView::of_local(&net), "Yard");
            assert_eq!(
                NetView::of_local(&net).waiting().map(|waits| waits.words),
                Some(waits(&wire_name(template, &local))),
                "in process, {template:?}"
            );
            assert_eq!(
                runner.waits_for(),
                Some(waits(&wire_name(template, &ship))),
                "the runner, {template:?}"
            );

            // A press refused says it in the words of what the net waits for.
            let pressed = net.press("unload", Value::None);
            let answer = PressAnswer::of_local(&net, "unload", &pressed);
            assert_eq!(
                answer.line.as_ref().map(|line| line.text()).as_deref(),
                Some(
                    "Unload waits for a free token: a token at Yard carries a net with a firing \
                     of Inspect in flight"
                ),
                "the status line's, from its fields"
            );
            assert_eq!(
                (answer.status, answer.reason),
                (
                    PressStatus::Error("carrier_busy".to_owned()),
                    Some(waits(&wire_name(template, &local)))
                ),
                "in process, {template:?}"
            );
            assert_eq!(
                runner.press_refused("unload"),
                (
                    "carrier_busy".to_owned(),
                    format!(
                        "a press of \"unload\" is refused: {}",
                        waits(&wire_name(template, &ship))
                    )
                ),
                "the runner, {template:?}"
            );

            gate.open();
            runner.returned();
        }
    }

    /// `Yard`, whose token carries a ship, built by `template` where one is
    /// given, and `Unload`, inline, which would take it for an order, none
    /// there yet, and which the control `unload` fires. The ship's `Inspect`
    /// declines its first try and waits twenty seconds for its second.
    /// `Sound` waits at `gate` in its function.
    fn pier(template: Option<&'static str>, gate: &Gate) -> Net {
        let gate = gate.clone();
        let ship = from(template, || {
            let mut b = NetBuilder::new();
            let hold = b.place::<u32>("Hold");
            b.seed(hold, [1]);
            b.transition(
                "Inspect",
                (TakeArc::new(hold).named("hold"),),
                (),
                |_: Lent<u32>| -> Result<(), std::fmt::Error> { Err(std::fmt::Error) },
            )
            .inline()
            .tries(2)
            .wait_between_tries(Timing::after(Duration::from_secs(20)));
            b.build().expect("a ship")
        });
        let mut b = NetBuilder::new();
        b.exposed();
        b.clock(Clock::simulated(start()));
        let yard = b.place_nested::<Net>("Yard");
        b.seed(yard, [ship]);
        let orders = b.place::<u32>("Orders");
        b.serializable(orders);
        let unload = b
            .transition(
                "Unload",
                (
                    TakeArc::new(yard).named("ship"),
                    TakeArc::new(orders).named("order"),
                ),
                (),
                |_: Lent<Net>, _: Lent<u32>| (),
            )
            .inline()
            .id();
        let horn = b.place::<u32>("Horn");
        b.seed(horn, [1]);
        b.transition(
            "Sound",
            (TakeArc::new(horn).named("horn"),),
            (),
            move |_: Lent<u32>| gate.wait(),
        );
        b.control(Control::fire("unload", "Unload", unload));
        b.build().expect("a yard")
    }

    /// A firing between tries in a net a token carries is said so, not
    /// reserved, alike in process and by the runner: where a press that would
    /// take the token is refused and, a firing elsewhere in flight, in what
    /// the net waits for, naming the net as the wire does, and in the status
    /// line's words.
    #[test]
    fn a_firing_between_tries_in_a_tokens_net_is_said_alike_in_process_and_by_the_runner() {
        for template in [None, Some("Ship")] {
            let gate = Gate::default();
            let mut net = pier(template, &gate);
            let held = gate.clone();
            let mut runner = OnRunner::carrying(move || pier(template, &held));
            let sound = net.transition_named("Sound").expect("Sound");
            net.fire(sound).expect("Sound fires").expect("named");
            runner.ask("fire", json!({"transition": "Sound"}));
            net.fire(None).expect("a deep step").expect("Inspect");
            let orders = net.place_ref::<u32>("Orders").expect("Orders");
            net.put(orders, 1);
            runner.ask("fire", json!({}));
            runner.ask("inject", json!({"place": "Orders", "token": 1}));

            let local = wire_name(template, &carried(&NetView::of_local(&net), "Yard"));
            let ship = wire_name(
                template,
                &carried(&NetView::of_remote(&runner.remote), "Yard"),
            );
            let waits = NetView::of_local(&net).waiting().expect("Unload waits");
            assert!(
                waits.words.starts_with(&format!(
                    "transition \"Unload\" waits for a free token: a firing of transition \
                     \"Inspect\" is between tries in {local}, which a token it would take"
                )),
                "{}",
                waits.words
            );
            assert_eq!(
                runner.waits_for(),
                Some(waits.words.replace(&local, &ship)),
                "{template:?}"
            );
            assert_eq!(
                waits.said(start(), 1000).line.text(),
                "waiting: Unload waits for a free token: token 0 at Yard, which it would take, \
                 carrying a net with firing 1 of Inspect between tries in Yard/#0/",
                "{template:?}"
            );

            let pressed = net.press("unload", Value::None);
            let answer = PressAnswer::of_local(&net, "unload", &pressed);
            assert_eq!(
                answer.line.as_ref().map(|line| line.text()).as_deref(),
                Some(
                    "Unload waits for a free token: a token at Yard carries a net with a firing \
                     of Inspect between tries"
                ),
                "the status line's, from its fields"
            );
            let reason = answer.reason.expect("a reason");
            assert!(
                reason.contains(&format!(
                    "a firing of transition \"Inspect\" is between tries in {local}, which a \
                     token it would take at place \"Yard\" carries"
                )),
                "{reason}"
            );
            assert_eq!(
                runner.press_refused("unload"),
                (
                    "carrier_busy".to_owned(),
                    format!(
                        "a press of \"unload\" is refused: {}",
                        reason.replace(&local, &ship)
                    )
                ),
                "{template:?}"
            );
            gate.open();
        }
    }

    /// `Dock`, which keeps one boat and has one, its net built by
    /// `template` where one is given and holding a `Work` that waits for
    /// its launch; `Look`, which reads the boat for a ticket and waits for
    /// its launch, four at once; and the control `send`, which would remove
    /// the boat.
    fn dock(template: Option<&'static str>) -> Net {
        use petritype::{Command, ReadArc};
        let boat = from(template, || {
            let mut b = NetBuilder::new();
            let jobs = b.place::<u32>("Jobs");
            b.seed(jobs, [1]);
            b.transition(
                "Work",
                (TakeArc::new(jobs).named("job"),),
                (),
                |_: Lent<u32>| (),
            )
            .waits_for_launch();
            b.build().expect("a boat")
        });
        let mut b = NetBuilder::new();
        b.exposed();
        let dock = b.place_nested::<Net>("Dock");
        b.minimum(dock, 1);
        b.seed(dock, [boat]);
        let tickets = b.place::<u32>("Tickets");
        b.serializable(tickets);
        b.transition(
            "Look",
            (
                TakeArc::new(tickets).named("ticket"),
                ReadArc::new(dock).named("boat"),
            ),
            (),
            |_: Lent<u32>, _: &Net| (),
        )
        .waits_for_launch()
        .auto_concurrency(4);
        b.control(Control::button("send", "Send", move |_, net: &Net| {
            Ok(net
                .tokens(dock.id())
                .next()
                .map(|(boat, _)| Command::remove(dock, boat)))
        }));
        b.build().expect("a dock")
    }

    /// A press whose write is refused for several reasons is said with every
    /// one, in process in the words of the runner, of one kind the first
    /// three and how many more, each net named as the wire names it; and
    /// answered with the first one's code.
    #[test]
    fn a_press_refused_for_several_reasons_says_each_as_the_runner_does() {
        for template in [None, Some("Boat")] {
            let mut net = dock(template);
            let mut runner = OnRunner::carrying(move || dock(template));
            // Work is reserved in the boat, then four firings read it.
            net.fire(None).expect("a deep step").expect("Work");
            runner.ask("fire", json!({}));
            let tickets = net.place_ref::<u32>("Tickets").expect("Tickets");
            let look = net.transition_named("Look").expect("Look");
            for ticket in 0..4_u32 {
                net.put(tickets, ticket);
                net.fire(look).expect("Look fires").expect("reserved");
                runner.ask("inject", json!({"place": "Tickets", "token": ticket}));
                runner.ask("fire", json!({"transition": "Look"}));
            }
            let local = wire_name(template, &carried(&NetView::of_local(&net), "Dock"));
            let boat = wire_name(
                template,
                &carried(&NetView::of_remote(&runner.remote), "Dock"),
            );

            let pressed = net.press("send", Value::None);
            let answer = PressAnswer::of_local(&net, "send", &pressed);
            assert_eq!(answer.line, None, "the whole sentence is shown");
            let full = answer.full.clone();
            let reads = |firing: u64| {
                format!("firing {firing} of transition \"Look\" reads token 0, until it lands")
            };
            let said = |net: &str| {
                format!(
                    "place \"Dock\" keeps 1, and it would be left with 0 of the 1 present; also, \
                     {}; also, {}; also, {}, and 1 more; also, token 0 carries {net}, and firing \
                     1 of its transition \"Work\" is reserved",
                    reads(1),
                    reads(2),
                    reads(3)
                )
            };
            assert_eq!(
                (answer.status, answer.reason),
                (
                    PressStatus::Error("below_minimum".to_owned()),
                    Some(said(&local))
                ),
                "in process, {template:?}"
            );
            // For the log, the fourth reader too, counted in the sentence.
            let whole = |net: &str| {
                Some(said(net).replace(", and 1 more", &format!("; also, {}", reads(4))))
            };
            assert_eq!(full, whole(&local), "in process, {template:?}");
            runner.ask("press", json!({"control": "send"}));
            let answered = runner
                .remote
                .take_outcomes(|outcome| matches!(outcome, Outcome::Press { .. }));
            let [Outcome::Press { full, .. }] = answered.as_slice() else {
                panic!("not one press: {answered:?}");
            };
            assert_eq!(full, &whole(&boat), "the runner, {template:?}");
            assert_eq!(
                runner.press_refused("send"),
                ("below_minimum".to_owned(), said(&boat)),
                "the runner, {template:?}"
            );
        }
    }

    /// The state of a net inside that a firing holds, a firing reserved in
    /// it, waits for the firing that holds it and names no token (protocol §5
    /// `waiting`), and is read.
    #[test]
    fn the_state_of_a_net_a_firing_holds_is_read() {
        let mut runner = OnRunner::carrying(|| dock(None));
        runner.ask("fire", json!({}));
        runner.ask("inject", json!({"place": "Tickets", "token": 1}));
        runner.ask("fire", json!({"transition": "Look"}));
        let boat = carried(&NetView::of_remote(&runner.remote), "Dock");
        let state = runner
            .answer("get_state", json!({"nested_id": boat}))
            .expect("the boat's state");
        assert_eq!(state["waiting"]["kind"], "held", "{state}");
        let read: crate::remote::wire::State =
            crate::remote::wire::decode("get_state", state).expect("read");
        let waiting = read.waiting.expect("the boat waits");
        assert!(waiting.token.is_none(), "{waiting:?}");
        assert_eq!(
            waiting
                .holder
                .map(|holder| (holder.transition, holder.state)),
            Some(("Look".to_owned(), "reads".to_owned()))
        );
    }

    /// `Posts`, whose token carries a post, built by `template` where one
    /// is given, encapsulated, its `Inbox` a port and its `Ledger` not;
    /// and `Forge`, inline, which writes into the ledger of the post it
    /// holds, and so fails.
    fn office(template: Option<&'static str>) -> Net {
        let post = from(template, || {
            let mut b = NetBuilder::new();
            let inbox = b.place::<String>("Inbox");
            b.place::<String>("Ledger");
            b.port(inbox);
            b.build().expect("a post")
        });
        let mut b = NetBuilder::new();
        let orders = b.place::<String>("Orders");
        let posts = b.place_nested::<Net>("Posts");
        b.seed(orders, ["IOU".to_owned()]);
        b.seed(posts, [post]);
        b.transition(
            "Forge",
            (
                TakeArc::new(orders).named("orders"),
                TakeArc::new(posts).named("post"),
            ),
            (posts.named("posts").passing_on("post"),),
            |order: Lent<String>, post: Lent<Net>| -> Result<_, NetError> {
                let ledger = post.place_ref::<String>("Ledger").expect("a post");
                post.net().put(ledger, (*order).clone())?;
                Ok((post.pass_on(),))
            },
        )
        .inline();
        b.build().expect("an office")
    }

    /// A firing that fails with a refusal of the library's is told with the
    /// same text in process and by the runner: every reason the write is
    /// refused for, the net each names as the wire names it, where the
    /// library's own message says its template alone or its id.
    #[test]
    fn a_failed_firings_text_is_the_same_in_process_and_from_the_runner() {
        use bevy::ecs::system::RunSystemOnce;
        for template in [None, Some("Post")] {
            let mut net = office(template);
            net.record_events(true);
            let mut runner = OnRunner::carrying(move || office(template));
            let failed = |net: &str| {
                format!(
                    "cannot put a token into \"Ledger\" from outside {net}, which is \
                     encapsulated: from outside it, tokens are written only at its ports, and \
                     \"Ledger\" is not one. Mark the place as a port, start the net with the \
                     token in its definition, or declare the net exposed; also, the arc that \
                     hands the transition function {net} does not name place \"Ledger\" in its \
                     reaching, and a transition function changes only the places its arc \
                     reaches. Name it there, .reaching([\"Ledger\"]), beside any place the arc \
                     names already"
                )
            };

            let forge = net.transition_named("Forge").expect("Forge");
            net.fire_with(forge, Launch::WAIT)
                .expect("Forge launches")
                .expect("named");
            let local = carried(&NetView::of_local(&net), "Posts");
            let mut world = bevy::prelude::World::new();
            world.insert_resource(crate::mirror::NetRes(net));
            let events = world
                .run_system_once(|mut net: crate::reader::NetEvents| net.drain())
                .expect("the system runs");
            assert_eq!(
                failure_of(events),
                failed(&wire_name(template, &local)),
                "in process, {template:?}"
            );

            let post = carried(&NetView::of_remote(&runner.remote), "Posts");
            runner.ask("fire", json!({"transition": "Forge"}));
            assert_eq!(
                runner.failure(),
                failed(&wire_name(template, &post)),
                "the runner, {template:?}"
            );
        }
    }

    /// `Tills`, whose token carries a till, built by `template` where one
    /// is given, on a clock standing still at [`START`]: the till's `Ring`
    /// is due ten seconds on, and its `Rest` waits for its launch. The
    /// net's own `Count` does not.
    fn tills(template: Option<&'static str>) -> Net {
        let till = from(template, || {
            let mut b = NetBuilder::new();
            let bell = b.place::<u32>("Bell");
            b.seed(bell, [1]);
            let take = || (TakeArc::new(bell).named("bell"),);
            b.transition("Ring", take(), (), |_: Lent<u32>| ())
                .inline()
                .timing(Timing::after(Duration::from_secs(10)));
            b.transition("Rest", take(), (), |_: Lent<u32>| ())
                .inline()
                .waits_for_launch();
            b.build().expect("a till")
        });
        let mut b = NetBuilder::new();
        b.clock(Clock::simulated(start()));
        let tills = b.place_nested::<Net>("Tills");
        let coins = b.place::<u32>("Coins");
        b.seed(tills, [till]);
        b.transition(
            "Count",
            (TakeArc::new(coins).named("coin"),),
            (),
            |_: Lent<u32>| (),
        )
        .inline();
        b.build().expect("tills")
    }

    /// The net's refusals that name a net are said in process as the
    /// runner sends them, the runner's after the request it names: a clock
    /// asked past a transition due in a net inside, and a launch in a net
    /// inside with nothing reserved. Only the net the viewer was given is
    /// named otherwise, which a runner names as it was loaded.
    #[test]
    fn a_refusal_that_names_a_net_is_said_in_process_as_the_runner_sends_it() {
        for template in [None, Some("Till")] {
            let mut net = tills(template);
            let mut runner = OnRunner::carrying(move || tills(template));
            let local = carried(&NetView::of_local(&net), "Tills");
            let till = carried(&NetView::of_remote(&runner.remote), "Tills");

            let due = |net: &str| {
                format!(
                    "the clock stands still, and transition \"Ring\" in {net}, which token 0 at \
                     place \"Tills\" carries, is due to fire at 2030-01-01T00:00:10.000Z, before \
                     the instant asked: advance to that first, and it happens when its net next \
                     chooses"
                )
            };
            let refused = net
                .advance_to(start() + Duration::from_secs(30))
                .expect_err("Ring is due first");
            assert_eq!(
                refusal(&net, &net, &refused),
                due(&wire_name(template, &local)),
                "in process, {template:?}"
            );
            assert_eq!(
                runner.answer("advance", json!({"to": "2030-01-01T00:00:30.000Z"})),
                Err(("due_first".to_owned(), due(&wire_name(template, &till)))),
                "the runner, {template:?}"
            );

            let none = |net: &str| {
                format!(
                    "transition \"Rest\" of {net} has no firing reserved; a launch launches a \
                     firing that waits for it"
                )
            };
            let refused = within(&mut net, "Tills", |till| {
                let rest = till.transition_named("Rest").expect("Rest");
                till.launch(rest, Value::None)
                    .expect_err("nothing reserved")
            });
            let asked = carried_net(&net, "Tills");
            assert_eq!(
                refusal(&net, asked, &refused),
                none(&wire_name(template, &local)),
                "in process, {template:?}"
            );
            assert_eq!(
                runner.answer("launch", json!({"nested_id": till, "transition": "Rest"})),
                Err((
                    "not_reserved".to_owned(),
                    format!(
                        "launching \"Rest\" is refused: {}",
                        none(&wire_name(template, &till))
                    )
                )),
                "the runner, {template:?}"
            );

            let chosen = |net: &str| {
                format!(
                    "transition \"Count\" of {net} does not wait for its launch; its firings \
                     launch as they are chosen"
                )
            };
            let count = net.transition_named("Count").expect("Count");
            let refused = net
                .launch(count, Value::None)
                .expect_err("Count does not wait for its launch");
            assert_eq!(
                refusal(&net, &net, &refused),
                chosen("the net in process"),
                "in process, {template:?}"
            );
            assert_eq!(
                runner.answer("launch", json!({"transition": "Count"})),
                Err((
                    "not_reserved".to_owned(),
                    format!("launching \"Count\" is refused: {}", chosen("net \"twin\""))
                )),
                "the runner, {template:?}"
            );
        }
    }

    /// `Stop`, whose one token carries a bus built by `template` where one
    /// is given, its port `Seats` full at a capacity of 1; and `Board`, which
    /// would take a rider and the bus and seat the rider, its arc reaching
    /// `Seats`, so that it has no room for it.
    fn full_bus(template: Option<&'static str>) -> Net {
        use petritype::{PassOn, Reach};
        let bus = from(template, || {
            let mut b = NetBuilder::new();
            let seats = b.place::<String>("Seats");
            b.port(seats);
            b.capacity(seats, 1);
            b.seed(seats, ["Cy".to_owned()]);
            b.build().expect("a bus")
        });
        let mut b = NetBuilder::new();
        let queue = b.place::<String>("Queue");
        let stop = b.place_nested::<Net>("Stop");
        let gone = b.place_nested::<Net>("Gone");
        b.seed(queue, ["Ada".to_owned()]);
        b.seed(stop, [bus]);
        b.transition(
            "Board",
            (
                TakeArc::new(queue).named("rider"),
                TakeArc::new(stop)
                    .reaching([Reach::new("Seats").passing_on("rider")])
                    .named("bus"),
            ),
            (gone.named("bus").passing_on("bus"),),
            |rider: Lent<String>, bus: Lent<Net>| -> Result<(PassOn<Net>,), NetError> {
                let seats = bus.place_ref::<String>("Seats").expect("seats");
                bus.net().put_lent(seats, rider)?;
                Ok((bus.pass_on(),))
            },
        )
        .inline();
        b.build().expect("a stop")
    }

    /// A fire refused for want of room in a net a token carries names that
    /// net as the wire does, in process as from the runner; and the status
    /// line, composed from the refusal's fields, names it so too.
    #[test]
    fn no_room_in_a_carried_net_names_that_net_as_the_runner_does() {
        for template in [None, Some("Bus")] {
            let mut net = full_bus(template);
            let mut runner = OnRunner::carrying(move || full_bus(template));
            let local = wire_name(template, &carried(&NetView::of_local(&net), "Stop"));
            let bus = wire_name(
                template,
                &carried(&NetView::of_remote(&runner.remote), "Stop"),
            );
            let stop = net.place_named("Stop").expect("Stop");
            let token = net.tokens(stop).next().expect("the bus").0.get();
            let full = |net: &str| {
                format!(
                    "transition \"Board\" is not enabled: no room in place \"Seats\" of {net}, \
                     which token {token} of place \"Stop\" carries: it has room for 0 and the \
                     firing needs 1"
                )
            };
            let board = net.transition_named("Board").expect("Board");
            let refused = net.fire(board).expect_err("the bus is full");
            assert_eq!(
                refusal(&net, &net, &refused),
                full(&local),
                "in process, {template:?}"
            );
            assert_eq!(
                runner
                    .answer("fire", json!({"transition": "Board"}))
                    .map_err(|(_, message)| message),
                Err(format!(
                    "firing \"Board\" by name is refused: {}",
                    full(&bus)
                )),
                "the runner, {template:?}"
            );
            assert_eq!(
                crate::marked::refusal_said(&net, &net, &refused)
                    .line
                    .text(),
                format!(
                    "Board is not enabled: no room in Seats of {local}, which token {token} at \
                     Stop carries, for 1: it has room for 0"
                ),
                "composed, {template:?}"
            );
        }
    }

    /// A cart whose wheel's priority is no number, so that no choice can
    /// be made in the wheel's net.
    fn cart(template: Option<&'static str>) -> Net {
        let wheel = from(template, || {
            let mut b = NetBuilder::new();
            let spokes = b.place::<u32>("Spokes");
            b.seed(spokes, [1]);
            b.transition(
                "Turn",
                (TakeArc::new(spokes).named("spokes"),),
                (),
                |_: Lent<u32>| (),
            )
            .priority(Priority::function("wobble", ("spokes",), |_: &u32| {
                f64::NAN
            }));
            b.build().expect("a wheel")
        });
        let mut b = NetBuilder::new();
        let wheels = b.place_nested::<Net>("Wheels");
        b.seed(wheels, [wheel]);
        b.build().expect("a cart")
    }

    /// A choice that cannot be made in a net inside names that net as the
    /// wire does, in process as from the runner.
    #[test]
    fn a_choice_that_fails_in_a_net_inside_names_the_net_as_the_runner_does() {
        for template in [None, Some("Wheel")] {
            let mut net = cart(template);
            let mut runner = OnRunner::carrying(move || cart(template));
            let nan = |net: &str| {
                format!(
                    "the priority of transition \"Turn\" inside {net} is NaN, which ranks \
                     neither above nor below any other, so no transition can be chosen by it. A \
                     priority is a finite number"
                )
            };
            let local = carried(&NetView::of_local(&net), "Wheels");
            let refused = net.fire(None).expect_err("no choice");
            assert_eq!(
                refusal(&net, &net, &refused),
                nan(&wire_name(template, &local)),
                "in process, {template:?}"
            );
            let wheel = carried(&NetView::of_remote(&runner.remote), "Wheels");
            assert_eq!(
                runner.answer("fire", json!({})),
                Err((
                    "net_function_failed".to_owned(),
                    format!(
                        "a firing met an error before any launch: {}",
                        nan(&wire_name(template, &wheel))
                    )
                )),
                "the runner, {template:?}"
            );
        }
    }

    /// `Yard`, whose token carries a ship, built by `ship` where it names a
    /// template, which carries in `Holds` a crate, built by `crate_net`
    /// likewise; and `Unload`, which would take the ship and which the
    /// control `unload` fires. The crate's `Check` waits at `gate`.
    fn laden(ship: Option<&'static str>, crate_net: Option<&'static str>, gate: &Gate) -> Net {
        let gate = gate.clone();
        let ship = from(ship, move || {
            let gate = gate.clone();
            let crate_net = from(crate_net, move || {
                let mut b = NetBuilder::new();
                let goods = b.place::<u32>("Goods");
                b.seed(goods, [1]);
                let gate = gate.clone();
                b.transition(
                    "Check",
                    (TakeArc::new(goods).named("goods"),),
                    (),
                    move |_: Lent<u32>| gate.wait(),
                );
                b.build().expect("a crate")
            });
            let mut b = NetBuilder::new();
            let holds = b.place_nested::<Net>("Holds");
            b.seed(holds, [crate_net]);
            b.build().expect("a ship")
        });
        let mut b = NetBuilder::new();
        let yard = b.place_nested::<Net>("Yard");
        b.seed(yard, [ship]);
        let unload = b
            .transition(
                "Unload",
                (TakeArc::new(yard).named("ship"),),
                (),
                |_: Lent<Net>| (),
            )
            .inline()
            .id();
        b.control(Control::fire("unload", "Unload", unload));
        b.build().expect("a yard")
    }

    /// A firing in flight two nets down is said with both nets, the net it
    /// is in and the net the token carries, each as the wire names it: in
    /// what the net waits for and in why a press is refused.
    #[test]
    fn a_firing_two_nets_down_is_said_with_its_net_and_the_net_the_token_carries() {
        for (ship, crate_net) in [(None, None), (Some("Ship"), Some("Crate"))] {
            let gate = Gate::default();
            let mut net = laden(ship, crate_net, &gate);
            within(&mut net, "Yard", |ship| {
                within(ship, "Holds", |crate_net| {
                    let check = crate_net.transition_named("Check").expect("Check");
                    crate_net
                        .fire(check)
                        .expect("Check launches")
                        .expect("named");
                });
            });
            let carrier = carried_net(&net, "Yard");
            let nets = format!(
                "{}, a net inside {}",
                wire_name(crate_net, &carried_net(carrier, "Holds").id().to_string()),
                wire_name(ship, &carrier.id().to_string())
            );
            let why = "which a token it would take at place \"Yard\" carries, until it lands, \
                       and every arc passes over a token whose net, at any depth, has a firing \
                       in flight, so that the firing lands in a net no firing of the net around \
                       it has. Fire it again once that firing has landed";
            assert_eq!(
                NetView::of_local(&net).waiting().map(|waits| waits.words),
                Some(format!(
                    "transition \"Unload\" waits for a free token: a firing of transition \
                     \"Check\" is in flight in {nets}, {why}"
                )),
                "{ship:?}"
            );
            let pressed = net.press("unload", Value::None);
            assert_eq!(
                PressAnswer::of_local(&net, "unload", &pressed).reason,
                Some(format!(
                    "transition \"Unload\" waits for a free token: a firing of transition \
                     \"Check\" is in flight in {nets}, {why}"
                )),
                "{ship:?}"
            );
            gate.open();
        }
    }

    /// A subnet whose `Peek` reads the letter at its port holds it from the
    /// net around: what that net waits for, a fire of `Grab` refused and a
    /// control's removal refused each name the subnet as the wire names
    /// it, and the place and the token by name and number alone.
    #[test]
    fn a_reader_across_a_port_is_said_with_its_subnet() {
        use petritype::{Command, ReadArc};
        for template in [None, Some("Desk")] {
            let gate = Gate::default();
            let held = gate.clone();
            let desk = from(template, move || {
                let mut b = NetBuilder::new();
                let inbox = b.place::<u32>("Inbox");
                b.port(inbox);
                b.seed(inbox, [1]);
                let held = held.clone();
                b.transition(
                    "Peek",
                    (ReadArc::new(inbox).named("letter"),),
                    (),
                    move |_: &u32| held.wait(),
                );
                b.build().expect("a desk")
            });
            let mut b = NetBuilder::new();
            let seat = b.subnet_place("Desk", desk);
            let window = b.port_of::<u32>(seat, "Inbox");
            let grab = b
                .transition(
                    "Grab",
                    (TakeArc::new(window).named("letter"),),
                    (),
                    |_: Lent<u32>| (),
                )
                .inline()
                .id();
            b.control(Control::fire("grab", "Grab", grab));
            b.control(Control::button("clear", "Clear", move |_, net: &Net| {
                let (letter, _) = net
                    .tokens(window.id())
                    .next()
                    .ok_or_else(|| "no letter".to_owned())?;
                Ok(Some(Command::remove(window, letter)))
            }));
            let mut net = b.build().expect("an office");
            net.subnet_scope(seat.id(), |desk| {
                let peek = desk.transition_named("Peek").expect("Peek");
                desk.fire(peek).expect("Peek launches").expect("named");
            })
            .expect("the desk");
            let desk = wire_name(
                template,
                &net.subnet(seat.id()).expect("the desk").id().to_string(),
            );

            assert_eq!(
                NetView::of_local(&net).waiting().map(|waits| waits.words),
                Some(format!(
                    "transition \"Grab\" waits for a free token: firing 1 of transition \"Peek\" \
                     of {desk} reads a token it would take, until it lands, and a firing that \
                     takes a token needs it alone, and one being read is held, shared, until its \
                     firing lands. Fire it again once that firing has landed"
                )),
                "{template:?}"
            );
            let pressed = net.press("grab", Value::None);
            assert_eq!(
                PressAnswer::of_local(&net, "grab", &pressed).reason,
                Some(format!(
                    "transition \"Grab\" waits for a free token: firing 1 of transition \
                     \"Peek\" in {desk}, the subnet of place \"Desk\", reads a token it would \
                     take, until it lands, and a firing that takes a token needs it alone, and \
                     one being read is held, shared, until its firing lands. Fire it again once \
                     that firing has landed"
                )),
                "{template:?}"
            );
            let pressed = net.press("clear", Value::None);
            assert_eq!(
                PressAnswer::of_local(&net, "clear", &pressed).reason,
                Some(format!(
                    "cannot remove a token from place \"Inbox\": token 0 is being read by the \
                     firing of transition \"Peek\" in {desk}, the subnet of place \"Desk\", \
                     until its firing lands"
                )),
                "{template:?}"
            );
            gate.open();
        }
    }

    /// A launch in a net held still, since a transition of the net around
    /// it is firable and waits for its token, names that net: here the net
    /// the viewer was given.
    #[test]
    fn a_net_held_still_is_said_with_the_net_around_it() {
        use petritype::Stepping;
        let gate = Gate::default();
        let held = gate.clone();
        let mut inner = NetBuilder::new();
        let todo = inner.place::<u32>("Todo");
        let spare = inner.place::<u32>("Spare");
        inner.seed(todo, [1]);
        inner.seed(spare, [2]);
        let work = inner
            .transition(
                "Work",
                (TakeArc::new(todo).named("job"),),
                (),
                move |_: Lent<u32>| held.wait(),
            )
            .id();
        let rest = inner
            .transition(
                "Rest",
                (TakeArc::new(spare).named("job"),),
                (),
                |_: Lent<u32>| (),
            )
            .inline()
            .id();
        let mut b = NetBuilder::new();
        let desk = b.place_nested::<Net>("Desk");
        b.stepping(desk, Stepping::Passive);
        let pots = b.place::<u32>("Pots");
        b.seed(desk, [inner.build().expect("a desk")]);
        b.seed(pots, [1]);
        let ship = b
            .transition(
                "Ship",
                (TakeArc::new(desk).named("desk"),),
                (),
                |_: Lent<Net>| (),
            )
            .id();
        b.transition(
            "Paint",
            (TakeArc::new(pots).named("pot"),),
            (),
            |_: Lent<u32>| (),
        )
        .inline();
        let mut net = b.build().expect("a yard");
        within(&mut net, "Desk", |desk| desk.fire(work))
            .expect("Work launches")
            .expect("named");
        net.fire(ship).expect_err("Ship waits for Work to land");
        // A step of the net around finds Ship waiting, and holds the desk.
        net.step().expect("Paint fires");
        let refused = within(&mut net, "Desk", |desk| desk.fire(rest)).expect_err("held still");
        assert_eq!(
            refusal(&net, carried_net(&net, "Desk"), &refused),
            "the net is held still, since transition \"Ship\" of the net in process is firable \
             and waits; it launches nothing until that transition has its turn in its net, is \
             no longer firable or waits only for firings reserved or between tries"
        );
        assert_eq!(
            crate::marked::refusal_line(&net, carried_net(&net, "Desk"), &refused)
                .map(|line| line.text())
                .as_deref(),
            Some("this net is held still: Ship of the net in process is firable and waits"),
            "the status line's, from its fields"
        );
        gate.open();
    }

    /// A launch refused while a function abandoned in a net inside has not
    /// returned, one refused for a transition inside whose async function
    /// no spawner takes, and a wait for it that would block, each name that
    /// net as the wire names it.
    #[test]
    fn a_launch_refused_for_what_is_in_a_net_inside_names_that_net() {
        let gate = Gate::default();
        let held = gate.clone();
        let mut inner = NetBuilder::new();
        let pots = inner.place::<u32>("Pots");
        inner.seed(pots, [1]);
        let dawdle = inner
            .transition(
                "Dawdle",
                (TakeArc::new(pots).named("pot"),),
                (),
                move |_: Lent<u32>| held.wait(),
            )
            .real_time_limit(Duration::from_millis(5))
            .id();
        let mut b = NetBuilder::new();
        let yard = b.place_nested::<Net>("Yard");
        b.seed(yard, [inner.build().expect("a shed")]);
        let mut net = b.build().expect("a yard");
        within(&mut net, "Yard", |inner| {
            inner.fire_with(dawdle, Launch::WAIT)
        })
        .expect("Dawdle launches, and runs out of time");
        let refused = net
            .fire(None)
            .expect_err("Dawdle's function has not returned");
        assert_eq!(
            refusal(&net, &net, &refused),
            format!(
                "the function of firing 1 of transition \"Dawdle\" in the net with nested_id \
                 {}, which token 0 at place \"Yard\" carries, has not returned, and neither its \
                 net, the nets around it nor the nets inside them launch anything until it \
                 returns: it was abandoned when its firing ran out of time",
                carried_net(&net, "Yard").id()
            )
        );
        gate.open();

        let mut inner = NetBuilder::new();
        let boxes = inner.place::<u32>("Boxes");
        inner.seed(boxes, [1]);
        inner.transition_async(
            "Pack",
            (TakeArc::new(boxes).named("box"),),
            (),
            |_: petritype::Loan<u32>| async {},
        );
        let mut b = NetBuilder::new();
        let shed = b.place_nested::<Net>("Shed");
        b.seed(shed, [inner.build().expect("boxes")]);
        let mut net = b.build().expect("a shed");
        let refused = net.fire(None).expect_err("no spawner");
        // With an executor that runs tasks on the calling thread alone, the
        // wait a deep step makes for a firing inside would block.
        let queue = crate::gate::TaskQueue::default();
        net.set_spawner(queue.spawner()).expect("the outermost net");
        let blocked = net.fire(None).expect_err("the wait would block");
        assert_eq!(
            refusal(&net, &net, &blocked),
            format!(
                "a wait for a firing of transition \"Pack\" in the net with nested_id {}, which \
                 token 0 at place \"Shed\" carries, would block: its function is async, and its \
                 executor runs tasks only on the calling thread; land it with catch_up once the \
                 executor has run it",
                carried_net(&net, "Shed").id()
            )
        );
        assert_eq!(
            refusal(&net, &net, &refused),
            format!(
                "transition \"Pack\" in the net with nested_id {}, which token 0 at place \
                 \"Shed\" carries, cannot launch: its function is async, and its tree has no \
                 spawner to hand its task to: give the outermost net one with Net::set_spawner",
                carried_net(&net, "Shed").id()
            )
        );
    }

    /// A net a failed firing's text names is said by what the failure knew
    /// of it: the net the viewer was given; a net of the tree by its nested
    /// id, with the template that built it or the one the library names it
    /// by; and any other as not loaded, `that net` once named where nothing
    /// tells it apart.
    #[test]
    fn a_net_a_failure_names_is_said_as_the_wire_names_it() {
        let net = tills(Some("Till"));
        let bare = tills(None);
        let (till, plain) = (carried_net(&net, "Tills"), carried_net(&bare, "Tills"));
        let gone = NetBuilder::new().build().expect("a net").id();
        fn said(outer: &Net, id: Option<NetId>, name: Option<&str>) -> String {
            Named::of_mention(outer, id, name).to_string()
        }
        assert_eq!(said(&net, Some(net.id()), None), "the net in process");
        assert_eq!(
            said(&net, Some(till.id()), Some("Till")),
            format!("net \"Till\" (nested_id {})", till.id())
        );
        assert_eq!(
            said(&net, Some(till.id()), None),
            format!("net \"Till\" (nested_id {})", till.id()),
            "the template read from the net"
        );
        assert_eq!(
            said(&bare, Some(plain.id()), Some(&format!("{:?}", plain.id()))),
            format!("the net with nested_id {}", plain.id())
        );
        // A subnet place's subnet, and a net its token carries.
        let mut b = NetBuilder::new();
        b.subnet_place("Floor", tills(None));
        let building = b.build().expect("a building");
        let floor = building
            .subnet(building.place_named("Floor").expect("Floor"))
            .expect("the floor");
        for inside in [floor, carried_net(floor, "Tills")] {
            assert_eq!(
                said(&building, Some(inside.id()), None),
                format!("the net with nested_id {}", inside.id())
            );
        }
        assert_eq!(
            said(&net, Some(gone), Some("Ship")),
            "net \"Ship\" (not loaded)"
        );
        assert_eq!(
            said(&net, Some(gone), Some(&format!("{gone:?}"))),
            "a net that is not loaded"
        );
        assert_eq!(said(&net, None, Some("Ship")), "net \"Ship\" (not loaded)");
        assert_eq!(
            said(&net, None, Some("NetId(7)")),
            "a net that is not loaded"
        );
        assert_eq!(said(&net, None, None), "a net that is not loaded");
        assert_eq!(
            [false, true].map(|again| met_name(&net, &(None, None, again))),
            ["a net that is not loaded", "that net"],
            "named, and named again"
        );
        assert_eq!(
            met_name(&net, &(Some(till.id()), None, true)),
            format!("net \"Till\" (nested_id {})", till.id()),
            "named again in full"
        );
    }

    /// A failure's text has each mark written as the name of its number,
    /// and anything that is no mark of the drain's left as it is.
    #[test]
    fn a_failures_marks_are_written_as_their_nets_names() {
        let names = ["the net with nested_id 9".to_owned(), "that net".to_owned()];
        let mark = |number: &str| format!("{}{number}{}", MARK.0, MARK.1);
        assert_eq!(
            filled(
                &format!("into {}: {} is full", mark("0"), mark("1")),
                &names
            ),
            "into the net with nested_id 9: that net is full"
        );
        assert_eq!(filled("no net named", &names), "no net named");
        let unknown = format!("{} and {}x", mark("7"), MARK.0);
        assert_eq!(filled(&unknown, &names), unknown);
    }

    /// A launch asked in an inner view, refused while a function abandoned
    /// in a net inside that view's net has not returned, is said with the
    /// way down from the view's net: that net inside named as the wire
    /// names it.
    #[test]
    fn a_launch_in_an_inner_view_refused_for_a_function_below_it_names_that_net() {
        use bevy::ecs::system::RunSystemOnce;
        let gate = Gate::default();
        let held = gate.clone();
        let mut lamp = NetBuilder::new();
        let oil = lamp.place::<u32>("Oil");
        lamp.seed(oil, [1]);
        let watch = lamp
            .transition(
                "Watch",
                (TakeArc::new(oil).named("oil"),),
                (),
                move |_: Lent<u32>| held.wait(),
            )
            .real_time_limit(Duration::from_millis(5))
            .id();
        let mut room = NetBuilder::new();
        let lamps = room.place_nested::<Net>("Lamps");
        let bunk = room.place::<u32>("Bunk");
        room.seed(lamps, [lamp.build().expect("a lamp")]);
        room.seed(bunk, [1]);
        let rest = room
            .transition(
                "Rest",
                (TakeArc::new(bunk).named("bunk"),),
                (),
                |_: Lent<u32>| (),
            )
            .inline()
            .waits_for_launch()
            .id();
        let mut b = NetBuilder::new();
        let rooms = b.place_nested::<Net>("Rooms");
        b.seed(rooms, [room.build().expect("a room")]);
        let mut net = b.build().expect("a house");
        within(&mut net, "Rooms", |room| {
            room.fire(rest).expect("Rest reserves").expect("named");
            within(room, "Lamps", |lamp| {
                lamp.fire_with(watch, Launch::WAIT)
                    .expect("Watch launches, and runs out of time");
            });
        });
        let lamp = carried_net(carried_net(&net, "Rooms"), "Lamps").id();
        let token = net.tokens(rooms.id()).next().expect("the room").0;
        let mut views = crate::local_views::LocalViews::default();
        let view = views
            .open(&net, None, rooms.id(), token, 0)
            .expect("the room opens");
        let mut world = bevy::prelude::World::new();
        world.insert_resource(crate::mirror::NetRes(net));
        world.insert_resource(views);
        world.insert_resource(crate::run::Executor::Blocking);
        let refused = world
            .run_system_once(move |mut net: crate::reader::NetEvents| net.launch(Some(view), rest))
            .expect("the system runs")
            .expect("refused");
        assert_eq!(
            (refused.code.as_str(), refused.message),
            (
                "function_still_running",
                format!(
                    "the function of firing 1 of transition \"Watch\" in the net with \
                     nested_id {lamp}, which token 0 at place \"Lamps\" carries, has not \
                     returned, and neither its net, the nets around it nor the nets inside them \
                     launch anything until it returns: it was abandoned when its firing ran out \
                     of time"
                )
            )
        );
        gate.open();
    }

    /// Under each runner in a process of its own, from the environment
    /// `just test` gives the suite, a launch the inspector asks for in the
    /// cabin of `transit`'s bus is refused in the words the same net in
    /// process says, after the request the runner names: the cabin by its
    /// template and its nested id, each runner quoting names its own way.
    /// A launch in the loaded net is said alike but for that net's name,
    /// which a runner has from `load` and a net in process has not.
    #[test]
    fn under_each_runner_a_launch_refused_in_the_cabin_is_said_as_in_process() {
        use crate::remote::testing::{conformance_net, runner_command};
        use crate::remote::{ChildTransport, InnerStatus, Phase, Scope, Wake};
        let chosen = |transition: &str, net: &str, quote: &str| {
            format!(
                "transition \"{transition}\" of {net} does not wait for its launch; its firings \
                 launch as they are chosen"
            )
            .replace('"', quote)
        };
        let (mut net, _) = conformance_net("transit");
        let cabin = carried_net(&net, "Depot").id();
        let refused = within(&mut net, "Depot", |cabin| {
            let sit = cabin.transition_named("Sit").expect("Sit");
            cabin
                .launch(sit, Value::None)
                .expect_err("Sit does not wait for its launch")
        });
        assert_eq!(
            refusal(&net, carried_net(&net, "Depot"), &refused),
            chosen("Sit", &format!("net \"Cabin\" (nested_id {cabin})"), "\"")
        );
        let board = net.transition_named("Board Depot").expect("Board Depot");
        let refused = net
            .launch(board, Value::None)
            .expect_err("Board Depot does not wait for its launch");
        assert_eq!(
            refusal(&net, &net, &refused),
            chosen("Board Depot", "the net in process", "\"")
        );

        for (runtime, quote) in [("rust", "\""), ("python", "'")] {
            let Some(command) = runner_command(runtime, "tests.protocol_nets.transit") else {
                eprintln!("skipping: no {runtime} runner in the environment");
                continue;
            };
            let child = ChildTransport::spawn(command).expect("the runner starts");
            let mut remote = RemoteNet::connect(child, Some("transit"), json!({}));
            let (woken, heard) = std::sync::mpsc::channel();
            remote.set_wake(Wake::new(move || {
                let _ = woken.send(());
            }));
            let settle = |remote: &mut RemoteNet,
                          what: &str,
                          holds: &mut dyn FnMut(&mut RemoteNet) -> bool| {
                loop {
                    remote.pump();
                    if holds(remote) {
                        return;
                    }
                    assert!(
                        !matches!(remote.phase(), Phase::Closed(_)),
                        "{runtime}: {what}: {}",
                        remote.status()
                    );
                    heard
                        .recv_timeout(Duration::from_secs(60))
                        .unwrap_or_else(|_| panic!("{runtime}: {what} did not come"));
                }
            };
            settle(&mut remote, "the net", &mut |remote| remote.is_live());
            let view = NetView::of_remote(&remote);
            let depot = view
                .places()
                .into_iter()
                .find(|place| place.name == "Depot")
                .expect("Depot")
                .id;
            let bus = view.tokens(depot)[0];
            let cabin = view.inner_nets(depot, bus).expect("the bus's nets")[0]
                .nested_id
                .clone();
            let board = view
                .transitions()
                .into_iter()
                .find(|transition| transition.name == "Board Depot")
                .expect("Board Depot")
                .id;
            let inside = remote.open_inner(depot, bus).expect("the cabin opens");
            settle(&mut remote, "the cabin's state", &mut |remote| {
                remote.inner_status(inside) == Some(InnerStatus::Live)
            });
            let Ok(sit) = remote
                .followed(Scope::Inner(inside))
                .expect("the cabin")
                .mirror
                .transition_id("Sit")
            else {
                panic!("{runtime}: the cabin has no Sit");
            };

            for (within, transition, name, net) in [
                (
                    Some(inside),
                    sit,
                    "Sit",
                    format!("net \"Cabin\" (nested_id {cabin})"),
                ),
                (None, board, "Board Depot", "net \"transit\"".to_owned()),
            ] {
                remote.launch(within, transition).expect("sent");
                let mut refusals = Vec::new();
                settle(&mut remote, "the launch's answer", &mut |remote| {
                    refusals.extend(remote.take_outcomes(|outcome| {
                        matches!(outcome, Outcome::ReservedLaunchError { .. })
                    }));
                    !refusals.is_empty()
                });
                let [Outcome::ReservedLaunchError { error, .. }] = refusals.as_slice() else {
                    panic!("{runtime}: not one launch refused: {refusals:?}");
                };
                assert_eq!(
                    (error.code.as_str(), error.message.as_str()),
                    (
                        "not_reserved",
                        format!(
                            "launching {quote}{name}{quote} is refused: {}",
                            chosen(name, &net, quote)
                        )
                        .as_str()
                    ),
                    "{runtime}"
                );
            }
        }
    }

    /// A net on a clock standing still at [`START`] with five things due in
    /// it: `Chime` ten seconds on in the net itself, and in each of two
    /// tills, built by `template` where one is given, a `Ring` twenty
    /// seconds on, the first till's `Close` too, and the second's thirty.
    fn arcade(template: Option<&'static str>) -> Net {
        let till = |close: u64| {
            from(template, move || {
                let mut b = NetBuilder::new();
                for (name, seconds) in [("Ring", 20), ("Close", close)] {
                    let bell = b.place::<u32>(format!("{name} bell"));
                    b.seed(bell, [1]);
                    b.transition(
                        name,
                        (TakeArc::new(bell).named("bell"),),
                        (),
                        |_: Lent<u32>| (),
                    )
                    .inline()
                    .timing(Timing::after(Duration::from_secs(seconds)));
                }
                b.build().expect("a till")
            })
        };
        let mut b = NetBuilder::new();
        b.clock(Clock::simulated(start()));
        let bell = b.place::<u32>("Bell");
        b.seed(bell, [1]);
        b.transition(
            "Chime",
            (TakeArc::new(bell).named("bell"),),
            (),
            |_: Lent<u32>| (),
        )
        .inline()
        .timing(Timing::after(Duration::from_secs(10)));
        let first = b.place_nested::<Net>("First");
        let second = b.place_nested::<Net>("Second");
        b.seed(first, [till(20)]);
        b.seed(second, [till(30)]);
        b.build().expect("an arcade")
    }

    /// An advance that would pass several things due is refused for all of
    /// them, said in process as the runner sends them: the first three,
    /// each with its own net named as the wire names it, and how many more.
    /// Only the net the viewer was given is left out, which a runner names
    /// as it was loaded.
    #[test]
    fn a_refused_advance_names_the_net_of_each_thing_it_would_pass() {
        for template in [None, Some("Till")] {
            let mut net = arcade(template);
            let mut runner = OnRunner::carrying(move || arcade(template));
            let every = |of: &str, first: &str| {
                let inside = |transition: &str| {
                    format!(
                        "; also, transition \"{transition}\" in {first}, which token 1 at place \
                         \"First\" carries, is due to fire at 2030-01-01T00:00:20.000Z, before \
                         the instant asked: it happens when its net next chooses"
                    )
                };
                format!(
                    "the clock stands still, and transition \"Chime\"{of} is due to fire at \
                     2030-01-01T00:00:10.000Z, before the instant asked: advance to that first, \
                     and it happens when its net next chooses{}{}, and 2 more",
                    inside("Ring"),
                    inside("Close"),
                )
            };
            let refused = net
                .advance_to(start() + Duration::from_secs(60))
                .expect_err("Chime is due first");
            let local = carried(&NetView::of_local(&net), "First");
            assert_eq!(
                refusal(&net, &net, &refused),
                every("", &wire_name(template, &local)),
                "in process, {template:?}"
            );
            let full = refusal_in_full(&net, &refused).expect("two counted");
            assert_eq!(full.matches("; also, transition ").count(), 4, "{full}");
            for transition in ["Chime", "Ring", "Close"] {
                assert!(full.contains(&format!("\"{transition}\"")), "{full}");
            }
            assert!(!full.contains("more"), "{full}");
            let first = carried(&NetView::of_remote(&runner.remote), "First");
            assert_eq!(
                runner.answer("advance", json!({"to": "2030-01-01T00:01:00.000Z"})),
                Err((
                    "due_first".to_owned(),
                    every(" of net \"twin\"", &wire_name(template, &first))
                )),
                "the runner, {template:?}"
            );
        }
    }

    /// A transition due two nets down is said with its net and the net the
    /// token of the net asked carries, as a firing there is; and one due in
    /// a net whose token a firing took, reserved, in flight or between
    /// tries, is found where that firing keeps the token.
    #[test]
    fn a_transition_due_two_nets_down_or_in_a_net_a_firing_took_names_its_net() {
        let till = || {
            let mut b = NetBuilder::new();
            let bell = b.place::<u32>("Bell");
            b.seed(bell, [1]);
            b.transition(
                "Ring",
                (TakeArc::new(bell).named("bell"),),
                (),
                |_: Lent<u32>| (),
            )
            .inline()
            .timing(Timing::after(Duration::from_secs(10)));
            b.build().expect("a till")
        };
        let mall = from(Some("Mall"), move || {
            let mut b = NetBuilder::new();
            let shops = b.place_nested::<Net>("Shops");
            b.seed(shops, [till()]);
            b.build().expect("a mall")
        });
        let mut b = NetBuilder::new();
        b.clock(Clock::simulated(start()));
        let tills = b.place_nested::<Net>("Tills");
        b.seed(tills, [mall]);
        let mut net = b.build().expect("tills");
        let refused = net
            .advance_to(start() + Duration::from_secs(30))
            .expect_err("Ring is due first");
        let mall = carried_net(&net, "Tills");
        assert_eq!(
            refusal(&net, &net, &refused),
            format!(
                "the clock stands still, and transition \"Ring\" in the net with nested_id {}, a \
                 net inside net \"Mall\" (nested_id {}), which token 0 at place \"Tills\" \
                 carries, is due to fire at 2030-01-01T00:00:10.000Z, before the instant asked: \
                 advance to that first, and it happens when its net next chooses",
                carried_net(mall, "Shops").id(),
                mall.id()
            )
        );

        // A firing has taken the ship, whose Ring is due later: reserved,
        // in flight, or between tries.
        for holding in ["reserved", "in flight", "between tries"] {
            let gate = Gate::default();
            let held = gate.clone();
            let mut b = NetBuilder::new();
            b.clock(Clock::simulated(start()));
            let yard = b.place_nested::<Net>("Yard");
            b.seed(yard, [till()]);
            let mut hold = b.transition(
                "Hold",
                (TakeArc::new(yard).named("ship"),),
                (),
                move |_: Lent<Net>| {
                    if holding == "between tries" {
                        return Err(std::fmt::Error);
                    }
                    held.wait();
                    Ok(())
                },
            );
            let hold = match holding {
                "reserved" => hold.waits_for_launch().id(),
                "in flight" => hold.id(),
                _ => hold
                    .tries(2)
                    .wait_between_tries(Timing::after(Duration::from_secs(20)))
                    .id(),
            };
            let mut net = b.build().expect("a yard");
            let ship = carried_net(&net, "Yard").id();
            net.fire_with(
                hold,
                Launch {
                    wait: holding == "between tries",
                    ..Launch::default()
                },
            )
            .expect("Hold fires")
            .expect("named");
            assert_eq!(
                net.tokens(yard.id()).count(),
                0,
                "{holding}: the ship is taken"
            );
            let refused = net
                .advance_to(start() + Duration::from_secs(30))
                .expect_err("Ring is due first");
            // The advance would pass the ship's next try too.
            let hold_too = if holding == "between tries" {
                "; also, the next try of firing 1 of transition \"Hold\" is due at \
                 2030-01-01T00:00:20.000Z, before the instant asked: it happens when its net next \
                 lands and fails firings"
            } else {
                ""
            };
            assert_eq!(
                refusal(&net, &net, &refused),
                format!(
                    "the clock stands still, and transition \"Ring\" in the net with nested_id \
                     {ship}, which token 0 at place \"Yard\" carries, is due to fire at \
                     2030-01-01T00:00:10.000Z, before the instant asked: advance to that first, \
                     and it happens when its net next chooses{hold_too}"
                ),
                "{holding}"
            );
            gate.open();
        }
    }
}
