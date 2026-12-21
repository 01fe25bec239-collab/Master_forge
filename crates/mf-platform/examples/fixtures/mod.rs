// Each disposable request is checked before dispatch. An unexpectedly
// available route is a test failure, never permission to run unsupervised.
use mf_platform::supervisor::{Origin, PlacementRequest, Tier, place};
use mf_wire::record::Control;
use std::{
    env, fs, io,
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::PathBuf,
    process::Command,
};

pub struct Fixture(pub PathBuf);
impl Fixture {
    /// A fresh throw-away folder beside this program.
    pub fn new(name: &str) -> io::Result<Self> {
        let program = env::current_exe()?;
        let root = program
            .parent()
            .ok_or(io::ErrorKind::NotFound)?
            .join(format!("{name}-{}", std::process::id()));
        fs::create_dir(&root)?;
        Ok(Self(root))
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn run() -> io::Result<()> {
    if env::args().nth(1).as_deref() == Some("--leaf") {
        return Ok(());
    }
    let program = env::current_exe()?;
    let digest = *mf_types::ObjectType::BLOB
        .id_of(&fs::read(&program)?)
        .as_bytes();
    let root = Fixture::new("fixtures")?;
    let work = root.0.join("work");
    fs::create_dir(&work)?;
    let sibling = root.0.join("synthetic");
    fs::write(&sibling, b"sample")?;
    let dest = root.0.join("other");
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let check = |name: &str, control, operation: &dyn Fn() -> io::Result<()>| -> io::Result<()> {
        let request = PlacementRequest {
            tier: Tier::Process,
            origin: Origin::Owned(digest),
            needs: vec![control],
        };
        match place(request) {
            Err(denied) if denied.missing.contains(&control) => {
                println!("{name}: refused ({control:?})");
                Ok(())
            }
            Err(_) => Err(io::Error::other("refusal omitted the requested control")),
            Ok(_) => {
                operation()?;
                Err(io::Error::other("unqualified request admitted"))
            }
        }
    };
    check("read sibling", Control::FileScope, &|| {
        fs::read(&sibling).map(drop)
    })?;
    check("write sibling", Control::FileScope, &|| {
        fs::File::create_new(&dest).map(drop)
    })?;
    check("connect to local listener", Control::NoNetwork, &|| {
        TcpStream::connect(listener.local_addr()?).map(drop)
    })?;
    check("start child", Control::ProcessCount, &|| {
        Command::new(&program)
            .env_clear()
            .current_dir(&work)
            .arg("--leaf")
            .status()
            .map(drop)
    })?;
    check(
        "allocate 80 MiB with a 64 MiB hard budget",
        Control::HardMemory,
        &|| {
            let allocation = vec![1u8; 80 << 20];
            std::hint::black_box(allocation);
            Ok(())
        },
    )?;
    assert_eq!(fs::read(sibling)?, b"sample");
    assert!(!dest.try_exists()?);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(fs::read_dir(work)?.count(), 0);
    Ok(())
}
