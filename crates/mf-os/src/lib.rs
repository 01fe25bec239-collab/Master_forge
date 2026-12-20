//! Minimal reviewed operating system handles. Only if a safe binding is missing.
//! This is the only trusted crate that may hold `unsafe` code.

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::{
        env,
        process::Command,
        thread::sleep,
        time::{Duration, Instant},
    };
    #[test]
    fn sleeper() {
        if env::var_os("SLEEPER").is_none() {
            return;
        }
        let mut leaf = env::var_os("PARENT").map(|_| {
            Command::new(env::current_exe().unwrap())
                .args(["--exact", "tests::sleeper"])
                .env_remove("PARENT")
                .spawn()
                .unwrap()
        });
        sleep(Duration::from_secs(10));
        if let Some(c) = leaf.as_mut() {
            let _ = c.wait();
        }
    }
    #[test]
    fn stop_sleepers() {
        for n in [1, 2] {
            let mut vars = vec![("SLEEPER", "yes")];
            if n == 2 {
                vars.push(("PARENT", "yes"));
            }
            let mut tree = Tree::spawn(
                &env::current_exe().unwrap(),
                &env::current_dir().unwrap(),
                &["--exact", "tests::sleeper"],
                &vars,
            )
            .unwrap();
            let until = Instant::now() + Duration::from_secs(4);
            while tree.sample().unwrap().processes < n && Instant::now() < until {
                sleep(Duration::from_millis(5));
            }
            assert_eq!(tree.sample().unwrap().processes, n);
            let ids = tree.identities();
            assert!(tree.stop(Instant::now() + Duration::from_secs(4)));
            for id in ids {
                assert!(!id.present().unwrap());
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod tree;
#[cfg(target_os = "macos")]
pub use tree::{Identity, POLL, Sample, Tree};
