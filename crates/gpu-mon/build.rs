//! Embeds Windows resources in both programs: an icon (drawn by the same code
//! as the tray icon, so there is no binary asset to keep in step), version
//! information for Explorer and Task Manager, and an application manifest.
//!
//! The manifest declares per-monitor DPI awareness (Microsoft recommends the
//! manifest over an API call), Windows 10 and 11 support, Common Controls 6 for
//! modern-looking message boxes, and that no elevation is wanted.

use std::path::Path;

#[allow(dead_code, reason = "the build script only draws the live tone")]
#[path = "src/art.rs"]
mod art;

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0"
        processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>
"#;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=src/art.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = std::env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    let icon = Path::new(&out).join("gpu-mon.ico");
    std::fs::write(&icon, ico(&[16, 20, 24, 32, 40, 48, 64, 256])).expect("write icon");
    let icon = icon.to_str().expect("OUT_DIR is valid UTF-8");

    for (bin, description) in [
        ("gpu-mon", "gpu-mon GPU monitor"),
        ("gpu-mon-server", "gpu-mon GPU monitor server"),
    ] {
        let mut res = winresource::WindowsResource::new();
        res.set_icon(icon)
            .set_manifest(MANIFEST)
            .set("FileDescription", description)
            .set("InternalName", bin)
            .set("OriginalFilename", &format!("{bin}.exe"));
        if let Err(e) = res.compile_for(bin) {
            // A missing resource compiler must not block a build: the programs
            // work without resources, only without an icon and version details.
            println!("cargo::warning=Windows resources not embedded in {bin}: {e}");
        }
    }
}

/// An ICO file holding the gauge at each size, as 32-bit bitmaps.
fn ico(sizes: &[u32]) -> Vec<u8> {
    let images: Vec<Vec<u8>> = sizes.iter().map(|&s| bitmap(s)).collect();
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (size, image) in sizes.iter().zip(&images) {
        // A size of 256 is written as 0.
        let dim = if *size >= 256 { 0 } else { *size as u8 };
        out.extend_from_slice(&[dim, dim, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes()); // colour planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&(image.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += image.len() as u32;
    }
    for image in images {
        out.extend_from_slice(&image);
    }
    out
}

/// One icon image: a bitmap header, BGRA rows bottom-up, then an all-clear
/// AND mask (the alpha channel does the masking).
fn bitmap(size: u32) -> Vec<u8> {
    let rgba = art::gauge(size, 60, art::Tone::Live);
    let mask_row = size.div_ceil(32) * 4;
    let mut out = Vec::new();
    out.extend_from_slice(&40u32.to_le_bytes());
    // Width, then height covering image and mask; both fit easily in i32.
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&(2 * size).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0; 4]); // no compression
    out.extend_from_slice(&(size * size * 4 + mask_row * size).to_le_bytes());
    out.extend_from_slice(&[0; 16]); // resolution and palette: unused
    for row in (0..size).rev() {
        for col in 0..size {
            let i = ((row * size + col) * 4) as usize;
            out.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    out.resize(out.len() + (mask_row * size) as usize, 0);
    out
}
