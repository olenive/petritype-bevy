//! The panes and the inner windows at the history's moment (DESIGN §3.14).
//!
//! While the history is on and the drawing follows it, every net shown
//! beside the canvas (in the side panel, in an inner window, or as a level
//! the canvas went down through) is shown as it stood at the moment the
//! history shows, drawn from its own history as the canvas's net is. Each
//! such net has one fold of its log at the moment ([`PaneFold`]), however
//! many panes show it, made again only when the moment, the mode or its log
//! moves ([`fold_panes`]): its counts and levels, the tokens it names with
//! their looks, by event the highlight of its entry at the moment, and what
//! the status line says of where its log stands. A pane's live tokens are
//! hidden and a disc stands for each token the fold counts
//! ([`follow_pane_tokens`]); its counts, its places' and transitions'
//! colours, its status line, the inspector's rows for what is selected in
//! the side panel and its picture in the thumbnail row read the same fold.
//!
//! A net the history kept nothing of, one that never did anything, has no
//! fold: it is shown live, being as it was, and its status line says so. A
//! net shown from the history in a pane (a kept view, opened from a net the
//! canvas shows from the history) always has its fold, whatever the
//! drawing setting says, there being no live net to draw.

use std::collections::{HashMap, HashSet};

use bevy::prelude::*;
use petritype::PlaceId;
use petritype_activity::{Activity, EventPlayer, Roster};

use crate::convert::ToBevy;
use crate::histories::Histories;
use crate::history_view::{HiddenForHistory, HistoryDisc, HistoryToken};
use crate::inner_nets::{InnerNets, Inners};
use crate::mirror::TOKEN_Z;
use crate::pane::Pane;
use crate::remote::InnerViewId;
use crate::thumbnail::{Activities, History, HistoryMode, RecordSettings, entry_highlights};
use crate::view::{Departing, InPane, PlaceState, TokenFill, TokenView};

/// What a pane's status line says while the panes follow the history and
/// its net has no history to draw it from: it never did anything that the
/// history kept, so it is shown as it stands.
pub(crate) const NOTHING_KEPT_LIVE: &str =
    "the history kept nothing of this net: shown as it stands";

/// One net's fold at the history's moment, for every pane that shows it.
#[derive(Debug, Clone)]
pub(crate) struct PaneFold {
    /// The net, by its key in the [`Histories`].
    pub(crate) net: String,
    /// Its model at the moment: counts and levels.
    pub(crate) activity: Activity,
    /// The tokens it names in each place at the moment, with their looks.
    pub(crate) tokens: Roster,
    /// By event, the highlight its entry at the moment gives each place it
    /// took from or put into, as a live firing lights them; none by time.
    pub(crate) highlights: HashMap<PlaceId, PlaceState>,
    /// Where its log stands, as the history's line says it: `net event 3`,
    /// `before net event 0`, `by its log, net event 3`: an event of that
    /// net, its log's own entry.
    pub(crate) text: String,
    /// What the caption would add for it on the canvas: before its first
    /// event, or at the last of a net gone (`kept_edge`'s words).
    pub(crate) edge: Option<&'static str>,
}

/// A net's player of its log, and what its fold was made for.
#[derive(Debug)]
struct NetPlayer {
    /// The number of the log it follows.
    number: u64,
    player: EventPlayer,
    /// The moment, the mode and where the log stood when the fold was made.
    made_for: Option<(u64, HistoryMode, u64, usize)>,
    fold: Option<PaneFold>,
}

/// The folds of the nets shown beside the canvas, while the panes follow
/// the history: see the module's documentation. Kept by
/// [`ThumbnailPlugin`](crate::ThumbnailPlugin).
#[derive(Resource, Debug, Default)]
pub(crate) struct PaneFolds {
    /// Each net's player and fold, by its key in the histories.
    players: HashMap<String, NetPlayer>,
    /// The net each view beside the canvas shows this frame, by its key,
    /// for each view that has a fold.
    views: HashMap<InnerViewId, String>,
    /// Whether the panes follow the history this frame.
    following: bool,
    /// How many folds have been made, all nets together.
    made: u64,
}

impl PaneFolds {
    /// The fold a view beside the canvas is drawn from this frame, if any.
    pub(crate) fn of_view(&self, view: InnerViewId) -> Option<&PaneFold> {
        let key = self.views.get(&view)?;
        self.players.get(key)?.fold.as_ref()
    }

    /// Whether the panes follow the history this frame: it is on, with a
    /// moment, and the drawing follows it.
    pub(crate) fn following(&self) -> bool {
        self.following
    }

    /// How many folds have been made, all nets together: one for each net
    /// on screen whenever the moment or its log moves, never one per pane.
    /// What the tests count.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn made(&self) -> u64 {
        self.made
    }
}

/// Folds the log of each net shown beside the canvas at the history's
/// moment, once a frame after the history's own fold: one fold per net,
/// however many views show it, made again only when the moment, the mode or
/// the net's log moved. A view of a net the history kept nothing of has
/// none. With the history off, or the drawing set not to follow it, only a
/// net shown from the history has one; the players of nets no longer shown
/// are dropped.
pub(crate) fn fold_panes(
    history: Res<History>,
    record: Res<RecordSettings>,
    histories: Res<Histories>,
    activities: Res<Activities>,
    inner: InnerNets,
    mut folds: ResMut<PaneFolds>,
) {
    let folds = &mut *folds;
    folds.views.clear();
    let moment = history.moment().filter(|_| history.is_on());
    folds.following = moment.is_some() && record.drawing;
    let (Some(inner), Some(moment)) = (inner.get(), moment) else {
        folds.players.clear();
        return;
    };
    let canvas = inner.canvas_view();
    let mode = history.mode();
    let mut used: HashSet<String> = HashSet::new();
    for view in inner.views() {
        if Some(view) == canvas || !(record.drawing || inner.is_kept(view)) {
            continue;
        }
        let (Some(key), Some(shown)) = (inner.nested_id(view), activities.view(view)) else {
            continue;
        };
        let Some(net_history) = histories.get(Some(&key)) else {
            continue;
        };
        folds.views.insert(view, key.clone());
        if !used.insert(key.clone()) {
            continue;
        }
        let log = net_history.log();
        let entry = folds.players.entry(key.clone());
        let held = match entry {
            std::collections::hash_map::Entry::Occupied(occupied)
                if occupied.get().number == net_history.number() =>
            {
                occupied.into_mut()
            }
            other => {
                let fresh = NetPlayer {
                    number: net_history.number(),
                    player: EventPlayer::new(
                        log,
                        shown.grid(),
                        activities.settings().clone(),
                        record.dwell,
                        EventPlayer::CHECKPOINT_EVERY,
                    ),
                    made_for: None,
                    fold: None,
                };
                match other {
                    std::collections::hash_map::Entry::Occupied(mut occupied) => {
                        occupied.insert(fresh);
                        occupied.into_mut()
                    }
                    std::collections::hash_map::Entry::Vacant(vacant) => vacant.insert(fresh),
                }
            }
        };
        let stands = (moment, mode, log.first(), log.len());
        if held.made_for == Some(stands) {
            continue;
        }
        held.player.follow(log);
        held.player.set_settings(activities.settings().clone());
        held.player.set_dwell(record.dwell);
        held.fold = Some(fold_at(&mut held.player, inner, &key, moment, mode));
        held.made_for = Some(stands);
        folds.made += 1;
    }
    folds.players.retain(|key, _| used.contains(key));
}

/// The fold of the net `key`, followed by `player`, at `moment`, in `mode`.
fn fold_at(
    player: &mut EventPlayer,
    inner: Inners,
    key: &str,
    moment: u64,
    mode: HistoryMode,
) -> PaneFold {
    let index = player.index_at(moment);
    let activity = match index {
        Some(index) => player.at(index).clone(),
        None => player.before_first().clone(),
    };
    let tokens = match index {
        Some(index) => player.tokens_at(index).clone(),
        None => player.tokens_before_first().clone(),
    };
    let highlights = match (mode, index) {
        (HistoryMode::Events, Some(index)) => player
            .get(index)
            .map(|logged| entry_highlights(&logged.entry))
            .unwrap_or_default(),
        _ => HashMap::new(),
    };
    let text = match (mode, index) {
        (HistoryMode::Events, Some(index)) => format!("net event {index}"),
        (HistoryMode::Events, None) => format!("before net event {}", player.first()),
        (HistoryMode::Bins, Some(index)) => format!("by its log, net event {index}"),
        (HistoryMode::Bins, None) => "by its log, before its first event".to_string(),
    };
    let last = (player.first() + player.len() as u64).saturating_sub(1);
    let edge = match index {
        None => Some(crate::history_view::KEPT_BEFORE_FIRST),
        Some(index) if index >= last => {
            use crate::histories::Whereabouts;
            match crate::histories::whereabouts(inner, key) {
                Whereabouts::Gone => Some(crate::history_view::KEPT_ENDED),
                Whereabouts::OutOfSight => Some(crate::history_view::KEPT_LAST_HEARD),
                Whereabouts::Here | Whereabouts::Elsewhere => None,
            }
        }
        Some(_) => None,
    };
    PaneFold {
        net: key.to_string(),
        activity,
        tokens,
        highlights,
        text,
        edge,
    }
}

/// While a pane's net has a fold ([`PaneFolds`]), hides the pane's live
/// tokens and keeps a [`HistoryDisc`] per token the fold counts in each
/// place the pane draws, at the slots its layout gives tokens at rest, each
/// standing for the token the fold names there ([`HistoryToken`]): in the
/// colour it had, ringed when it held nets then. A pane with no fold has
/// none, and its live tokens show again. The discs move at once, with no
/// motion: the canvas's are the ones that travel.
#[allow(clippy::type_complexity)]
pub(crate) fn follow_pane_tokens(
    mut commands: Commands,
    folds: Res<PaneFolds>,
    histories: Res<Histories>,
    panes: Query<(Entity, &Pane)>,
    live: Query<
        (Entity, &InPane),
        (
            Or<(With<TokenView>, With<Departing>)>,
            Without<HiddenForHistory>,
        ),
    >,
    hidden: Query<(Entity, &InPane, Option<&Visibility>), With<HiddenForHistory>>,
    discs: Query<(
        Entity,
        &HistoryDisc,
        &InPane,
        Option<&HistoryToken>,
        &Transform,
    )>,
) {
    let folded: HashMap<Entity, (&Pane, &PaneFold)> = panes
        .iter()
        .filter_map(|(root, pane)| Some((root, (pane, folds.of_view(pane.built()?)?))))
        .collect();
    for (entity, in_pane) in &live {
        if folded.contains_key(&in_pane.0) {
            commands
                .entity(entity)
                .insert((HiddenForHistory, Visibility::Hidden));
        }
    }
    for (entity, in_pane, visibility) in &hidden {
        if !folded.contains_key(&in_pane.0) {
            let mut token = commands.entity(entity);
            token.remove::<HiddenForHistory>();
            if visibility == Some(&Visibility::Hidden) {
                token.insert(Visibility::Inherited);
            }
        }
    }
    let mut have: HashMap<(Entity, PlaceId, usize), (Entity, Option<&HistoryToken>, Vec3)> =
        HashMap::new();
    for (entity, disc, in_pane, named, at) in &discs {
        if folded.contains_key(&in_pane.0) {
            have.insert(
                (in_pane.0, disc.place, disc.slot),
                (entity, named, at.translation),
            );
        } else {
            commands.entity(entity).despawn();
        }
    }
    for (&root, &(pane, fold)) in &folded {
        let held_by = histories.get(Some(&fold.net));
        for &place in pane.index().places.keys() {
            let count = fold.activity.place(place).map_or(0, |p| p.count);
            let layout = pane.layout();
            let named = fold.tokens.tokens(place);
            for slot in 0..crate::history_view::drawn(layout, place, count) {
                let Some(at) = layout.position_of_token(place, slot) else {
                    continue;
                };
                let at = at.to_bevy().extend(TOKEN_Z);
                let wanted = named.get(slot).map(|&token| {
                    let look = fold.tokens.look(token);
                    HistoryToken {
                        token,
                        label: look.map(|look| look.label.clone()),
                        fill: look.and_then(|look| look.fill).map(
                            |petritype::style::Rgb(red, green, blue)| {
                                Color::srgb_u8(red, green, blue)
                            },
                        ),
                        nets: held_by
                            .map_or_else(Vec::new, |history| history.carried(token).to_vec()),
                    }
                });
                match have.remove(&(root, place, slot)) {
                    Some((entity, named, translation)) => {
                        let mut disc = commands.entity(entity);
                        if named != wanted.as_ref() {
                            match wanted.as_ref().and_then(|token| token.fill) {
                                Some(colour) => {
                                    disc.insert(TokenFill(colour));
                                }
                                None => {
                                    disc.remove::<TokenFill>();
                                }
                            }
                            match wanted {
                                Some(token) => {
                                    disc.insert(token);
                                }
                                None => {
                                    disc.remove::<HistoryToken>();
                                }
                            }
                        }
                        if translation != at {
                            disc.insert(Transform::from_translation(at));
                        }
                    }
                    None => {
                        let mut disc = commands.spawn((
                            HistoryDisc { place, slot },
                            InPane(root),
                            Transform::from_translation(at),
                            Visibility::Inherited,
                            ChildOf(root),
                            Name::new("pane history disc"),
                        ));
                        if let Some(colour) = wanted.as_ref().and_then(|token| token.fill) {
                            disc.insert(TokenFill(colour));
                        }
                        if let Some(token) = wanted {
                            disc.insert(token);
                        }
                    }
                }
            }
        }
    }
    for (entity, ..) in have.into_values() {
        commands.entity(entity).despawn();
    }
}
