//! On Windows: the program's icon and its version in the .exe.

fn main() {
    println!("cargo:rerun-if-changed=packaging/windows/zapros.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("packaging/windows/zapros.ico");
        res.set("ProductName", "zapros");
        res.set("FileDescription", "zapros — SQL IDE");
        if let Err(e) = res.compile() {
            println!("cargo:warning=no icon in the .exe: {e}");
        }
    }
}
