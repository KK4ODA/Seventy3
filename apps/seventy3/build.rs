//! Windows resources for seventy3.exe: the icon Explorer and the taskbar
//! show. (The C DSP code is built by `crates/s73-dsp`.)

fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("windows") {
        println!("cargo:rerun-if-changed=assets/icon");
        embed_resource::compile_for("assets/icon/seventy3.rc", ["seventy3"], embed_resource::NONE)
            .manifest_optional()
            .expect("Windows resources");
    }
}
