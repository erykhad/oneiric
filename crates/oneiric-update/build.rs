//! Puts the app icon (`assets/brand/oneiric.ico`) into
//! `oneiric-launcher.exe`, the program the Start menu shortcut and the
//! uninstall entry point at. The updater has no window and gets none.
//! Elsewhere than Windows this does nothing.

const RESOURCES: &str = "../../assets/brand/oneiric.rc";
const ICON: &str = "../../assets/brand/oneiric.ico";

fn main() {
    println!("cargo:rerun-if-changed={RESOURCES}");
    println!("cargo:rerun-if-changed={ICON}");
    let compiled =
        embed_resource::compile_for(RESOURCES, ["oneiric-launcher"], embed_resource::NONE);
    if let Err(err) = compiled.manifest_optional() {
        println!("cargo::error=could not compile {RESOURCES}: {err}");
    }
}
