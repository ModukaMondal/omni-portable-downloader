// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
// build.rs - Tauri build script

fn main() {
    // Without the `custom-protocol` feature Tauri embeds devUrl
    // (http://localhost:1420) instead of the compiled frontend, which is the
    // exact cause of "localhost refused to connect / ERR_CONNECTION_REFUSED"
    // in a standalone release exe. `cargo test --release` builds the bin
    // without features on purpose, so this is a loud warning rather than a
    // hard error; the release scripts pass --features custom-protocol.
    let profile = std::env::var("PROFILE").unwrap_or_default();
    let embedded_assets = std::env::var_os("CARGO_FEATURE_CUSTOM_PROTOCOL").is_some();
    if profile == "release" && !embedded_assets {
        println!(
            "cargo:warning=release build without `custom-protocol`: this binary will load \
             http://localhost:1420 instead of the bundled UI. Build the shippable exe with \
             `cargo build --release --features custom-protocol`."
        );
    }
    tauri_build::build()
}
