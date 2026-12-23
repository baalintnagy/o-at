//! The overview: the chosen views in rows. Each view can be shown or hidden, moved by
//! dragging its title and resized by dragging the gaps around it. A window too narrow for
//! a row's views wraps them onto more lines, and one too low for the lines scrolls; the
//! stored layout stays as it is.

use aud_ui::theme::{BORDER, PANEL_RAISED, TEXT, TEXT_DIM, alpha, font, stroke};
use egui::{
    CornerRadius, CursorIcon, Id, Pos2, Rect, Response, ScrollArea, Sense, StrokeKind, Ui,
    UiBuilder, pos2, vec2,
};

use crate::layout::{DropZone, MIN_WEIGHT, Module, OverviewLayout};
use crate::settings::AnalyzerSettings;
use crate::view::colormap::Colors;
use crate::view::menu::show_scroll_bar;
use crate::view::plot::message;
use crate::view::{Actions, GAP, ViewState, draw_module};

/// Smallest module size in logical pixels while resizing.
const MIN_MODULE_WIDTH: f32 = 200.0;
const MIN_MODULE_HEIGHT: f32 = 140.0;
/// Height of the draggable title strip.
const TITLE_HEIGHT: f32 = 30.0;

/// Overview interaction kept between frames.
#[derive(Default)]
pub struct OverviewState {
    /// The module whose title is being dragged.
    dragging: Option<Module>,
}

/// A module's place on screen.
struct Cell {
    module: Module,
    rect: Rect,
}

/// The visible modules' places, in lines: the layout's rows, or parts of them where a row
/// is too narrow for its modules.
struct Arrangement {
    lines: Vec<Vec<Cell>>,
    /// Whether a row takes more than one line.
    wrapped: bool,
    /// Height of all lines and the gaps between them.
    height: f32,
}

/// Gaps closer than this to a gap in the line above line up with it, in logical pixels.
const SNAP_DISTANCE: f32 = 8.0;
/// Smallest width of a module in a line; below the smallest width it can be dragged to.
const MIN_CELL_WIDTH: f32 = 170.0;
/// Smallest height of a line once rows wrap. The overview scrolls when the lines do not
/// fit.
const MIN_WRAPPED_HEIGHT: f32 = 200.0;
/// Room for the scroll bar beside the views.
const SCROLL_BAR_WIDTH: f32 = 12.0;

/// The width a module needs to share a line with others.
fn needed_width(module: Module) -> f32 {
    match module {
        Module::Loudness => MIN_CELL_WIDTH,
        Module::Stereo | Module::Oscilloscope => 240.0,
        Module::Spectrum | Module::Sonogram | Module::Spectral | Module::Surface => 270.0,
    }
}

/// Splits a row into lines whose modules have the width they need in `width`.
fn wrap(row: &[Module], width: f32) -> Vec<Vec<Module>> {
    let mut lines: Vec<Vec<Module>> = Vec::new();
    let mut used = 0.0;
    for module in row {
        let needed = needed_width(*module);
        match lines.last_mut() {
            Some(line) if used + GAP + needed <= width => {
                line.push(*module);
                used += GAP + needed;
            }
            _ => {
                lines.push(vec![*module]);
                used = needed;
            }
        }
    }
    lines
}

/// Shares `total` by `weights`, giving each at least `min` where `total` allows it.
fn share(total: f32, weights: &[f32], min: f32) -> Vec<f32> {
    let min = min.min(total / weights.len().max(1) as f32);
    let mut at_min = vec![false; weights.len()];
    loop {
        let (count, weight) = at_min
            .iter()
            .zip(weights)
            .filter(|(at_min, _)| !**at_min)
            .fold((0, 0.0), |(count, sum), (_, weight)| {
                (count + 1, sum + weight)
            });
        let rest = total - min * (weights.len() - count) as f32;
        let sizes: Vec<f32> = at_min
            .iter()
            .zip(weights)
            .map(|(at_min, share)| if *at_min { min } else { rest * share / weight })
            .collect();
        let mut changed = false;
        for (at_min, size) in at_min.iter_mut().zip(&sizes) {
            // The tolerance keeps rounding from raising the last share.
            if !*at_min && *size < min - 0.01 {
                *at_min = true;
                changed = true;
            }
        }
        if !changed {
            return sizes;
        }
    }
}

/// Places the visible modules in `body`, or beyond its lower edge where they need more
/// height, lining up nearly aligned gaps between lines.
fn arrange(layout: &OverviewLayout, body: Rect) -> Arrangement {
    let rows = layout.rows();
    let (weights, modules): (Vec<f32>, Vec<Vec<Module>>) = rows
        .iter()
        .zip(layout.heights())
        .flat_map(|(row, weight)| {
            wrap(row, body.width())
                .into_iter()
                .map(move |line| (weight, line))
        })
        .unzip();
    let wrapped = modules.len() > rows.len();
    let min_height = if wrapped {
        MIN_WRAPPED_HEIGHT
    } else {
        MIN_MODULE_HEIGHT
    };
    let gaps = GAP * modules.len().saturating_sub(1) as f32;
    let height = body.height().max(min_height * modules.len() as f32 + gaps);
    let mut top = body.top();
    let mut lines: Vec<Vec<Cell>> = modules
        .iter()
        .zip(share(height - gaps, &weights, min_height))
        .map(|(line, height)| {
            let area = Rect::from_min_size(pos2(body.left(), top), vec2(body.width(), height));
            top += height + GAP;
            place_line(layout, line, area)
        })
        .collect();
    align_gaps(&mut lines);
    Arrangement {
        lines,
        wrapped,
        height,
    }
}

/// Places the modules of one line side by side in `area` by their weights.
fn place_line(layout: &OverviewLayout, line: &[Module], area: Rect) -> Vec<Cell> {
    let weights: Vec<f32> = line
        .iter()
        .map(|module| layout.placement(*module).width.max(MIN_WEIGHT))
        .collect();
    let total = area.width() - GAP * line.len().saturating_sub(1) as f32;
    let mut left = area.left();
    line.iter()
        .zip(share(total, &weights, MIN_CELL_WIDTH))
        .map(|(module, width)| {
            let rect = Rect::from_min_size(pos2(left, area.top()), vec2(width, area.height()));
            left += width + GAP;
            Cell {
                module: *module,
                rect,
            }
        })
        .collect()
}

/// Lines up gaps between modules with nearly aligned ones in the line above.
fn align_gaps(lines: &mut [Vec<Cell>]) {
    for index in 1..lines.len() {
        let above: Vec<f32> = lines[index - 1]
            .windows(2)
            .map(|pair| pair[0].rect.right())
            .collect();
        for cell in 0..lines[index].len().saturating_sub(1) {
            let edge = lines[index][cell].rect.right();
            let Some(target) = above
                .iter()
                .copied()
                .filter(|target| (target - edge).abs() < SNAP_DISTANCE)
                .min_by(|a, b| (a - edge).abs().total_cmp(&(b - edge).abs()))
            else {
                continue;
            };
            lines[index][cell].rect.max.x = target;
            lines[index][cell + 1].rect.min.x = target + GAP;
        }
    }
}

/// Where a module dropped at `pointer` on `target` goes.
fn drop_zone(target: Rect, pointer: Pos2) -> DropZone {
    let v = (pointer.y - target.top()) / target.height();
    let u = (pointer.x - target.left()) / target.width();
    if v < 0.25 {
        DropZone::Above
    } else if v > 0.75 {
        DropZone::Below
    } else if u < 0.5 {
        DropZone::Before
    } else {
        DropZone::After
    }
}

/// Moves weight from one neighbour to the other by `delta_px`, keeping both at least
/// `min_px` and the sum unchanged.
fn shift_weights(
    (first, second): (f32, f32),
    delta_px: f32,
    px_per_weight: f32,
    min_px: f32,
) -> (f32, f32) {
    let sum = first + second;
    let min = (min_px / px_per_weight).min(sum * 0.5);
    let first = (first + delta_px / px_per_weight).clamp(min, sum - min);
    (first, sum - first)
}

/// Draws the overview page, which scrolls when `body` is too small for its views.
pub fn draw(
    ui: &mut Ui,
    body: Rect,
    state: &mut ViewState,
    settings: &mut AnalyzerSettings,
    colors: &Colors,
) -> Actions {
    settings.overview.normalize();
    let arrangement = arrange(&settings.overview, body);
    if arrangement.lines.is_empty() {
        message(
            ui.painter(),
            body,
            "Every view is hidden: switch one on under VIEWS",
        );
        return Actions::default();
    }
    if arrangement.height <= body.height() {
        return draw_views(ui, &arrangement, state, settings, colors);
    }
    let width = body.width() - SCROLL_BAR_WIDTH;
    ui.allocate_new_ui(UiBuilder::new().max_rect(body), |ui| {
        show_scroll_bar(ui);
        ScrollArea::vertical()
            .id_salt("overview-scroll")
            .auto_shrink(false)
            .drag_to_scroll(false)
            .show(ui, |ui| {
                let area = Rect::from_min_size(ui.max_rect().min, vec2(width, body.height()));
                let arrangement = arrange(&settings.overview, area);
                ui.allocate_exact_size(vec2(width, arrangement.height), Sense::hover());
                draw_views(ui, &arrangement, state, settings, colors)
            })
            .inner
    })
    .inner
}

/// Draws the views in their places, and the handles between them.
fn draw_views(
    ui: &mut Ui,
    arrangement: &Arrangement,
    state: &mut ViewState,
    settings: &mut AnalyzerSettings,
    colors: &Colors,
) -> Actions {
    let lines = &arrangement.lines;
    // The title strips are registered before the views, so the buttons in the views'
    // headers lie on top of them and receive their clicks.
    let strips = title_strips(ui, lines);
    let mut actions = Actions::default();
    let visible = ui.clip_rect();
    for cell in lines
        .iter()
        .flatten()
        .filter(|cell| visible.intersects(cell.rect))
    {
        actions = actions.or(draw_module(
            ui,
            cell.rect,
            cell.module,
            state,
            settings,
            colors,
        ));
    }
    column_handles(ui, lines, &mut settings.overview, colors);
    // Wrapped lines have no height of their own to change.
    if !arrangement.wrapped {
        row_handles(ui, lines, &mut settings.overview, colors);
    }
    move_handles(
        ui,
        (lines, &strips),
        &mut state.overview,
        &mut settings.overview,
        colors,
    );
    actions
}

/// Drag handles in the gaps between the modules of a line.
fn column_handles(ui: &mut Ui, rows: &[Vec<Cell>], layout: &mut OverviewLayout, colors: &Colors) {
    for cells in rows {
        let row_rect = bounds(cells);
        let weight_sum: f32 = cells
            .iter()
            .map(|cell| layout.placement(cell.module).width.max(MIN_WEIGHT))
            .sum();
        let px_per_weight =
            (row_rect.width() - GAP * (cells.len() - 1) as f32) / weight_sum.max(1e-3);
        for pair in cells.windows(2) {
            let gap = Rect::from_min_max(
                pos2(pair[0].rect.right(), row_rect.top()),
                pos2(pair[1].rect.left(), row_rect.bottom()),
            );
            let response = ui
                .interact(
                    gap,
                    Id::new(("overview-column", pair[0].module)),
                    Sense::drag(),
                )
                .on_hover_cursor(CursorIcon::ResizeHorizontal);
            if response.hovered() || response.dragged() {
                ui.painter().vline(
                    gap.center().x,
                    gap.y_range().shrink(8.0),
                    stroke(2.0, alpha(colors.accent, 0.8)),
                );
            }
            if response.dragged() {
                let first = layout.placement(pair[0].module).width.max(MIN_WEIGHT);
                let second = layout.placement(pair[1].module).width.max(MIN_WEIGHT);
                let (first, second) = shift_weights(
                    (first, second),
                    response.drag_delta().x,
                    px_per_weight,
                    MIN_MODULE_WIDTH,
                );
                layout.placement_mut(pair[0].module).width = first;
                layout.placement_mut(pair[1].module).width = second;
            }
        }
    }
}

/// Drag handles in the gaps between rows.
fn row_handles(ui: &mut Ui, rows: &[Vec<Cell>], layout: &mut OverviewLayout, colors: &Colors) {
    let heights: f32 = rows.iter().map(|cells| bounds(cells).height()).sum();
    for (row_index, pair) in rows.windows(2).enumerate() {
        let (above, below) = (bounds(&pair[0]), bounds(&pair[1]));
        let gap = Rect::from_min_max(above.left_bottom(), below.right_top());
        let response = ui
            .interact(gap, Id::new(("overview-row", row_index)), Sense::drag())
            .on_hover_cursor(CursorIcon::ResizeVertical);
        if response.hovered() || response.dragged() {
            ui.painter().hline(
                gap.x_range().shrink(8.0),
                gap.center().y,
                stroke(2.0, alpha(colors.accent, 0.8)),
            );
        }
        if response.dragged() {
            let weights: f32 = layout.row_heights[..rows.len()].iter().sum();
            let (first, second) = shift_weights(
                (
                    layout.row_heights[row_index],
                    layout.row_heights[row_index + 1],
                ),
                response.drag_delta().y,
                heights / weights,
                MIN_MODULE_HEIGHT,
            );
            layout.row_heights[row_index] = first;
            layout.row_heights[row_index + 1] = second;
        }
    }
}

/// The rectangle around a line's modules.
fn bounds(cells: &[Cell]) -> Rect {
    cells
        .iter()
        .fold(Rect::NOTHING, |bounds, cell| bounds.union(cell.rect))
}

/// The draggable title strip of each module, in the order of `rows`.
fn title_strips(ui: &Ui, rows: &[Vec<Cell>]) -> Vec<Response> {
    rows.iter()
        .flatten()
        .map(|cell| {
            let strip = Rect::from_min_size(cell.rect.min, vec2(cell.rect.width(), TITLE_HEIGHT));
            ui.interact(
                strip,
                Id::new(("overview-move", cell.module)),
                Sense::drag(),
            )
        })
        .collect()
}

/// Title strips that move modules by drag and drop.
fn move_handles(
    ui: &mut Ui,
    (rows, strips): (&[Vec<Cell>], &[Response]),
    state: &mut OverviewState,
    layout: &mut OverviewLayout,
    colors: &Colors,
) {
    let mut released = false;
    for (cell, response) in rows.iter().flatten().zip(strips) {
        let strip = response.rect;
        let response = response
            .clone()
            .on_hover_cursor(CursorIcon::Grab)
            .on_hover_text("Drag to move");
        // Grip dots centred on the top edge.
        let lit = response.hovered() || response.dragged();
        let grip = pos2(strip.center().x, strip.top() + 5.0);
        for offset in [-8.0, -4.0, 0.0, 4.0, 8.0] {
            ui.painter().circle_filled(
                grip + vec2(offset, 0.0),
                1.2,
                if lit {
                    colors.accent
                } else {
                    alpha(TEXT_DIM, 0.6)
                },
            );
        }
        if response.drag_started() {
            state.dragging = Some(cell.module);
        }
        if response.drag_stopped() {
            released = true;
        }
    }
    let Some(dragged) = state.dragging else {
        return;
    };
    let Some(pointer) = ui.input(|input| input.pointer.latest_pos()) else {
        return;
    };
    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    let target = rows
        .iter()
        .flatten()
        .find(|cell| cell.module != dragged && cell.rect.contains(pointer));
    if let Some(target) = target {
        let zone = drop_zone(target.rect, pointer);
        let rect = target.rect;
        let marker = match zone {
            DropZone::Above => Rect::from_min_size(rect.min, vec2(rect.width(), 4.0)),
            DropZone::Below => Rect::from_min_size(
                pos2(rect.left(), rect.bottom() - 4.0),
                vec2(rect.width(), 4.0),
            ),
            DropZone::Before => Rect::from_min_size(rect.min, vec2(4.0, rect.height())),
            DropZone::After => Rect::from_min_size(
                pos2(rect.right() - 4.0, rect.top()),
                vec2(4.0, rect.height()),
            ),
        };
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(6), alpha(colors.accent, 0.08));
        painter.rect_filled(marker, CornerRadius::same(2), colors.accent);
        if released {
            layout.move_module(dragged, target.module, zone);
        }
    }
    // The dragged module's name follows the pointer.
    let painter = ui.painter();
    let label = painter.layout_no_wrap(dragged.label().to_owned(), font(11.0), TEXT);
    let tag = Rect::from_min_size(pointer + vec2(12.0, 8.0), label.size() + vec2(16.0, 8.0));
    painter.rect(
        tag,
        CornerRadius::same(4),
        PANEL_RAISED,
        stroke(
            1.0,
            if target.is_some() {
                colors.accent
            } else {
                BORDER
            },
        ),
        StrokeKind::Inside,
    );
    painter.galley(tag.min + vec2(8.0, 4.0), label, TEXT);
    if released {
        state.dragging = None;
    }
}

#[cfg(test)]
mod tests {
    use egui::{Rect, pos2};

    use super::{DropZone, MIN_WRAPPED_HEIGHT, arrange, drop_zone, share, shift_weights};
    use crate::layout::{Module, OverviewLayout};
    use crate::view::GAP;

    fn area(width: f32, height: f32) -> Rect {
        Rect::from_min_max(pos2(0.0, 0.0), pos2(width, height))
    }

    /// The modules of each line in an area.
    fn lines(layout: &OverviewLayout, area: Rect) -> Vec<Vec<Module>> {
        arrange(layout, area)
            .lines
            .iter()
            .map(|line| line.iter().map(|cell| cell.module).collect())
            .collect()
    }

    #[test]
    fn rows_wrap_only_where_they_are_too_narrow() {
        let layout = OverviewLayout::default();
        // The spectrum, scope and loudness need 270 + 240 + 170 pixels and two gaps.
        assert_eq!(lines(&layout, area(704.0, 500.0)), layout.rows());
        assert!(!arrange(&layout, area(704.0, 500.0)).wrapped);
        assert_eq!(
            lines(&layout, area(703.0, 500.0)),
            vec![
                vec![Module::Spectral, Module::Stereo],
                vec![Module::Spectrum, Module::Oscilloscope],
                vec![Module::Loudness],
            ]
        );
        assert_eq!(
            lines(&layout, area(448.0, 256.0)),
            vec![
                vec![Module::Spectral],
                vec![Module::Stereo],
                vec![Module::Spectrum],
                vec![Module::Oscilloscope, Module::Loudness],
            ]
        );
    }

    #[test]
    fn lines_that_do_not_fit_extend_below_the_area() {
        let layout = OverviewLayout::default();
        let fitting = arrange(&layout, area(928.0, 496.0));
        assert_eq!(fitting.height, 496.0);
        let scrolling = arrange(&layout, area(448.0, 256.0));
        assert_eq!(scrolling.height, 4.0 * MIN_WRAPPED_HEIGHT + 3.0 * GAP);
        let last = scrolling.lines[3][0].rect;
        assert!((last.bottom() - scrolling.height).abs() < 0.01);
    }

    #[test]
    fn shares_keep_the_minimum_and_the_total() {
        assert_eq!(share(300.0, &[1.0, 2.0], 50.0), vec![100.0, 200.0]);
        assert_eq!(share(300.0, &[1.0, 9.0], 50.0), vec![50.0, 250.0]);
        assert_eq!(share(60.0, &[1.0, 9.0], 50.0), vec![30.0, 30.0]);
        assert!(share(60.0, &[], 50.0).is_empty());
    }

    #[test]
    fn modules_fill_the_area_by_weight() {
        let rows = arrange(&OverviewLayout::default(), area(1_000.0, 612.0)).lines;
        assert_eq!(rows.len(), 2);
        let last = rows[1].last().expect("a module").rect;
        assert!((last.right() - 1_000.0).abs() < 0.01);
        assert!((last.bottom() - 612.0).abs() < 0.01);
        assert!(rows[1][0].rect.width() > rows[1][1].rect.width());
        assert_eq!(
            rows[0][0].rect.right(),
            rows[1][0].rect.right(),
            "spectral and spectrum line up"
        );
    }

    #[test]
    fn drop_zones_and_resizing() {
        let target = Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 100.0));
        assert_eq!(drop_zone(target, pos2(50.0, 10.0)), DropZone::Above);
        assert_eq!(drop_zone(target, pos2(50.0, 90.0)), DropZone::Below);
        assert_eq!(drop_zone(target, pos2(20.0, 50.0)), DropZone::Before);
        assert_eq!(drop_zone(target, pos2(80.0, 50.0)), DropZone::After);
        let (first, second) = shift_weights((1.0, 1.0), 100.0, 200.0, 50.0);
        assert!((first - 1.5).abs() < 1e-6 && (second - 0.5).abs() < 1e-6);
        let (first, second) = shift_weights((1.0, 1.0), 1_000.0, 200.0, 50.0);
        assert!((second - 0.25).abs() < 1e-6 && (first + second - 2.0).abs() < 1e-6);
    }
}
