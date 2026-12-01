// アイコン・マニフェスト・バージョン情報を exe に埋め込む。
// rc.exe へ引数で文字列を渡すと引用符の扱いが崩れるので、版を書き込んだ .rc を OUT_DIR に作ってから渡す。
fn main() {
    let version = env!("CARGO_PKG_VERSION");
    let mut parts: Vec<u32> = version.split('.').map(|p| p.parse().unwrap_or(0)).collect();
    parts.resize(4, 0);
    let comma = parts
        .iter()
        .map(|p| p.to_string())
        .collect::<Vec<_>>()
        .join(",");
    println!("cargo:rerun-if-changed=res/app.rc");
    println!("cargo:rerun-if-changed=res/app.manifest");
    println!("cargo:rerun-if-changed=res/SoundDeck.ico");

    let res = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("res");
    let source = std::fs::read_to_string(res.join("app.rc")).unwrap();
    // .rc の中のパスは「\\」で区切る
    let path = |name: &str| res.join(name).display().to_string().replace('\\', "\\\\");
    let generated = source
        .replace("SOUNDDECK_VERSION_COMMA", &comma)
        .replace("SOUNDDECK_VERSION_STR", &format!("\"{version}\""))
        .replace(
            "\"SoundDeck.ico\"",
            &format!("\"{}\"", path("SoundDeck.ico")),
        )
        .replace("\"app.manifest\"", &format!("\"{}\"", path("app.manifest")));
    let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("app.rc");
    std::fs::write(&out, generated).unwrap();
    embed_resource::compile(&out, embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
