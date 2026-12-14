//! Embeds the application icon into the Windows desktop executable (`screenglow.exe`).
//!
//! The console executable keeps no icon resource and other targets are unaffected.

use std::error::Error;
use std::path::PathBuf;

#[path = "build/windows_icon.rs"]
mod windows_icon;

/// The icon group resource ID; `icon::RESOURCE_ID` in the application must match.
const ICON_GROUP_ID: u16 = 1;

fn main() -> Result<(), Box<dyn Error>> {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let ico = manifest.join("../../assets/icons/screenglow.ico");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build/windows_icon.rs");
    println!("cargo:rerun-if-changed={}", ico.display());
    if std::env::var("CARGO_CFG_TARGET_OS")? != "windows" {
        return Ok(());
    }
    if std::env::var("CARGO_CFG_TARGET_ENV")? != "msvc" {
        println!("cargo:warning=the icon resource is embedded only for MSVC targets");
        return Ok(());
    }
    let bytes = std::fs::read(&ico)?;
    let images = windows_icon::parse_ico(&bytes)?;
    let resource = windows_icon::resource_file(&images, ICON_GROUP_ID)?;
    let output = PathBuf::from(std::env::var("OUT_DIR")?).join("screenglow-icon.res");
    std::fs::write(&output, resource)?;
    // link.exe and lld-link convert a .res input into the executable's resource section.
    println!("cargo:rustc-link-arg-bin=screenglow={}", output.display());
    Ok(())
}
