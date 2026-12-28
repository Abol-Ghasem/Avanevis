use std::env;
use std::path::PathBuf;

fn main() {
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));

    if target_os == "windows" {
        windows_resources(&manifest_dir);
    }

    // Проверяем наличие сжатых моделей до этапа компиляции include_bytes!.
    let models_dir = manifest_dir.join("assets").join("models");
    let required = ["en-fa.tzf.gz", "silero_vad.onnx.gz"];
    for file in required {
        let path = models_dir.join(file);
        println!("cargo:rerun-if-changed={}", path.display());
        if !path.is_file() {
            panic!(
                "Отсутствует файл модели {}. Запустите: powershell -NoProfile -ExecutionPolicy Bypass -File .\\scripts\\fetch-models.ps1",
                path.display()
            );
        }
    }
}

fn windows_resources(manifest_dir: &std::path::Path) {
    // NOTE: cfg!(target_os) in a build script describes the HOST, so gate on
    // CARGO_CFG_TARGET_OS (done by caller) and keep this code compiled for
    // every host so cross-compiling from Linux still embeds resources.
    println!("cargo:rerun-if-changed=assets/dictor.rc");
    println!("cargo:rerun-if-changed=assets/dictor.ico");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    embed_resource::compile("assets/dictor.rc", embed_resource::NONE)
        .manifest_required()
        .expect("compile icon, version and manifest resources");
    let _ = manifest_dir;
    // Manifest is embedded via the .rc file for both GNU and MSVC.
}
