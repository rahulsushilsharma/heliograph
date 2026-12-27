//! Colors, the window frame and the controls.

use gpui::{
    App, BoxShadow, ClickEvent, CursorStyle, Decorations, Div, ElementId, FontWeight, MouseButton,
    Pixels, Point, ResizeEdge, Rgba, Role, SharedString, Size, Stateful, Toggled, Window,
    WindowAppearance, div, prelude::*, px, rgb, rgba, svg, text,
};

pub const SANS: &str = "Geist";
pub const MONO: &str = "Geist Mono";

const CLOSE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M4 4l8 8M12 4l-8 8" stroke="#000" stroke-width="1.6" stroke-linecap="round"/></svg>"##;
const MINIMIZE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M4 11h8" stroke="#000" stroke-width="1.6" stroke-linecap="round"/></svg>"##;

/// Text on its background reaches 4.5:1 in every pair used here.
#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub bg: Rgba,
    pub surface: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub line: Rgba,
    pub accent: Rgba,
    pub on_accent: Rgba,
    pub warn: Rgba,
    pub warn_soft: Rgba,
    pub hero: Rgba,
    pub hero_pill: Rgba,
    pub on_hero: Rgba,
    pub on_hero_muted: Rgba,
    pub on_hero_gold: Rgba,
}

impl Theme {
    pub fn of(window: &Window) -> Self {
        match window.appearance() {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self {
                dark: false,
                bg: rgb(0xF2EBDD),
                surface: rgb(0xFBF8F2),
                text: rgb(0x1C2841),
                muted: rgb(0x6B6558),
                line: rgb(0xE4DACA),
                accent: rgb(0x2F4A3A),
                on_accent: rgb(0xF2EBDD),
                warn: rgb(0x8A5A2B),
                warn_soft: rgb(0xF4E7D3),
                hero: rgb(0x1C2841),
                hero_pill: rgb(0x26355A),
                on_hero: rgb(0xF2EBDD),
                on_hero_muted: rgb(0xA9B0C2),
                on_hero_gold: rgb(0xD7B48E),
            },
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self {
                dark: true,
                bg: rgb(0x0F0E0C),
                surface: rgb(0x1C1A17),
                text: rgb(0xF2EBDD),
                muted: rgb(0x9C9484),
                line: rgb(0x2C2924),
                accent: rgb(0xC9A27A),
                on_accent: rgb(0x1A1612),
                warn: rgb(0xE0B27E),
                warn_soft: rgb(0x2E2519),
                hero: rgb(0x1A2233),
                hero_pill: rgb(0x26304A),
                on_hero: rgb(0xF2EBDD),
                on_hero_muted: rgb(0x8E97AD),
                on_hero_gold: rgb(0xC9A27A),
            },
        }
    }
}

/// Room around the window for its shadow, which is also where the mouse resizes it.
const MARGIN: Pixels = px(10.);
const CORNER: Pixels = px(14.);

/// The title bar, border and shadow. The app asks the desktop to draw none of them.
pub fn frame(theme: Theme, window: &mut Window, content: impl IntoElement) -> Stateful<Div> {
    let tiling = match window.window_decorations() {
        Decorations::Client { tiling } => Some(tiling),
        Decorations::Server => None,
    };
    window.set_client_inset(MARGIN);
    let round = tiling.is_some_and(|t| !t.is_tiled());
    let edge = window.mouse_position();
    let edge = tiling
        .and_then(|_| resize_edge(edge, window.window_bounds().get_bounds().size))
        .map(resize_cursor);

    div()
        .id("frame")
        .size_full()
        .when_some(tiling, |frame, tiling| {
            frame
                .when(!tiling.top, |d| d.pt(MARGIN))
                .when(!tiling.bottom, |d| d.pb(MARGIN))
                .when(!tiling.left, |d| d.pl(MARGIN))
                .when(!tiling.right, |d| d.pr(MARGIN))
                .cursor(edge.unwrap_or(CursorStyle::Arrow))
                .on_mouse_move(|_, window, _| window.refresh())
                .on_mouse_down(MouseButton::Left, |event, window, _| {
                    let size = window.window_bounds().get_bounds().size;
                    if let Some(edge) = resize_edge(event.position, size) {
                        window.start_window_resize(edge);
                    }
                })
        })
        .child(
            div()
                .size_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .cursor(CursorStyle::Arrow)
                .bg(theme.bg)
                .text_color(theme.text)
                .font_family(SANS)
                .text_size(px(14.))
                .when(round, |d| {
                    d.rounded(CORNER)
                        .border_1()
                        .border_color(theme.line)
                        .shadow(vec![
                            BoxShadow::new(px(0.), px(1.), rgba(0x0000_0050).into())
                                .blur_radius(px(8.)),
                        ])
                })
                .on_mouse_move(|_, _, cx| cx.stop_propagation())
                .child(title_bar(theme))
                .child(content),
        )
}

fn title_bar(theme: Theme) -> impl IntoElement {
    div()
        .id("title-bar")
        .flex()
        .items_center()
        .gap(px(4.))
        .pl(px(18.))
        .pr(px(8.))
        .h(px(44.))
        .flex_shrink_0()
        .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
        .on_mouse_down(MouseButton::Right, |event, window, _| {
            window.show_window_menu(event.position);
        })
        .child(
            div()
                .flex_1()
                .font_weight(FontWeight::SEMIBOLD)
                .child(text!("Heliograph")),
        )
        .child(window_button(theme, "Minimize", MINIMIZE, |window| {
            window.minimize_window();
        }))
        .child(window_button(theme, "Close", CLOSE, Window::remove_window))
}

fn window_button(
    theme: Theme,
    name: &'static str,
    icon: &[u8],
    click: impl Fn(&mut Window) + 'static,
) -> impl IntoElement {
    focusable(theme, name)
        .role(Role::Button)
        .aria_label(name)
        // After the controls in the window.
        .tab_index(1)
        .rounded_full()
        .size(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .hover(|d| d.bg(theme.line))
        // The title bar would start to move the window.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, _| click(window))
        .child(svg().data(icon).size(px(16.)).text_color(theme.text))
}

fn resize_edge(mouse: Point<Pixels>, size: Size<Pixels>) -> Option<ResizeEdge> {
    let (left, right) = (mouse.x < MARGIN, mouse.x > size.width - MARGIN);
    let (top, bottom) = (mouse.y < MARGIN, mouse.y > size.height - MARGIN);
    Some(match (top, bottom, left, right) {
        (true, _, true, _) => ResizeEdge::TopLeft,
        (true, _, _, true) => ResizeEdge::TopRight,
        (_, true, true, _) => ResizeEdge::BottomLeft,
        (_, true, _, true) => ResizeEdge::BottomRight,
        (true, ..) => ResizeEdge::Top,
        (_, true, ..) => ResizeEdge::Bottom,
        (_, _, true, _) => ResizeEdge::Left,
        (_, _, _, true) => ResizeEdge::Right,
        _ => return None,
    })
}

fn resize_cursor(edge: ResizeEdge) -> CursorStyle {
    match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

/// Something to click or reach with Tab. Keyboard focus shows as a ring.
pub fn focusable(theme: Theme, id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .focusable()
        .tab_stop(true)
        .cursor_pointer()
        .border_2()
        .border_color(rgba(0))
        .focus_visible(move |d| d.border_color(theme.text))
}

pub fn card(theme: Theme, id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .gap(px(10.))
        .p(px(16.))
        .rounded(px(20.))
        .bg(theme.surface)
        .when(!theme.dark, |d| {
            d.shadow(vec![
                BoxShadow::new(px(0.), px(8.), rgba(0x1C28_4120).into()).blur_radius(px(20.)),
            ])
        })
}

/// A card in warning colors.
pub fn callout(theme: Theme, id: &'static str, message: impl Into<SharedString>) -> Stateful<Div> {
    let message = message.into();
    div()
        .id(id)
        .role(Role::Alert)
        .aria_label(message.clone())
        .p(px(14.))
        .rounded(px(20.))
        .bg(theme.warn_soft)
        .text_color(theme.warn)
        .child(message)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Fill {
    Accent,
    Ink,
    Hero,
}

/// A pill with room around it, so its focus ring stands on the background.
/// If the label changes, the ID must not, or the button loses the focus.
pub fn button(
    theme: Theme,
    id: &'static str,
    label: &'static str,
    fill: Fill,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let (bg, fg) = match fill {
        Fill::Accent => (theme.accent, theme.on_accent),
        Fill::Ink => (theme.text, theme.bg),
        Fill::Hero => (theme.hero_pill, theme.on_hero),
    };
    focusable(theme, id)
        .role(Role::Button)
        .aria_label(label)
        .p(px(2.))
        .rounded_full()
        .when(fill == Fill::Hero, |d| {
            d.focus_visible(|d| d.border_color(theme.on_hero))
        })
        .hover(|d| d.opacity(0.9))
        .on_click(click)
        .child(
            div()
                .flex()
                .justify_center()
                .rounded_full()
                .map(|d| match fill {
                    Fill::Hero => d.px(px(12.)).py(px(7.)).text_size(px(13.)),
                    _ => d.px(px(16.)).py(px(12.)),
                })
                .bg(bg)
                .text_color(fg)
                .font_weight(FontWeight::SEMIBOLD)
                .child(label),
        )
}

/// A row that switches something on and off.
pub fn switch(
    theme: Theme,
    label: &'static str,
    detail: &'static str,
    on: bool,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    focusable(theme, label)
        .role(Role::Switch)
        .aria_label(label)
        .aria_description(detail)
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .flex()
        .items_center()
        .gap(px(12.))
        .p(px(4.))
        .rounded(px(12.))
        .on_click(click)
        .child(row_text(theme, label, detail))
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .w(px(44.))
                .h(px(26.))
                .px(px(3.))
                .rounded_full()
                .bg(if on { theme.accent } else { theme.muted })
                .when(on, |d| d.justify_end())
                .child(div().size(px(20.)).rounded_full().bg(theme.surface)),
        )
}

pub fn row_text(theme: Theme, label: &'static str, detail: &'static str) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
        .child(
            div()
                .text_size(px(12.))
                .text_color(theme.muted)
                .child(detail),
        )
}

#[cfg(test)]
mod tests {
    use gpui::{point, size};

    use super::*;

    #[test]
    fn only_the_margin_resizes() {
        let size = size(px(400.), px(600.));
        let edge = |x: f32, y: f32| resize_edge(point(px(x), px(y)), size);
        assert_eq!(edge(200., 300.), None);
        assert_eq!(edge(11., 11.), None);
        assert_eq!(edge(5., 5.), Some(ResizeEdge::TopLeft));
        assert_eq!(edge(395., 595.), Some(ResizeEdge::BottomRight));
        assert_eq!(edge(5., 595.), Some(ResizeEdge::BottomLeft));
        assert_eq!(edge(395., 300.), Some(ResizeEdge::Right));
        assert_eq!(edge(200., 5.), Some(ResizeEdge::Top));
    }
}
