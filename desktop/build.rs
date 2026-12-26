fn main() {
    println!("cargo:rerun-if-changed=src/ui.rs");
    let inc = std::env::var("DEP_QT_INCLUDE_PATH").expect("Qt not found: set QMAKE=/usr/lib/qt6/bin/qmake");
    let mut cfg = cpp_build::Config::new();
    for f in std::env::var("DEP_QT_COMPILE_FLAGS").unwrap_or_default().split(';').filter(|f| !f.is_empty()) {
        cfg.flag(f);
    }
    cfg.include(&inc);
    for m in ["QtCore", "QtGui", "QtQml", "QtQuick"] {
        cfg.include(format!("{inc}/{m}"));
    }
    for f in ["-std=c++17", "-fPIC", "/std:c++17", "/Zc:__cplusplus", "/permissive-"] {
        cfg.flag_if_supported(f);
    }
    cfg.build("src/ui.rs");
    for v in ["Qml", "Quick"] {
        println!("cargo:rustc-link-lib=Qt6{v}");
    }
}
