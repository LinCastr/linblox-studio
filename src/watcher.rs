use crate::rbxlx::{rebuild_project_from_disk, GameBlueprint};
use anyhow::{bail, Context, Result};
use std::ffi::CString;
use std::fs;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::io::unix::AsyncFd;

/// Watches `<project_dir>/src/{server,client,shared}` using Linux kernel `inotify`
/// (`IN_CLOSE_WRITE | IN_MOVED_TO | IN_CREATE | IN_DELETE`). Whenever an external editor
/// saves a `.luau` or `.lua` script, rebuilds `<slug>.rbxlx` and increments `revision`.
pub async fn watch_project_luau_dir(
    project_dir: PathBuf,
    revision: Arc<AtomicU64>,
    latest_blueprint: Arc<RwLock<Option<GameBlueprint>>>,
) -> Result<()> {
    let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    if fd < 0 {
        bail!("inotify_init1 failed: {}", std::io::Error::last_os_error());
    }
    let owned_fd = unsafe { OwnedFd::from_raw_fd(fd) };

    let watch_roots = [
        project_dir.clone(),
        project_dir.join("src").join("server"),
        project_dir.join("src").join("client"),
        project_dir.join("src").join("shared"),
    ];
    for root in &watch_roots {
        fs::create_dir_all(root)?;
        add_inotify_watch_recursive(owned_fd.as_raw_fd(), root, root == &project_dir)?;
    }

    let async_fd = unsafe { AsyncFd::register(owned_fd) }
        .context("Failed to register inotify fd with tokio")?;
    tracing::info!(
        "inotify live-sync watching Luau sources in {}",
        project_dir.display()
    );

    let mut buf = [0u8; 8192];
    loop {
        let mut guard = async_fd.readable().await?;
        let mut relevant_change = false;

        loop {
            let n = unsafe {
                libc::read(
                    guard.get_inner().as_raw_fd(),
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                )
            };
            if n <= 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::WouldBlock {
                    guard.clear_ready();
                }
                break;
            }
            if parse_inotify_luau_events(&buf[..n as usize]) {
                relevant_change = true;
            }
        }

        if relevant_change {
            // Debounce rapid multi-file saves from IDEs / AI coding agents.
            tokio::time::sleep(Duration::from_millis(120)).await;
            // Drain any trailing events that arrived during debounce window.
            loop {
                let n = unsafe {
                    libc::read(
                        async_fd.get_ref().as_raw_fd(),
                        buf.as_mut_ptr() as *mut libc::c_void,
                        buf.len(),
                    )
                };
                if n <= 0 {
                    break;
                }
            }

            let dir_clone = project_dir.clone();
            match tokio::task::spawn_blocking(move || rebuild_project_from_disk(&dir_clone)).await?
            {
                Ok((bp, rbxlx_path)) => {
                    *latest_blueprint.write().unwrap() = Some(bp);
                    let rev = revision.fetch_add(1, Ordering::SeqCst) + 1;
                    tracing::info!(
                        "inotify auto-rebuilt {} (revision {rev})",
                        rbxlx_path.display()
                    );
                }
                Err(e) => {
                    tracing::warn!("inotify rebuild error: {e:#}");
                }
            }

            // Re-register any newly created subdirectories under src/ and drain self-triggered
            // events (e.g. from updating `linblox.project.json`) to prevent rebuild loops.
            for sub in ["server", "client", "shared"] {
                let _ = add_inotify_watch_recursive(
                    async_fd.get_ref().as_raw_fd(),
                    &project_dir.join("src").join(sub),
                    false,
                );
            }
            loop {
                let n = unsafe {
                    libc::read(
                        async_fd.get_ref().as_raw_fd(),
                        buf.as_mut_ptr() as *mut libc::c_void,
                        buf.len(),
                    )
                };
                if n <= 0 {
                    break;
                }
            }
        }
    }
}

fn add_inotify_watch_recursive(raw_fd: i32, dir: &Path, root_only: bool) -> Result<()> {
    add_inotify_watch(raw_fd, dir)?;
    if root_only {
        return Ok(());
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let _ = add_inotify_watch_recursive(raw_fd, &path, false);
            }
        }
    }
    Ok(())
}

fn add_inotify_watch(raw_fd: i32, dir: &Path) -> Result<()> {
    let c_path = CString::new(dir.as_os_str().as_encoded_bytes())
        .with_context(|| format!("Invalid path for inotify: {}", dir.display()))?;
    let mask = libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO | libc::IN_CREATE | libc::IN_DELETE;
    let wd = unsafe { libc::inotify_add_watch(raw_fd, c_path.as_ptr(), mask) };
    if wd < 0 {
        bail!(
            "inotify_add_watch({}) failed: {}",
            dir.display(),
            std::io::Error::last_os_error()
        );
    }
    Ok(())
}

fn parse_inotify_luau_events(bytes: &[u8]) -> bool {
    let hdr_size = std::mem::size_of::<libc::inotify_event>();
    let mut offset = 0usize;
    let mut matched = false;

    while offset + hdr_size <= bytes.len() {
        let ev = unsafe { &*(bytes.as_ptr().add(offset) as *const libc::inotify_event) };
        let name_len = ev.len as usize;
        let name_start = offset + hdr_size;
        let name_end = (name_start + name_len).min(bytes.len());

        if name_len > 0 && name_start < name_end {
            let raw_name = &bytes[name_start..name_end];
            let nul_pos = raw_name
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(raw_name.len());
            let fname = String::from_utf8_lossy(&raw_name[..nul_pos]);
            if fname.ends_with(".luau")
                || fname.ends_with(".lua")
                || fname == "linblox.project.json"
            {
                matched = true;
            }
        }
        offset += hdr_size + name_len;
    }

    matched
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rbxlx::{write_project_to_disk, GameBlueprint};

    #[tokio::test]
    async fn detects_luau_script_save_via_kernel_inotify() {
        let tmp_root =
            std::env::temp_dir().join(format!("linblox_inotify_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_root);
        fs::create_dir_all(&tmp_root).unwrap();

        let mut bp = GameBlueprint {
            name: "WatchTest".into(),
            ..Default::default()
        };
        let saved = write_project_to_disk(&tmp_root, &mut bp).unwrap();

        let rev = Arc::new(AtomicU64::new(0));
        let latest = Arc::new(RwLock::new(None));

        let handle = tokio::spawn({
            let dir = saved.project_dir.clone();
            let rev = rev.clone();
            let latest = latest.clone();
            async move { watch_project_luau_dir(dir, rev, latest).await }
        });

        // Give inotify watch registration a brief moment to settle.
        tokio::time::sleep(Duration::from_millis(60)).await;

        fs::write(
            saved.project_dir.join("src/server/HotReload.server.luau"),
            "print('Hot reloaded via inotify!')\n",
        )
        .unwrap();

        // Wait for debounce + rebuild.
        for _ in 0..25 {
            if rev.load(Ordering::SeqCst) >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }

        // Wait briefly to confirm our own rebuild did not trigger an infinite self-rebuild loop.
        tokio::time::sleep(Duration::from_millis(300)).await;
        handle.abort();
        assert_eq!(rev.load(Ordering::SeqCst), 1);
        let snap = latest.read().unwrap().clone().expect("snapshot populated");
        assert!(snap.server_scripts.iter().any(|s| s.name == "HotReload"));

        let _ = fs::remove_dir_all(&tmp_root);
    }
}
