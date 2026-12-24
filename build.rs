//! Build script: gives the Windows executable its icon (shown in Explorer and on the taskbar).

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/icon.ico");
        // A missing resource compiler should not stop the build; the app just has no icon then.
        if let Err(e) = resource.compile() {
            println!("cargo:warning=could not embed the icon in the executable: {e}");
        }
    }
}
