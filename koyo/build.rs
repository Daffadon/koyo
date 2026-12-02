fn main() {
    println!("cargo:rerun-if-changed=assets/koyo.ico");
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    // The default 1 MiB main-thread stack is exhausted while GPUI lays out a
    // table. Reserve 64 MiB; Windows commits pages on demand.
    println!("cargo:rustc-link-arg=/STACK:67108864");

    #[cfg(windows)]
    {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/koyo.ico");
        resource.set("FileDescription", "Koyo");
        resource.set("ProductName", "Koyo");
        resource.compile().expect("embed the Koyo Windows icon");
    }
}
