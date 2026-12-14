//! Runs before the app is compiled. On Windows it builds the icon and the
//! file details (company, product, copyright) into portfolio-management.exe,
//! so they show in File Explorer and in right-click > Properties > Details.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "Portfolio Management");
        res.set("FileDescription", "Portfolio Management");
        res.set("CompanyName", "V-tech Software LLC");
        res.set(
            "LegalCopyright",
            "© 2026 V-tech Software LLC. Licensed under the MIT License.",
        );
        res.set("OriginalFilename", "portfolio-management.exe");
        // Don't fail the whole build if the Windows resource tool is missing;
        // the app still works, just with the default icon.
        if let Err(e) = res.compile() {
            println!("cargo:warning=Could not add the icon to the .exe: {e}");
        }
    }
}
