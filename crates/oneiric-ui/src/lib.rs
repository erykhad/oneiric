//! Only a list, so that Git can join what two branches add (.gitattributes).

mod shell;
mod window;

pub use shell::Shell;
pub use window::{init, open_main_window};
