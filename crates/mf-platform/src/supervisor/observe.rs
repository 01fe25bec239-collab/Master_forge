//! What one computer offers, read without changing it. An observation is not
//! a test and never opens a route.
use super::Host;
use mf_wire::record::Control;
use std::{collections::BTreeMap, fs, io::ErrorKind, path::Path, process::Command};

#[derive(Debug, Default)]
pub struct Observation {
    /// The system, kernel, processor and free memory, as far as readable.
    pub facts: Vec<(&'static str, String)>,
    /// Controls whose mechanism was seen or seen to be missing. A control
    /// outside this map could not be observed.
    pub controls: BTreeMap<Control, bool>,
    /// What the version of the system allows, without a look at a mechanism.
    pub offered: BTreeMap<Control, bool>,
}

/// Two conditions of one mechanism. One known failure settles the answer, and
/// an unknown condition never counts as met or as missing.
fn both(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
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
                // No unified hierarchy means no such limit. A group that
                // cannot be looked at gives no answer.
                let divisible = dir.as_ref().map_or(Some(false), |dir| {
                    let mut all = Some(true);
                    for name in ["", "cgroup.procs", "cgroup.subtree_control"] {
                        let path = dir.join(name);
                        if fs::metadata(&path).is_err() {
                            all = all.filter(|known| !known);
                        } else if !mf_os::writable(&path) {
                            all = Some(false);
                        }
                    }
                    all
                });
                let offered = dir
                    .as_ref()
                    .and_then(|dir| fs::read_to_string(dir.join("cgroup.controllers")).ok());
                let kill = dir.map_or(Some(false), |dir| {
                    dir.is_dir()
                        .then(|| dir.join("cgroup.kill").try_exists().ok())?
                });
                for (control, name) in [
                    (Control::HardMemory, "memory"),
                    (Control::ProcessCount, "pids"),
                    (Control::CpuTime, "cpu"),
                ] {
                    let listed = offered
                        .as_ref()
                        .map(|text| text.split_whitespace().any(|word| word == name));
                    seen.note(control, both(divisible, listed));
                }
                seen.note(Control::TreeStop, both(divisible, kill));
            }
        }

        // Distributions restrict unprivileged user namespaces in several ways.
        let number = |path: &str| read(path)?.trim().parse::<u64>().ok();
        // A kernel without the setting has no such restriction. A setting that
        // is there and cannot be read leaves the answer open.
        let free = |path: &str, refused: u64| match fs::read_to_string(root.join(path)) {
            Ok(text) => text.trim().parse::<u64>().ok().map(|v| v != refused),
            Err(e) if e.kind() == ErrorKind::NotFound => Some(true),
            Err(_) => None,
        };
        let namespace = |kind: &str| {
            [
                number("proc/sys/user/max_user_namespaces").map(|n| n > 0),
                number(&format!("proc/sys/user/max_{kind}_namespaces")).map(|n| n > 0),
                free("proc/sys/kernel/unprivileged_userns_clone", 0),
                free("proc/sys/kernel/apparmor_restrict_unprivileged_userns", 1),
            ]
            .into_iter()
            .fold(Some(true), both)
        };
        seen.note(Control::NoNetwork, namespace("net"));
        let landlock = read("sys/kernel/security/lsm")
            .map(|modules| modules.trim().split(',').any(|name| name == "landlock"));
        let files = match (landlock, namespace("mnt")) {
            (Some(true), _) | (_, Some(true)) => Some(true),
            (Some(false), Some(false)) => Some(false),
            _ => None,
        };
        seen.note(Control::FileScope, files);
        seen
    }

    fn note(&mut self, control: Control, found: Option<bool>) {
        if let Some(found) = found {
            self.controls.insert(control, found);
        }
    }

    /// Read the answer of `ver`. Nested Job Objects and AppContainer arrived
    /// together in version 6.2. The version says what the system can offer.
    /// No mechanism was looked at, so nothing counts as observed.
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
                seen.offered.insert(control, (major, minor) >= (6, 2));
            }
        }
        seen
    }
}
