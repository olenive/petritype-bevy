//! The refusal's line: what the net last refused, under the status line.
//!
//! Bevy UI, so this needs `DefaultPlugins`; it is added with the control
//! bar by [`RenderPlugin`](crate::RenderPlugin). The line stands under the
//! bar beside the legend, as wide as its words and wrapped where they are
//! longer than the canvas's room, so that every reason is read, with an
//! edge in the colour of a failure. It says what [`ViewerLog::refusal`]
//! says, names from the net and Petri net terms each in their own colour,
//! as the status line does, and hovering it shows the library's own
//! sentence where the line was composed in its place. It stands until the
//! next press of a control that drives the net, or a click on it.

use bevy::prelude::*;
use bevy::ui::FocusPolicy;
use bevy::window::PrimaryWindow;

use crate::camera::{CanvasEdges, Edges};
use crate::controls::{BAR_FONT_SIZE, BAR_HEIGHT, Tooltip, TooltipText, draw_pieces, show_tooltip};
use crate::legend::LegendRoot;
use crate::theme::{Paint, Palette, Theme};
use crate::viewer_log::ViewerLog;

/// The gap between the legend and what stands beside it.
const GAP: f32 = 8.0;
/// The least room beside the legend the line is wrapped into, in logical
/// pixels: in less it stands over the legend.
const LEAST_WIDTH: f32 = 240.0;
/// The longest refusal the line draws before it is cut, in characters: far
/// past what the libraries say, which name three reasons of a kind.
const LINE_CHARS: usize = 4000;

/// What stands under the bar beside the legend, over the canvas: the
/// refusal's line.
#[derive(Component, Debug)]
pub(crate) struct UnderBar;

/// The refusal's line, displayed while there is a refusal to say.
#[derive(Component, Debug)]
pub(crate) struct RefusalLine;

/// The library's own sentence, where the line was composed in its place:
/// what its hover shows.
#[derive(Component, Debug, Default)]
pub(crate) struct RefusalSentence(pub(crate) Option<String>);

/// The words on it.
#[derive(Component, Debug)]
pub(crate) struct RefusalText;

/// The line and its systems, but for its tooltip's, which the bar's own
/// tooltips come before ([`refusal_tip`]).
pub(crate) fn build(app: &mut App) {
    app.add_systems(Startup, spawn).add_systems(
        Update,
        (press_line, place, show_line)
            .chain()
            .after(crate::mirror::MirrorSystems::Refresh),
    );
}

/// Spawns what stands under the bar, nothing of it displayed.
fn spawn(mut commands: Commands, theme: Res<Theme>) {
    let palette = theme.palette();
    commands
        .spawn((
            UnderBar,
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(BAR_HEIGHT),
                left: Val::Px(0.0),
                right: Val::Px(0.0),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::FlexStart,
                ..default()
            },
            // Over the history's frame and caption, under what the bar drops
            // down and the key sheet.
            GlobalZIndex(9),
            ZIndex(1),
            // Beside the line the pointer is the canvas's.
            FocusPolicy::Pass,
            Pickable::IGNORE,
            Name::new("petritype under the bar"),
        ))
        .with_children(|under| {
            under
                .spawn((
                    RefusalLine,
                    RefusalSentence::default(),
                    Node {
                        display: Display::None,
                        max_width: Val::Percent(100.0),
                        padding: UiRect::axes(Val::Px(8.0), Val::Px(4.0)),
                        border: UiRect::left(Val::Px(3.0)),
                        ..default()
                    },
                    BackgroundColor(palette.bar),
                    BorderColor::all(edge(&palette)),
                    Interaction::None,
                    FocusPolicy::Block,
                    Name::new("petritype refusal"),
                ))
                .with_children(|line| {
                    line.spawn((
                        RefusalText,
                        Text::new(String::new()),
                        TextFont::from_font_size(BAR_FONT_SIZE),
                        TextColor(palette.text),
                        Paint::Text,
                    ));
                });
        });
}

/// The colour of the line's edge: a failed transition's, opaque.
fn edge(palette: &Palette) -> Color {
    palette.transition_failed.with_alpha(1.0)
}

/// How far what stands under the bar is in from the window's left and right
/// edges, in a window `window` wide: beside the legend, whose right edge is
/// at `legend` while it is displayed, and between the canvas's edges; over
/// the legend where that leaves less than [`LEAST_WIDTH`].
fn room(window: f32, edges: Edges, legend: Option<f32>) -> (f32, f32) {
    let right = edges.right();
    let beside = legend.map_or(edges.left, |legend| legend + GAP);
    let left = if window - right - beside < LEAST_WIDTH {
        edges.left
    } else {
        beside
    };
    (left, right)
}

/// Keeps what stands under the bar beside the legend and off the panels.
fn place(
    edges: CanvasEdges,
    windows: Query<&Window, With<PrimaryWindow>>,
    legend: Query<(&Node, &ComputedNode), With<LegendRoot>>,
    mut under: Query<&mut Node, (With<UnderBar>, Without<LegendRoot>)>,
) {
    let Ok(window) = windows.single() else {
        return;
    };
    let legend = legend
        .iter()
        .find(|(node, _)| node.display != Display::None)
        .map(|(node, computed)| {
            let left = match node.left {
                Val::Px(left) => left,
                _ => 0.0,
            };
            left + computed.size().x * computed.inverse_scale_factor()
        });
    let (left, right) = room(window.width(), edges.get(), legend);
    let (left, right) = (Val::Px(left), Val::Px(right));
    for mut node in &mut under {
        if node.left != left {
            node.left = left;
        }
        if node.right != right {
            node.right = right;
        }
    }
}

/// A click on the line: it goes.
fn press_line(
    lines: Query<&Interaction, (Changed<Interaction>, With<RefusalLine>)>,
    mut log: ResMut<ViewerLog>,
) {
    if lines
        .iter()
        .any(|interaction| *interaction == Interaction::Pressed)
    {
        ViewerLog::clear_refusal(&mut log);
    }
}

/// Says the last refusal on the line, while there is one.
#[allow(clippy::type_complexity)]
fn show_line(
    mut commands: Commands,
    log: Res<ViewerLog>,
    theme: Res<Theme>,
    mut lines: Query<
        (
            &Interaction,
            &mut Node,
            &mut BackgroundColor,
            &mut BorderColor,
            &mut RefusalSentence,
        ),
        With<RefusalLine>,
    >,
    texts: Query<(Entity, Option<&Children>), With<RefusalText>>,
    mut spans: Query<(&mut TextSpan, &mut TextColor)>,
) {
    let palette = theme.palette();
    let said = log.refusal_said();
    let display = if said.is_some() {
        Display::Flex
    } else {
        Display::None
    };
    for (interaction, mut node, mut background, mut border, mut sentence) in &mut lines {
        if node.display != display {
            node.display = display;
        }
        let colour = match interaction {
            Interaction::None => palette.bar,
            _ => palette.button_hover,
        };
        if background.0 != colour {
            background.0 = colour;
        }
        let edge = BorderColor::all(edge(&palette));
        if *border != edge {
            *border = edge;
        }
        let behind = said.and_then(|said| said.sentence.as_deref());
        if sentence.0.as_deref() != behind {
            sentence.0 = behind.map(str::to_string);
        }
    }
    let Some(said) = said else {
        return;
    };
    let line = said.line.clone().cut(LINE_CHARS);
    for (entity, children) in &texts {
        draw_pieces(
            &mut commands,
            entity,
            children,
            &mut spans,
            line.pieces(),
            &palette,
        );
    }
}

/// Over the line, at once, the tooltip shows the library's own sentence
/// where the line was composed in its place, and says what a click does.
/// After the bar's tooltips, the first of which hides what none shows.
pub(crate) fn refusal_tip(
    windows: Query<&Window, With<PrimaryWindow>>,
    log: Res<ViewerLog>,
    lines: Query<(&Interaction, &RefusalSentence), With<RefusalLine>>,
    mut tooltip: Query<&mut Node, With<Tooltip>>,
    mut tooltip_text: Query<&mut Text, With<TooltipText>>,
) {
    if log.refusal().is_none() {
        return;
    }
    for (interaction, sentence) in &lines {
        if *interaction == Interaction::None {
            continue;
        }
        let text: Vec<&str> = sentence
            .0
            .as_deref()
            .into_iter()
            .chain([CLICK_TIP])
            .collect();
        show_tooltip(&windows, &mut tooltip, &mut tooltip_text, &text.join("\n"));
    }
}

/// What the line's tooltip says a click does.
const CLICK_TIP: &str = "a click puts this line away";

/// What the line says as drawn, for a test: the pieces of its text, or
/// nothing while it is not displayed.
#[cfg(test)]
pub(crate) fn refusal_drawn(app: &mut App) -> String {
    let world = app.world_mut();
    let shown = world
        .query_filtered::<&Node, With<RefusalLine>>()
        .iter(world)
        .any(|node| node.display == Display::Flex);
    shown
        .then(|| crate::controls::drawn_text::<RefusalText>(world))
        .flatten()
        .unwrap_or_default()
}
