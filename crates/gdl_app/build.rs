fn main() {
    #[cfg(windows)]
    {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/gdlscrape.ico");
        resource.set("ProductName", "GdlScrape");
        resource.set("FileDescription", "GdlScrape desktop download manager");
        resource.set("LegalCopyright", "MIT License");
        let version = env!("CARGO_PKG_VERSION");
        resource.set("FileVersion", version);
        resource.set("ProductVersion", version);
        resource.compile().expect("Windows resources failed");
    }
    slint_build::compile("ui/main.slint").expect("Slint UI compilation failed");
}
