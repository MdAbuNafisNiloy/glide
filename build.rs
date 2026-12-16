//! Embeds the Glide icon and version info into the Windows .exe.

fn main() {
    println!("cargo:rerun-if-changed=assets/glide.ico");
    #[cfg(windows)]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("assets/glide.ico");
            res.set("ProductName", "Glide");
            res.set("FileDescription", "Glide - voice computer use");
            res.set("LegalCopyright", "MIT license, Glide contributors");
            if let Err(e) = res.compile() {
                println!("cargo:warning=could not embed the icon: {e}");
            }
        }
    }
}
