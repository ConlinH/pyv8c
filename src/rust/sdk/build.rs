fn main() {
    println!("cargo:rerun-if-env-changed=PYV8C_RUNTIME_SDK");
    let sdk = std::env::var("PYV8C_RUNTIME_SDK").expect("Set PYV8C_RUNTIME_SDK to the native SDK");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let import_name = match target_os.as_str() {
        "windows" => "pyv8c_engine.lib",
        "macos" => "libpyv8c_engine.dylib",
        _ => "libpyv8c_engine.so",
    };
    let import = std::path::Path::new(&sdk).join(import_name);
    println!("cargo:rerun-if-changed={}", import.display());
    println!("cargo:rustc-link-search=native={sdk}");
    println!("cargo:rustc-link-lib=dylib=pyv8c_engine");
    if target_os == "macos" {
        println!("cargo:rustc-link-arg-cdylib=-Wl,-install_name,@rpath/libpyv8c_runtime.dylib");
        println!("cargo:rustc-link-arg-cdylib=-Wl,-rpath,@loader_path");
    } else if target_os == "linux" {
        println!("cargo:rustc-link-arg-cdylib=-Wl,-rpath,$ORIGIN");
    }
}
