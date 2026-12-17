//! Writes `assets/brand/oneiric.ico`, the Windows app icon, from
//! `assets/brand/app-icon.svg` (see `oneiric_automation::brand`).
//!
//! ```text
//! cargo run -p oneiric-automation --bin brand-icon
//! ```

#[cfg(debug_assertions)]
fn main() {
    use oneiric_automation::brand::{OUTPUT, SOURCE, app_icon_ico, repository_root};

    let root = repository_root();
    let result = std::fs::read(root.join(SOURCE))
        .map_err(|err| format!("reading {SOURCE}: {err}"))
        .and_then(|svg| app_icon_ico(&svg))
        .and_then(|ico| {
            std::fs::write(root.join(OUTPUT), ico).map_err(|err| format!("writing {OUTPUT}: {err}"))
        });
    match result {
        Ok(()) => println!("wrote {OUTPUT}"),
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    }
}

#[cfg(not(debug_assertions))]
fn main() {
    eprintln!("brand-icon is a dev tool; run it from a debug build");
    std::process::exit(2);
}
