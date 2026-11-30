//! What the system says about the process and the device, for crash reports and the log at the
//! steps of a start: memory (`/proc`), the fastest core's clock, temperatures and the battery
//! (sysfs, where an app may read them). Whatever a system does not say is left out.
//!
//! Adapted from the MIT snapshot (`crates/horizon-client-render/src/system_stats.rs`): the memory
//! note, the field reader, the thermal zone sorting and the fastest core. Left out: the
//! sampler thread, the platform probes and the device tiers (not needed for a report).

use std::fs;
use std::path::{Path, PathBuf};

/// A `Name:   1234 kB` line's number.
fn kib_field(text: &str, name: &str) -> Option<u64> {
    text.lines()
        .find_map(|l| l.strip_prefix(name))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse().ok())
}

/// "process 412 MiB, address space 1830 MiB, device 640 of 1880 MiB free".
fn memory_text(status: &str, meminfo: &str) -> Option<String> {
    let mib = |kib: u64| kib / 1024;
    let mut text = format!("process {} MiB", mib(kib_field(status, "VmRSS:")?));
    if let Some(size) = kib_field(status, "VmSize:") {
        text += &format!(", address space {} MiB", mib(size));
    }
    if let (Some(free), Some(total)) = (
        kib_field(meminfo, "MemAvailable:"),
        kib_field(meminfo, "MemTotal:"),
    ) {
        text += &format!(", device {} of {} MiB free", mib(free), mib(total));
    }
    Some(text)
}

/// What this process holds and what the device has left. None where `/proc` says nothing.
pub fn memory_note() -> Option<String> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    memory_text(&status, &meminfo)
}

/// The thermal zones that read as the CPU, the GPU and the battery, by their type names.
#[derive(Default)]
struct Zones {
    cpu: Vec<PathBuf>,
    gpu: Vec<PathBuf>,
    battery: Vec<PathBuf>,
}

impl Zones {
    fn find(root: &Path) -> Self {
        let mut zones = Zones::default();
        let Ok(entries) = fs::read_dir(root) else {
            return zones;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = fs::read_to_string(path.join("type")) else {
                continue;
            };
            // Only zones this process may read count.
            if fs::read_to_string(path.join("temp")).is_err() {
                continue;
            }
            let kind = kind.trim().to_ascii_lowercase();
            let temp = path.join("temp");
            if kind.starts_with("cpu") {
                zones.cpu.push(temp);
            } else if kind.starts_with("gpu") {
                zones.gpu.push(temp);
            } else if kind == "battery" || kind.starts_with("batt") {
                zones.battery.push(temp);
            }
        }
        zones
    }

    /// The hottest zone in °C (sysfs gives millidegrees; unplugged sensors read -273).
    fn hottest(&self, temps: &[PathBuf]) -> Option<f32> {
        temps
            .iter()
            .filter_map(|t| fs::read_to_string(t).ok()?.trim().parse::<i64>().ok())
            .filter(|&m| m > 0)
            .max()
            .map(|m| m as f32 / 1000.0)
    }
}

/// The cpufreq folder of the core with the highest maximum clock.
fn fastest_core(root: &Path) -> Option<PathBuf> {
    fs::read_dir(root)
        .ok()?
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.strip_prefix("cpu")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(|e| e.path().join("cpufreq"))
        .filter_map(|p| {
            let max = fs::read_to_string(p.join("cpuinfo_max_freq")).ok()?;
            Some((max.trim().parse::<u64>().ok()?, p))
        })
        .max_by_key(|(max, _)| *max)
        .map(|(_, p)| p)
}

/// `field` of a `/proc/cpuinfo` style text (`name : value` lines).
fn cpuinfo_field(text: &str, name: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        (k.trim() == name).then(|| v.trim().to_owned())
    })
}

fn cpu_name(cpuinfo: &str) -> Option<String> {
    ["model name", "Hardware", "Model"]
        .iter()
        .find_map(|k| cpuinfo_field(cpuinfo, k).filter(|v| !v.is_empty()))
        .or_else(|| {
            // ARM cores say who made them and which part, as numbers.
            let part = cpuinfo_field(cpuinfo, "CPU part")?;
            Some(format!("ARM part {part}"))
        })
}

/// The lines of a report's "System" section: `(name, value)`.
pub fn details() -> Vec<(String, String)> {
    let mut out = vec![
        (
            "Aerie client".to_owned(),
            env!("CARGO_PKG_VERSION").to_owned(),
        ),
        (
            "Operating system".to_owned(),
            format!("{} ({})", std::env::consts::OS, std::env::consts::ARCH),
        ),
    ];
    #[cfg(target_os = "android")]
    out.extend(super::android_props());
    #[cfg(target_os = "linux")]
    if let Ok(k) = fs::read_to_string("/proc/sys/kernel/osrelease") {
        out.push(("Kernel".into(), k.trim().to_owned()));
    }
    let threads = std::thread::available_parallelism().map_or(0, |n| n.get());
    let cpu = fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|t| cpu_name(&t))
        .unwrap_or_else(|| std::env::consts::ARCH.into());
    out.push(("CPU".into(), format!("{threads}x {cpu}")));
    if let Some(core) = fastest_core(Path::new("/sys/devices/system/cpu")) {
        let khz = |n: &str| {
            fs::read_to_string(core.join(n))
                .ok()
                .and_then(|t| t.trim().parse::<u32>().ok())
        };
        if let (Some(cur), Some(max)) = (khz("scaling_cur_freq"), khz("cpuinfo_max_freq")) {
            out.push((
                "Fastest core".into(),
                format!("{} of {} MHz", cur / 1000, max / 1000),
            ));
        }
    }
    if let Some(m) = memory_note() {
        out.push(("Memory".into(), m));
    }
    let zones = Zones::find(Path::new("/sys/class/thermal"));
    let temps: Vec<String> = [
        ("cpu", &zones.cpu),
        ("gpu", &zones.gpu),
        ("battery", &zones.battery),
    ]
    .iter()
    .filter_map(|(name, z)| zones.hottest(z).map(|t| format!("{name} {t:.1} C")))
    .collect();
    if !temps.is_empty() {
        out.push(("Temperatures".into(), temps.join(", ")));
    }
    if let Ok(level) = fs::read_to_string("/sys/class/power_supply/battery/capacity") {
        out.push(("Battery".into(), format!("{}%", level.trim())));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_fields_are_read_in_kib() {
        let status = "Name:\taerie\nVmHWM:\t    3840 kB\nVmRSS:\t  828000 kB\n";
        assert_eq!(kib_field(status, "VmRSS:"), Some(828_000));
        assert_eq!(kib_field(status, "Pss:"), None);
    }

    #[test]
    fn the_memory_note_says_the_process_its_address_space_and_the_device() {
        let status = "Name:\taerie\nVmSize:\t 1874000 kB\nVmRSS:\t  421888 kB\n";
        let meminfo =
            "MemTotal:        1925120 kB\nMemFree:  80000 kB\nMemAvailable:     655360 kB\n";
        assert_eq!(
            memory_text(status, meminfo).as_deref(),
            Some("process 412 MiB, address space 1830 MiB, device 640 of 1880 MiB free")
        );
        assert_eq!(
            memory_text("VmRSS:\t 2048 kB\n", "").as_deref(),
            Some("process 2 MiB")
        );
        assert_eq!(memory_text("Name:\taerie\n", meminfo), None);
    }

    #[test]
    fn zones_are_sorted_by_their_type_and_the_hottest_wins() {
        let root = std::env::temp_dir().join(format!("aerie-zones-{}", std::process::id()));
        for (i, (kind, temp)) in [
            ("cpu-1-0", "54700"),
            ("cpuss-0", "56100"),
            ("gpuss-0", "49800"),
            ("battery", "36400"),
            ("pa", "44000"),
            ("cpu-9-9", "-273000"),
        ]
        .iter()
        .enumerate()
        {
            let zone = root.join(format!("thermal_zone{i}"));
            fs::create_dir_all(&zone).unwrap();
            fs::write(zone.join("type"), format!("{kind}\n")).unwrap();
            fs::write(zone.join("temp"), format!("{temp}\n")).unwrap();
        }
        let zones = Zones::find(&root);
        assert_eq!(zones.cpu.len(), 3);
        assert_eq!(zones.hottest(&zones.cpu), Some(56.1));
        assert_eq!(zones.hottest(&zones.gpu), Some(49.8));
        assert_eq!(zones.hottest(&zones.battery), Some(36.4));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_cpu_is_named_from_cpuinfo() {
        assert_eq!(
            cpu_name("processor : 0\nmodel name\t: Some CPU 3000\n").as_deref(),
            Some("Some CPU 3000")
        );
        assert_eq!(
            cpu_name("CPU implementer : 0x41\nCPU part\t: 0xd0b\n").as_deref(),
            Some("ARM part 0xd0b")
        );
    }

    #[test]
    fn details_name_the_client_and_the_system() {
        let d = details();
        assert!(d.iter().any(|(k, _)| k == "Aerie client"));
        assert!(d.iter().any(|(k, _)| k == "CPU"));
    }
}
