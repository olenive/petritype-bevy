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

use std::collections::HashMap;

use bevy::prelude::*;
use petritype::{Clause, Filter, KeyValue, PlaceId};

use crate::mirror::{DirtyPlaces, StaleLabel, Unplaced};
use crate::reader::{Epoch, NetReader, NetView};
use crate::remote::RemoteNet;
use crate::view::{FilteredOut, InPane, TokenView, Tween, ViewFilter, ViewIndex};

/// Which tokens the view draws, by their keys: a core [`Filter`], and a
/// *tabs* mode in which one key's values are tabs and one of them (or
/// "all") is chosen.
///
/// The effective filter ([`effective`](TokenFilter::effective)) is the
/// filter's clauses and, in tabs mode with a tab chosen, `key in {tab}`. A
/// token of a shown place is drawn when it passes the effective filter, by
/// [`NetView::matches`]: its keys pass every clause (AND across clauses, OR
/// within one), and it lies in the filter's [`places`](Filter::places) and
/// under its [`prefix`](Filter::prefix), when they are set. The filter bar
/// uses neither; code may. A token whose place declares no keys passes only
/// a filter without clauses, a
/// [`Clause::IsParam`] passes nothing, the viewer having no parameter
/// values to compare with, and a [`Clause::IsInput`] passes nothing outside
/// a firing.
///
/// The default is inactive and draws every token. Set it from any system,
/// as the filter bar does:
///
/// ```
/// use petritype_bevy::TokenFilter;
///
/// let mut filter = TokenFilter::default();
/// filter.toggle("class", "Bird".into());
/// filter.toggle("class", "Mammal".into());
/// assert!(filter.is_on("class", &"Mammal".into()));
/// filter.set_tabs(Some("diet".into()));
/// filter.select_tab(Some("Omnivore".into()));
/// assert_eq!(filter.effective().clauses.len(), 2);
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
/// apply the effective filter itself (`set_filter`, protocol §13.4, DESIGN
/// §3.6), the net process on a pipe or petritype-server for this client
/// over HTTP: the far end stops sending what the hidden tokens are, the
/// mirror knows only the matching ones (a hidden token has no entity at
/// all), and each place's count stays the truth, with how many match, `N of
/// M`. It is off by default, and does nothing for a net in process, over a
/// connection that takes no `set_filter`, or while the filter hides
/// nothing; the Project button of the filter bar says which.
#[derive(Resource, Debug, Clone, Default, PartialEq, Eq)]
pub struct TokenFilter {
    /// The clauses, by key and values. Its `places` and `prefix` restrict
    /// the tokens drawn to those places; the filter bar leaves them unset.
    pub filter: Filter,
    /// The key whose values are tabs, in tabs mode, or `None`.
    pub tabs: Option<String>,
    /// The chosen tab, a value of [`tabs`](TokenFilter::tabs): `None` is
    /// "all". Read only in tabs mode.
    pub tab: Option<KeyValue>,
    /// Whether a remote net is projected through the effective filter on
    /// its connection, rather than filtered by the view alone (see above).
    /// [`clear`](TokenFilter::clear) leaves it as it is.
    pub projected: bool,
}

impl TokenFilter {
    /// The filter the tokens are judged by: the clauses, and in tabs mode
    /// with a tab chosen, `tabs in {tab}` besides.
    pub fn effective(&self) -> Filter {
        let mut filter = self.filter.clone();
        if let (Some(key), Some(value)) = (&self.tabs, &self.tab) {
            filter.clauses.push(Clause::In {
                key: key.clone(),
                values: vec![value.clone()],
            });
        }
        filter
    }

    /// Whether it hides anything at all: the effective filter has a clause
    /// or a restriction.
    pub fn is_active(&self) -> bool {
        let filter = self.effective();
        !filter.clauses.is_empty() || filter.places.is_some() || filter.prefix.is_some()
    }

    /// Whether `value` of `key` is on: the clause for `key` accepts it.
    pub fn is_on(&self, key: &str, value: &KeyValue) -> bool {
        self.filter.clauses.iter().any(|clause| match clause {
            Clause::In { key: k, values } => k == key && values.contains(value),
            _ => false,
        })
    }

    /// Turns `value` of `key` on or off: the clause for `key` gains or
    /// loses it, and a clause left with no value goes, so that no value on
    /// means no clause for the key.
    pub fn toggle(&mut self, key: &str, value: KeyValue) {
        let at = self
            .filter
            .clauses
            .iter()
            .position(|clause| matches!(clause, Clause::In { key: k, .. } if k == key));
        let Some(at) = at else {
            self.filter.clauses.push(Clause::In {
                key: key.to_string(),
                values: vec![value],
            });
            return;
        };
        if let Clause::In { values, .. } = &mut self.filter.clauses[at] {
            match values.iter().position(|v| *v == value) {
                Some(found) => {
                    values.remove(found);
                }
                None => values.push(value),
            }
            if values.is_empty() {
                self.filter.clauses.remove(at);
            }
        }
    }

    /// Turns tabs mode on for `key`, or off with `None`, with "all" chosen.
    /// The key's clause, if it had one, goes: its toggles are replaced by
    /// the tabs.
    pub fn set_tabs(&mut self, key: Option<String>) {
        if let Some(key) = &key {
            self.filter
                .clauses
                .retain(|clause| !matches!(clause, Clause::In { key: k, .. } if k == key));
        }
        self.tabs = key;
        self.tab = None;
    }

    /// Chooses a tab: a value of the tabs key, or `None` for "all".
    pub fn select_tab(&mut self, value: Option<KeyValue>) {
        self.tab = value;
    }

    /// Clears the clauses, the restrictions, tabs mode and the tab. Every
    /// token is drawn again. The [`projected`](TokenFilter::projected)
    /// switch stays: with nothing to project through, a projection ends,
    /// and the next filter is projected again.
    pub fn clear(&mut self) {
        *self = TokenFilter {
            projected: self.projected,
            ..TokenFilter::default()
        };
    }

    /// The filter a remote net is to be projected through, while the
    /// switch is on and the filter hides something.
    pub fn projection(&self) -> Option<Filter> {
        (self.projected && self.is_active()).then(|| self.effective())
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
/// when some of the place's tokens are not known to the view.
pub(crate) fn count_label(hidden: &HiddenTokens, view: &NetView, place: PlaceId) -> String {
    let count = view.count(place);
    let noun = if count == 1 { "token" } else { "tokens" };
    if !hidden.is_active() {
        return count_text(count);
    }
    let plus = if hidden.is_partial(view, place) {
        "+"
    } else {
        ""
    };
    format!("{}{plus} / {count} {noun}", hidden.matching(view, place))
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

/// A filter as the status line and the inspector write it:
/// `class in {Bird, Mammal} and diet in {Insectivore}`, a parameter clause
/// as `class = param season`, and a clause that chooses by another input of
/// the firing as `name = Orders.courier`, the source place as `place_name`
/// names it and then its key; then the places it is restricted to, named
/// by `place_name` too; `everything` for one that restricts nothing.
pub(crate) fn filter_text(filter: &Filter, place_name: impl Fn(PlaceId) -> String) -> String {
    let mut parts: Vec<String> = filter
        .clauses
        .iter()
        .map(|clause| match clause {
            Clause::In { key, values } => {
                let values: Vec<String> = values.iter().map(ToString::to_string).collect();
                format!("{key} in {{{}}}", values.join(", "))
            }
            Clause::IsParam { key, param } => format!("{key} = param {param}"),
            Clause::IsInput { key, input } => {
                format!("{key} = {}.{}", place_name(input.place), input.key)
            }
            _ => "(a clause this viewer cannot show)".to_string(),
        })
        .collect();
    if let Some(places) = &filter.places {
        let names: Vec<String> = places.iter().map(|&place| place_name(place)).collect();
        parts.push(format!("in places {{{}}}", names.join(", ")));
    }
    if let Some(prefix) = &filter.prefix {
        parts.push(format!("in places named {prefix}*"));
    }
    if parts.is_empty() {
        "everything".to_string()
    } else {
        parts.join(" and ")
    }
}

/// The key names the shown places declare, in order of first appearance:
/// what the filter bar lists.
pub(crate) fn shown_key_names(view: &NetView, index: &ViewIndex) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for place in view.places() {
        if !index.places.contains_key(&place.id) {
            continue;
        }
        for name in place.key_names {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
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
/// the ones whose value changed (a mutation may change keys), so that a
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
    let keys = shown_key_names(&NetView::of_remote(&remote), &index);
    for key in keys {
        remote.ask_distinct(&key, by_hand);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggles_make_and_drop_clauses_and_tabs_replace_their_key() {
        let mut filter = TokenFilter::default();
        assert!(!filter.is_active());
        filter.toggle("class", "Bird".into());
        filter.toggle("class", "Mammal".into());
        filter.toggle("diet", "Omnivore".into());
        assert_eq!(
            filter.effective(),
            Filter::new()
                .key_in("class", ["Bird", "Mammal"])
                .key_in("diet", ["Omnivore"])
        );
        filter.toggle("class", "Bird".into());
        filter.toggle("class", "Mammal".into());
        assert_eq!(
            filter.effective(),
            Filter::new().key_in("diet", ["Omnivore"])
        );

        filter.set_tabs(Some("diet".into()));
        assert!(
            !filter.is_active(),
            "tabs on \"all\" replace the diet clause"
        );
        filter.select_tab(Some("Herbivore".into()));
        assert_eq!(
            filter.effective(),
            Filter::new().key_in("diet", ["Herbivore"])
        );
        filter.toggle("class", "Fish".into());
        assert_eq!(
            filter.effective(),
            Filter::new()
                .key_in("class", ["Fish"])
                .key_in("diet", ["Herbivore"])
        );
        filter.clear();
        assert_eq!(filter, TokenFilter::default());
    }

    #[test]
    fn a_filter_is_written_as_its_clauses_and_places() {
        let filter = Filter::new()
            .key_in("class", ["Bird", "Mammal"])
            .key_is_param("class", "season")
            .in_places([PlaceId::new(0)])
            .with_prefix("Fo");
        assert_eq!(
            filter_text(&filter, |_| "Forest".to_string()),
            "class in {Bird, Mammal} and class = param season and in places {Forest} \
             and in places named Fo*"
        );
        // A clause that chooses by another input: its source as the caller
        // names a place, then the source's key.
        let (orders, bay) = (PlaceId::new(1), PlaceId::new(4));
        let by_input = |key: &str, place, input_key: &str| Clause::IsInput {
            key: key.into(),
            input: petritype::InputKey {
                place,
                key: input_key.into(),
                net: None,
            },
        };
        let filter = Filter {
            clauses: vec![
                by_input("name", orders, "courier"),
                by_input("name", bay, "courier"),
            ],
            ..Filter::new()
        }
        .key_in("kind", ["Van"]);
        let name = |place| {
            if place == orders {
                "Orders".to_string()
            } else {
                "Yard/Bay".to_string()
            }
        };
        assert_eq!(
            filter_text(&filter, name),
            "name = Orders.courier and name = Yard/Bay.courier and kind in {Van}"
        );
        assert_eq!(filter_text(&Filter::new(), |_| String::new()), "everything");
        assert_eq!(
            filter_text(&Filter::new().key_in("legs", [2_i64]), |_| String::new()),
            "legs in {2}"
        );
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
