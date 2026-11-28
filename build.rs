#[cfg(windows)]
fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=assets/nusa-idxapp.ico");
    winresource::WindowsResource::new()
        .set_icon("assets/nusa-idxapp.ico")
        .set("FileDescription", "Nusa IDXAPP")
        .set("ProductName", "Nusa IDXAPP")
        .set("OriginalFilename", "nusa-idxapp.exe")
        .compile()
}

#[cfg(not(windows))]
fn main() {}
