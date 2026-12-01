//! Windows resources for seventy3-lite.exe: the icon Explorer and the
//! taskbar show.

fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("windows") {
        println!("cargo:rerun-if-changed=assets/icon");
        embed_resource::compile_for("assets/icon/seventy3-lite.rc", ["seventy3-lite"], embed_resource::NONE)
            .manifest_optional()
            .expect("Windows resources");
    }
}
