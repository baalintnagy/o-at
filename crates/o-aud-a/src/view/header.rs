//! The editor's header and page tabs, which give up details, then tabs and buttons, as
//! the window gets narrower.

use std::mem;

use aud_ui::theme::{ALERT, BORDER, PANEL, PANEL_RAISED, TEXT, TEXT_DIM, TEXT_FAINT, mono, stroke};
use aud_ui::widgets::{button, pill, segmented, title};
use egui::{
    Align2, Color32, ComboBox, CornerRadius, Id, Pos2, Rect, Response, Ui, UiBuilder, pos2, vec2,
};

use crate::settings::{AnalyzerSettings, Choice, Tab};
use crate::view::colormap::Colors;
use crate::view::{GAP, Popover, ViewState};
use crate::window::WindowState;

/// Height of the title row in logical pixels.
const TITLE_ROW_HEIGHT: f32 = 52.0;
/// Height of the tab row in logical pixels.
const TAB_HEIGHT: f32 = 26.0;
/// Height of the header with its tab row in logical pixels.
pub const HEADER_HEIGHT: f32 = TITLE_ROW_HEIGHT + TAB_HEIGHT;

/// Widest and narrowest page tab; with less room the pages become a list.
const TAB_WIDTH: f32 = 92.0;
const MIN_TAB_WIDTH: f32 = 70.0;
/// Width of the page list that replaces the tabs.
const PAGE_LIST_WIDTH: f32 = 130.0;

const BUTTON_HEIGHT: f32 = 22.0;
const BUTTON_GAP: f32 = 8.0;
const FULL_SCREEN_WIDTH: f32 = 96.0;
const FREEZE_WIDTH: f32 = 76.0;
const THEME_WIDTH: f32 = 76.0;
const SOURCES_WIDTH: f32 = 84.0;
const MORE_WIDTH: f32 = 60.0;
const VIEWS_WIDTH: f32 = 96.0;
const STATUS_WIDTH: f32 = 92.0;
/// Room for the sample rate and channels.
const FORMAT_WIDTH: f32 = 125.0;
/// Room for the logo and name, and for the subtitle after them.
const NAME_WIDTH: f32 = 200.0;
const SUBTITLE_WIDTH: f32 = 90.0;

/// What the header shows at a width.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fit {
    /// Width of a page tab; `None` for the page list, with the status beside it.
    tab_width: Option<f32>,
    /// Whether SOURCES, THEME and FULL SCREEN are in the MENU popup.
    menu: bool,
    subtitle: bool,
    format: bool,
}

impl Fit {
    fn new(width: f32) -> Self {
        // The room for VIEWS stays free on every page, so the tabs never move.
        let tab_room = (width - GAP - VIEWS_WIDTH) / Tab::ALL.len() as f32;
        let tab_width = (tab_room >= MIN_TAB_WIDTH).then_some(tab_room.min(TAB_WIDTH));
        let status = if tab_width.is_some() {
            GAP + STATUS_WIDTH
        } else {
            0.0
        };
        let all_buttons =
            FULL_SCREEN_WIDTH + FREEZE_WIDTH + THEME_WIDTH + SOURCES_WIDTH + 3.0 * BUTTON_GAP;
        let menu = NAME_WIDTH + GAP + status + all_buttons > width;
        let buttons = if menu {
            MORE_WIDTH + BUTTON_GAP + FREEZE_WIDTH
        } else {
            all_buttons
        };
        let spare = width - NAME_WIDTH - GAP - status - buttons;
        let subtitle = spare >= SUBTITLE_WIDTH;
        Self {
            tab_width,
            menu,
            subtitle,
            format: subtitle && spare >= SUBTITLE_WIDTH + GAP + FORMAT_WIDTH,
        }
    }
}

/// The buttons the popups open below.
pub struct Anchors {
    pub sources: Rect,
    pub theme: Rect,
    pub views: Rect,
    pub more: Rect,
}

/// Places items from the right end of a row to the left.
struct FromRight {
    right: f32,
    centre_y: f32,
}

impl FromRight {
    fn take(&mut self, width: f32, height: f32) -> Rect {
        let rect = Rect::from_min_max(
            pos2(self.right - width, self.centre_y - height * 0.5),
            pos2(self.right, self.centre_y + height * 0.5),
        );
        self.right = rect.left() - BUTTON_GAP;
        rect
    }
}

/// The label of the full-screen button.
pub fn full_screen_label(window: &WindowState) -> &'static str {
    if window.is_full_screen() {
        "RESTORE"
    } else {
        "FULL SCREEN"
    }
}

/// What the full-screen button does here.
pub fn full_screen_hint(window: &WindowState) -> &'static str {
    if window.can_full_screen() {
        "Fill the screen with the analyzer (F11); Esc or RESTORE returns"
    } else {
        "Full screen is not available on this platform"
    }
}

/// The label of the SOURCES button, with the number of buses.
pub fn sources_label(buses: usize) -> String {
    match buses {
        0 => String::from("SOURCES"),
        count => format!("SOURCES {count}"),
    }
}

/// Draws the title row and the page tabs at the top of `rect`; returns where the popups
/// open.
pub fn draw(
    ui: &mut Ui,
    rect: Rect,
    state: &mut ViewState,
    settings: &mut AnalyzerSettings,
    (colors, window): (&Colors, &WindowState),
) -> Anchors {
    let fit = Fit::new(rect.width());
    let title_row = Rect::from_min_size(rect.min, vec2(rect.width(), TITLE_ROW_HEIGHT));
    let tab_row = Rect::from_min_size(title_row.left_bottom(), vec2(rect.width(), TAB_HEIGHT));
    let subtitle = if fit.subtitle { "Audio Analyzer" } else { "" };
    title(ui, title_row, "O-AUD-A", subtitle, colors.accent);

    let mut row = FromRight {
        right: title_row.right(),
        centre_y: title_row.center().y,
    };
    let (sources, theme, more) = draw_buttons(ui, &mut row, fit, state, (colors, window));
    if fit.tab_width.is_some() {
        row.right -= GAP - BUTTON_GAP;
        let status = row.take(STATUS_WIDTH, 18.0);
        draw_status(ui, status, state, colors);
        if fit.format {
            draw_format(ui, pos2(status.left() - GAP, row.centre_y), state);
        }
    }

    let views = Rect::from_min_size(
        pos2(
            tab_row.right() - VIEWS_WIDTH,
            tab_row.center().y - BUTTON_HEIGHT * 0.5,
        ),
        vec2(VIEWS_WIDTH, BUTTON_HEIGHT),
    );
    let line_start = draw_pages(ui, tab_row, fit, state, (settings, colors)) + GAP;
    let line_end = if settings.tab == Tab::Overview {
        popover_button(ui, views, "VIEWS", Popover::Views, state, colors.accent)
            .on_hover_text("Show or hide views and reset the layout");
        views.left() - GAP
    } else {
        tab_row.right()
    };
    if line_end > line_start {
        ui.painter().hline(
            line_start..=line_end,
            tab_row.center().y,
            stroke(1.0, BORDER),
        );
    }
    Anchors {
        sources,
        theme,
        views,
        more,
    }
}

/// Draws the title row's buttons; returns where SOURCES, THEME and MENU open.
fn draw_buttons(
    ui: &mut Ui,
    row: &mut FromRight,
    fit: Fit,
    state: &mut ViewState,
    (colors, window): (&Colors, &WindowState),
) -> (Rect, Rect, Rect) {
    let last = if fit.menu {
        let more = row.take(MORE_WIDTH, BUTTON_HEIGHT);
        popover_button(ui, more, "MENU", Popover::More, state, colors.accent)
            .on_hover_text("Sources, theme and full screen");
        more
    } else {
        let full = row.take(FULL_SCREEN_WIDTH, BUTTON_HEIGHT);
        let label = full_screen_label(window);
        let id = Id::new("full-screen");
        if button(ui, id, full, label, colors.accent, window.is_full_screen())
            .on_hover_text(full_screen_hint(window))
            .clicked()
        {
            window.toggle_full_screen();
        }
        full
    };
    let freeze = row.take(FREEZE_WIDTH, BUTTON_HEIGHT);
    let id = Id::new("freeze");
    if button(ui, id, freeze, "FREEZE", colors.accent, state.frozen)
        .on_hover_text("Hold the display; analysis continues")
        .clicked()
    {
        state.frozen = !state.frozen;
    }
    if fit.menu {
        return (last, last, last);
    }
    let theme = row.take(THEME_WIDTH, BUTTON_HEIGHT);
    popover_button(ui, theme, "THEME", Popover::Theme, state, colors.accent)
        .on_hover_text("Colors of the controls and of every diagram's background and grid");
    let sources = row.take(SOURCES_WIDTH, BUTTON_HEIGHT);
    let label = sources_label(state.sources.buses.len());
    popover_button(ui, sources, &label, Popover::Sources, state, colors.accent)
        .on_hover_text("Analyze buses from O-AUD-TX next to the input");
    (sources, theme, last)
}

/// A button that opens and closes `popover`.
fn popover_button(
    ui: &mut Ui,
    rect: Rect,
    label: &str,
    popover: Popover,
    state: &mut ViewState,
    accent: Color32,
) -> Response {
    let open = state.popover == Some(popover);
    let id = Id::new(("header-popover", mem::discriminant(&popover)));
    let response = button(ui, id, rect, label, accent, open);
    if response.clicked() {
        state.popover = (!open).then_some(popover);
    }
    response
}

/// Draws the page tabs, or the page list with the status beside it; returns where they
/// end.
fn draw_pages(
    ui: &mut Ui,
    row: Rect,
    fit: Fit,
    state: &ViewState,
    (settings, colors): (&mut AnalyzerSettings, &Colors),
) -> f32 {
    let selected = settings.tab.index();
    if let Some(width) = fit.tab_width {
        let tabs = Rect::from_min_size(row.min, vec2(width * Tab::ALL.len() as f32, TAB_HEIGHT));
        let key = "o-aud-a-tab";
        if let Some(index) = segmented(ui, key, tabs, Tab::LABELS, selected, colors.accent) {
            settings.tab = Tab::from_index(index);
        }
        return tabs.right();
    }
    let list = Rect::from_min_size(row.min, vec2(PAGE_LIST_WIDTH, TAB_HEIGHT));
    ui.allocate_new_ui(UiBuilder::new().max_rect(list), |ui| {
        ui.spacing_mut().interact_size.y = TAB_HEIGHT;
        // The list looks like the buttons beside it.
        let widgets = &mut ui.visuals_mut().widgets;
        for (visuals, fill, outline) in [
            (&mut widgets.inactive, PANEL, BORDER),
            (&mut widgets.hovered, PANEL_RAISED, colors.accent),
            (&mut widgets.active, PANEL_RAISED, colors.accent),
            (&mut widgets.open, PANEL_RAISED, colors.accent),
        ] {
            visuals.weak_bg_fill = fill;
            visuals.bg_stroke = stroke(1.0, outline);
            visuals.corner_radius = CornerRadius::same(4);
            visuals.expansion = 0.0;
        }
        ComboBox::from_id_salt("o-aud-a-page")
            .selected_text(Tab::LABELS[selected])
            .width(PAGE_LIST_WIDTH)
            .show_ui(ui, |ui| {
                for (index, label) in Tab::LABELS.iter().enumerate() {
                    if ui.selectable_label(index == selected, *label).clicked() {
                        settings.tab = Tab::from_index(index);
                    }
                }
            });
    });
    let status = Rect::from_min_size(
        pos2(list.right() + GAP, row.center().y - 9.0),
        vec2(STATUS_WIDTH, 18.0),
    );
    draw_status(ui, status, state, colors);
    status.right()
}

/// Draws the pill that says what the analyzer is doing.
fn draw_status(ui: &Ui, rect: Rect, state: &ViewState, colors: &Colors) {
    let data = &state.data.input;
    let (status, color, lit) = if data.sample_rate == 0 {
        ("INACTIVE", TEXT_FAINT, false)
    } else if state.overload_s > 0.0 {
        ("OVERLOAD", ALERT, true)
    } else if state.frozen {
        ("FROZEN", TEXT, true)
    } else if data.stereo.mid_db.max(data.stereo.side_db) > -90.0 {
        ("ANALYZING", colors.accent, true)
    } else {
        ("NO SIGNAL", TEXT_DIM, false)
    };
    pill(ui, rect, status, color, lit);
}

/// Draws the input's sample rate and channels, ending at `right_centre`.
fn draw_format(ui: &Ui, right_centre: Pos2, state: &ViewState) {
    let data = &state.data.input;
    if data.sample_rate == 0 {
        return;
    }
    let channels = if data.channels == 1 { "mono" } else { "stereo" };
    ui.painter().text(
        right_centre,
        Align2::RIGHT_CENTER,
        format!("{:.1} kHz · {channels}", data.sample_rate as f32 / 1_000.0),
        mono(11.0),
        TEXT_DIM,
    );
}

#[cfg(test)]
mod tests {
    use super::{Fit, TAB_WIDTH};
    use crate::view::{MARGIN, MIN_WIDTH};

    /// What the header shows in a window of `width`.
    fn fit(width: f32) -> Fit {
        Fit::new(width - 2.0 * MARGIN)
    }

    #[test]
    fn everything_shows_from_the_former_minimum_width() {
        assert_eq!(
            fit(960.0),
            Fit {
                tab_width: Some(TAB_WIDTH),
                menu: false,
                subtitle: true,
                format: true,
            }
        );
    }

    #[test]
    fn narrow_windows_use_the_page_list_and_the_menu() {
        let narrowest = fit(MIN_WIDTH);
        assert_eq!(narrowest.tab_width, None);
        assert!(narrowest.menu && !narrowest.format);
        let between = fit(780.0);
        assert!(between.tab_width.is_some_and(|width| width < TAB_WIDTH));
        assert!(!between.menu && !between.format);
    }

    #[test]
    fn widening_never_hides_the_tabs_again() {
        let widths: Vec<f32> = (480..1_200).map(|width| width as f32).collect();
        assert!(widths.windows(2).all(|pair| {
            fit(pair[0]).tab_width.unwrap_or(0.0) <= fit(pair[1]).tab_width.unwrap_or(0.0)
        }));
    }
}
