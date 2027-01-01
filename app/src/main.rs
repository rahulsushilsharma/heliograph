//! The control window: starts and stops the sharing, and shows how to connect. Its layout is in
//! `window.ui`.
#![forbid(unsafe_code)]

mod host;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::{gdk, gio, glib, prelude::*};
use qrcode::{Color, QrCode};

use host::{Event, Host, Options};

const STYLE: &str = include_str!("style.css");
const LIGHT: &str = include_str!("light.css");
const DARK: &str = include_str!("dark.css");

struct Panel {
    ui: gtk::Builder,
    /// Runs from Start until the program is gone.
    host: RefCell<Option<Host>>,
    /// Stop was clicked, but the program is not gone yet.
    stopping: Cell<bool>,
}

impl Panel {
    fn get<T: IsA<glib::Object>>(&self, id: &str) -> T {
        self.ui.object(id).expect("window.ui has it")
    }

    fn set_text(&self, id: &str, text: &str) {
        self.get::<gtk::Label>(id).set_text(text);
    }

    fn show(&self, screen: &str) {
        self.get::<gtk::Stack>("screens")
            .set_visible_child_name(screen);
    }

    fn on_click(self: &Rc<Self>, id: &str, act: impl Fn(&Rc<Self>) + 'static) {
        let panel = self.clone();
        self.get::<gtk::Button>(id)
            .connect_clicked(move |_| act(&panel));
    }

    /// Why the last share ended, or could not start. Empty if it did not fail.
    fn set_error(&self, message: &str) {
        let label: gtk::Label = self.get("error");
        label.set_text(message);
        label.set_visible(!message.is_empty());
    }

    fn start(self: &Rc<Self>) {
        self.set_error("");
        self.set_text("status", "Waiting for a device");
        self.get::<gtk::Button>("copy").set_label("Copy address");
        self.get::<gtk::Label>("view-only").set_visible(false);
        let is_on = |id| self.get::<gtk::Switch>(id).is_active();
        let options = Options {
            extend: self.get::<gtk::CheckButton>("extend").is_active(),
            software: is_on("software"),
            no_pairing: is_on("no-pairing"),
            no_clipboard: !is_on("clipboard"),
            // The range of the control fits.
            port: self.get::<gtk::SpinButton>("port").value_as_int() as u16,
        };
        let events = match Host::start(&options) {
            Ok((host, events)) => {
                self.host.replace(Some(host));
                events
            }
            Err(e) => return self.set_error(&e.to_string()),
        };
        self.show("waiting");
        let panel = self.clone();
        glib::spawn_future_local(async move {
            while let Ok(event) = events.recv().await {
                panel.on_event(event);
            }
        });
    }

    fn stop(&self) {
        // Keeps the buttons away until the port is free again.
        if self.host.take().is_some() {
            self.stopping.set(true);
            self.show("stopping");
        }
    }

    fn on_event(&self, event: Event) {
        match event {
            Event::ViewOnly => self.get::<gtk::Label>("view-only").set_visible(true),
            Event::Address(url) => {
                self.set_text("address", &url);
                self.get::<gtk::Picture>("qr")
                    .set_paintable(qr_code(&url).as_ref());
                if !self.stopping.get() {
                    self.show("live");
                }
            }
            Event::Fingerprint(text) => self.set_text("fingerprint", &two_lines(&text)),
            Event::Code(code) => self.set_text("code", &code),
            // The window knows from its own switch.
            Event::NoPairing => {}
            Event::Viewer(viewer) => self.set_text(
                "status",
                &viewer.map_or("Waiting for a device".into(), |device| {
                    format!("{device} is watching")
                }),
            ),
            Event::Error(message) => self.set_error(&sentence(&message)),
            Event::Ended => {
                let explained = !self.get::<gtk::Label>("error").text().is_empty();
                if !self.stopping.replace(false) && !explained {
                    self.set_error("Sharing stopped unexpectedly.");
                }
                self.host.take();
                self.show("start");
            }
        }
    }
}

/// The address as a QR code. Never the pairing code: a camera across the room could read it.
fn qr_code(url: &str) -> Option<gdk::MemoryTexture> {
    /// Pixels per module. More than the window shows, so that it is sharp on dense screens.
    const MODULE: usize = 8;
    /// The empty border that readers need.
    const QUIET: usize = 4;
    let code = QrCode::new(url).ok()?;
    let side = (code.width() + 2 * QUIET) * MODULE;
    let module = |pixel: usize| {
        (pixel / MODULE)
            .checked_sub(QUIET)
            .filter(|&m| m < code.width())
    };
    let pixels: Vec<u8> = (0..side * side)
        .flat_map(|i| {
            let dark = module(i % side)
                .zip(module(i / side))
                .is_some_and(|at| code[at] == Color::Dark);
            [if dark { 0 } else { 255 }; 3]
        })
        .collect();
    Some(gdk::MemoryTexture::new(
        side as i32,
        side as i32,
        gdk::MemoryFormat::R8g8b8,
        &glib::Bytes::from_owned(pixels),
        side * 3,
    ))
}

/// Splits a fingerprint in the middle, at a colon.
fn two_lines(fingerprint: &str) -> String {
    match fingerprint.split_at_checked(48) {
        Some((first, second)) => format!("{first}\n{second}"),
        None => fingerprint.to_owned(),
    }
}

/// Turns an error message into a sentence.
fn sentence(message: &str) -> String {
    let mut chars = message.chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string());
    format!("{}{}.", first.unwrap_or_default(), chars.as_str())
}

/// Whether the desktop prefers dark windows. GTK alone does not tell.
fn is_dark(desktop: &gio::DBusProxy) -> bool {
    let setting = ("org.freedesktop.appearance", "color-scheme").to_variant();
    let flags = gio::DBusCallFlags::NONE;
    let Ok(answer) = desktop.call_sync("Read", Some(&setting), flags, 1000, gio::Cancellable::NONE)
    else {
        return false;
    };
    let mut value = answer.child_value(0);
    while value.type_() == glib::VariantTy::VARIANT {
        value = value.child_value(0);
    }
    value.get() == Some(1u32)
}

/// Loads the colors, and again when the desktop switches between light and dark.
fn follow_desktop(display: &gdk::Display) {
    let css = gtk::CssProvider::new();
    gtk::style_context_add_provider_for_display(
        display,
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let paint = move |dark: bool| {
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_application_prefer_dark_theme(dark);
        }
        css.load_from_string(&[if dark { DARK } else { LIGHT }, STYLE].concat());
    };
    let desktop = gio::DBusProxy::for_bus_sync(
        gio::BusType::Session,
        gio::DBusProxyFlags::NONE,
        None,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Settings",
        gio::Cancellable::NONE,
    );
    let Ok(desktop) = desktop else {
        return paint(false);
    };
    paint(is_dark(&desktop));
    desktop.connect_local("g-signal", false, move |values| {
        if let Ok(desktop) = values[0].get() {
            paint(is_dark(&desktop));
        }
        None
    });
    // It has to live as long as the window to hear of changes.
    std::mem::forget(desktop);
}

fn open(app: &gtk::Application) {
    let panel = Rc::new(Panel {
        ui: gtk::Builder::from_string(include_str!("window.ui")),
        host: RefCell::default(),
        stopping: Cell::default(),
    });
    let window: gtk::Window = panel.get("window");
    follow_desktop(&WidgetExt::display(&window));
    panel.on_click("start", Panel::start);
    panel.on_click("cancel", |panel| panel.stop());
    panel.on_click("stop", |panel| panel.stop());
    panel.on_click("copy", |panel| {
        let button: gtk::Button = panel.get("copy");
        button
            .clipboard()
            .set_text(&panel.get::<gtk::Label>("address").text());
        button.set_label("Copied");
    });
    // Ending the app closes the host's input, which stops the sharing.
    window.set_application(Some(app));
    window.present();
}

fn main() -> glib::ExitCode {
    // The desktop finds the icon by this name, the one of `heliograph.desktop`.
    glib::set_prgname(Some("heliograph"));
    let app = gtk::Application::default();
    app.set_accels_for_action("window.close", &["<Ctrl>q", "<Ctrl>w"]);
    app.connect_activate(open);
    app.run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_a_fingerprint_between_bytes() {
        let fingerprint = ["AB"; 32].join(":");
        let lines = two_lines(&fingerprint);
        assert_eq!(lines.replace('\n', ""), fingerprint);
        let (first, second) = lines.split_once('\n').unwrap();
        assert!(first.ends_with(':') && second.len() == 47);
    }
}
