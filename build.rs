//! Windows only: configure printing and embed the icon and version info in `weave-office.exe`.
//!
//! On every other target this does nothing. A missing resource compiler is a warning, so a
//! cross-compile still links, unless `WEAVE_REQUIRE_WINRES=1` turns it into an error (release
//! builds set it: see `scripts/build-windows-app.py`).

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/app-icon/weave-office.ico");
    println!("cargo:rerun-if-env-changed=WEAVE_REQUIRE_WINRES");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Only the native print path uses PdfCreateRenderer. Do not require
        // Windows.Data.Pdf just to open the editor or run a CLI command.
        // pdfcraft_print::spool checks the system library before submission.
        println!("cargo:rustc-link-arg-bin=weave-office=/DELAYLOAD:windows.data.pdf.dll");
        println!("cargo:rustc-link-arg-bin=weave-office=delayimp.lib");
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/app-icon/weave-office.ico")
        .set("ProductName", "Weave Office")
        .set("FileDescription", "Weave Office")
        .set(
            "LegalCopyright",
            "Copyright (c) Weave Office contributors. MIT License.",
        )
        .set("OriginalFilename", "weave-office.exe")
        .set("InternalName", "weave-office");
    if let Err(e) = res.compile() {
        if std::env::var_os("WEAVE_REQUIRE_WINRES").is_some() {
            eprintln!("embedding Windows resources failed: {e}");
            std::process::exit(1);
        }
        println!("cargo:warning=weave-office.exe built without icon/version resources: {e}");
    }
}
