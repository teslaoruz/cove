fn main() {
    slint_build::compile_with_config("ui/app.slint", slint_build::CompilerConfiguration::new().with_style("cupertino".into())).expect("Slint UI failed to compile");
    // the Windows exe carries Cove's icon (Explorer, the taskbar, Start) and its version in Properties
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../assets/cove.ico");
        res.compile().expect("could not embed the Windows icon");
    }
}
