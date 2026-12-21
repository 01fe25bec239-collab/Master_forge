//! What one computer offers, read without changing it. An observation is not
//! a test and never opens a route.
use super::Host;
use mf_wire::record::Control;
use std::{collections::BTreeMap, fs, path::Path, process::Command};

#[derive(Debug, Default)]
pub struct Observation {
    /// The system, kernel, processor and free memory, as far as readable.
    pub facts: Vec<(&'static str, String)>,
    /// Controls whose mechanism was seen or seen to be missing. A control
    /// outside this map could not be observed.
    pub controls: BTreeMap<Control, bool>,
}

impl Observation {
    pub fn current() -> Self {
        let mut seen = match Host::current() {
            Host::Linux => Self::linux(Path::new("/")),
            Host::Windows => {
                let shown = Command::new("cmd").args(["/C", "ver"]).output();
                let text = shown.map_or(String::new(), |o| {
                    String::from_utf8_lossy(&o.stdout).trim().to_owned()
                });
                let mut seen = Self::windows(&text);
                if let Ok(name) = std::env::var("PROCESSOR_IDENTIFIER") {
                    seen.facts.push(("processor", name));
                }
                seen
            }
            _ => Self::default(),
        };
        let system = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
        seen.facts.insert(0, ("system", system));
        seen
    }

    /// Read the kernel's own files below `root`.
    pub fn linux(root: &Path) -> Self {
        let read = |path: &str| fs::read_to_string(root.join(path)).ok();
        let mut seen = Self::default();
        let field = |path: &str, keys: &[&str]| {
            read(path)?.lines().find_map(|line| {
                let (key, value) = line.split_once(':')?;
                keys.contains(&key.trim()).then(|| value.trim().to_owned())
            })
        };
        for (name, value) in [
            ("kernel", read("proc/sys/kernel/osrelease")),
            // The first name is used on x86, the second on Arm.
            (
                "processor features",
                field("proc/cpuinfo", &["flags", "Features"]),
            ),
            ("available memory", field("proc/meminfo", &["MemAvailable"])),
        ] {
            if let Some(value) = value {
                seen.facts.push((name, value.trim().to_owned()));
            }
        }

        // Limits need the unified hierarchy and a group this user may divide.
        if let Some(groups) = read("proc/self/cgroup") {
            let own = groups.lines().find_map(|line| line.strip_prefix("0::/"));
            // Without this path the group lies outside the visible hierarchy.
            if !own.is_some_and(|path| path.split('/').any(|part| part == "..")) {
                let dir = own.map(|path| root.join("sys/fs/cgroup").join(path));
                let dir = dir.filter(|dir| {
                    ["", "cgroup.procs", "cgroup.subtree_control"]
                        .iter()
                        .all(|name| mf_os::writable(&dir.join(name)))
                });
                let offered = dir
                    .as_ref()
                    .and_then(|dir| fs::read_to_string(dir.join("cgroup.controllers")).ok())
                    .unwrap_or_default();
                for (control, name) in [
                    (Control::HardMemory, "memory"),
                    (Control::ProcessCount, "pids"),
                    (Control::CpuTime, "cpu"),
                ] {
                    let found = offered.split_whitespace().any(|word| word == name);
                    seen.controls.insert(control, found);
                }
                let kill = dir.is_some_and(|dir| dir.join("cgroup.kill").exists());
                seen.controls.insert(Control::TreeStop, kill);
            }
        }

        // Distributions restrict unprivileged user namespaces in several ways.
        let number = |path: &str| read(path)?.trim().parse::<u64>().ok();
        let namespace = |kind: &str| {
            let users = number("proc/sys/user/max_user_namespaces")?;
            let own = number(&format!("proc/sys/user/max_{kind}_namespaces"))?;
            let refused = number("proc/sys/kernel/unprivileged_userns_clone") == Some(0)
                || number("proc/sys/kernel/apparmor_restrict_unprivileged_userns") == Some(1);
            Some(users > 0 && own > 0 && !refused)
        };
        if let Some(found) = namespace("net") {
            seen.controls.insert(Control::NoNetwork, found);
        }
        let landlock = read("sys/kernel/security/lsm")
            .map(|modules| modules.trim().split(',').any(|name| name == "landlock"));
        let files = match (landlock, namespace("mnt")) {
            (Some(true), _) | (_, Some(true)) => Some(true),
            (Some(false), Some(false)) => Some(false),
            _ => None,
        };
        if let Some(found) = files {
            seen.controls.insert(Control::FileScope, found);
        }
        seen
    }

    /// Read the answer of `ver`. Nested Job Objects and AppContainer arrived
    /// together in version 6.2.
    pub fn windows(ver: &str) -> Self {
        let mut seen = Self::default();
        let number = ver
            .split(|c: char| !c.is_ascii_digit() && c != '.')
            .find(|word| word.contains('.'));
        let Some(number) = number else {
            return seen;
        };
        seen.facts.push(("kernel", number.to_owned()));
        let mut parts = number.split('.').map(|part| part.parse::<u32>().ok());
        if let (Some(Some(major)), Some(Some(minor))) = (parts.next(), parts.next()) {
            for control in [
                Control::TreeStop,
                Control::HardMemory,
                Control::CpuTime,
                Control::ProcessCount,
                Control::FileScope,
            ] {
                seen.controls.insert(control, (major, minor) >= (6, 2));
            }
        }
        seen
    }
}
