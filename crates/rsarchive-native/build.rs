fn main() {
    println!("cargo:rerun-if-changed=../../desktop/src-tauri/icons/icon.ico");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        winresource::WindowsResource::new()
            .set_icon("../../desktop/src-tauri/icons/icon.ico")
            .set("ProductName", "RS.Archive")
            .set("FileDescription", "RS.Archive")
            .compile()
            .expect("embed the application icon");
    }
}
