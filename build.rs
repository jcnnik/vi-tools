// Embeds the app icon into the Windows executable and compiles the add-on plugin for larp-more-better.
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=plugin/xstore_durables.c");
    let out = std::env::var("OUT_DIR").unwrap();
    let dll = Path::new(&out).join("xstore-durables.dll");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("assets/icon.ico")
            .set("ProductName", "VI Tools")
            .set("FileDescription", "VI Tools")
            .compile()
            .expect("failed to embed the icon");
        // /Brepro: the same source gives the same bytes, by which dlc.rs knows the installed plugin.
        let ok = cc::Build::new()
            .static_crt(true)
            .opt_level(2)
            .debug(false)
            .get_compiler()
            .to_command()
            .args(["/LD", "plugin/xstore_durables.c"])
            .arg(format!("/Fo:{}", Path::new(&out).join("xstore_durables.obj").display()))
            .arg(format!("/Fe:{}", dll.display()))
            .args(["/link", "/Brepro"])
            .status()
            .expect("failed to run the C compiler");
        assert!(ok.success(), "failed to compile plugin/xstore_durables.c");
    } else {
        std::fs::write(dll, []).unwrap();
    }
}
