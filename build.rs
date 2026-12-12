//! Build script for the optional UE4SS C++ bridge.
//!
//! Without the `ue4ss` feature this does nothing at all. With it, the C/C++
//! sources under `bridge/` are compiled with the UE4SS SDK include paths and
//! linked together with the UE4SS import library. `bridge/` is owned by
//! another agent, so a missing or incomplete bridge must never fail the Rust
//! build: in that case we emit a warning and leave it out (the final link will
//! report any missing bridge symbols).

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var_os("CARGO_FEATURE_UE4SS").is_none() {
        return;
    }

    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| ".".into()));
    let bridge = root.join("bridge");
    println!("cargo:rerun-if-changed={}", bridge.display());

    if !bridge.is_dir() {
        println!(
            "cargo:warning=ue4ss feature enabled but bridge/ is absent; skipping bridge build"
        );
        return;
    }

    let mut build = cc::Build::new();
    // Keep the mod's self-reported version in lockstep with Cargo.toml, so a
    // release tag, the crate version and the UE4SS.log line always agree.
    let mod_version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    let mod_version_literal = format!("L\"{}\"", mod_version);
    build
        .cpp(true)
        .include(&bridge)
        .define("RUNWAY_MUSIC_VERSION", Some(mod_version_literal.as_str()))
        .define("UE_BUILD_SHIPPING", "1")
        .define("PLATFORM_WINDOWS", "1")
        .define("PLATFORM_MICROSOFT", "1")
        .define("OVERRIDE_PLATFORM_HEADER_NAME", "Windows")
        .define("UBT_COMPILED_PLATFORM", "Win64")
        .define("WINVER", "0x0A00")
        .define("_WIN32_WINNT", "0x0A00")
        .define("NOMINMAX", "1")
        .flag_if_supported("/std:c++23")
        .flag_if_supported("/EHa")
        .flag_if_supported("/utf-8")
        .warnings(false);

    if !add_ue4ss_include_paths(&root, &mut build) {
        println!(
            "cargo:warning=UE4SS SDK headers not found under SDK/RE-UE4SS; skipping bridge build"
        );
        return;
    }

    let mut sources = 0usize;
    collect_sources(&bridge, &mut build, &mut sources);

    if sources == 0 {
        println!("cargo:warning=ue4ss feature enabled but bridge/ has no sources; skipping");
        return;
    }

    // Keep the bridge optional: a broken bridge must not block the rest of the
    // workspace from building.
    if let Err(err) = build.try_compile("runway_music_bridge") {
        println!("cargo:warning=bridge build skipped: {err}");
        return;
    }

    link_ue4ss_import_library(&root);
}

/// Add the include directories used by the UE4SS v3.0.1 SDK layout.
/// Returns `false` when the core headers are not present.
fn add_ue4ss_include_paths(root: &Path, build: &mut cc::Build) -> bool {
    let sdk = root.join("SDK").join("RE-UE4SS");

    let core = [
        sdk.join("UE4SS").join("include"),
        sdk.join("UE4SS").join("generated_include"),
    ];
    if !core.iter().all(|path| path.is_dir()) {
        return false;
    }
    for path in &core {
        build.include(path);
    }

    // Every first-party dependency exposes its headers from `<dep>/include`.
    if let Ok(entries) = std::fs::read_dir(sdk.join("deps").join("first")) {
        for entry in entries.flatten() {
            let include = entry.path().join("include");
            if include.is_dir() {
                build.include(include);
            }
        }
    }

    let unreal = sdk.join("deps").join("first").join("Unreal");
    for sub in ["generated_include", "include/Unreal", "include/Unreal/Core"] {
        let path = unreal.join(sub);
        if path.is_dir() {
            build.include(path);
        }
    }

    // Third-party headers prepared by tools/prepare-ue4ss-headers.ps1.
    let headers = root.join("build").join("ue4ss-headers");
    if let Ok(entries) = std::fs::read_dir(&headers) {
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            build.include(&dir);
            let nested = dir.join("include");
            if nested.is_dir() {
                build.include(nested);
            }
        }
    }

    true
}

/// Recursively add every C/C++ source and every directory as an include path.
fn collect_sources(dir: &Path, build: &mut cc::Build, sources: &mut usize) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            println!("cargo:warning=cannot read {}: {err}", dir.display());
            return;
        }
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            println!("cargo:rerun-if-changed={}", path.display());
            build.include(&path);
            collect_sources(&path, build, sources);
            continue;
        }

        let is_source = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| matches!(ext, "c" | "cc" | "cpp" | "cxx"))
            .unwrap_or(false);
        if is_source {
            println!("cargo:rerun-if-changed={}", path.display());
            build.file(&path);
            *sources += 1;
        }
    }
}

/// Find and link `UE4SS.lib` (an import library for `UE4SS.dll`).
fn link_ue4ss_import_library(root: &Path) {
    let from_env = std::env::var_os("UE4SS_LIB_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.join("UE4SS.lib").is_file());

    let found = from_env.or_else(|| find_file(&root.join("build"), "UE4SS.lib", 6));

    match found {
        Some(lib) => {
            if let Some(dir) = lib.parent() {
                println!("cargo:rustc-link-search=native={}", dir.display());
            }
            println!("cargo:rustc-link-lib=dylib=UE4SS");
            // UE4SS.dll is the host that loads this mod, so it is guaranteed to
            // be present at runtime. Delay-load keeps the Rust test binaries and
            // the dev harness runnable without UE4SS.dll on PATH.
            println!("cargo:rustc-link-arg=/DELAYLOAD:UE4SS.dll");
            println!("cargo:rustc-link-lib=delayimp");
            // GetAsyncKeyState, for the F9 system/in-game audio toggle.
            println!("cargo:rustc-link-lib=user32");
            println!("cargo:rerun-if-changed={}", lib.display());
        }
        None => {
            println!(
                "cargo:warning=UE4SS.lib not found (run tools/build-ue4ss-sdk.ps1); bridge may fail to link"
            );
        }
    }
}

/// Depth-limited search, skipping the large prepared header tree.
fn find_file(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }

    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if path.file_name().and_then(|n| n.to_str()) == Some(name) {
                return Some(path);
            }
        } else if path.is_dir() {
            let dir_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if dir_name.starts_with("ue4ss-headers") {
                continue;
            }
            if let Some(found) = find_file(&path, name, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}
