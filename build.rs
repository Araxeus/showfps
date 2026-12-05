fn main() {
    embed_resource::compile("assets/showfps.rc", embed_resource::NONE)
        .manifest_optional()
        .unwrap();

    // Ask for elevation at launch, since real-time ETW sessions need admin rights.
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTUAC:level='requireAdministrator'");
    println!("cargo:rerun-if-changed=assets/icon.ico");
}
