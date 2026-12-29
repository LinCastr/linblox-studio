//! Hyprland floats Studio's window at almost full screen, which hides tiled windows behind it, such
//! as the browser opened to log in. Tiling it once when it opens puts both side by side.

use serde_json::Value;
use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Once;
use std::time::Duration;

/// Hyprland ignores the request while the window is still being placed, so it is repeated.
const TILE_ATTEMPTS: u32 = 8;
const TILE_RETRY_DELAY: Duration = Duration::from_millis(300);

/// Watches window events until Hyprland or the app exits. Does nothing on other desktops.
pub fn tile_studio_in_background() {
    static STARTED: Once = Once::new();
    let Some(socket) = event_socket() else { return };
    STARTED.call_once(|| watch(socket));
}

fn watch(socket: PathBuf) {
    std::thread::spawn(move || {
        let Ok(stream) = UnixStream::connect(&socket) else {
            return;
        };
        let mut handled = HashSet::new();
        tile_new_windows(&mut handled);
        for event in BufReader::new(stream).lines().map_while(Result::ok) {
            if event.starts_with("openwindow>>") || event.starts_with("windowtitle>>") {
                tile_new_windows(&mut handled);
            }
        }
    });
}

fn event_socket() -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    let instance = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    Some(
        PathBuf::from(runtime)
            .join("hypr")
            .join(instance)
            .join(".socket2.sock"),
    )
}

fn tile_new_windows(handled: &mut HashSet<String>) {
    for address in floating_main_windows(&clients()) {
        // Only when the window opens, so the user can float it again later.
        if handled.insert(address.clone()) {
            std::thread::spawn(move || tile_until_it_stays(&address));
        }
    }
}

fn tile_until_it_stays(address: &str) {
    for _ in 0..TILE_ATTEMPTS {
        std::thread::sleep(TILE_RETRY_DELAY);
        if !floating_main_windows(&clients())
            .iter()
            .any(|a| a == address)
        {
            return;
        }
        tile(address);
    }
    tracing::debug!("Hyprland kept the Studio window floating");
}

fn clients() -> Value {
    Command::new("hyprctl")
        .args(["clients", "-j"])
        .output()
        .ok()
        .and_then(|out| serde_json::from_slice(&out.stdout).ok())
        .unwrap_or_default()
}

/// Titles of Roblox's authorization page in every language it is translated to.
const LOGIN_TAB_TITLES: [&str; 10] = [
    "Authorize access - Roblox",
    "Autorizar acesso - Roblox",
    "Autorizar acceso - Roblox",
    "Autoriser l'accès - Roblox",
    "Zugriff autorisieren - Roblox",
    "Autorizza l'accesso - Roblox",
    "アクセスを承認 - Roblox",
    "액세스 권한 부여 - Roblox",
    "授予权限 - Roblox",
    "給予權限 - Roblox",
];

/// Closes the browser tab left open after Studio receives the login. Only the tab in front can be
/// recognised, so nothing happens if the user has already moved to another one.
pub fn close_login_tab() {
    if event_socket().is_none() {
        return;
    }
    if let Some(address) = login_tab_window(&clients()) {
        crate::mcp::send_shortcut_to("CTRL", "W", &address);
    }
}

/// The window whose visible tab is Roblox's authorization page.
fn login_tab_window(clients: &Value) -> Option<String> {
    clients
        .as_array()?
        .iter()
        .find(|c| {
            let title = c["title"].as_str().unwrap_or("");
            LOGIN_TAB_TITLES.iter().any(|t| title.starts_with(t))
        })
        .and_then(|c| c["address"].as_str().map(str::to_string))
}

fn floating_main_windows(clients: &Value) -> Vec<String> {
    let text = |c: &Value, key: &str| c[key].as_str().unwrap_or("").to_string();
    clients
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["floating"].as_bool() == Some(true))
        .filter(|c| {
            text(c, "class")
                .to_ascii_lowercase()
                .contains("robloxstudiobeta")
        })
        // Dialogs have other titles and must keep floating.
        .filter(|c| text(c, "title").ends_with("Roblox Studio"))
        .map(|c| text(c, "address"))
        .collect()
}

fn tile(address: &str) {
    // Hyprland's Lua releases reject the older dispatcher syntax with an error code.
    let older = Command::new("hyprctl")
        .args(["dispatch", "settiled", &format!("address:{address}")])
        .output();
    if older.is_ok_and(|out| out.status.success()) {
        return;
    }
    let _ = Command::new("hyprctl")
        .arg("dispatch")
        .arg(format!(
            "hl.dsp.window.float({{ action = \"disable\", window = \"address:{address}\" }})"
        ))
        .output();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_authorization_page_counts_as_the_login_tab() {
        let window = |address: &str, title: &str| json!({ "address": address, "title": title });
        let other_pages = [
            window("0x1", "Brookhaven - Roblox — Mozilla Firefox"),
            window("0x2", "How to authorize access - Roblox forum - Chromium"),
            window("0x3", "Roblox Studio"),
        ];
        assert_eq!(login_tab_window(&json!(other_pages)), None);

        for title in [
            "Autorizar acesso - Roblox — Mozilla Firefox",
            "Authorize access - Roblox - Chromium",
            "アクセスを承認 - Roblox（ロブロックス） - Brave",
        ] {
            let mut clients = other_pages.to_vec();
            clients.push(window("0x9", title));
            assert_eq!(
                login_tab_window(&json!(clients)),
                Some("0x9".into()),
                "{title}"
            );
        }
    }

    #[test]
    fn only_floating_studio_main_windows_are_tiled() {
        let window = |address: &str, class: &str, title: &str, floating: bool| json!({ "address": address, "class": class, "title": title, "floating": floating });
        let studio = "robloxstudiobeta.exe";
        let clients = json!([
            window("0x1", studio, "Roblox Studio", true),
            window("0x2", studio, "Place1 - Roblox Studio", true),
            window("0x3", studio, "Lighting Technology Migration", true),
            window("0x4", studio, "Place2 - Roblox Studio", false),
            window("0x5", "firefox", "Roblox Studio", true),
        ]);
        assert_eq!(floating_main_windows(&clients), ["0x1", "0x2"]);
    }
}
