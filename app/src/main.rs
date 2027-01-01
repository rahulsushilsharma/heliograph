//! The control window: starts and stops the sharing, and shows how to connect.
#![forbid(unsafe_code)]

mod host;
mod ui;

use std::borrow::Cow;

use gpui::{
    AccessibleAction, App, Bounds, ClipboardItem, Context, Div, FocusHandle, FontWeight,
    KeyBinding, Role, SharedString, Stateful, TitlebarOptions, Toggled, Window,
    WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowOptions, actions, black,
    canvas, div, fill, point, prelude::*, px, size, text, white,
};
use qrcode::{Color, QrCode};

use host::{Event, Host, Options};
use ui::{Fill, MONO, Theme, button, callout, card, focusable, frame, row_text, switch};

actions!(heliograph, [NextControl, PreviousControl, Quit]);

const PORT: u16 = 8471;
/// Lower ports are only for the system.
const MIN_PORT: u16 = 1024;

struct Panel {
    focus: FocusHandle,
    screen: Screen,
    options: Options,
    advanced: bool,
    /// Runs from Start until the program is gone.
    host: Option<Host>,
    /// Stop was clicked, but the program is not gone yet.
    stopping: bool,
    share: Share,
    /// Why the last share ended, or could not start.
    error: Option<SharedString>,
}

#[derive(Clone, Copy, PartialEq)]
enum Screen {
    Start,
    Waiting,
    Live,
    Stopping,
}

/// What the running host said about itself.
#[derive(Default)]
struct Share {
    address: Option<Address>,
    fingerprint: SharedString,
    code: Option<SharedString>,
    no_pairing: bool,
    view_only: bool,
    viewer: Option<SharedString>,
    copied: bool,
}

struct Address {
    url: SharedString,
    qr: Option<QrCode>,
}

impl Panel {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_window_appearance(window, |_, window, _| window.refresh())
            .detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            focus,
            screen: Screen::Start,
            options: Options {
                extend: false,
                software: false,
                no_pairing: false,
                no_clipboard: false,
                port: PORT,
            },
            advanced: false,
            host: None,
            stopping: false,
            share: Share::default(),
            error: None,
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.share = Share::default();
        cx.notify();
        let events = match Host::start(&self.options) {
            Ok((host, events)) => {
                self.host = Some(host);
                events
            }
            Err(e) => {
                self.error = Some(e.to_string().into());
                return;
            }
        };
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let updated = this.update(cx, |panel, cx| {
                    panel.on_event(event);
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        // Keeps the buttons away until the port is free again.
        self.stopping = self.host.take().is_some();
        cx.notify();
    }

    fn on_event(&mut self, event: Event) {
        let share = &mut self.share;
        match event {
            Event::ViewOnly => share.view_only = true,
            Event::Address(url) => {
                let qr = QrCode::new(&url).ok();
                share.address = Some(Address {
                    url: url.into(),
                    qr,
                });
            }
            Event::Fingerprint(text) => share.fingerprint = text.into(),
            Event::Code(code) => share.code = Some(code.into()),
            Event::NoPairing => share.no_pairing = true,
            Event::Viewer(viewer) => share.viewer = viewer.map(Into::into),
            Event::Error(message) => self.error = Some(sentence(&message).into()),
            Event::Ended => {
                if !self.stopping && self.error.is_none() {
                    self.error = Some("Sharing stopped unexpectedly.".into());
                }
                self.host = None;
                self.stopping = false;
                self.share = Share::default();
            }
        }
    }

    fn start_screen(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let options = &self.options;
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .id("intro")
                    .px(px(4.))
                    .child(
                        div()
                            .id("title")
                            .role(Role::Heading)
                            .aria_level(1)
                            .aria_label("Share your screen")
                            .text_size(px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Share your screen"),
                    )
                    .child(div().text_color(theme.muted).child(text!(
                        "Any device with a browser on this network can become a screen for this laptop."
                    ))),
            )
            .children(
                self.error
                    .clone()
                    .map(|error| callout(theme, "error", error)),
            )
            .child(
                card(theme, "screen")
                    .role(Role::RadioGroup)
                    .aria_label("What to share")
                    .child(self.choice(
                        theme,
                        "Mirror a monitor",
                        "The other device shows what you see here.",
                        false,
                        cx,
                    ))
                    .child(self.choice(
                        theme,
                        "Add a display",
                        "The other device becomes extra space, 1920 × 1080.",
                        true,
                        cx,
                    )),
            )
            .child(button(
                theme,
                "start", "Start sharing",
                Fill::Accent,
                cx.listener(|panel, _, _, cx| panel.start(cx)),
            ))
            .child(
                focusable(theme, "advanced")
                    .role(Role::Button)
                    .aria_label("Advanced")
                    .aria_expanded(self.advanced)
                    .rounded(px(12.))
                    .p(px(6.))
                    .text_color(theme.muted)
                    .child(if self.advanced {
                        "Hide advanced"
                    } else {
                        "Advanced"
                    })
                    .on_click(cx.listener(|panel, _, _, cx| {
                        panel.advanced = !panel.advanced;
                        cx.notify();
                    })),
            )
            .when(self.advanced, |d| {
                d.child(
                    card(theme, "advanced-options")
                        .child(switch(
                            theme,
                            "Encode on the CPU",
                            "For when the graphics driver misbehaves.",
                            options.software,
                            cx.listener(|panel, _, _, cx| {
                                panel.options.software ^= true;
                                cx.notify();
                            }),
                        ))
                        .child(switch(
                            theme,
                            "Share the clipboard",
                            "Text you copy reaches both devices.",
                            !options.no_clipboard,
                            cx.listener(|panel, _, _, cx| {
                                panel.options.no_clipboard ^= true;
                                cx.notify();
                            }),
                        ))
                        .child(switch(
                            theme,
                            "No pairing code",
                            "Lets everyone on the network in.",
                            options.no_pairing,
                            cx.listener(|panel, _, _, cx| {
                                panel.options.no_pairing ^= true;
                                cx.notify();
                            }),
                        ))
                        .child(self.port(theme, cx)),
                )
            })
            .when(options.no_pairing, |d| {
                d.child(callout(theme, "no-pairing", NO_PAIRING))
            })
    }

    fn choice(
        &self,
        theme: Theme,
        label: &'static str,
        detail: &'static str,
        extend: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selected = self.options.extend == extend;
        focusable(theme, label)
            .role(Role::RadioButton)
            .aria_label(label)
            .aria_description(detail)
            .aria_toggled(if selected {
                Toggled::True
            } else {
                Toggled::False
            })
            .flex()
            .items_center()
            .gap(px(12.))
            .p(px(6.))
            .rounded(px(12.))
            .on_click(cx.listener(move |panel, _, _, cx| {
                panel.options.extend = extend;
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .size(px(20.))
                    .rounded_full()
                    .border_2()
                    .border_color(if selected { theme.accent } else { theme.muted })
                    .when(selected, |d| {
                        d.child(div().size(px(10.)).rounded_full().bg(theme.accent))
                    }),
            )
            .child(row_text(theme, label, detail))
    }

    fn port(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let on_action = |by: i32| {
            let panel = cx.entity().downgrade();
            move |_: Option<&_>, _: &mut Window, cx: &mut App| {
                let _ = panel.update(cx, |panel, cx| panel.step_port(by, cx));
            }
        };
        let round = |id: &'static str, sign: &'static str| {
            focusable(theme, id)
                .role(Role::Button)
                .aria_label(id)
                .flex()
                .items_center()
                .justify_center()
                .size(px(32.))
                .rounded_full()
                .bg(theme.bg)
                .child(sign)
        };
        div()
            .id("port")
            .flex()
            .items_center()
            .gap(px(8.))
            .p(px(4.))
            .child(row_text(
                theme,
                "Port",
                "Change it if another program uses it.",
            ))
            .child(
                round("Lower port", "−")
                    .on_click(cx.listener(|panel, _, _, cx| panel.step_port(-1, cx))),
            )
            .child(
                div()
                    .id("port-number")
                    .role(Role::SpinButton)
                    .aria_label("Port")
                    .aria_numeric_value(self.options.port.into())
                    .aria_min_numeric_value(MIN_PORT.into())
                    .aria_max_numeric_value(u16::MAX.into())
                    .on_a11y_action(AccessibleAction::Decrement, on_action(-1))
                    .on_a11y_action(AccessibleAction::Increment, on_action(1))
                    .font_family(MONO)
                    .child(self.options.port.to_string()),
            )
            .child(
                round("Higher port", "+")
                    .on_click(cx.listener(|panel, _, _, cx| panel.step_port(1, cx))),
            )
    }

    fn step_port(&mut self, by: i32, cx: &mut Context<Self>) {
        let port = i32::from(self.options.port) + by;
        self.options.port = u16::try_from(port).unwrap_or(u16::MAX).max(MIN_PORT);
        cx.notify();
    }

    fn waiting_screen(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                card(theme, "waiting")
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(text!("Approve it in your desktop's dialog")),
                    )
                    .child(text!("1. Pick the monitor, if it asks for one."))
                    .child(text!(
                        "2. Allow remote control. On GNOME, switch on Allow Remote Interaction. Without it, the other device can only watch."
                    ))
                    .child(text!("3. Click Share.")),
            )
            .child(button(
                theme,
                "cancel", "Cancel",
                Fill::Ink,
                cx.listener(|panel, _, _, cx| panel.stop(cx)),
            ))
    }

    fn live_screen(&self, address: &Address, theme: Theme, cx: &mut Context<Self>) -> Div {
        let share = &self.share;
        let status: SharedString = match &share.viewer {
            Some(device) => format!("{device} is watching").into(),
            None => "Waiting for a device".into(),
        };
        let url = address.url.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .id("hero")
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(18.))
                    .rounded(px(24.))
                    .bg(theme.hero)
                    .text_color(theme.on_hero)
                    .child(
                        div()
                            .id("status")
                            .role(Role::Status)
                            .aria_label(status.clone())
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.on_hero_gold)
                            .child(status),
                    )
                    .child(
                        div()
                            .font_family(MONO)
                            .text_size(px(19.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(text!(url.clone())),
                    )
                    .child(
                        div()
                            .text_color(theme.on_hero_muted)
                            .child(text!("Open this address on a device in the same network.")),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(4.))
                            .child(button(
                                theme,
                                "stop", "Stop sharing",
                                Fill::Hero,
                                cx.listener(|panel, _, _, cx| panel.stop(cx)),
                            ))
                            .child(button(
                                theme,
                                "copy", if share.copied {
                                    "Copied"
                                } else {
                                    "Copy address"
                                },
                                Fill::Hero,
                                cx.listener(move |panel, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        url.to_string(),
                                    ));
                                    panel.share.copied = true;
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .when(share.no_pairing, |d| {
                d.child(callout(theme, "no-pairing", NO_PAIRING))
            })
            .when(share.view_only, |d| {
                d.child(callout(
                    theme,
                    "view-only",
                    "View only: the desktop gave no mouse and keyboard access. On GNOME and KDE, stop, start again, and allow remote control in the dialog.",
                ))
            })
            .child(
                card(theme, "pairing")
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when_some(share.code.clone(), |d, code| {
                                d.child(
                                    div()
                                        .text_color(theme.muted)
                                        .child(text!("Pairing code")),
                                )
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_size(px(26.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(text!(code)),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(theme.muted)
                                        .child(text!("Works once, then a new one appears.")),
                                )
                            })
                            .when(share.code.is_none(), |d| {
                                d.child(text!("Scan to open the address. No code is needed."))
                            }),
                    )
                    .children(address.qr.as_ref().map(qr_code)),
            )
            .child(
                card(theme, "certificate")
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(text!("The browser will show a warning")),
                    )
                    .child(div().text_color(theme.muted).child(text!(
                        "The certificate comes from this laptop. Before you accept it, check that the browser shows this SHA-256 fingerprint:"
                    )))
                    .child(
                        div()
                            .id("fingerprint")
                            .role(Role::Label)
                            .aria_label(share.fingerprint.clone())
                            .font_family(MONO)
                            .text_size(px(11.5))
                            .children(two_lines(&share.fingerprint)),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.muted)
                    .text_center()
                    .child(text!("Closing this window also stops sharing.")),
            )
    }
}

const NO_PAIRING: &str = "Pairing is off. Anyone on this network can see this screen, and control the laptop if you allow remote interaction.";

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let (screen, content) = match (&self.share.address, &self.host) {
            _ if self.stopping => {
                let text = div().text_color(theme.muted).child(text!("Stopping…"));
                (Screen::Stopping, text)
            }
            (Some(address), Some(_)) => (Screen::Live, self.live_screen(address, theme, cx)),
            (None, Some(_)) => (Screen::Waiting, self.waiting_screen(theme, cx)),
            (_, None) => (Screen::Start, self.start_screen(theme, cx)),
        };
        if self.screen != screen {
            self.screen = screen;
            // The focused button is gone, and without focus no key works.
            window.focus(&self.focus, cx);
        }
        let content = div()
            .id("content")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(16.))
            .pt(px(4.))
            .pb(px(16.))
            .child(content);
        frame(theme, window, content)
            .role(Role::Application)
            .aria_label("Heliograph")
            .track_focus(&self.focus)
            .on_action(|_: &NextControl, window, cx| window.focus_next(cx))
            .on_action(|_: &PreviousControl, window, cx| window.focus_prev(cx))
    }
}

/// The address as a QR code. Never the pairing code: a camera across the room could read it.
fn qr_code(code: &QrCode) -> impl IntoElement {
    const MODULE: f32 = 4.;
    /// The empty border that readers need.
    const QUIET: usize = 4;
    let (width, colors) = (code.width(), code.to_colors());
    let side = px((width + 2 * QUIET) as f32 * MODULE);
    div()
        .id("qr")
        .role(Role::Image)
        .aria_label("QR code with the address")
        .flex_shrink_0()
        .size(side)
        .rounded(px(12.))
        .bg(white())
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    let dark = colors
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| **c == Color::Dark);
                    for (i, _) in dark {
                        let at = |n: usize| px((n + QUIET) as f32 * MODULE);
                        let origin = bounds.origin + point(at(i % width), at(i / width));
                        let module = size(px(MODULE), px(MODULE));
                        window.paint_quad(fill(Bounds::new(origin, module), black()));
                    }
                },
            )
            .size_full(),
        )
}

/// Splits a fingerprint in the middle, at a colon.
fn two_lines(fingerprint: &str) -> Vec<SharedString> {
    match fingerprint.split_at_checked(48) {
        Some((first, second)) => vec![first.to_owned().into(), second.to_owned().into()],
        None => vec![fingerprint.to_owned().into()],
    }
}

/// Turns an error message into a sentence.
fn sentence(message: &str) -> String {
    let mut chars = message.chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string());
    format!("{}{}.", first.unwrap_or_default(), chars.as_str())
}

fn main() {
    gpui_platform::application().run(|cx: &mut App| {
        // One file per weight: GPUI draws a variable font only in its default weight.
        // They hold only Latin letters and the signs used here, or they would be five times larger. The
        // system's fonts draw the rest. Made with `pyftsubset --no-hinting --unicodes=...`.
        let fonts = [
            &include_bytes!("../fonts/Geist-Regular.ttf")[..],
            &include_bytes!("../fonts/Geist-SemiBold.ttf")[..],
            &include_bytes!("../fonts/GeistMono-Regular.ttf")[..],
            &include_bytes!("../fonts/GeistMono-SemiBold.ttf")[..],
        ];
        if let Err(e) = cx
            .text_system()
            .add_fonts(fonts.map(Cow::Borrowed).to_vec())
        {
            eprintln!("cannot load the fonts: {e}");
        }
        cx.bind_keys([
            KeyBinding::new("tab", NextControl, None),
            KeyBinding::new("shift-tab", PreviousControl, None),
            KeyBinding::new("ctrl-q", Quit, None),
            KeyBinding::new("ctrl-w", Quit, None),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        // Ending the app closes the host's input, which stops the sharing.
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(460.), px(720.)),
                    cx,
                ))),
                window_min_size: Some(size(px(400.), px(420.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Heliograph".into()),
                    ..Default::default()
                }),
                window_decorations: Some(WindowDecorations::Client),
                window_background: WindowBackgroundAppearance::Transparent,
                app_id: Some("heliograph".into()),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| Panel::new(window, cx)),
        )
        .detach_and_log_err(cx);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_a_fingerprint_between_bytes() {
        let fingerprint = ["AB"; 32].join(":");
        let lines = two_lines(&fingerprint);
        assert_eq!(lines.concat(), fingerprint);
        assert!(lines[0].ends_with(':') && lines[1].len() == 47);
    }
}
