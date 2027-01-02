# oneiric

A desktop app in Rust and [GPUI](https://github.com/zed-industries/gpui).
It has no features yet: this is the base to build them on.

## Start

On Windows you need [Rust](https://rustup.rs), the Visual Studio C++ build tools, and:

```
cargo install --locked cargo-deny
cargo xtask setup
cargo xtask run
```

The first build takes about four minutes, later ones seconds. `cargo xtask` lists all commands.

[AGENTS.md](AGENTS.md) holds the rules for everyone who writes code here, people included.
[docs/decisions](docs/decisions) explains why things are as they are.
