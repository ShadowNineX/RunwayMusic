//! UE4SS mod entry points.
//!
//! UE4SS loads `Mods/<name>/dlls/*.dll` and calls `start_mod` / `uninstall_mod`.
//! The returned pointer is a C++ `CppUserModBase*` owned by the bridge; Rust only
//! passes it back on uninstall.
//!
//! Compiled only with `--features ue4ss`, because the symbols come from the C++
//! bridge that `build.rs` links in.

use core::ffi::c_void;

extern "C" {
    fn rm_bridge_start() -> *mut c_void;
    fn rm_bridge_uninstall(mod_object: *mut c_void);
}

#[no_mangle]
pub extern "C" fn start_mod() -> *mut c_void {
    // SAFETY: the bridge constructs a CppUserModBase on the UE4SS thread that
    // loaded this DLL; the pointer is opaque here and only handed back below.
    unsafe { rm_bridge_start() }
}

/// # Safety
///
/// mod_object must be the pointer returned by [start_mod], passed exactly
/// once. UE4SS owns that contract.
#[no_mangle]
pub unsafe extern "C" fn uninstall_mod(mod_object: *mut c_void) {
    // SAFETY: `mod_object` came from `start_mod`, is only released once by UE4SS,
    // and is never dereferenced on the Rust side.
    unsafe { rm_bridge_uninstall(mod_object) }
}
