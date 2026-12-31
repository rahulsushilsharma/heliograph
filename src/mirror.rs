//! On GNOME, mirrors the only monitor to a virtual display, and that one is shared. Sharing the
//! monitor itself loses the picture for good when it is unplugged.

use std::collections::HashMap;

use ashpd::zbus::{self, Connection, OwnedVariant, Proxy};
use futures_util::StreamExt;

const SERVICE: &str = "org.gnome.Mutter.DisplayConfig";
const PATH: &str = "/org/gnome/Mutter/DisplayConfig";
/// GNOME forgets the layout once the virtual display is gone, and goes back to the saved one.
const TEMPORARY: u32 = 1;
/// The range of the H.264 encoder.
const SIZES: std::ops::RangeInclusive<i32> = 128..=4096;

type Properties = HashMap<String, OwnedVariant>;
/// Connector, vendor, product and serial number.
type Name = (String, String, String, String);
/// ID, width, height, refresh rate, preferred scale, possible scales.
type Mode = (String, i32, i32, f64, f64, Vec<f64>, Properties);
type Monitor = (Name, Vec<Mode>, Properties);
/// Left, top, scale, rotation, whether it is the main one, monitors that show it.
type Area = (i32, i32, f64, u32, bool, Vec<Name>, Properties);
/// Serial number of the layout, monitors, areas.
type Layout = (u32, Vec<Monitor>, Vec<Area>, Properties);
/// Connector and mode ID.
type Choice<'a> = (&'a str, &'a str, HashMap<&'a str, OwnedVariant>);

pub struct Mirror {
    displays: Proxy<'static>,
    /// Connector of the monitor.
    monitor: String,
    /// Width and height of the monitor.
    pub size: (i32, i32),
    scale: f64,
}

impl Mirror {
    /// Returns none if this is not GNOME, or if the monitor has to be shared itself: with several
    /// the user picks one, and a rotated or very large one does not fit the virtual display.
    pub async fn new() -> Option<Self> {
        let bus = Connection::session().await.ok()?;
        let displays = Proxy::new(&bus, SERVICE, PATH, SERVICE).await.ok()?;
        let layout: Layout = displays.call("GetCurrentState", &()).await.ok()?;
        let (size, scale) = only_monitor(&layout)?;
        Some(Self {
            displays,
            monitor: layout.1[0].0.0.clone(),
            size,
            scale,
        })
    }

    /// Mirrors again whenever a monitor comes or goes. The virtual display is one of them, and
    /// comes with the first viewer.
    pub async fn keep(&self) -> zbus::Result<()> {
        let mut changes = self.displays.receive_signal("MonitorsChanged").await?;
        let mut known = Vec::new();
        loop {
            let layout: Layout = self.displays.call("GetCurrentState", &()).await?;
            let connectors: Vec<_> = layout.1.iter().map(|m| m.0.0.clone()).collect();
            // Otherwise the user changed the layout, or this did.
            if connectors != known {
                known = connectors;
                if let Some(monitors) = choose(&layout.1, &self.monitor, self.size) {
                    let area = (0, 0, self.scale, 0u32, true, monitors);
                    let none = HashMap::<&str, OwnedVariant>::new();
                    let request = (layout.0, TEMPORARY, vec![area], none);
                    if let Err(e) = self
                        .displays
                        .call_method("ApplyMonitorsConfig", &request)
                        .await
                    {
                        eprintln!("cannot mirror the monitor yet: {e}");
                        // The layout changed in the meantime, so another signal is on its way.
                        known.clear();
                    }
                }
            }
            if changes.next().await.is_none() {
                return Ok(());
            }
        }
    }
}

fn is_current(mode: &Mode) -> bool {
    mode.6
        .get("is-current")
        .is_some_and(|v| bool::try_from(v).unwrap_or(false))
}

/// Size and scale of the monitor, if there is only one and a virtual display can match it.
fn only_monitor((_, monitors, areas, _): &Layout) -> Option<((i32, i32), f64)> {
    let ([monitor], [area]) = (&monitors[..], &areas[..]) else {
        return None;
    };
    let mode = monitor.1.iter().find(|m| is_current(m))?;
    let fits = |n: i32| SIZES.contains(&n) && n % 2 == 0;
    (area.3 == 0 && fits(mode.1) && fits(mode.2)).then_some(((mode.1, mode.2), area.2))
}

/// The monitors that show the same picture, each with its mode. Returns none if there is nothing
/// to mirror, or if a second monitor came: that one stays extra space. `mirrored` is the
/// connector of the first monitor, which is itself virtual on a computer without a screen.
fn choose<'a>(
    monitors: &'a [Monitor],
    mirrored: &str,
    size: (i32, i32),
) -> Option<Vec<Choice<'a>>> {
    let is_virtual = |name: &str| name.starts_with("Meta-") && name != mirrored;
    let added = monitors.iter().filter(|m| is_virtual(&m.0.0)).count();
    if added != 1 || monitors.len() > 2 {
        return None;
    }
    monitors
        .iter()
        .map(|monitor| {
            let mut modes = monitor.1.iter().filter(|m| (m.1, m.2) == size);
            let first = modes.clone().next()?;
            let mode = modes.find(|m| is_current(m)).unwrap_or(first);
            Some((monitor.0.0.as_str(), mode.0.as_str(), HashMap::new()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first mode is the current one.
    fn monitor(connector: &str, modes: &[(&str, i32, i32)]) -> Monitor {
        let modes = modes.iter().enumerate().map(|(i, &(id, width, height))| {
            let current = HashMap::from([("is-current".to_owned(), OwnedVariant::from(i == 0))]);
            (id.to_owned(), width, height, 60.0, 1.0, vec![1.0], current)
        });
        let name = (connector.into(), "".into(), "".into(), "".into());
        (name, modes.collect(), HashMap::new())
    }

    fn area(rotation: u32) -> Area {
        (0, 0, 1.5, rotation, true, Vec::new(), HashMap::new())
    }

    #[test]
    fn mirrors_only_a_single_monitor_that_fits() {
        let find = |monitors, areas| only_monitor(&(1, monitors, areas, HashMap::new()));
        let hdmi = || monitor("HDMI-1", &[("4k", 3840, 2160), ("hd", 1920, 1080)]);
        assert_eq!(find(vec![hdmi()], vec![area(0)]), Some(((3840, 2160), 1.5)));
        assert_eq!(find(vec![hdmi()], vec![area(1)]), None, "rotated");
        assert_eq!(find(vec![hdmi(), hdmi()], vec![area(0), area(0)]), None);
        assert_eq!(find(vec![], vec![]), None);
        let wide = monitor("DP-1", &[("5k", 5120, 1440)]);
        assert_eq!(find(vec![wide], vec![area(0)]), None);
    }

    #[test]
    fn mirrors_the_virtual_display_and_keeps_it_after_an_unplug() {
        let hd = (1920, 1080);
        let added = monitor("Meta-0", &[("v", 1920, 1080)]);
        let hdmi = monitor("HDMI-1", &[("4k", 3840, 2160), ("hd", 1920, 1080)]);
        let chosen = |monitors: &[Monitor]| {
            choose(monitors, "HDMI-1", hd).map(|all| {
                let names = all.iter().map(|(name, mode, _)| format!("{name} {mode}"));
                names.collect::<Vec<_>>()
            })
        };
        let both = [hdmi.clone(), added.clone()];
        assert_eq!(
            chosen(&both),
            Some(vec!["HDMI-1 hd".into(), "Meta-0 v".into()])
        );
        assert_eq!(chosen(&both[1..]), Some(vec!["Meta-0 v".into()]));
        assert_eq!(chosen(&both[..1]), None, "no viewer yet");
        assert_eq!(chosen(&[hdmi.clone(), hdmi, added.clone()]), None);
        let small = monitor("DP-1", &[("s", 1280, 720)]);
        assert_eq!(chosen(&[small, added]), None, "no mode of that size");
        let virtual_only = [both[1].clone()];
        assert!(choose(&virtual_only, "Meta-0", hd).is_none(), "not added");
    }
}
