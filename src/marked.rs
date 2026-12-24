//! The status line's words in pieces, each marked an ordinary word, a name
//! from the net or a Petri net term, so that the line draws the last two
//! apart from the first at a glance ([`colour`], the one place that says
//! how); and the lines the viewer composes from a typed answer, never from
//! its sentence (DESIGN §3.20): what a net waits for, from either source
//! ([`Told`]), and why a net in process refused a launch
//! ([`refusal_line`]). The library's own sentence goes on the line's hover.
//! A wait or a refusal that comes as a finished sentence alone, a remote
//! net's refusal among them, is shown as it is, all of it ordinary words.

use bevy::prelude::Color;
use petritype::{FailureKind, FiringId, HolderState, Net, NetError, NotEnabledReason, TokenUse};
use serde_json::Value;

use crate::clock::LaunchTime;
use crate::remote::{PathStep, path_text, wire};
use crate::theme::Palette;

/// What a piece of a line is, for how it is drawn ([`colour`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Mark {
    /// An ordinary word.
    Plain,
    /// A name that comes from the net: a place, a transition, a net or the
    /// way down to one.
    Name,
    /// A Petri net term: firing, launch, reserved, enabled, binding and the
    /// like.
    Term,
}

/// The colour a piece of the status line is drawn in, by its mark: the
/// one place that says how a name from the net and a Petri net term are
/// told apart from ordinary words. Names take the outline colour of a
/// place, which the drawing gives the net's own shapes; terms the deeper
/// violet of a held token's ring; ordinary words the bar's text colour.
/// Both read on the bar in either theme. The bundled font has one face, so
/// colour is the whole of it.
pub(crate) fn colour(mark: Mark, palette: &Palette) -> Color {
    match mark {
        Mark::Plain => palette.text,
        Mark::Name => palette.place_outline,
        Mark::Term => palette.held_reserved,
    }
}

/// A line of words in pieces, each with its [`Mark`]: a piece next to one
/// of the same mark joins it, and an empty one is dropped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Marked(Vec<(String, Mark)>);

impl Marked {
    /// A line of ordinary words, `text`: what a finished sentence is shown
    /// as.
    pub(crate) fn of_plain(text: impl Into<String>) -> Self {
        Marked::default().plain(text)
    }

    /// The line with `text`, ordinary words, after it.
    pub(crate) fn plain(self, text: impl Into<String>) -> Self {
        self.with(text.into(), Mark::Plain)
    }

    /// The line with `text`, a name from the net, after it.
    pub(crate) fn name(self, text: impl Into<String>) -> Self {
        self.with(text.into(), Mark::Name)
    }

    /// The line with `text`, a Petri net term, after it.
    pub(crate) fn term(self, text: impl Into<String>) -> Self {
        self.with(text.into(), Mark::Term)
    }

    /// The line with `other` after it.
    pub(crate) fn then(self, other: Marked) -> Self {
        other
            .0
            .into_iter()
            .fold(self, |line, (text, mark)| line.with(text, mark))
    }

    fn with(mut self, text: String, mark: Mark) -> Self {
        if text.is_empty() {
            return self;
        }
        match self.0.last_mut() {
            Some((last, last_mark)) if *last_mark == mark => last.push_str(&text),
            _ => self.0.push((text, mark)),
        }
        self
    }

    /// The pieces, in order.
    pub(crate) fn pieces(&self) -> &[(String, Mark)] {
        &self.0
    }

    /// The whole line as text.
    pub(crate) fn text(&self) -> String {
        self.0.iter().map(|(text, _)| text.as_str()).collect()
    }

    /// The line cut after `max` characters, `...` after the cut, as
    /// [`truncate`](crate::controls::truncate) cuts a text: what is said
    /// last goes first.
    pub(crate) fn cut(self, max: usize) -> Marked {
        if self.text().chars().count() <= max {
            return self;
        }
        let mut left = max;
        let mut cut = Marked::default();
        for (text, mark) in self.0 {
            if left == 0 {
                break;
            }
            let kept: String = text.chars().take(left).collect();
            left -= kept.chars().count();
            cut = cut.with(kept, mark);
        }
        cut.plain("...")
    }
}

/// A line the status line or the refusal's line shows, and the library's own sentence for it,
/// which its hover shows: `None` where the line is that sentence, a
/// finished sentence shown as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Said {
    /// What is drawn.
    pub(crate) line: Marked,
    /// The sentence it was composed in place of.
    pub(crate) sentence: Option<String>,
    /// The sentence with every reason in it, for the viewer's log, where it
    /// says the first few of a kind and counts the rest.
    pub(crate) full: Option<String>,
}

impl Said {
    /// A finished sentence, shown as it is.
    pub(crate) fn as_is(sentence: impl Into<String>) -> Self {
        Said {
            line: Marked::of_plain(sentence),
            sentence: None,
            full: None,
        }
    }

    /// `line`, composed in place of `sentence`; the sentence as it is where
    /// there is no line.
    pub(crate) fn composed(line: Option<Marked>, sentence: String) -> Self {
        match line {
            Some(line) => Said {
                line,
                sentence: Some(sentence),
                full: None,
            },
            None => Said::as_is(sentence),
        }
    }

    /// The same, with every reason told in `full`, where its sentence leaves
    /// some out.
    pub(crate) fn in_full(self, full: Option<String>) -> Self {
        Said { full, ..self }
    }

    /// What the viewer's log keeps of it: every reason, in the library's or
    /// runner's own words where it has them.
    pub(crate) fn logged(&self) -> String {
        self.full
            .clone()
            .or_else(|| self.sentence.clone())
            .unwrap_or_else(|| self.line.text())
    }

    /// The same, `lead` before the line and the sentence alike: the label
    /// of a control pressed, `Change: `.
    pub(crate) fn led(self, lead: &str) -> Self {
        Said {
            line: Marked::of_plain(lead).then(self.line),
            sentence: self.sentence.map(|sentence| format!("{lead}{sentence}")),
            full: self.full.map(|full| format!("{lead}{full}")),
        }
    }
}

impl From<String> for Said {
    /// A finished sentence, shown as it is.
    fn from(sentence: String) -> Self {
        Said::as_is(sentence)
    }
}

/// What a net waits for, as the fields of its source's answer tell it, the
/// same for either source: each transition by its name, each net by the
/// way down to it from the net asked as the wire writes a path, empty for
/// that net (protocol §5 `waiting`; [`petritype::Waiting`]).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Told {
    /// A firing reserved waits for its launch.
    Launch {
        firing: u64,
        transition: String,
        path: Vec<PathStep>,
    },
    /// Something is due later on the clock, or has come due and has not
    /// happened.
    Clock {
        at: LaunchTime,
        what: Due,
        transition: String,
        path: Vec<PathStep>,
        switched_off: bool,
        /// The firing that holds the net it is due in, for what has come
        /// due and waits until that firing lets go.
        holder: Option<HolderTold>,
    },
    /// A firing between tries waits for its transition to be switched on.
    Switch {
        firing: u64,
        transition: String,
        path: Vec<PathStep>,
    },
    /// A transition kept enabled waits for a token in use.
    FreeToken {
        transition: String,
        path: Vec<PathStep>,
        token: TokenAt,
        token_use: Use,
        holder: Option<HolderTold>,
    },
    /// A net a token carries has something enabled and is held still.
    Held {
        path: Vec<PathStep>,
        token: TokenAt,
        holder: HolderTold,
    },
}

/// What is due on the clock, with the firing for a try or a deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Due {
    /// A timed transition, enabled, is due to fire.
    Fire,
    /// A transition that reads external state is asked again.
    Recheck,
    /// A firing's next try.
    Try(u64),
    /// A firing's net-time deadline.
    Deadline(u64),
}

/// A token a wait names: its place, or the subnet place whose port it is
/// at with the port, and its number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TokenAt {
    place: String,
    port: Option<String>,
    id: String,
}

/// What a transition that waits for a free token would do with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Use {
    Take,
    Read,
    Handed,
    AtPlace,
}

/// The firing that holds a token a wait names, or the net something due is
/// in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HolderTold {
    firing: Option<u64>,
    transition: String,
    path: Vec<PathStep>,
    state: Holds,
}

/// How that firing holds the token or the net.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Holds {
    Reads,
    Keeps,
    InFlight,
    Reserved,
    BetweenTries,
}

impl Told {
    /// A remote net's `waiting`, from its fields, which the wire has
    /// checked its kind carries ([`wire::Waiting`]); `None` where the kind,
    /// or a word of `what`, `use` or a holder's `state`, is one this version
    /// does not know, or a path or the instant does not read, and for a net
    /// inside that is itself held, whose `held` names no token: the status
    /// line speaks for the outer net alone, which no firing holds.
    pub(crate) fn of_wire(waiting: &wire::Waiting) -> Option<Told> {
        let path = wire_path(waiting.path.as_ref())?;
        let transition = || waiting.transition.clone();
        Some(match waiting.kind.as_str() {
            "launch" => Told::Launch {
                firing: waiting.firing?,
                transition: transition()?,
                path,
            },
            "clock" => Told::Clock {
                at: crate::clock::parse(waiting.at.as_deref()?)?,
                what: match waiting.what.as_deref()? {
                    "fire" => Due::Fire,
                    "recheck" => Due::Recheck,
                    "try" => Due::Try(waiting.firing?),
                    "deadline" => Due::Deadline(waiting.firing?),
                    _ => return None,
                },
                transition: transition()?,
                path,
                switched_off: waiting.switched_off?,
                holder: match &waiting.holder {
                    Some(holder) => Some(wire_holder(holder)?),
                    None => None,
                },
            },
            "switch" => Told::Switch {
                firing: waiting.firing?,
                transition: transition()?,
                path,
            },
            "free_token" => Told::FreeToken {
                transition: transition()?,
                path,
                token: wire_token(waiting.token.as_ref()?),
                token_use: match waiting.token_use.as_deref()? {
                    "take" => Use::Take,
                    "read" => Use::Read,
                    "handed" => Use::Handed,
                    "at_place" => Use::AtPlace,
                    _ => return None,
                },
                holder: Some(wire_holder(waiting.holder.as_ref()?)?),
            },
            "held" => Told::Held {
                path,
                token: wire_token(waiting.token.as_ref()?),
                holder: wire_holder(waiting.holder.as_ref()?)?,
            },
            _ => return None,
        })
    }

    /// What `asked`, a net in process, waits for, from the library's typed
    /// answer, each net named by the way down to it as the wire writes it;
    /// `None` where a way leads to no net, or for a kind or a word this
    /// version does not know.
    pub(crate) fn of_local(asked: &Net, waiting: &petritype::Waiting) -> Option<Told> {
        let way = |path: &[petritype::PathStep]| crate::said::wire_path(asked, path);
        let holder = |holder: &petritype::WaitingHolder| {
            Some(HolderTold {
                firing: Some(holder.firing.get()),
                transition: holder.name.clone(),
                // None for a net no way down from the one asked leads to,
                // which the library's words name.
                path: way(holder.path.as_deref()?)?,
                state: match holder.state {
                    HolderState::Reads => Holds::Reads,
                    HolderState::Keeps => Holds::Keeps,
                    HolderState::InFlight => Holds::InFlight,
                    HolderState::Reserved => Holds::Reserved,
                    HolderState::BetweenTries => Holds::BetweenTries,
                    _ => return None,
                },
            })
        };
        let token = |token: &petritype::WaitingToken| TokenAt {
            place: token.subnet.clone().unwrap_or_else(|| token.name.clone()),
            port: token.subnet.as_ref().map(|_| token.name.clone()),
            id: token.id.get().to_string(),
        };
        Some(match waiting {
            petritype::Waiting::Launch(launch) => Told::Launch {
                firing: launch.firing.get(),
                transition: launch.name.clone(),
                path: way(&launch.path)?,
            },
            petritype::Waiting::Clock(clock) => Told::Clock {
                at: clock.at,
                what: match clock.what {
                    petritype::DueKind::Fire => Due::Fire,
                    petritype::DueKind::Recheck => Due::Recheck,
                    petritype::DueKind::Try(firing) => Due::Try(firing.get()),
                    petritype::DueKind::Deadline(firing) => Due::Deadline(firing.get()),
                    _ => return None,
                },
                transition: clock.name.clone(),
                path: way(&clock.path)?,
                switched_off: clock.switched_off,
                holder: match &clock.holder {
                    Some(each) => Some(holder(each)?),
                    None => None,
                },
            },
            petritype::Waiting::Switch(switch) => Told::Switch {
                firing: switch.firing.get(),
                transition: switch.name.clone(),
                path: way(&switch.path)?,
            },
            petritype::Waiting::FreeToken(free) => Told::FreeToken {
                transition: free.name.clone(),
                path: way(&free.path)?,
                token: token(&free.token),
                token_use: token_use(free.token_use)?,
                holder: match &free.holder {
                    Some(each) => Some(holder(each)?),
                    None => None,
                },
            },
            petritype::Waiting::Held(held) => Told::Held {
                path: way(&held.path)?,
                token: token(held.token.as_ref()?),
                holder: holder(&held.holder)?,
            },
            _ => return None,
        })
    }

    /// The line the status line shows after `waiting: `, each instant
    /// written against `reading`, the net's clock's reading, as the viewer
    /// writes one; where it is comes last, so that a cut drops it first.
    /// An instant at or before the reading, what a run given an instant
    /// could not bring about or what is due in a net a firing holds, is said
    /// as due since then, as the library says it, and the firing that holds
    /// the net after it.
    pub(crate) fn line(&self, reading: LaunchTime) -> Marked {
        match self {
            Told::Launch {
                firing,
                transition,
                path,
            } => firing_of(Some(*firing), transition)
                .plain(" waits for its ")
                .term("launch")
                .then(where_said(path)),
            Told::Clock {
                at,
                what,
                transition,
                path,
                switched_off,
                holder,
            } => {
                let when = crate::clock::instant_words(*at, reading);
                let past = *at <= reading;
                // ` is due to ... at 08:00`, or ` has been due to ... since
                // 08:00` for an instant past.
                let (is, since) = if past {
                    (" has been due", format!(" since {when}"))
                } else {
                    (" is due", format!(" at {when}"))
                };
                let line = Marked::of_plain("the clock: ");
                let line = match what {
                    Due::Fire => line
                        .name(transition)
                        .plain(format!("{is} to "))
                        .term("fire")
                        .plain(since),
                    Due::Recheck => line
                        .name(transition)
                        .plain(format!("{is} to be asked again{since}")),
                    Due::Try(firing) => {
                        let line = line
                            .plain("the next ")
                            .term("try")
                            .plain(" of ")
                            .then(firing_of(Some(*firing), transition));
                        if past {
                            line.plain(format!("{is}{since}"))
                        } else {
                            line.plain(since)
                        }
                    }
                    Due::Deadline(firing) => {
                        let line = line
                            .then(firing_of(Some(*firing), transition))
                            .plain(if past {
                                " reached its "
                            } else {
                                " reaches its "
                            })
                            .term("net-time deadline")
                            .plain(format!(" at {when}"));
                        if *switched_off {
                            line.plain(", ")
                                .term("between tries")
                                .plain(" and ")
                                .term("switched off")
                        } else {
                            line
                        }
                    }
                };
                line.then(holder.as_ref().map(net_held_said).unwrap_or_default())
                    .then(where_said(path))
            }
            Told::Switch {
                firing,
                transition,
                path,
            } => firing_of(Some(*firing), transition)
                .plain(", ")
                .term("between tries")
                .plain(", waits to be ")
                .term("switched on")
                .then(where_said(path)),
            Told::FreeToken {
                transition,
                path,
                token,
                token_use,
                holder,
            } => {
                let line = Marked::default()
                    .name(transition)
                    .plain(" waits for a ")
                    .term("free token")
                    .plain(": ")
                    .then(token_said(token))
                    .then(match token_use {
                        Use::Take => Marked::of_plain(", which it would take"),
                        Use::Read => Marked::of_plain(", which it would read"),
                        Use::Handed => Marked::of_plain(", which its ")
                            .term("reset arc")
                            .plain(" would be handed"),
                        Use::AtPlace => Marked::of_plain(", at one of its places"),
                    });
                let line = match holder {
                    Some(holder) => line.then(holder_said(holder, path)),
                    None => line
                        .plain(", held by a ")
                        .term("firing")
                        .plain(" around it"),
                };
                line.then(where_said(path))
            }
            Told::Held {
                path,
                token,
                holder,
            } => Marked::of_plain("the net of ")
                .then(token_said(token))
                .plain(" is ")
                .term("held still")
                .plain(" with something ")
                .term("enabled")
                .then(holder_said(holder, path))
                .then(where_said(path)),
        }
    }
}

/// What a transition that waits for a free token would do with it, as the
/// library says it.
fn token_use(token_use: TokenUse) -> Option<Use> {
    Some(match token_use {
        TokenUse::Take => Use::Take,
        TokenUse::Read => Use::Read,
        TokenUse::Handed => Use::Handed,
        TokenUse::AtPlace => Use::AtPlace,
        _ => return None,
    })
}

/// A path as a wait's field gives it: absent for the loaded net, or a list
/// of steps; `None` for one that does not read.
fn wire_path(path: Option<&Value>) -> Option<Vec<PathStep>> {
    match path {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(path) => serde_json::from_value(path.clone()).ok(),
    }
}

/// A wait's `token`, `{place, port?, id}`.
fn wire_token(token: &wire::WaitingToken) -> TokenAt {
    TokenAt {
        place: token.place.clone(),
        port: token.port.clone(),
        id: token.id.clone(),
    }
}

/// A wait's `holder`, `{firing?, transition, path?, state}`; `None` for a
/// `state` this version does not know, or a path that does not read.
fn wire_holder(holder: &wire::WaitingHolder) -> Option<HolderTold> {
    Some(HolderTold {
        firing: holder.firing,
        transition: holder.transition.clone(),
        path: wire_path(holder.path.as_ref())?,
        state: match holder.state.as_str() {
            "reads" => Holds::Reads,
            "keeps" => Holds::Keeps,
            "in_flight" => Holds::InFlight,
            "reserved" => Holds::Reserved,
            "between_tries" => Holds::BetweenTries,
            _ => return None,
        },
    })
}

/// `firing 3 of Approve`, or `a firing of Approve` where the source names
/// no firing.
fn firing_of(firing: Option<u64>, transition: &str) -> Marked {
    match firing {
        Some(firing) => Marked::default().term(format!("firing {firing}")),
        None => Marked::of_plain("a ").term("firing"),
    }
    .plain(" of ")
    .name(transition)
}

/// Where what a line says is, at its end: ` (in Depot/#1/cabin)`, or
/// nothing for the net asked.
fn where_said(path: &[PathStep]) -> Marked {
    if path.is_empty() {
        Marked::default()
    } else {
        Marked::of_plain(" (in ").name(path_text(path)).plain(")")
    }
}

/// Where a firing a line names is, after it: ` in Depot/#1/cabin`, or
/// nothing for the net asked.
fn in_net(path: &[PathStep]) -> Marked {
    if path.is_empty() {
        Marked::default()
    } else {
        Marked::of_plain(" in ").name(path_text(path))
    }
}

/// `token 2 at Yard`, or `token 2 at Inbox of Desk` for a port.
fn token_said(token: &TokenAt) -> Marked {
    let line = Marked::of_plain(format!("token {} at ", token.id));
    match &token.port {
        Some(port) => line.name(port).plain(" of ").name(&token.place),
        None => line.name(&token.place),
    }
}

/// How `holder` holds the token, the net it is in said where it is not
/// `here`, the net of what waits: `, read by firing 4 of Check`.
fn holder_said(holder: &HolderTold, here: &[PathStep]) -> Marked {
    let firing = firing_of(holder.firing, &holder.transition);
    let line = match holder.state {
        Holds::Reads => Marked::of_plain(", read by ").then(firing),
        Holds::Keeps => Marked::of_plain(", kept by the abandoned function of ").then(firing),
        Holds::InFlight | Holds::Reserved | Holds::BetweenTries => {
            Marked::of_plain(", carrying a net with ")
                .then(firing)
                .plain(" ")
                .term(under_way(
                    holder.state == Holds::Reserved,
                    holder.state == Holds::BetweenTries,
                ))
        }
    };
    if holder.path == here {
        line
    } else if holder.path.is_empty() {
        line.plain(" in the outer net")
    } else {
        line.then(in_net(&holder.path))
    }
}

/// The firing that holds the net something due is in, after it: `, its net
/// held by firing 4 of Move`, whether it reads or took the token that carries
/// the net or has an arc on a port of it; `, reserved` or `, between tries`
/// for one not in flight; or its function, abandoned. Its own net is said
/// where it is not the net asked.
fn net_held_said(holder: &HolderTold) -> Marked {
    let firing = firing_of(holder.firing, &holder.transition);
    let line = Marked::of_plain(", its net held by ");
    match holder.state {
        Holds::Keeps => line
            .plain("the abandoned function of ")
            .then(firing)
            .then(in_net(&holder.path)),
        Holds::Reserved | Holds::BetweenTries => line
            .then(firing)
            .then(in_net(&holder.path))
            .plain(", ")
            .term(under_way(
                holder.state == Holds::Reserved,
                holder.state == Holds::BetweenTries,
            )),
        Holds::Reads | Holds::InFlight => line.then(firing).then(in_net(&holder.path)),
    }
}

/// What a firing under way still does, as a refusal's two fields or a
/// holder's state say.
fn under_way(reserved: bool, between_tries: bool) -> &'static str {
    match (reserved, between_tries) {
        (_, true) => "between tries",
        (true, false) => "reserved",
        (false, false) => "in flight",
    }
}

/// Why `asked`, a net of the tree `outer` heads, refused a launch, a fire
/// or a step, composed from the refusal's fields: for the refusals that say
/// why a transition cannot launch now, and for a key that failed as what the
/// call did changed a net its token carries, which is no refusal. A refusal
/// with several reasons says each, `; also, ` between them as the library
/// writes it. `None` for any other, which is shown in the library's words,
/// one with a reason no line is composed for among them, so that no reason
/// is left out; and where a way down leads to no net.
pub(crate) fn refusal_line(outer: &Net, asked: &Net, error: &NetError) -> Option<Marked> {
    let mut reasons = error
        .reasons()
        .map(|reason| reason_line(outer, asked, reason));
    let first = reasons.next()??;
    reasons.try_fold(first, |line, reason| {
        Some(line.plain("; also, ").then(reason?))
    })
}

/// One reason of a refusal, as [`refusal_line`] says it, whatever others it
/// tells.
fn reason_line(outer: &Net, asked: &Net, error: &NetError) -> Option<Marked> {
    let way = |path: &[petritype::PathStep]| crate::said::wire_path(asked, path);
    Some(match error {
        NetError::NotEnabled { name, reason, .. } => Marked::default()
            .name(name)
            .plain(" is not ")
            .term("enabled")
            .plain(": ")
            .then(not_enabled(outer, reason)?),
        NetError::Outranked(outranked) => {
            let by = if outranked.in_flight {
                Marked::of_plain("a ")
                    .term("firing")
                    .plain(" of ")
                    .name(&outranked.by_name)
                    .plain(" ")
                    .term("in flight")
            } else {
                Marked::default().name(&outranked.by_name)
            };
            Marked::default()
                .name(&outranked.name)
                .plain(" is ")
                .term("outranked")
                .plain(" by ")
                .then(by)
                .plain(" (")
                .term("priority")
                .plain(format!(" {})", outranked.by_priority))
        }
        NetError::NotDue(not_due) => {
            let net = crate::said::net_by_id(outer, not_due.net)?;
            let (_, info) = net
                .transitions()
                .find(|(id, _)| *id == not_due.transition)?;
            Marked::default()
                .name(info.name)
                .plain(" is not ")
                .term("due")
                .plain(format!(
                    " until {}",
                    crate::clock::instant_words(not_due.due, asked.now())
                ))
        }
        NetError::TokensBeingRead {
            name,
            reader,
            firing,
            abandoned,
            path,
            takes,
            ..
        } => {
            let what = if *takes {
                "a token it would take"
            } else {
                "a token its reset arc would be handed"
            };
            // The firing that holds the token, and how: it reads the token,
            // or its function, abandoned, keeps it.
            let holder = match reader {
                Some((_, reader)) => {
                    let holder =
                        firing_of(firing.map(FiringId::get), reader).then(in_net(&way(path)?));
                    match abandoned {
                        Some(kind) => {
                            Marked::of_plain("the function of ")
                                .then(holder)
                                .plain(format!(
                                    ", abandoned when its firing {}, keeps {what}",
                                    abandoned_how(*kind)
                                ))
                        }
                        None => holder.plain(format!(" reads {what}")),
                    }
                }
                None => Marked::of_plain("a ")
                    .term("firing")
                    .plain(format!(" around it reads {what}")),
            };
            Marked::default()
                .name(name)
                .plain(" waits for a ")
                .term("free token")
                .plain(": ")
                .then(holder)
        }
        NetError::CarrierBusy {
            name,
            busy_name,
            reserved,
            between_tries,
            names,
            ..
        } => Marked::default()
            .name(name)
            .plain(" waits for a ")
            .term("free token")
            .plain(": a token at ")
            .name(&names.place)
            .plain(" carries a net with a ")
            .term("firing")
            .plain(" of ")
            .name(busy_name)
            .plain(" ")
            .term(under_way(*reserved, *between_tries)),
        NetError::WaitingForThread(waiting) => {
            let why = if waiting.refused {
                "the system refuses one".to_string()
            } else {
                let used: f64 = waiting
                    .in_use
                    .iter()
                    .map(|(per_thread, calls)| *calls as f64 / f64::from(per_thread.get()))
                    .sum();
                format!("{used} of {} in use", waiting.limit)
            };
            Marked::default()
                .name(&waiting.name)
                .plain(format!(" waits for a thread: {why}"))
        }
        NetError::FunctionStillRunning(running) => {
            // Around the net asked, beside it in the tree, or in a net it
            // replaced, as the library says it.
            let place = if running.around {
                Marked::of_plain(" (outside this net and the nets inside it)")
            } else {
                in_net(&way(&running.path)?)
            };
            let more = match running.also.len() {
                0 => String::new(),
                more => format!(" (and {more} more)"),
            };
            Marked::of_plain("nothing ")
                .term("launches")
                .plain(" until the function of ")
                .then(firing_of(Some(running.firing.get()), &running.name))
                .then(place)
                .plain(format!(" returns{more}"))
        }
        NetError::SubnetHeld {
            place,
            name,
            firing,
            reserved,
            between_tries,
            ..
        } => Marked::of_plain("the subnet of ")
            .name(place)
            .plain(" is ")
            .term("held still")
            .plain(": ")
            .then(firing_of(Some(firing.get()), name))
            .plain(", which has an arc on one of its ports, is ")
            .term(under_way(*reserved, *between_tries)),
        NetError::WaitWouldBlock(blocked) => Marked::of_plain("a wait for ")
            .then(firing_of(blocked.firing.map(FiringId::get), &blocked.name))
            .then(in_net(&way(&blocked.path)?))
            .plain(
                " would block: its function is async, and its executor runs tasks only on the \
                 calling thread",
            ),
        NetError::NetHeld(held) => {
            let around = crate::said::net_by_id(outer, held.net)
                .map(|net| crate::said::wire_name(outer, net))?;
            Marked::of_plain("this net is ")
                .term("held still")
                .plain(": ")
                .name(&held.name)
                .plain(" of ")
                .name(around)
                .plain(" is ")
                .term("firable")
                .plain(" and waits")
        }
        NetError::ThreadUnavailable(unavailable) => Marked::default()
            .name(&unavailable.name)
            .plain(" could not ")
            .term("launch")
            .plain(format!(
                ": the system refused a thread ({})",
                unavailable.reason
            )),
        NetError::NoSpawner(no_spawner) => Marked::default()
            .name(&no_spawner.name)
            .plain(" could not ")
            .term("launch")
            .plain(": no executor took its async transition function"),
        // Of a token at rest: what the call did stands. One refused as it
        // would land is the library's to word.
        NetError::KeyRefused { refused, .. } => key_failed(
            refused.key,
            &refused.token?.get().to_string(),
            &refused.name,
            where_said(&way(&refused.path)?),
        ),
        _ => return None,
    })
}

/// How a firing whose function the engine abandoned ended, as the library
/// says it: `ran out of time`, `passed its deadline` or `was cancelled`.
fn abandoned_how(kind: FailureKind) -> &'static str {
    match kind {
        FailureKind::TimedOut => "ran out of time",
        FailureKind::DeadlinePassed => "passed its deadline",
        _ => "was cancelled",
    }
}

/// What the refusal's line says of `error`, a refusal `asked`, a net of the
/// tree `outer` heads, gave: the line composed from its fields, with the
/// library's words as a runner sends them ([`refusal`](crate::said::refusal))
/// on the hover; those words as they are for a refusal no line is composed
/// for.
pub(crate) fn refusal_said(outer: &Net, asked: &Net, error: &NetError) -> Said {
    Said::composed(
        refusal_line(outer, asked, error),
        crate::said::refusal(outer, asked, error),
    )
    .in_full(crate::said::refusal_in_full(outer, error))
}

/// What the refusal's line says of an answer that is an error, from its
/// fields where the code gives them, the runner's words on the hover: a key
/// that failed ([`key_failed`]); the words as they are for any other.
pub(crate) fn error_line(error: &wire::ErrorBody) -> Option<Marked> {
    error.key().map(|failed| key_line(&failed))
}

/// The key a runner says failed ([`key_failed`]), its net by the way down to
/// it, or by its nested id where the way does not read.
pub(crate) fn key_line(failed: &wire::KeyFailure) -> Marked {
    let net = match (&failed.path, &failed.nested_id) {
        (Some(path), _) => where_said(path),
        (None, Some(nested_id)) => {
            Marked::default().plain(format!(" (in the net with nested_id {nested_id})"))
        }
        (None, None) => Marked::default(),
    };
    key_failed(&failed.key, &failed.token, &failed.place, net)
}

/// A key of a token that could not be worked out again as a net the token
/// carries changed: `key crates of token 3 at Bays failed`, and `net`, where
/// that is. The change stands, and the token rests without keys.
fn key_failed(key: &str, token: &str, place: &str, net: Marked) -> Marked {
    Marked::of_plain("key ")
        .name(key)
        .plain(format!(" of token {token} at "))
        .name(place)
        .plain(" failed")
        .then(net)
}

/// Why a transition is not enabled, after its name and `is not enabled: `,
/// a net of the tree `outer` heads named as the wire names it.
fn not_enabled(outer: &Net, reason: &NotEnabledReason) -> Option<Marked> {
    Some(match reason {
        NotEnabledReason::SwitchedOff { reserved } => {
            let line = Marked::default().term("switched off");
            match reserved {
                Some(firing) => line
                    .plain(", and ")
                    .term(format!("firing {}", FiringId::get(*firing)))
                    .plain(" stays ")
                    .term("reserved"),
                None => line,
            }
        }
        NotEnabledReason::AutoConcurrencyReached { auto_concurrency } => Marked::of_plain("its ")
            .term("auto-concurrency")
            .plain(format!(" of {auto_concurrency} is reached")),
        NotEnabledReason::NoBinding => Marked::of_plain("no ").term("binding"),
        NotEnabledReason::KeepsMinimum {
            name,
            minimum,
            present,
            taking,
            ..
        } => Marked::default()
            .name(name)
            .plain(" keeps its ")
            .term("minimum")
            .plain(format!(
                " of {minimum}, and would be left with {} of the {present} present",
                present.saturating_sub(*taking)
            )),
        NotEnabledReason::NoRoom {
            name, room, needs, ..
        } => Marked::of_plain("no room in ")
            .name(name)
            .plain(format!(" for {needs}: it has room for {room}")),
        NotEnabledReason::NoRoomInCarriedNet {
            from_name,
            token,
            net,
            net_name,
            name,
            room,
            needs,
            ..
        } => {
            // As the wire names the net; by the library's name for it where
            // it is in no place of the tree.
            let carried = match crate::said::net_by_id(outer, *net) {
                Some(carried) => Marked::default().name(crate::said::wire_name(outer, carried)),
                None => Marked::of_plain("net ").name(net_name),
            };
            Marked::of_plain("no room in ")
                .name(name)
                .plain(" of ")
                .then(carried)
                .plain(format!(", which token {} at ", token.get()))
                .name(from_name)
                .plain(format!(" carries, for {needs}: it has room for {room}"))
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line's pieces as (text, mark) pairs.
    fn pieces(line: &Marked) -> Vec<(&str, Mark)> {
        line.pieces()
            .iter()
            .map(|(text, mark)| (text.as_str(), *mark))
            .collect()
    }

    /// Pieces of one mark join, empty ones go, and a cut keeps the marks of
    /// what it keeps, ending in ordinary words.
    #[test]
    fn a_line_joins_its_pieces_by_mark_and_a_cut_keeps_the_marks() {
        let line = Marked::of_plain("a ")
            .plain("b ")
            .name("Yard")
            .name("")
            .term("firing")
            .plain(" of ")
            .name("Check");
        assert_eq!(
            pieces(&line),
            [
                ("a b ", Mark::Plain),
                ("Yard", Mark::Name),
                ("firing", Mark::Term),
                (" of ", Mark::Plain),
                ("Check", Mark::Name)
            ]
        );
        assert_eq!(line.text(), "a b Yardfiring of Check");
        let cut = line.clone().cut(9);
        assert_eq!(
            pieces(&cut),
            [
                ("a b ", Mark::Plain),
                ("Yard", Mark::Name),
                ("f", Mark::Term),
                ("...", Mark::Plain)
            ]
        );
        assert_eq!(line.clone().cut(23), line, "it fits");
    }

    /// A subnet whose port a firing of the net around takes from is held
    /// still while that firing is in flight, and a launch in it refused:
    /// composed from the refusal's fields, the subnet and the transition
    /// named.
    #[test]
    fn a_launch_in_a_subnet_held_still_is_composed_from_its_fields() {
        use petritype::{Lent, NetBuilder, TakeArc};
        let gate = crate::gate::Gate::default();
        let holding = gate.clone();
        let mut desk = NetBuilder::new();
        let inbox = desk.place::<u32>("Inbox");
        desk.port(inbox);
        desk.seed(inbox, [1, 2]);
        desk.transition(
            "Sort",
            (TakeArc::new(inbox).named("letter"),),
            (),
            |_: Lent<u32>| {},
        )
        .inline();
        let mut b = NetBuilder::new();
        let seat = b.subnet_place("Desk", desk.build().expect("a desk"));
        let window = b.port_of::<u32>(seat, "Inbox");
        let grab = b
            .transition(
                "Grab",
                (TakeArc::new(window).named("letter"),),
                (),
                move |_: Lent<u32>| holding.wait(),
            )
            .id();
        let mut net = b.build().expect("an office");
        let firing = net.fire(grab).expect("Grab launches").expect("named");
        let refused = net.subnet_scope(seat.id(), |_| ()).expect_err("held still");
        assert!(matches!(refused, NetError::SubnetHeld { .. }), "{refused}");
        let said = refusal_said(&net, &net, &refused);
        let (line, sentence) = (said.line.text(), said.sentence);
        assert_eq!(
            line,
            "the subnet of Desk is held still: firing 1 of Grab, which has an arc on one of its \
             ports, is in flight"
        );
        assert!(
            sentence.is_some_and(|sentence| sentence.contains("is held still while")),
            "the library's words on the hover"
        );
        gate.open();
        net.wait(&[firing]).expect("Grab lands");
    }

    /// The firing that holds a subnet still is said by its number and by
    /// what it still does; a refusal with several reasons says each, `;
    /// also, ` between them, names and terms marked; and one with a reason
    /// no line is composed for gives none, so that the library's sentence,
    /// which says every reason, is shown whole.
    #[test]
    fn a_composed_refusal_says_every_reason_or_leaves_the_sentence_whole() {
        use petritype::{NetBuilder, PlaceId, TokenId, TransitionId};
        let net = NetBuilder::new().build().expect("a net");
        let held = |firing, (reserved, between_tries), also| NetError::SubnetHeld {
            place: "Desk".into(),
            transition: TransitionId::new(0),
            name: "Grab".into(),
            firing: FiringId::new(firing),
            reserved,
            between_tries,
            also: Box::new(also),
        };
        let said = |firing, does| {
            format!(
                "the subnet of Desk is held still: firing {firing} of Grab, which has an arc on \
                 one of its ports, is {does}"
            )
        };
        for (states, does) in [
            ((false, false), "in flight"),
            ((true, false), "reserved"),
            ((false, true), "between tries"),
        ] {
            let line = refusal_line(&net, &net, &held(2, states, Vec::new())).expect("composed");
            assert_eq!(line.text(), said(2, does));
            assert!(pieces(&line).contains(&(does, Mark::Term)), "{line:?}");
        }
        let several = held(2, (false, true), vec![held(3, (true, false), Vec::new())]);
        let line = refusal_line(&net, &net, &several).expect("composed");
        assert_eq!(
            line.text(),
            format!(
                "{}; also, {}",
                said(2, "between tries"),
                said(3, "reserved")
            )
        );
        assert!(
            pieces(&line).contains(&("firing 3", Mark::Term)),
            "{line:?}"
        );
        let full = NetError::NoSuchToken {
            place: PlaceId::new(0),
            name: "Inbox".into(),
            token: TokenId::new(1),
            also: Box::default(),
        };
        let mixed = held(2, (true, false), vec![full]);
        assert_eq!(refusal_line(&net, &net, &mixed), None);
        let whole = refusal_said(&net, &net, &mixed).line.text();
        assert!(
            whole.contains("firing 2 of transition") && whole.contains("; also, "),
            "{whole}"
        );
    }

    /// A launch in a subnet refused while a function abandoned outside it,
    /// in its sibling or in the net around, has not returned, is composed
    /// saying that function is outside the net asked and the nets inside
    /// it, as the library says: it is in no net around the sibling.
    #[test]
    fn a_function_abandoned_outside_the_net_asked_is_said_to_be_outside_it() {
        use petritype::{Lent, NetBuilder, TakeArc, TransitionId};
        for name in ["Work", "Own"] {
            let gate = crate::gate::Gate::default();
            let (began, begun) = std::sync::mpsc::channel();
            let room = |held: Option<crate::gate::Gate>| -> (Net, TransitionId) {
                let began = began.clone();
                let mut b = NetBuilder::new();
                let jobs = b.place::<u32>("Jobs");
                b.seed(jobs, [1]);
                let work = b
                    .transition(
                        "Work",
                        (TakeArc::new(jobs).named("job"),),
                        (),
                        move |_: Lent<u32>| {
                            if let Some(held) = &held {
                                let _ = began.send(());
                                held.wait();
                            }
                        },
                    )
                    .id();
                (b.build().expect("a room"), work)
            };
            let (working, work) = room(Some(gate.clone()));
            let (idle, other) = room(None);
            let mut b = NetBuilder::new();
            let first = b.subnet_place("First", working);
            let second = b.subnet_place("Second", idle);
            let jobs = b.place::<u32>("Jobs");
            b.seed(jobs, [1]);
            let (held, own_began) = (gate.clone(), began.clone());
            let own = b
                .transition(
                    "Own",
                    (TakeArc::new(jobs).named("job"),),
                    (),
                    move |_: Lent<u32>| {
                        let _ = own_began.send(());
                        held.wait();
                    },
                )
                .id();
            let mut net = b.build().expect("a house");
            if name == "Work" {
                net.subnet_scope(first.id(), |room| room.fire(work))
                    .expect("the first room")
                    .expect("Work launches");
            } else {
                net.fire(own).expect("Own launches");
            }
            // Cancelled before it began, it would not run at all.
            begun
                .recv_timeout(std::time::Duration::from_secs(20))
                .expect("the function runs");
            net.cancel_in_flight();
            let refused = net
                .subnet_scope(second.id(), |room| room.fire(other))
                .expect("the second room")
                .expect_err("refused for the function");
            assert!(
                matches!(&refused, NetError::FunctionStillRunning(running) if running.around),
                "{name}: {refused}"
            );
            let asked = net.subnet(second.id()).expect("the second room");
            assert_eq!(
                refusal_line(&net, asked, &refused)
                    .expect("composed")
                    .text(),
                format!(
                    "nothing launches until the function of firing 1 of {name} (outside this \
                     net and the nets inside it) returns"
                ),
                "{name}"
            );
            gate.open();
        }
    }

    /// A refusal of a net in process that says why a transition cannot
    /// launch is composed from its fields, the library's words as a runner
    /// sends them kept for the hover: a transition not yet due, one waiting
    /// for a thread at the thread limit, one whose auto-concurrency is
    /// reached, one with no room in its output place, and one its input
    /// place's minimum holds back.
    #[test]
    fn a_refusal_of_a_net_in_process_is_composed_from_its_fields() {
        use petritype::{Clock, Lent, NetBuilder, TakeArc, Timing};
        use std::time::Duration;
        let eight = petritype::SystemTime::UNIX_EPOCH + Duration::from_secs(8 * 3600);
        let gate = crate::gate::Gate::default();
        let holding = gate.clone();
        let mut b = NetBuilder::new();
        b.clock(Clock::simulated(eight));
        let bell = b.place::<u32>("Bell");
        let desk = b.place::<u32>("Desk");
        let inbox = b.place::<u32>("Inbox");
        let shelf = b.place::<u32>("Shelf");
        let stock = b.place::<u32>("Stock");
        b.seed(bell, [1]);
        b.seed(desk, [1, 2]);
        b.seed(inbox, [1]);
        b.seed(shelf, [0]);
        b.seed(stock, [5, 6]);
        b.capacity(shelf, 1);
        b.minimum(stock, 1);
        let ring = b
            .transition(
                "Ring",
                (TakeArc::new(bell).named("bell"),),
                (),
                |_: Lent<u32>| {},
            )
            .timing(Timing::after(Duration::from_secs(10)))
            .id();
        let hold = b
            .transition(
                "Hold",
                (TakeArc::new(desk).named("desk"),),
                (),
                move |_: Lent<u32>| holding.wait(),
            )
            .id();
        let stock_up = b
            .transition(
                "Stock Up",
                (TakeArc::new(inbox).named("item"),),
                (shelf.named("shelf"),),
                |item: Lent<u32>| (*item,),
            )
            .id();
        let sell = b
            .transition(
                "Sell",
                (TakeArc::new(stock).named("item"),),
                (),
                |_: Lent<u32>| {},
            )
            .id();
        let mut net = b.build().expect("the net builds");
        let one = petritype::Launch {
            threads: std::num::NonZeroUsize::new(1),
            wait: false,
        };
        let said = |net: &Net, error: &NetError| {
            let said = refusal_said(net, net, error);
            assert_eq!(
                said.sentence.as_deref(),
                Some(crate::said::refusal(net, net, error).as_str()),
                "the library's words on the hover"
            );
            said.line.text()
        };
        let refused = net.fire(ring).expect_err("not due");
        assert_eq!(said(&net, &refused), "Ring is not due until 08:00:10");
        let firing = net
            .fire_with(hold, one)
            .expect("Hold launches")
            .expect("named");
        let refused = net.fire_with(sell, one).expect_err("no thread left");
        assert_eq!(
            said(&net, &refused),
            "Sell waits for a thread: 1 of 1 in use"
        );
        let refused = net.fire(hold).expect_err("one at a time");
        assert_eq!(
            said(&net, &refused),
            "Hold is not enabled: its auto-concurrency of 1 is reached"
        );
        gate.open();
        net.wait(&[firing]).expect("Hold lands");
        let refused = net.fire(stock_up).expect_err("the shelf is full");
        assert_eq!(
            said(&net, &refused),
            "Stock Up is not enabled: no room in Shelf for 1: it has room for 0"
        );
        net.fire_with(sell, petritype::Launch::WAIT)
            .expect("Sell launches")
            .expect("named");
        let refused = net.fire(sell).expect_err("the stock keeps one");
        assert_eq!(
            said(&net, &refused),
            "Sell is not enabled: Stock keeps its minimum of 1, and would be left with 0 of the \
             1 present"
        );
    }

    /// Something due on the clock at or before the clock's reading, what a
    /// run given an instant could not bring about, is said as due since
    /// then, as the library says it: each kind, in a net inside, the
    /// instant at the reading and before it; one after it is said as due
    /// then. Names and terms keep their marks.
    #[test]
    fn a_clock_wait_at_or_before_the_reading_says_it_has_been_due_since() {
        use std::time::Duration;
        let eight = petritype::SystemTime::UNIX_EPOCH + Duration::from_secs(8 * 3600);
        let at = eight + Duration::from_secs(20);
        let path = vec![PathStep::token("Shelf", "0", "")];
        let line = |what: Due, reading: petritype::SystemTime| {
            Told::Clock {
                at,
                what,
                transition: "Carried".into(),
                path: path.clone(),
                switched_off: false,
                holder: None,
            }
            .line(reading)
        };
        let later = at + Duration::from_secs(40);
        for reading in [at, later] {
            let fire = line(Due::Fire, reading);
            assert_eq!(
                fire.text(),
                "the clock: Carried has been due to fire since 08:00:20 (in Shelf/#0/)"
            );
            assert_eq!(
                pieces(&fire),
                [
                    ("the clock: ", Mark::Plain),
                    ("Carried", Mark::Name),
                    (" has been due to ", Mark::Plain),
                    ("fire", Mark::Term),
                    (" since 08:00:20 (in ", Mark::Plain),
                    ("Shelf/#0/", Mark::Name),
                    (")", Mark::Plain),
                ]
            );
            assert_eq!(
                line(Due::Recheck, reading).text(),
                "the clock: Carried has been due to be asked again since 08:00:20 (in Shelf/#0/)"
            );
            assert_eq!(
                line(Due::Try(3), reading).text(),
                "the clock: the next try of firing 3 of Carried has been due since 08:00:20 (in \
                 Shelf/#0/)"
            );
            assert_eq!(
                line(Due::Deadline(3), reading).text(),
                "the clock: firing 3 of Carried reached its net-time deadline at 08:00:20 (in \
                 Shelf/#0/)"
            );
        }
        assert_eq!(
            line(Due::Fire, eight).text(),
            "the clock: Carried is due to fire at 08:00:20 (in Shelf/#0/)"
        );
        assert_eq!(
            line(Due::Deadline(3), eight).text(),
            "the clock: firing 3 of Carried reaches its net-time deadline at 08:00:20 (in \
             Shelf/#0/)"
        );
    }

    /// Something due in a net a firing holds is said with that firing before
    /// where it is, the same words whether the firing reads the token that
    /// carries the net or took it; one reserved or between tries says so, and a function
    /// abandoned is said to hold it. A firing in another net than the one
    /// asked says where it is.
    #[test]
    fn what_is_due_in_a_net_a_firing_holds_is_said_with_that_firing() {
        use std::time::Duration;
        let nine = petritype::SystemTime::UNIX_EPOCH + Duration::from_secs(9 * 3600);
        let line = |state: Holds, path: Vec<PathStep>| {
            Told::Clock {
                at: nine,
                what: Due::Fire,
                transition: "Charge".into(),
                path: vec![PathStep::subnet("Yard"), PathStep::token("Bay", "0", "")],
                switched_off: false,
                holder: Some(HolderTold {
                    firing: Some(4),
                    transition: "Move".into(),
                    path,
                    state,
                }),
            }
            .line(nine + Duration::from_secs(60))
        };
        let since = "the clock: Charge has been due to fire since 09:00, its net held by ";
        for (state, held) in [
            (Holds::Reads, "firing 4 of Move"),
            (Holds::InFlight, "firing 4 of Move"),
            (Holds::Reserved, "firing 4 of Move, reserved"),
            (Holds::BetweenTries, "firing 4 of Move, between tries"),
            (Holds::Keeps, "the abandoned function of firing 4 of Move"),
        ] {
            assert_eq!(
                line(state, Vec::new()).text(),
                format!("{since}{held} (in Yard > Bay/#0/)"),
                "{state:?}"
            );
        }
        let deeper = line(Holds::Reads, vec![PathStep::subnet("Yard")]);
        assert_eq!(
            deeper.text(),
            format!("{since}firing 4 of Move in Yard (in Yard > Bay/#0/)")
        );
        let marked = pieces(&deeper);
        for piece in [
            ("Charge", Mark::Name),
            ("firing 4", Mark::Term),
            ("Move", Mark::Name),
        ] {
            assert!(marked.contains(&piece), "{piece:?}: {marked:?}");
        }
    }

    /// The firing that holds a token a transition waits for is said with
    /// what it still does, as the wire's `state` tells it, `between_tries`
    /// among them; and a `held` with no token, of a net inside that is itself
    /// held, composes no line, so that its words are shown.
    #[test]
    fn a_waits_holder_is_said_as_its_state_tells_it() {
        let told = |waiting: Value| {
            let waiting: wire::Waiting = serde_json::from_value(waiting).expect("a wait");
            Told::of_wire(&waiting).map(|told| told.line(petritype::SystemTime::UNIX_EPOCH).text())
        };
        for (state, held) in [
            ("reads", "read by firing 4 of Check"),
            (
                "keeps",
                "kept by the abandoned function of firing 4 of Check",
            ),
            (
                "in_flight",
                "carrying a net with firing 4 of Check in flight",
            ),
            ("reserved", "carrying a net with firing 4 of Check reserved"),
            (
                "between_tries",
                "carrying a net with firing 4 of Check between tries",
            ),
        ] {
            assert_eq!(
                told(serde_json::json!({
                    "kind": "free_token", "words": "w", "transition": "Unload", "use": "take",
                    "token": {"place": "Yard", "id": "2"},
                    "holder": {"firing": 4, "transition": "Check", "state": state}})),
                Some(format!(
                    "Unload waits for a free token: token 2 at Yard, which it would take, {held}"
                ))
            );
        }
        assert_eq!(
            told(serde_json::json!({
                "kind": "held", "words": "w", "path": [{"place": "Desk"}], "nested_id": "3",
                "holder": {"firing": 4, "transition": "Check", "state": "between_tries"}})),
            None
        );
    }

    /// A transition that waits for a free token another firing holds is
    /// told with that firing, by its number, from the refusal's fields:
    /// one that reads the token, in the net asked or a net inside it; one
    /// whose function, abandoned, keeps it, with why it was abandoned; and
    /// a firing of a net around, which the refusal cannot name.
    #[test]
    fn a_token_in_use_is_said_with_the_firing_that_holds_it() {
        use petritype::{NetBuilder, TransitionId};
        let net = NetBuilder::new().build().expect("a net");
        let refused = |reader: Option<&str>, abandoned: Option<FailureKind>, takes: bool| {
            let error = NetError::TokensBeingRead {
                transition: TransitionId::new(1),
                name: "Change".into(),
                reader: reader.map(|name| (TransitionId::new(0), name.into())),
                firing: reader.map(|_| FiringId::new(4)),
                abandoned,
                path: Vec::new(),
                names: None,
                takes,
            };
            refusal_line(&net, &net, &error).expect("composed").text()
        };
        assert_eq!(
            refused(Some("Look"), None, true),
            "Change waits for a free token: firing 4 of Look reads a token it would take"
        );
        assert_eq!(
            refused(Some("Look"), None, false),
            "Change waits for a free token: firing 4 of Look reads a token its reset arc would \
             be handed"
        );
        for (kind, how) in [
            (FailureKind::TimedOut, "ran out of time"),
            (FailureKind::DeadlinePassed, "passed its deadline"),
            (FailureKind::Cancelled, "was cancelled"),
        ] {
            assert_eq!(
                refused(Some("Look"), Some(kind), true),
                format!(
                    "Change waits for a free token: the function of firing 4 of Look, abandoned \
                     when its firing {how}, keeps a token it would take"
                )
            );
        }
        assert_eq!(
            refused(Some("Look"), Some(FailureKind::Cancelled), false),
            "Change waits for a free token: the function of firing 4 of Look, abandoned when its \
             firing was cancelled, keeps a token its reset arc would be handed"
        );
        assert_eq!(
            refused(None, None, true),
            "Change waits for a free token: a firing around it reads a token it would take"
        );
    }

    /// The one place that colours the pieces tells names and terms apart
    /// from ordinary words, and from each other, in either theme.
    #[test]
    fn names_and_terms_are_coloured_apart_from_ordinary_words_in_either_theme() {
        for palette in [Palette::LIGHT, Palette::DARK] {
            let plain = colour(Mark::Plain, &palette);
            let name = colour(Mark::Name, &palette);
            let term = colour(Mark::Term, &palette);
            assert_eq!(plain, palette.text);
            assert_ne!(name, plain);
            assert_ne!(term, plain);
            assert_ne!(name, term);
        }
    }
}
