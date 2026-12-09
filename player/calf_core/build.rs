fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        // oboe-sys (used by cpal on Android) is C++; statically link libc++ & libc++abi
        // so libcalf_core.so has zero unresolved C++ runtime symbols (e.g. __cxa_pure_virtual)
        // and does not require bundling libc++_shared.so.
        println!("cargo:rustc-link-lib=c++_static");
        println!("cargo:rustc-link-lib=c++abi");
    }
}
