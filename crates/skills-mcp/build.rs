//! The web UI is embedded from `ui/build`. Create that directory when it is missing, so the crate
//! still compiles on a fresh checkout before the UI is built. The UI then reports that it is not
//! built, and `just ui-build` fills the directory.

fn main() {
    let dir = std::path::Path::new("../../ui/build");
    if let Err(err) = std::fs::create_dir_all(dir) {
        panic!("cannot create {}: {err}", dir.display());
    }
    println!("cargo:rerun-if-changed=../../ui/build");
}
