use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuCard {
    pub card_name: String,
    pub pci_slot: String,
    pub vendor_id: String,
    pub device_id: String,
    pub driver: String,
    pub description: String,
    pub is_discrete: bool,
}

impl GpuCard {
    pub fn is_nvidia(&self) -> bool {
        self.vendor_id == "10de" || self.driver.starts_with("nvidia")
    }

    pub fn display_label(&self) -> String {
        let kind = if self.is_discrete {
            "Discrete"
        } else {
            "Integrated"
        };
        format!("{} ({}, {})", self.description, self.driver, kind)
    }
}

/// Discovers GPUs exposed via Linux DRM sysfs (`/sys/class/drm/card*`) and enriches names with `lspci`.
pub fn detect_gpus() -> Vec<GpuCard> {
    let lspci_names = query_lspci_descriptions();
    let mut cards = Vec::new();

    let Ok(entries) = fs::read_dir("/sys/class/drm") else {
        return cards;
    };

    let mut card_dirs: Vec<_> = entries
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.starts_with("card") && !name.contains('-')
        })
        .collect();
    card_dirs.sort_by_key(|e| e.file_name());

    for entry in card_dirs {
        let card_name = entry.file_name().to_string_lossy().to_string();
        let dev_dir = entry.path().join("device");
        if !dev_dir.exists() {
            continue;
        }

        let vendor_raw = fs::read_to_string(dev_dir.join("vendor")).unwrap_or_default();
        let device_raw = fs::read_to_string(dev_dir.join("device")).unwrap_or_default();
        let uevent = fs::read_to_string(dev_dir.join("uevent")).unwrap_or_default();

        let vendor_id = vendor_raw.trim().trim_start_matches("0x").to_lowercase();
        let device_id = device_raw.trim().trim_start_matches("0x").to_lowercase();
        if vendor_id.is_empty() || device_id.is_empty() {
            continue;
        }

        let mut driver = String::from("unknown");
        let mut pci_slot = String::new();
        for line in uevent.lines() {
            if let Some(val) = line.strip_prefix("DRIVER=") {
                driver = val.trim().to_string();
            } else if let Some(val) = line.strip_prefix("PCI_SLOT_NAME=") {
                pci_slot = val.trim().to_string();
            }
        }

        let short_slot = pci_slot.strip_prefix("0000:").unwrap_or(&pci_slot);
        let description = lspci_names
            .get(&pci_slot)
            .or_else(|| lspci_names.get(short_slot))
            .cloned()
            .unwrap_or_else(|| fallback_vendor_name(&vendor_id, &device_id));

        // Heuristic: NVIDIA (10de) is virtually always discrete on laptops/desktops;
        // Intel (8086) on bus 00:02.0 is integrated; non-00 bus PCIe slots are typically discrete.
        let is_discrete = vendor_id == "10de"
            || (!pci_slot.starts_with("0000:00:") && !pci_slot.is_empty() && vendor_id != "8086");

        cards.push(GpuCard {
            card_name,
            pci_slot,
            vendor_id,
            device_id,
            driver,
            description,
            is_discrete,
        });
    }

    cards
}

fn fallback_vendor_name(vendor_id: &str, device_id: &str) -> String {
    let vendor = match vendor_id {
        "10de" => "NVIDIA GPU",
        "1002" => "AMD Radeon GPU",
        "8086" => "Intel Graphics",
        _ => "GPU",
    };
    format!("{vendor} [{vendor_id}:{device_id}]")
}

fn query_lspci_descriptions() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let Ok(out) = Command::new("lspci").arg("-D").output() else {
        return map;
    };
    if !out.status.success() {
        return map;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines() {
        // Format: "0000:01:00.0 VGA compatible controller: NVIDIA Corporation ... [GeForce RTX 3050 ...]"
        if let Some((slot, rest)) = line.split_once(' ') {
            if let Some((_class, desc)) = rest.split_once(": ") {
                let clean = desc.trim().to_string();
                map.insert(slot.trim().to_string(), clean);
            }
        }
    }
    map
}

/// Selects the target GPU based on user preference (`"auto"`, `"integrated"`, `"nvidia"`, or exact `pci_slot`).
pub fn select_gpu<'a>(cards: &'a [GpuCard], gpu_mode: &str) -> Option<&'a GpuCard> {
    if cards.is_empty() {
        return None;
    }
    match gpu_mode {
        "none" => None,
        "auto" => {
            if cards.len() >= 2 {
                cards
                    .iter()
                    .find(|c| c.is_discrete)
                    .or_else(|| cards.first())
            } else {
                None
            }
        }
        "nvidia" | "discrete" => cards.iter().find(|c| c.is_discrete || c.is_nvidia()),
        "integrated" => cards.iter().find(|c| !c.is_discrete),
        slot => cards.iter().find(|c| c.pci_slot == slot),
    }
}

/// Computes environment variables for GPU offload (NVIDIA PRIME / Mesa DRI_PRIME).
pub fn gpu_env_overrides(card: &GpuCard) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert(
        "DRI_PRIME".to_string(),
        format!("{}:{}!", card.vendor_id, card.device_id),
    );

    let egl_dir = Path::new("/usr/share/glvnd/egl_vendor.d");
    if card.is_nvidia() {
        env.insert("__NV_PRIME_RENDER_OFFLOAD".to_string(), "1".to_string());
        env.insert(
            "__GLX_VENDOR_LIBRARY_NAME".to_string(),
            "nvidia".to_string(),
        );
        let nv_egl = egl_dir.join("10_nvidia.json");
        if nv_egl.exists() {
            env.insert(
                "__EGL_VENDOR_LIBRARY_FILENAMES".to_string(),
                nv_egl.to_string_lossy().to_string(),
            );
        }
    } else {
        env.insert("__NV_PRIME_RENDER_OFFLOAD".to_string(), "0".to_string());
        env.insert("__GLX_VENDOR_LIBRARY_NAME".to_string(), "mesa".to_string());
        let mesa_egl = egl_dir.join("50_mesa.json");
        if mesa_egl.exists() {
            env.insert(
                "__EGL_VENDOR_LIBRARY_FILENAMES".to_string(),
                mesa_egl.to_string_lossy().to_string(),
            );
        }
    }

    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_prefers_discrete_gpu_on_hybrid_systems() {
        let cards = vec![
            GpuCard {
                card_name: "card0".into(),
                pci_slot: "0000:00:02.0".into(),
                vendor_id: "8086".into(),
                device_id: "a788".into(),
                driver: "i915".into(),
                description: "Intel UHD Graphics".into(),
                is_discrete: false,
            },
            GpuCard {
                card_name: "card1".into(),
                pci_slot: "0000:01:00.0".into(),
                vendor_id: "10de".into(),
                device_id: "25ec".into(),
                driver: "nvidia".into(),
                description: "NVIDIA GeForce RTX 3050".into(),
                is_discrete: true,
            },
        ];

        let chosen = select_gpu(&cards, "auto").expect("should pick discrete GPU");
        assert_eq!(chosen.vendor_id, "10de");
        let env = gpu_env_overrides(chosen);
        assert_eq!(
            env.get("__NV_PRIME_RENDER_OFFLOAD").map(String::as_str),
            Some("1")
        );
        assert_eq!(env.get("DRI_PRIME").map(String::as_str), Some("10de:25ec!"));
    }
}
