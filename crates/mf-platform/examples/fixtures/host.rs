use std::{fs, io, path::Path};

/// Made-up kernel files of a Linux computer. The two kinds have the same
/// system and differ in what the user may do.
pub fn linux(root: &Path, open: bool) -> io::Result<()> {
    let group = "sys/fs/cgroup/user.slice/session.scope";
    let namespaces = if open { "15000" } else { "0" };
    for (path, text) in [
        ("proc/sys/kernel/osrelease", "6.8.0-stand-in\n"),
        ("proc/cpuinfo", "processor : 0\nflags : sse2 avx2\n"),
        ("proc/meminfo", "MemFree: 1 kB\nMemAvailable: 2048 kB\n"),
        ("proc/self/cgroup", "0::/user.slice/session.scope\n"),
        ("proc/sys/user/max_user_namespaces", namespaces),
        ("proc/sys/user/max_net_namespaces", namespaces),
        ("proc/sys/user/max_mnt_namespaces", namespaces),
        ("sys/kernel/security/lsm", "capability,yama"),
        (&format!("{group}/cgroup.controllers"), "cpu memory pids\n"),
        (&format!("{group}/cgroup.kill"), ""),
        (&format!("{group}/cgroup.procs"), ""),
        (&format!("{group}/cgroup.subtree_control"), ""),
    ] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, text)?;
        if !open && path.ends_with("cgroup.subtree_control") {
            let mut rights = fs::metadata(&path)?.permissions();
            rights.set_readonly(true);
            fs::set_permissions(&path, rights)?;
        }
    }
    Ok(())
}
