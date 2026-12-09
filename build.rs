// Embeds the app icon into the Windows executable.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("assets/icon.ico")
            .set("ProductName", "VI Tools")
            .set("FileDescription", "VI Tools")
            .compile()
            .expect("failed to embed the icon");
    }
}
