//! Explicit regeneration only. Neither CI nor a consumer build runs protoc.
use std::{fs, io, path::Path, process::Command};
pub fn run(root: &Path, write: bool) -> io::Result<()> {
    let tool = std::env::var_os("PROTOC").unwrap_or_else(|| "protoc".into());
    let version = match Command::new(&tool).arg("--version").output() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(io::Error::other("wire not checked: protoc is absent"));
        }
        result => result?,
    };
    if !version.status.success() || version.stdout != b"libprotoc 29.3\n" {
        return Err(io::Error::other("wire not checked: use libprotoc 29.3"));
    }
    let src = root.join("crates/mf-wire");
    let temp = root
        .join("target")
        .join(format!("wire-{}", std::process::id()));
    fs::create_dir_all(&temp)?;
    let result = (|| {
        prost_build::Config::new()
            .protoc_executable(tool)
            .out_dir(&temp)
            .file_descriptor_set_path(temp.join("schema.bin"))
            .skip_source_info()
            .compile_protos(&[src.join("contract.proto")], &[&src])?;
        for name in ["forge.v1.rs", "schema.bin"] {
            let file = src.join("generated").join(name);
            let generated = fs::read(temp.join(name))?;
            if write {
                fs::write(file, generated)?;
            } else if fs::read(file)? != generated {
                return Err(io::Error::other(format!(
                    "{name} differs from the schema, review and regenerate it"
                )));
            }
        }
        Ok(())
    })();
    fs::remove_dir_all(temp)?;
    result
}
