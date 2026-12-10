//! The latest release, as GitHub's API tells of it, and the file of it for this system.

use serde::Deserialize;

/// A published release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    /// Its page on GitHub, for systems it has no file for.
    pub page: String,
    /// Its file for this installation, if it has one.
    pub asset: Option<Asset>,
}

/// A file of a release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    /// Its length in bytes, which the download must have.
    pub size: u64,
}

#[derive(Deserialize)]
struct Json {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    assets: Vec<AssetJson>,
}

#[derive(Deserialize)]
struct AssetJson {
    name: String,
    browser_download_url: String,
    size: u64,
}

/// The release GitHub's `releases/latest` answered `json` with, with its file whose name ends
/// with `suffix`, when there is one.
pub fn parse(json: &str, suffix: Option<&str>) -> Result<Release, String> {
    let json: Json =
        serde_json::from_str(json).map_err(|err| format!("unexpected reply: {err}"))?;
    let asset = suffix.and_then(|suffix| {
        let asset = json.assets.into_iter().find(|asset| asset.name.ends_with(suffix))?;
        Some(Asset { name: asset.name, url: asset.browser_download_url, size: asset.size })
    });
    Ok(Release { tag: json.tag_name, page: json.html_url, asset })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GitHub's reply for a release, cut down to the keys read and a few others.
    const REPLY: &str = r#"{
        "url": "https://api.github.com/repos/owner/alacritty-tabbed/releases/1",
        "html_url": "https://github.com/owner/alacritty-tabbed/releases/tag/v0.18.0-dev.tabbed.9",
        "tag_name": "v0.18.0-dev.tabbed.9",
        "name": "Alacritty Tabbed v0.18.0-dev.tabbed.9",
        "draft": false,
        "prerelease": false,
        "assets": [
            {
                "name": "Alacritty-Tabbed-v0.18.0-dev.tabbed.9-linux-x86_64.tar.gz",
                "size": 4000000,
                "browser_download_url": "https://github.com/owner/alacritty-tabbed/releases/download/v0.18.0-dev.tabbed.9/Alacritty-Tabbed-v0.18.0-dev.tabbed.9-linux-x86_64.tar.gz"
            },
            {
                "name": "Alacritty-Tabbed-v0.18.0-dev.tabbed.9-macos-aarch64.dmg",
                "size": 5000000,
                "browser_download_url": "https://example.com/mac.dmg",
                "digest": "sha256:00"
            },
            {
                "name": "Alacritty-Tabbed-v0.18.0-dev.tabbed.9-windows-x86_64-installer.msi",
                "size": 6000000,
                "browser_download_url": "https://example.com/installer.msi"
            },
            {
                "name": "Alacritty-Tabbed-v0.18.0-dev.tabbed.9-windows-x86_64-portable.exe",
                "size": 7000000,
                "browser_download_url": "https://example.com/portable.exe"
            }
        ]
    }"#;

    #[test]
    fn the_file_for_this_installation_is_picked_by_its_ending() {
        let release = parse(REPLY, Some("-windows-x86_64-portable.exe")).unwrap();
        assert_eq!(release.tag, "v0.18.0-dev.tabbed.9");
        assert!(release.page.ends_with("/releases/tag/v0.18.0-dev.tabbed.9"));
        let asset = release.asset.unwrap();
        assert_eq!(asset.url, "https://example.com/portable.exe");
        assert_eq!(asset.size, 7000000);

        let msi = parse(REPLY, Some("-windows-x86_64-installer.msi")).unwrap().asset.unwrap();
        assert_eq!(msi.name, "Alacritty-Tabbed-v0.18.0-dev.tabbed.9-windows-x86_64-installer.msi");
        let dmg = parse(REPLY, Some("-macos-aarch64.dmg")).unwrap().asset.unwrap();
        assert_eq!(dmg.size, 5000000);
    }

    #[test]
    fn a_release_without_a_file_for_this_system_still_has_its_page() {
        let release = parse(REPLY, Some("-linux-aarch64.tar.gz")).unwrap();
        assert_eq!(release.asset, None);
        assert!(release.page.starts_with("https://github.com/"));
        assert_eq!(parse(REPLY, None).unwrap().asset, None);
    }

    #[test]
    fn a_reply_that_is_not_a_release_is_an_error() {
        assert!(parse(r#"{"message": "Not Found"}"#, None).is_err());
        assert!(parse("<html>", None).is_err());
    }
}
