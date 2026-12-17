//! Puts the app icon (`assets/brand/oneiric.ico`) into `oneiric.exe`:
//! Explorer and shortcuts show it, and GPUI loads it (resource 1) as the
//! icon of the app's windows. Elsewhere than Windows this does nothing.

const RESOURCES: &str = "../../assets/brand/oneiric.rc";
const ICON: &str = "../../assets/brand/oneiric.ico";

fn main() {
    println!("cargo:rerun-if-changed={RESOURCES}");
    println!("cargo:rerun-if-changed={ICON}");
    if let Err(err) = embed_resource::compile(RESOURCES, embed_resource::NONE).manifest_optional() {
        println!("cargo::error=could not compile {RESOURCES}: {err}");
    }
}
