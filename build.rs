fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    println!("cargo:rerun-if-changed=assets/liteshot.ico");

    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/liteshot.ico");
    res.set("ProductName", "LiteShot");
    res.set("FileDescription", "LiteShot");
    res.set("OriginalFilename", "LiteShot.exe");
    res.set("LegalCopyright", "Copyright (c) 2026 LiteShot");
    res.compile().expect("failed to compile Windows resources");
}
