fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=../../assets/icons/app-icon.ico");
    println!("cargo:rerun-if-changed=../../assets/icons/app-icon-titlebar.png");

    #[cfg(windows)]
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_resource::compile_for("app.rc", ["windows-font-manager"], embed_resource::NONE)
            .manifest_required()
            .expect("compile app.rc");
    }
}
