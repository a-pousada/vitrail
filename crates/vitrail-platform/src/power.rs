use std::fs;
use std::path::Path;

/// Returns `true` when the host is currently running on battery power (`Discharging`)
/// and no `Mains` AC supply is online. Desktop hosts without batteries return `false`.
pub fn is_on_battery() -> bool {
    is_on_battery_in(Path::new("/sys/class/power_supply"))
}

pub fn is_on_battery_in(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };

    let mut any_discharging = false;
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(supply_type) = fs::read_to_string(p.join("type")) else {
            continue;
        };
        match supply_type.trim() {
            "Mains" => {
                if let Ok(online) = fs::read_to_string(p.join("online"))
                    && online.trim() == "1"
                {
                    return false;
                }
            }
            "Battery" => {
                if let Ok(status) = fs::read_to_string(p.join("status"))
                    && status.trim().eq_ignore_ascii_case("Discharging")
                {
                    any_discharging = true;
                }
            }
            _ => {}
        }
    }
    any_discharging
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("vitrail-power-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn ac_online_overrides_discharging_battery() {
        let root = temp_dir("ac");
        fs::create_dir_all(root.join("AC")).unwrap();
        fs::write(root.join("AC/type"), "Mains\n").unwrap();
        fs::write(root.join("AC/online"), "1\n").unwrap();

        fs::create_dir_all(root.join("BAT0")).unwrap();
        fs::write(root.join("BAT0/type"), "Battery\n").unwrap();
        fs::write(root.join("BAT0/status"), "Discharging\n").unwrap();

        assert!(!is_on_battery_in(&root));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn battery_discharging_without_mains_returns_true() {
        let root = temp_dir("bat");
        fs::create_dir_all(root.join("AC")).unwrap();
        fs::write(root.join("AC/type"), "Mains\n").unwrap();
        fs::write(root.join("AC/online"), "0\n").unwrap();

        fs::create_dir_all(root.join("BAT0")).unwrap();
        fs::write(root.join("BAT0/type"), "Battery\n").unwrap();
        fs::write(root.join("BAT0/status"), "Discharging\n").unwrap();

        assert!(is_on_battery_in(&root));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn desktop_without_battery_returns_false() {
        let root = temp_dir("desktop");
        assert!(!is_on_battery_in(&root));
        let _ = fs::remove_dir_all(&root);
    }
}
