//! The token filter: which tokens of the shown places are drawn, chosen by
//! their keys (DESIGN §3.6).
//!
//! [`ViewFilter`] chooses the places and transitions the
//! view shows; [`TokenFilter`] chooses which of the shown places' tokens it
//! draws. The two compose: a token is drawn when its place is shown and it
//! matches. A token the filter hides keeps its entity, marked
//! [`FilteredOut`]: it is not drawn, not picked, takes no slot in its place,
//! and the inspector and the tooltip never show it. [`HiddenTokens`] counts
//! the hidden tokens of every shown place, so that a place's count reads
//! `matching / count` and a banner says how many are hidden, and nothing
//! hidden is ever taken for absent.
//!
//! Everything here is headless and kept by
//! [`MirrorPlugin`](crate::MirrorPlugin); the filter bar and the banner that
//! set and show it are drawn by [`RenderPlugin`](crate::RenderPlugin).

use std::cmp::Ordering;
use std::collections::HashMap;

use bevy::prelude::*;
use petritype::{Comparison, Filter, KeyValue, Keys, Operand, PlaceId};

use crate::mirror::{DirtyPlaces, StaleLabel, Unplaced};
use crate::reader::{
    Epoch, FilterSummary, GuardSummary, HeldInPlace, KeySummary, NetReader, NetView,
};
use crate::remote::RemoteNet;
use crate::view::{FilteredOut, InPane, TokenView, Tween, ViewFilter, ViewIndex};

/// Which tokens the view draws, by their keys: a core
/// [`Query`](petritype::Query), and a *tabs* mode in which one key's values
/// are tabs and one of them (or "all") is chosen.
///
/// The filter bar's choices are `one_of` filters, one a key, joined by
/// `all_of` when there are several. The effective query
/// ([`effective`](TokenFilter::effective)) is the query with, in tabs mode
/// with a tab chosen, `one_of(key, [tab])` joined to its filter. A token of
/// a shown place is drawn when the effective query keeps it, by
/// [`NetView::matches`]: its place lies in the query's
/// [`places`](petritype::Query::places) and under its
/// [`prefix`](petritype::Query::prefix), when they are set (the filter bar
/// uses neither; code may), and its keys pass the filter. The viewer judges
/// by the keys alone, so a comparison with a net parameter and a designer's
/// filter keep nothing.
///
/// The default is inactive and draws every token. Set it from any system,
/// as the filter bar does:
///
/// ```
/// use petritype::Filter;
/// use petritype_bevy::TokenFilter;
///
/// let mut filter = TokenFilter::default();
/// filter.toggle("class", "Bird".into());
/// filter.toggle("class", "Mammal".into());
/// assert!(filter.is_on("class", &"Mammal".into()));
/// filter.set_tabs(Some("diet".into()));
/// filter.select_tab(Some("Omnivore".into()));
/// assert_eq!(
///     filter.effective().filter,
///     Some(Filter::all_of([
///         Filter::one_of("class", ["Bird", "Mammal"]),
///         Filter::one_of("diet", ["Omnivore"]),
///     ]))
/// );
/// filter.clear();
/// assert!(!filter.is_active());
/// ```
///
/// It is separate from [`ViewFilter`], which says which part of the net is
/// laid out: changing it rebuilds nothing, it only marks tokens
/// [`FilteredOut`] or not.
///
/// # The projection
///
/// With [`projected`](TokenFilter::projected) on, a remote net is asked to
/// apply the effective query itself (`set_filter`, protocol §13.4, DESIGN
/// §3.6), the net process on a pipe or petritype-server for this client
/// over HTTP: the far end stops sending what the hidden tokens are, the
/// mirror knows only the matching ones (a hidden token has no entity at
/// all), and each place's count stays the truth, with how many match, `N of
/// M`. It is off by default, and does nothing for a net in process, over a
/// connection that takes no `set_filter`, or while the filter hides
/// nothing; the Project button of the filter bar says which.
#[derive(Resource, Debug, Clone, Default, PartialEq, Eq)]
pub struct TokenFilter {
    /// The filter, the bar's `one_of`s joined by `all_of`, and the places
    /// and the name prefix the tokens drawn are limited to, which the bar
    /// leaves unset.
    pub query: petritype::Query,
    /// The key whose values are tabs, in tabs mode, or `None`.
    pub tabs: Option<String>,
    /// The chosen tab, a value of [`tabs`](TokenFilter::tabs): `None` is
    /// "all". Read only in tabs mode.
    pub tab: Option<KeyValue>,
    /// Whether a remote net is projected through the effective query on
    /// its connection, rather than filtered by the view alone (see above).
    /// [`clear`](TokenFilter::clear) leaves it as it is.
    pub projected: bool,
}

impl TokenFilter {
    /// The query the tokens are judged by: the query, and in tabs mode with
    /// a tab chosen, `one_of(tabs, [tab])` joined to its filter.
    pub fn effective(&self) -> petritype::Query {
        let mut parts = parts(self.query.filter.as_ref());
        if let (Some(key), Some(value)) = (&self.tabs, &self.tab) {
            parts.push(Filter::one_of(key.clone(), [value.clone()]));
        }
        petritype::Query {
            filter: joined(parts),
            ..self.query.clone()
        }
    }

    /// Whether it hides anything at all: the effective query has a filter
    /// or a restriction.
    pub fn is_active(&self) -> bool {
        let query = self.effective();
        query.filter.is_some() || query.places.is_some() || query.prefix.is_some()
    }

    /// Whether `value` of `key` is on: the `one_of` for `key` accepts it.
    pub fn is_on(&self, key: &str, value: &KeyValue) -> bool {
        parts(self.query.filter.as_ref())
            .iter()
            .any(|filter| matches!(filter, Filter::OneOf { key: k, values } if k == key && values.contains(value)))
    }

    /// Turns `value` of `key` on or off: the `one_of` for `key` gains or
    /// loses it, and one left with no value goes, so that no value on means
    /// no filter for the key.
    pub fn toggle(&mut self, key: &str, value: KeyValue) {
        let mut parts = parts(self.query.filter.as_ref());
        let at = parts
            .iter()
            .position(|filter| matches!(filter, Filter::OneOf { key: k, .. } if k == key));
        match at {
            None => parts.push(Filter::one_of(key, [value])),
            Some(at) => {
                if let Filter::OneOf { values, .. } = &mut parts[at] {
                    match values.iter().position(|v| *v == value) {
                        Some(found) => {
                            values.remove(found);
                        }
                        None => values.push(value),
                    }
                    if values.is_empty() {
                        parts.remove(at);
                    }
                }
            }
        }
        self.query.filter = joined(parts);
    }

    /// Turns tabs mode on for `key`, or off with `None`, with "all" chosen.
    /// The key's `one_of`, if it had one, goes: its toggles are replaced by
    /// the tabs.
    pub fn set_tabs(&mut self, key: Option<String>) {
        if let Some(key) = &key {
            let mut parts = parts(self.query.filter.as_ref());
            parts.retain(|filter| !matches!(filter, Filter::OneOf { key: k, .. } if k == key));
            self.query.filter = joined(parts);
        }
        self.tabs = key;
        self.tab = None;
    }

    /// Chooses a tab: a value of the tabs key, or `None` for "all".
    pub fn select_tab(&mut self, value: Option<KeyValue>) {
        self.tab = value;
    }

    /// Clears the filter, the places and prefix, tabs mode and the tab. Every
    /// token is drawn again. The [`projected`](TokenFilter::projected)
    /// switch stays: with nothing to project through, a projection ends,
    /// and the next filter is projected again.
    pub fn clear(&mut self) {
        *self = TokenFilter {
            projected: self.projected,
            ..TokenFilter::default()
        };
    }

    /// The query a remote net is to be projected through, while the switch
    /// is on and the filter hides something.
    pub fn projection(&self) -> Option<petritype::Query> {
        (self.projected && self.is_active()).then(|| self.effective())
    }
}

/// The filters `filter` joins: an `all_of`'s, the filter alone, or none.
fn parts(filter: Option<&Filter>) -> Vec<Filter> {
    match filter {
        None => Vec::new(),
        Some(Filter::AllOf { filters }) => filters.clone(),
        Some(filter) => vec![filter.clone()],
    }
}

/// Filters joined: none, the one alone, or `all_of` several.
fn joined(mut parts: Vec<Filter>) -> Option<Filter> {
    match parts.len() {
        0 => None,
        1 => parts.pop(),
        _ => Some(Filter::all_of(parts)),
    }
}

/// Whether a token whose place declares `declared` and whose keys are
/// `keys` passes `filter`, by protocol §13.2: values compare by kind and
/// value, a whole number standing for a number with a fraction and strings
/// by code point; a key the token lacks, and a value of another kind, is
/// equal to nothing and has no order, so `not_equal` accepts it and
/// `equal`, `one_of` and the four order comparisons reject it. A filter
/// that names a key the place does not declare rejects every token, as a
/// query keeps nothing of such a place. The keys alone cannot answer a
/// comparison with a net parameter or a designer's filter, which reject
/// every token here.
pub(crate) fn accepts(filter: &Filter, declared: &[KeySummary], keys: &Keys) -> bool {
    let declares = |key: &str| declared.iter().any(|declared| declared.name == key);
    match filter {
        Filter::Compare {
            key,
            comparison,
            operand: Operand::Value(against),
        } => {
            declares(key)
                && match keys.get(key).and_then(|have| order(have, against)) {
                    Some(ordering) => passes(*comparison, ordering),
                    None => *comparison == Comparison::NotEqual,
                }
        }
        Filter::OneOf { key, values } => {
            declares(key) && keys.get(key).is_some_and(|have| values.contains(have))
        }
        Filter::AllOf { filters } => filters.iter().all(|filter| accepts(filter, declared, keys)),
        Filter::Absent { key } => declares(key) && keys.get(key).is_none(),
        Filter::Present { key } => declares(key) && keys.get(key).is_some(),
        _ => false,
    }
}

/// How a key's value compares with a value, as the core compares them: a
/// whole number and a number with a fraction by their numbers, values of
/// one kind by their order, and values of two other kinds not at all.
fn order(have: &KeyValue, against: &KeyValue) -> Option<Ordering> {
    match (have, against) {
        (KeyValue::Float(a), KeyValue::Int(b)) => a.partial_cmp(&(*b as f64)),
        (KeyValue::Int(a), KeyValue::Float(b)) => (*a as f64).partial_cmp(b),
        _ if have.kind() == against.kind() => Some(have.cmp(against)),
        _ => None,
    }
}

/// Whether a key that compares as `ordering` with the value passes.
fn passes(comparison: Comparison, ordering: Ordering) -> bool {
    match comparison {
        Comparison::Equal => ordering.is_eq(),
        Comparison::NotEqual => ordering.is_ne(),
        Comparison::LessThan => ordering.is_lt(),
        Comparison::AtMost => ordering.is_le(),
        Comparison::GreaterThan => ordering.is_gt(),
        Comparison::AtLeast => ordering.is_ge(),
        // A comparison this version does not know judges nothing.
        _ => false,
    }
}

/// Why the projection would do nothing, or `None` if it would project:
/// the Project button is dim, and its tooltip says why (DESIGN §3.6).
pub(crate) fn project_blocker(
    remote: Option<&RemoteNet>,
    filter: &TokenFilter,
) -> Option<&'static str> {
    match remote {
        None => Some("projecting needs a remote net: a net in process has no connection"),
        Some(remote) if !remote.can_project() => {
            Some("projecting needs a connection that takes set_filter")
        }
        Some(_) if !filter.is_active() => Some("set a token filter to project the net through it"),
        Some(_) => None,
    }
}

/// Whether the filter bar, which lists the keys of the shown places and
/// sets the [`TokenFilter`], is on screen.
///
/// Hidden at first; `K` and the Filter button toggle it. A remote net is
/// asked for the values of each key (`distinct`) when it opens, if the
/// mirror does not know every token. Kept by
/// [`MirrorPlugin`](crate::MirrorPlugin), like [`Inspector`](crate::Inspector).
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FilterBar {
    /// Whether the bar is on screen.
    pub open: bool,
}

/// How many tokens of each shown place the [`TokenFilter`] hides: the
/// numbers behind a place's `matching / count` and the banner's count.
///
/// Kept by [`MirrorPlugin`](crate::MirrorPlugin) from the token entities
/// marked [`FilteredOut`], so it counts what the view knows: every token of
/// a net in process, and the listed tokens of a remote net, which are all of
/// them unless a place holds more than its state listed (DESIGN §4.3).
/// Nothing is known of the keys of the rest, which are not drawn either.
#[derive(Resource, Debug, Clone, Default, PartialEq, Eq)]
pub struct HiddenTokens {
    active: bool,
    hidden: HashMap<PlaceId, usize>,
}

impl HiddenTokens {
    /// Whether a token filter is active, so that counts read
    /// `matching / count`.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// How many of `place`'s tokens the filter hides; zero for a place the
    /// view does not show.
    pub fn in_place(&self, place: PlaceId) -> usize {
        self.hidden.get(&place).copied().unwrap_or(0)
    }

    /// How many tokens of the shown places the filter hides.
    pub fn total(&self) -> usize {
        self.hidden.values().sum()
    }

    /// How many of `place`'s tokens are known to match: its known tokens
    /// less the hidden ones. Every token for a net in process; for a remote
    /// place holding more than it listed, a lower bound
    /// ([`is_partial`](HiddenTokens::is_partial)); under a projection, what
    /// the process says matches.
    pub fn matching(&self, view: &NetView, place: PlaceId) -> usize {
        match view.projected_matching(place) {
            Some(matching) => matching,
            None => view.known(place).saturating_sub(self.in_place(place)),
        }
    }

    /// Whether `place` holds tokens the view knows nothing of, whose keys
    /// are therefore not known: a remote place holding more than it listed.
    /// Under a projection the process counts them, and none is.
    pub fn is_partial(&self, view: &NetView, place: PlaceId) -> bool {
        view.projected_matching(place).is_none() && view.count(place) > view.known(place)
    }
}

/// A count of tokens, plainly: `3 tokens`, `1 token`.
pub(crate) fn count_text(count: usize) -> String {
    let noun = if count == 1 { "token" } else { "tokens" };
    format!("{count} {noun}")
}

/// What a place's count says: `3 tokens`, or while a filter is active
/// `1 / 3 tokens`, matching over all, with `+` after the matching number
/// when some of the place's tokens are not known to the view. It counts the
/// tokens drawn there, a token a firing reserved took among them, and says
/// how many of them a firing holds, `3 tokens (1 held)` ([`with_held`]).
pub(crate) fn count_label(
    hidden: &HiddenTokens,
    view: &NetView,
    place: PlaceId,
    held: HeldInPlace,
) -> String {
    let count = view.count(place) + held.reserved;
    let noun = if count == 1 { "token" } else { "tokens" };
    if !hidden.is_active() {
        return with_held(count_text(count), held);
    }
    let plus = if hidden.is_partial(view, place) {
        "+"
    } else {
        ""
    };
    with_held(
        format!("{}{plus} / {count} {noun}", hidden.matching(view, place)),
        held,
    )
}

/// A place's count, `count`, followed by how many of the tokens it counts
/// a firing holds, `2 (1 held)`, when any is: a token a firing reserved
/// took, or one a firing reads; with none held, the count alone.
pub(crate) fn with_held(count: String, held: HeldInPlace) -> String {
    match held.held {
        0 => count,
        n => format!("{count} ({n} held)"),
    }
}

/// What the banner says: `5 tokens hidden by filter | clear`, with `+` when
/// a shown place holds tokens the view knows nothing of, and `, projected`
/// while the connection projects the net through the filter. ASCII, as the
/// bundled font has nothing else (DESIGN §10).
pub(crate) fn banner_text(total: usize, partial: bool, projected: bool) -> String {
    let noun = if total == 1 { "token" } else { "tokens" };
    let plus = if partial { "+" } else { "" };
    let projected = if projected { ", projected" } else { "" };
    format!("{total}{plus} {noun} hidden by filter{projected} | clear")
}

/// A filter as a reader writes it, in the words petritype-dot and the
/// Python drawing use: a comparison as `weight > 20.5` with the signs `=`,
/// `!=`, `<`, `<=`, `>` and `>=`, a net parameter as `$limit`, and a fixed
/// value as JSON writes it ([`value_text`]); `zone in {7, 9}`; `courier
/// absent` and `courier present`; a designer's filter by its name, and a
/// filter over all as `two_heaviest over all`; and `all_of` as its filters
/// joined by `and`, an inner one in brackets.
pub(crate) fn filter_label(filter: &FilterSummary) -> String {
    match filter {
        FilterSummary::Compare {
            key,
            comparison,
            operand,
        } => {
            let sign = match comparison {
                Comparison::Equal => "=",
                Comparison::NotEqual => "!=",
                Comparison::LessThan => "<",
                Comparison::AtMost => "<=",
                Comparison::GreaterThan => ">",
                Comparison::AtLeast => ">=",
                // A comparison this version cannot spell is still one.
                _ => "?",
            };
            let operand = match operand {
                Operand::Value(value) => value_text(value),
                Operand::Parameter(name) => format!("${name}"),
            };
            format!("{key} {sign} {operand}")
        }
        FilterSummary::OneOf { key, values } => {
            let values: Vec<String> = values.iter().map(value_text).collect();
            format!("{key} in {{{}}}", values.join(", "))
        }
        FilterSummary::AllOf { filters } => filters
            .iter()
            .map(|filter| match filter {
                FilterSummary::AllOf { .. } => format!("({})", filter_label(filter)),
                _ => filter_label(filter),
            })
            .collect::<Vec<_>>()
            .join(" and "),
        FilterSummary::Absent { key } => format!("{key} absent"),
        FilterSummary::Present { key } => format!("{key} present"),
        FilterSummary::Function { name } => name.clone(),
        FilterSummary::OverAll { name } => format!("{name} over all"),
    }
}

/// A transition's guard as a reader writes it, in the words petritype-dot
/// and the Python drawing use: `parcel.zone = van.zone` for `same_key`,
/// its arcs in the order written, a designer's guard by its name, and
/// `all_of` as its guards joined by `and`, an inner one in brackets, as a
/// filter's text is written ([`filter_label`]). Never cut short.
pub(crate) fn guard_label(guard: &GuardSummary) -> String {
    match guard {
        GuardSummary::SameKey { arcs: [a, b] } => {
            format!("{}.{} = {}.{}", a.arc, a.key, b.arc, b.key)
        }
        GuardSummary::AllOf { guards } => guards
            .iter()
            .map(|guard| match guard {
                GuardSummary::AllOf { .. } => format!("({})", guard_label(guard)),
                _ => guard_label(guard),
            })
            .collect::<Vec<_>>()
            .join(" and "),
        GuardSummary::Function { name } => name.clone(),
    }
}

/// A transition's guard as the drawings write it under the transition's
/// name, as coloured Petri nets draw one: [`guard_label`] in square
/// brackets, `[parcel.zone = van.zone and fits]`.
pub(crate) fn guard_line(guard: &GuardSummary) -> String {
    format!("[{}]", guard_label(guard))
}

/// A filter's fixed value as JSON writes it, so that the string `class =
/// "true"` and the value `flying = true` cannot be mistaken, nor `weight >
/// 20.0` and `zone = 20`: a string in double quotes, escaped as JSON
/// escapes it, a number with a fraction with its point.
pub(crate) fn value_text(value: &KeyValue) -> String {
    match value {
        KeyValue::Str(text) => {
            let mut out = String::with_capacity(text.len() + 2);
            out.push('"');
            for ch in text.chars() {
                match ch {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    '\u{8}' => out.push_str("\\b"),
                    '\u{c}' => out.push_str("\\f"),
                    ch if u32::from(ch) < 0x20 => {
                        out.push_str(&format!("\\u{:04x}", u32::from(ch)));
                    }
                    ch => out.push(ch),
                }
            }
            out.push('"');
            out
        }
        KeyValue::Float(number) => format!("{number:?}"),
        other => other.to_string(),
    }
}

/// A token's key value as the inspector writes it on the token's row: a
/// string as it is, and a number with a fraction with its point, as a
/// filter's text writes one ([`value_text`]), `20.0` and never `20`, so that
/// the row and a filter on the key agree.
pub(crate) fn key_text(value: &KeyValue) -> String {
    match value {
        KeyValue::Float(_) => value_text(value),
        other => other.to_string(),
    }
}

/// A query as the status line, the filter bar and the inspector write the
/// token filter: its filter as a reader writes it ([`filter_label`]), then
/// the places it is limited to, named by `place_name`, and the name prefix;
/// `everything` for one that limits nothing.
pub(crate) fn query_text(
    query: &petritype::Query,
    place_name: impl Fn(PlaceId) -> String,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(filter) = &query.filter {
        parts.push(filter_label(&FilterSummary::of(filter)));
    }
    if let Some(places) = &query.places {
        let names: Vec<String> = places.iter().map(|&place| place_name(place)).collect();
        parts.push(format!("in places {{{}}}", names.join(", ")));
    }
    if let Some(prefix) = &query.prefix {
        parts.push(format!("in places named {prefix}*"));
    }
    if parts.is_empty() {
        "everything".to_string()
    } else {
        parts.join(" and ")
    }
}

/// The keys the shown places declare, by name, in order of first
/// appearance: what the filter bar lists. A key one shown place declares
/// as one a token may lack is listed so.
pub(crate) fn shown_keys(view: &NetView, index: &ViewIndex) -> Vec<KeySummary> {
    let mut keys: Vec<KeySummary> = Vec::new();
    for place in view.places() {
        if !index.places.contains_key(&place.id) {
            continue;
        }
        for key in place.keys {
            match keys.iter_mut().find(|known| known.name == key.name) {
                Some(known) => known.optional |= key.optional,
                None => keys.push(key),
            }
        }
    }
    keys
}

/// Adds the token filter, the filter bar's switch and the hidden counts to
/// the mirror. Called from [`MirrorPlugin`](crate::MirrorPlugin), which
/// orders the systems.
pub(crate) fn build(app: &mut App) {
    app.init_resource::<TokenFilter>()
        .init_resource::<FilterBar>()
        .init_resource::<HiddenTokens>();
}

/// Marks [`FilteredOut`] the token entities the [`TokenFilter`] hides, and
/// unmarks the ones it no longer hides.
///
/// Every token is judged again when the filter changes or the view was
/// rebuilt; otherwise only the tokens that arrived since the last frame and
/// the ones whose value changed (a replace may change keys), so that a
/// frame costs what changed. A place whose tokens were marked or unmarked
/// is laid out again: the drawn tokens are packed into its slots, and a
/// token shown again snaps into its slot. After a change of the filter, the
/// tokens at rest snap too, rather than slide.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn filter_tokens(
    mut commands: Commands,
    net: NetReader,
    filter: Res<TokenFilter>,
    index: Res<ViewIndex>,
    mut dirty: ResMut<DirtyPlaces>,
    tokens: Query<(Entity, &TokenView, Has<FilteredOut>, Has<Tween>), Without<InPane>>,
    fresh: Query<
        Entity,
        (
            With<TokenView>,
            Without<InPane>,
            Or<(Added<TokenView>, With<StaleLabel>)>,
        ),
    >,
    mut built: Local<Option<(Option<Epoch>, ViewFilter)>>,
) {
    let shown = (index.epoch(), index.filter.clone());
    let rebuilt = built.as_ref() != Some(&shown);
    if rebuilt {
        *built = Some(shown);
    }
    let whole = rebuilt || filter.is_changed();
    let active = filter.is_active();
    if !whole && (!active || fresh.is_empty()) {
        return;
    }
    let effective = filter.effective();
    let net = net.view();
    let mut moved: Vec<PlaceId> = Vec::new();
    let mut judge = |entity: Entity, view: &TokenView, hidden: bool| {
        let hide = active && !net.matches(&effective, view.place, view.id);
        if hide == hidden {
            return;
        }
        let mut entity = commands.entity(entity);
        if hide {
            entity.insert(FilteredOut);
        } else {
            entity.remove::<FilteredOut>().insert(Unplaced);
        }
        dirty.0.insert(view.place);
        if !moved.contains(&view.place) {
            moved.push(view.place);
        }
    };
    if whole {
        for (entity, view, hidden, _) in &tokens {
            judge(entity, view, hidden);
        }
        // The rest of a place laid out again snap into their new slots.
        for (entity, view, hidden, tweening) in &tokens {
            if !hidden && !tweening && moved.contains(&view.place) {
                commands.entity(entity).insert(Unplaced);
            }
        }
    } else {
        for entity in &fresh {
            if let Ok((entity, view, hidden, _)) = tokens.get(entity) {
                judge(entity, view, hidden);
            }
        }
    }
}

/// Counts the hidden tokens of every shown place into [`HiddenTokens`],
/// when a mark came or went, a token left, the view changed or the filter
/// did. Under a projection the hidden tokens have no entities: a place's
/// are its count less what the process says matches, recounted whenever
/// the net moves.
#[allow(clippy::too_many_arguments)]
pub(crate) fn count_hidden(
    net: NetReader,
    filter: Res<TokenFilter>,
    index: Res<ViewIndex>,
    mut counts: ResMut<HiddenTokens>,
    marked: Query<(), Added<FilteredOut>>,
    mut unmarked: RemovedComponents<FilteredOut>,
    mut left: RemovedComponents<TokenView>,
    hidden: Query<&TokenView, (With<FilteredOut>, Without<InPane>)>,
    mut projected: Local<Option<(u64, u64)>>,
    mut ports: Local<Option<u64>>,
) {
    let unmarked = unmarked.read().count() > 0;
    let left = left.read().count() > 0;
    let active = filter.is_active();
    let net = net.view();
    let remote = net.remote().filter(|remote| remote.is_projected());
    let moved = remote.map(|remote| (net.version(), remote.revision()));
    // A port's tokens have no entities to mark: they are judged from the
    // net whenever it moves (DESIGN §3.12).
    let ported = (active && !index.windows.is_empty()).then(|| net.version());
    let changed = filter.is_changed()
        || index.is_changed()
        || !marked.is_empty()
        || unmarked
        || left
        || counts.active != active
        || *projected != moved
        || *ports != ported;
    if !changed {
        return;
    }
    *projected = moved;
    *ports = ported;
    let mut per_place: HashMap<PlaceId, usize> = HashMap::new();
    for view in &hidden {
        if index.places.contains_key(&view.place) {
            *per_place.entry(view.place).or_default() += 1;
        }
    }
    if active {
        let effective = filter.effective();
        for &place in index
            .windows
            .iter()
            .filter(|place| index.places.contains_key(place))
        {
            let hidden = net
                .tokens(place)
                .into_iter()
                .filter(|&token| !net.matches(&effective, place, token))
                .count();
            if hidden > 0 {
                per_place.insert(place, hidden);
            }
        }
    }
    if active {
        for &place in index.places.keys() {
            if let Some(matching) = net.projected_matching(place) {
                let unlisted = net.count(place).saturating_sub(matching);
                if unlisted > 0 {
                    *per_place.entry(place).or_default() += unlisted;
                }
            }
        }
    }
    counts.set_if_neq(HiddenTokens {
        active,
        hidden: per_place,
    });
}

/// Projects a remote net through the token filter on its connection while
/// [`TokenFilter::projected`] is on, the filter hides something and the
/// transport can, and ends the projection otherwise
/// ([`RemoteNet::project`]): every frame, and nothing is sent unless what
/// is wanted changed.
pub(crate) fn project(filter: Res<TokenFilter>, mut remote: ResMut<RemoteNet>) {
    let wanted = filter.projection();
    remote.project(wanted.as_ref());
}

/// Asks a remote net for the values of every key of the shown places
/// (`distinct`) when the filter bar opens, and again when the net shown
/// changes while it is open; only when the mirror does not know every
/// token, since otherwise its own values are all of them. Each key is asked
/// at most once per marking version ([`RemoteNet::fetch_distinct`]). The
/// bar's opening is a person's ask, which goes at once; a change of the
/// net shown while it is open is the viewer's own, which waits while the
/// net is busy.
pub(crate) fn ask_distinct(
    bar: Res<FilterBar>,
    index: Res<ViewIndex>,
    mut remote: ResMut<RemoteNet>,
    mut asked: Local<Option<Epoch>>,
    mut opened: Local<bool>,
) {
    if !bar.open {
        *asked = None;
        *opened = false;
        return;
    }
    if !remote.is_live() {
        return;
    }
    let epoch = NetView::of_remote(&remote).epoch();
    if *asked == Some(epoch) {
        return;
    }
    *asked = Some(epoch);
    let by_hand = !std::mem::replace(&mut *opened, true);
    if remote.knows_every_token() {
        return;
    }
    let keys = shown_keys(&NetView::of_remote(&remote), &index);
    for key in keys {
        remote.ask_distinct(&key.name, by_hand);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggles_make_and_drop_one_ofs_and_tabs_replace_their_key() {
        let query = |filter: Option<Filter>| petritype::Query {
            filter,
            ..petritype::Query::default()
        };
        let mut filter = TokenFilter::default();
        assert!(!filter.is_active());
        filter.toggle("class", "Bird".into());
        assert_eq!(
            filter.effective(),
            query(Some(Filter::one_of("class", ["Bird"]))),
            "one key's values: its one_of alone"
        );
        filter.toggle("class", "Mammal".into());
        filter.toggle("diet", "Omnivore".into());
        assert_eq!(
            filter.effective(),
            query(Some(Filter::all_of([
                Filter::one_of("class", ["Bird", "Mammal"]),
                Filter::one_of("diet", ["Omnivore"]),
            ])))
        );
        filter.toggle("class", "Bird".into());
        filter.toggle("class", "Mammal".into());
        assert_eq!(
            filter.effective(),
            query(Some(Filter::one_of("diet", ["Omnivore"])))
        );

        filter.set_tabs(Some("diet".into()));
        assert!(
            !filter.is_active(),
            "tabs on \"all\" replace the diet one_of"
        );
        filter.select_tab(Some("Herbivore".into()));
        assert_eq!(
            filter.effective(),
            query(Some(Filter::one_of("diet", ["Herbivore"])))
        );
        filter.toggle("class", "Fish".into());
        assert_eq!(
            filter.effective(),
            query(Some(Filter::all_of([
                Filter::one_of("class", ["Fish"]),
                Filter::one_of("diet", ["Herbivore"]),
            ])))
        );
        filter.clear();
        assert_eq!(filter, TokenFilter::default());

        // Places and a prefix set by code stay beside the filter, and alone
        // they make the filter active.
        filter.query = petritype::Query::new()
            .in_places([PlaceId::new(1)])
            .with_prefix("Fo");
        assert!(filter.is_active());
        filter.toggle("class", "Bird".into());
        assert_eq!(
            filter.effective(),
            petritype::Query::new()
                .with_filter(Filter::one_of("class", ["Bird"]))
                .in_places([PlaceId::new(1)])
                .with_prefix("Fo")
        );
    }

    /// A filter in the words petritype-dot and the Python drawing write it
    /// in, by the examples their tests use: a value as JSON writes it, a
    /// net parameter as `$name`, `one_of` as `in {..}`, `absent` and
    /// `present` after the key, a designer's filter by its name, a filter
    /// over all with `over all`, and `all_of` joined by `and`, an inner one
    /// in brackets.
    #[test]
    fn a_filter_is_written_as_a_reader_writes_it() {
        let label = |filter: &Filter| filter_label(&FilterSummary::of(filter));
        let cases = [
            (Filter::equal("name", "true"), "name = \"true\""),
            (Filter::equal("class", "Bird"), "class = \"Bird\""),
            (Filter::equal("odd", true), "odd = true"),
            (Filter::equal("flying", true), "flying = true"),
            (Filter::greater_than("half", 20.0), "half > 20.0"),
            (Filter::greater_than("weight", 20.5), "weight > 20.5"),
            (Filter::greater_than("half", 20), "half > 20"),
            (Filter::equal("zone", 20), "zone = 20"),
            (Filter::not_equal("zone", 5), "zone != 5"),
            (Filter::less_than("zone", 8), "zone < 8"),
            (Filter::at_most("zone", 9), "zone <= 9"),
            (Filter::at_least("zone", 1), "zone >= 1"),
            (
                Filter::greater_than("weight", petritype::Parameter::named("limit")),
                "weight > $limit",
            ),
            (Filter::one_of("zone", [7, 9]), "zone in {7, 9}"),
            (Filter::present("n"), "n present"),
            (Filter::absent("courier"), "courier absent"),
            (Filter::present("courier"), "courier present"),
            (
                Filter::equal("line", "a \"quote\"\n"),
                "line = \"a \\\"quote\\\"\\n\"",
            ),
            (
                Filter::function("even", |n: &u32| n.is_multiple_of(2)),
                "even",
            ),
            (
                Filter::all_of([
                    Filter::one_of("class", ["Bird", "Bat"]),
                    Filter::equal("legs", petritype::Parameter::named("legs")),
                ]),
                "class in {\"Bird\", \"Bat\"} and legs = $legs",
            ),
            (
                Filter::all_of([
                    Filter::at_least("n", 1),
                    Filter::at_most("n", 9),
                    Filter::all_of([
                        Filter::not_equal("n", 5),
                        Filter::less_than("n", 8),
                        Filter::greater_than("n", 2),
                    ]),
                ]),
                "n >= 1 and n <= 9 and (n != 5 and n < 8 and n > 2)",
            ),
        ];
        for (filter, written) in cases {
            assert_eq!(label(&filter), written, "{filter:?}");
        }

        // A filter over all, which only an arc carries, by its name.
        let over_all = FilterSummary::OverAll {
            name: "two_heaviest".into(),
        };
        assert_eq!(filter_label(&over_all), "two_heaviest over all");
    }

    /// A guard in the words petritype-dot and the Python drawing write it
    /// in, by the examples their tests use: `same_key` as `arc.key =
    /// arc.key` in the order written, a designer's guard by its name, and
    /// `all_of` joined by `and`, an inner one in brackets; never cut short,
    /// and drawn in square brackets.
    #[test]
    fn a_guard_is_written_as_the_drawings_write_it() {
        use petritype::ArcKey;

        let same_zone = GuardSummary::SameKey {
            arcs: [
                ArcKey {
                    arc: "parcel".into(),
                    key: "zone".into(),
                },
                ArcKey {
                    arc: "van".into(),
                    key: "zone".into(),
                },
            ],
        };
        let named = |name: &str| GuardSummary::Function { name: name.into() };
        let all_of = |guards: Vec<GuardSummary>| GuardSummary::AllOf { guards };
        let long = "a_guard_whose_name_is_long_enough_to_be_cut_short_if_anything_were";
        let cases = [
            (same_zone.clone(), "parcel.zone = van.zone"),
            (named("fits"), "fits"),
            (
                all_of(vec![same_zone.clone(), named("fits")]),
                "parcel.zone = van.zone and fits",
            ),
            (
                all_of(vec![
                    named("fits"),
                    all_of(vec![same_zone.clone(), named("ok")]),
                ]),
                "fits and (parcel.zone = van.zone and ok)",
            ),
        ];
        for (guard, written) in cases {
            assert_eq!(guard_label(&guard), written, "{guard:?}");
        }
        // petritype-dot's own example: an inner `all_of` and a long name.
        let guard = all_of(vec![same_zone, all_of(vec![named("fits"), named(long)])]);
        assert_eq!(
            guard_line(&guard),
            format!("[parcel.zone = van.zone and (fits and {long})]")
        );
    }

    /// A query as the token filter is written: its filter, then its places
    /// and its prefix; `everything` for one that limits nothing.
    #[test]
    fn a_query_is_written_as_its_filter_places_and_prefix() {
        let query = petritype::Query::new()
            .with_filter(Filter::all_of([
                Filter::one_of("class", ["Bird", "Mammal"]),
                Filter::equal("class", petritype::Parameter::named("season")),
            ]))
            .in_places([PlaceId::new(0)])
            .with_prefix("Fo");
        assert_eq!(
            query_text(&query, |_| "Forest".to_string()),
            "class in {\"Bird\", \"Mammal\"} and class = $season and in places {Forest} \
             and in places named Fo*"
        );
        assert_eq!(
            query_text(&petritype::Query::new(), |_| String::new()),
            "everything"
        );
        assert_eq!(
            query_text(
                &petritype::Query::from(Filter::one_of("legs", [2_i64])),
                |_| String::new()
            ),
            "legs in {2}"
        );
    }

    /// The keys alone judge a token as protocol §13.2 says: a missing key
    /// is equal to nothing and has no order, a whole number stands for a
    /// number with a fraction, values of two other kinds never compare, a
    /// place that does not declare a key keeps nothing, and what the keys
    /// cannot answer keeps nothing.
    #[test]
    fn the_keys_alone_judge_a_token_as_the_protocol_says() {
        let declared = [
            KeySummary::new("weight", petritype::KeyKind::Float, false),
            KeySummary::new("zone", petritype::KeyKind::Int, false),
            KeySummary::new("courier", petritype::KeyKind::Str, true),
        ];
        let keys = |courier: Option<&str>| -> Keys {
            let mut keys = vec![
                ("weight", KeyValue::Float(20.5)),
                ("zone", KeyValue::Int(7)),
            ];
            if let Some(courier) = courier {
                keys.push(("courier", KeyValue::from(courier)));
            }
            keys.into_iter().collect()
        };
        let (ada, none) = (keys(Some("Ada")), keys(None));
        let judged = |filter: &Filter, keys: &Keys| accepts(filter, &declared, keys);

        // A comparison: against a whole number or a fraction alike.
        assert!(judged(&Filter::greater_than("weight", 20), &ada));
        assert!(judged(&Filter::greater_than("weight", 20.0), &ada));
        assert!(!judged(&Filter::greater_than("weight", 20.5), &ada));
        assert!(judged(&Filter::at_least("weight", 20.5), &ada));
        assert!(judged(&Filter::less_than("zone", 7.5), &ada));
        assert!(judged(&Filter::equal("zone", 7), &ada));
        assert!(!judged(&Filter::not_equal("zone", 7), &ada));
        // Strings by code point.
        assert!(judged(&Filter::less_than("courier", "Bo"), &ada));
        assert!(!judged(&Filter::less_than("courier", "Ab"), &ada));

        // A missing key: `not_equal` and `absent` keep it, nothing else.
        assert!(judged(&Filter::not_equal("courier", "Ada"), &none));
        assert!(!judged(&Filter::not_equal("courier", "Ada"), &ada));
        assert!(!judged(&Filter::equal("courier", "Ada"), &none));
        assert!(!judged(&Filter::one_of("courier", ["Ada"]), &none));
        assert!(!judged(&Filter::less_than("courier", "Zed"), &none));
        assert!(!judged(&Filter::at_least("courier", ""), &none));
        assert!(judged(&Filter::absent("courier"), &none));
        assert!(!judged(&Filter::present("courier"), &none));
        assert!(!judged(&Filter::absent("courier"), &ada));
        assert!(judged(&Filter::present("courier"), &ada));
        // A key that always has a value: never absent.
        assert!(!judged(&Filter::absent("zone"), &ada));
        assert!(judged(&Filter::present("zone"), &ada));

        // A value of another kind is equal to nothing and has no order.
        assert!(judged(&Filter::not_equal("zone", "7"), &ada));
        assert!(!judged(&Filter::equal("zone", "7"), &ada));
        assert!(!judged(&Filter::one_of("zone", ["7"]), &ada));
        assert!(!judged(&Filter::greater_than("zone", true), &ada));

        // `one_of` and `all_of`.
        assert!(judged(&Filter::one_of("zone", [7, 9]), &ada));
        assert!(!judged(&Filter::one_of("zone", [8, 9]), &ada));
        let light_and_unclaimed =
            Filter::all_of([Filter::at_most("weight", 21), Filter::absent("courier")]);
        assert!(judged(&light_and_unclaimed, &none));
        assert!(!judged(&light_and_unclaimed, &ada));

        // A key the place does not declare keeps nothing, `not_equal` and
        // `absent` included, as a query keeps nothing of such a place.
        for filter in [
            Filter::not_equal("class", "Bird"),
            Filter::absent("class"),
            Filter::all_of([Filter::present("zone"), Filter::absent("class")]),
        ] {
            assert!(!judged(&filter, &ada), "{filter:?}");
        }
        assert!(!accepts(&Filter::absent("zone"), &[], &Keys::default()));

        // What the keys alone cannot answer keeps nothing.
        for filter in [
            Filter::not_equal("zone", petritype::Parameter::named("home")),
            Filter::equal("zone", petritype::Parameter::named("home")),
            Filter::function("even_zone", |_: &u32| true),
        ] {
            assert!(!judged(&filter, &ada), "{filter:?}");
        }
    }

    #[test]
    fn the_banner_counts_what_is_hidden() {
        assert_eq!(
            banner_text(5, false, false),
            "5 tokens hidden by filter | clear"
        );
        assert_eq!(
            banner_text(1, false, false),
            "1 token hidden by filter | clear"
        );
        assert_eq!(
            banner_text(0, true, false),
            "0+ tokens hidden by filter | clear"
        );
        assert_eq!(
            banner_text(3, false, true),
            "3 tokens hidden by filter, projected | clear"
        );
    }
}
