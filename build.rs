fn main() {
    println!("cargo:rerun-if-changed=assets/basalt.rc");
    println!("cargo:rerun-if-changed=assets/basalt.ico");
    println!("cargo:rerun-if-changed=assets/basalt.manifest");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "windows" && std::path::Path::new("assets/basalt.rc").exists() {
        embed_resource::compile("assets/basalt.rc", embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
}
