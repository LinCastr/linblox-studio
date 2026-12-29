//! What the monitors can show.

use x11rb::connection::Connection;
use x11rb::protocol::randr::{ConnectionExt as _, ModeInfo};

/// Refresh rate of the fastest monitor in use, in whole pictures per second.
pub fn fastest_refresh_rate() -> Option<u32> {
    let (conn, screen) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots[screen].root;
    let resources = conn
        .randr_get_screen_resources_current(root)
        .ok()?
        .reply()
        .ok()?;
    let in_use = resources.crtcs.iter().filter_map(|crtc| {
        let info = conn
            .randr_get_crtc_info(*crtc, resources.config_timestamp)
            .ok()?
            .reply()
            .ok()?;
        let mode = resources.modes.iter().find(|mode| mode.id == info.mode)?;
        refresh_rate(mode)
    });
    in_use.max()
}

fn refresh_rate(mode: &ModeInfo) -> Option<u32> {
    let pixels = u64::from(mode.htotal) * u64::from(mode.vtotal);
    let rate = (mode.dot_clock as f64 / pixels as f64).round();
    (pixels > 0 && rate > 0.0).then_some(rate as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_rate_comes_from_the_monitor_timings() {
        let mode = |dot_clock, htotal, vtotal| ModeInfo {
            dot_clock,
            htotal,
            vtotal,
            ..Default::default()
        };
        assert_eq!(refresh_rate(&mode(148_500_000, 2200, 1125)), Some(60));
        assert_eq!(refresh_rate(&mode(325_670_000, 2050, 1103)), Some(144));
        assert_eq!(refresh_rate(&mode(148_500_000, 0, 0)), None);
    }
}
