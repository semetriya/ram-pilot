fn main() {
    println!("cargo:rerun-if-changed=ram-pilot.rc");
    println!("cargo:rerun-if-changed=ram-pilot.exe.manifest");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-env-changed=RAM_PILOT_NO_MANIFEST");

    // Для отладки без UAC можно собрать без манифеста: RAM_PILOT_NO_MANIFEST=1 cargo build
    if std::env::var_os("RAM_PILOT_NO_MANIFEST").is_some() {
        return;
    }

    // Встраиваем иконку, версию и манифест (requireAdministrator + Common Controls v6).
    embed_resource::compile("ram-pilot.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
