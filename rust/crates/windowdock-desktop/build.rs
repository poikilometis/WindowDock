use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if env::var("CARGO_CFG_TARGET_OS")? != "windows" {
        return Ok(());
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let output = PathBuf::from(
        env::var_os("OUT_DIR").ok_or_else(|| io::Error::other("Missing Cargo output directory"))?,
    );
    let icon = root.join("app.ico");
    let manifest = root.join("app.manifest");
    let version = root.join("rust/windows-file-version.txt");
    for input in [&icon, &manifest, &version] {
        println!("cargo:rerun-if-changed={}", input.display());
    }

    let major = env!("CARGO_PKG_VERSION_MAJOR");
    let minor = env!("CARGO_PKG_VERSION_MINOR");
    let patch = env!("CARGO_PKG_VERSION_PATCH");
    let product = env!("CARGO_PKG_VERSION");
    let counter = fs::read_to_string(version)?;
    let file_version = counter.trim();
    let fields = file_version
        .split('.')
        .map(str::parse::<u16>)
        .collect::<Result<Vec<_>, _>>()?;
    if fields.len() != 4 {
        return Err(
            io::Error::other("The Windows file version requires four numeric fields").into(),
        );
    }
    let architecture = match env::var("CARGO_CFG_TARGET_ARCH")?.as_str() {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "x86",
        _ => "*",
    };
    let output_manifest = output.join("WindowDock.manifest");
    let raw = fs::read_to_string(manifest)?
        .replace(
            "version=\"0.0.0.0\"",
            &format!("version=\"{major}.{minor}.{patch}.0\""),
        )
        .replace(
            "processorArchitecture=\"amd64\"",
            &format!("processorArchitecture=\"{architecture}\""),
        );
    fs::write(&output_manifest, raw)?;

    let resource = output.join("WindowDock.rc");
    let file_parts = fields
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let icon = resource_path(&icon)?;
    let manifest = resource_path(&output_manifest)?;
    fs::write(
        &resource,
        format!(
            r#"
101 ICON "{icon}"
1 24 "{manifest}"
1 VERSIONINFO
 FILEVERSION {file_parts}
 PRODUCTVERSION {major},{minor},{patch},0
 FILEFLAGSMASK 0x3fL
 FILEFLAGS 0
 FILEOS 0x40004L
 FILETYPE 0x1L
 FILESUBTYPE 0
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "FileDescription", "WindowDock"
            VALUE "FileVersion", "{file_version}"
            VALUE "InternalName", "WindowDock"
            VALUE "OriginalFilename", "WindowDock.exe"
            VALUE "ProductName", "WindowDock"
            VALUE "ProductVersion", "{product}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 0x04b0
    END
END
"#
        ),
    )?;
    embed_resource::compile_for(resource, ["windowdock"], embed_resource::NONE)
        .manifest_required()?;
    Ok(())
}

fn resource_path(path: &Path) -> io::Result<String> {
    let path = std::path::absolute(path)?;
    let path = path
        .to_str()
        .ok_or_else(|| io::Error::other("The resource path is not Unicode"))?;
    Ok(path.replace('\\', "/"))
}
