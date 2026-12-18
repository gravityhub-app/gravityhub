fn main() {
    if std::env::var_os("CARGO_FEATURE_GUI").is_some() {
        tauri_build::build();
    }

    #[cfg(windows)]
    {
        let out_dir = std::env::var("OUT_DIR").unwrap();
        let manifest_path = std::path::Path::new(&out_dir).join("app.manifest");
        let manifest_content = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity
        type="win32"
        name="Microsoft.Windows.Common-Controls"
        version="6.0.0.0"
        processorArchitecture="*"
        publicKeyToken="6595b64144ccf1df"
        language="*"
      />
    </dependentAssembly>
  </dependency>
</assembly>
"#;
        let _ = std::fs::write(&manifest_path, manifest_content);

        let rc_path = std::path::Path::new(&out_dir).join("manifest.rc");
        let rc_content = format!("1 24 \"{}\"", manifest_path.to_str().unwrap().replace('\\', "/"));
        let _ = std::fs::write(&rc_path, rc_content);

        let res_path = std::path::Path::new(&out_dir).join("manifest.o");
        if let Ok(st) = std::process::Command::new("windres")
            .args(["-i", rc_path.to_str().unwrap(), "-o", res_path.to_str().unwrap(), "-O", "coff"])
            .status()
        {
            if st.success() {
                let profile = std::env::var("PROFILE").unwrap_or_default();
                if profile == "debug" {
                    println!("cargo:rustc-link-arg={}", res_path.to_str().unwrap());
                }
            }
        }
    }
}
