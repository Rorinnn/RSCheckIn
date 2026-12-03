fn main() {
    slint_build::compile("src/Dashboard.slint").expect("无法编译签到窗口");
    println!("cargo::rerun-if-changed=app.manifest");
    println!("cargo::rerun-if-changed=icons/Check.ico");
    winresource::WindowsResource::new()
        .set("FileDescription", env!("CARGO_PKG_DESCRIPTION"))
        .set("ProductName", env!("CARGO_PKG_DESCRIPTION"))
        .set("InternalName", env!("CARGO_PKG_NAME"))
        .set("OriginalFilename", concat!(env!("CARGO_PKG_NAME"), ".exe"))
        .set_icon("icons/Check.ico")
        .set_manifest_file("app.manifest")
        .compile()
        .expect("无法嵌入签到程序的 Windows 资源");
}
