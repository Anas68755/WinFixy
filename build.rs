fn main() {
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        // Version information shown in File Properties → Details. Complete,
        // truthful metadata also helps Windows SmartScreen / Defender treat
        // the program as a normal, identifiable application.
        res.set("ProductName", "WinFixy");
        res.set("FileDescription", "WinFixy - 1-Click PC Rescue");
        res.set("CompanyName", "Anas68755");
        res.set("LegalCopyright", "MIT License");
        res.set("FileVersion", "1.0.0");
        res.set("ProductVersion", "1.0.0");
        res.set("OriginalFilename", "winfixy.exe");
        res.set("InternalName", "winfixy");
        res.set_manifest(
            r#"
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="requireAdministrator" uiAccess="false" />
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>
"#,
        );
        res.compile().expect("Failed to compile Windows manifest");
    }
}
