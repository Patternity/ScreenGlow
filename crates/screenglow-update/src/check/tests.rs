use std::collections::HashMap;
use std::sync::Mutex;

use super::*;
use crate::manifest::{DistFile, SCHEMA};
use crate::release::Channel;
use crate::signature::signing;
use crate::{PRODUCT, sha256_hex};

const LINUX: Platform = Platform {
    os: "linux",
    arch: "x86_64",
};

/// An in-memory release provider; downloads can be cut off after a byte count.
#[derive(Default)]
struct Fixture {
    releases: Vec<Release>,
    files: HashMap<String, Vec<u8>>,
    cut_after: Mutex<Option<usize>>,
}

impl Provider for Fixture {
    fn releases(&self, _etag: Option<&str>) -> Result<crate::github::Listing, ProviderError> {
        Ok(crate::github::Listing::Fresh {
            releases: self.releases.clone(),
            etag: None,
        })
    }

    fn download(
        &self,
        asset: &Asset,
        limit: u64,
        sink: &mut dyn Write,
        progress: &mut dyn FnMut(u64) -> bool,
    ) -> Result<u64, ProviderError> {
        let bytes = self.files.get(&asset.url).ok_or(ProviderError::Status(404))?;
        if let Some(cut) = self.cut_after.lock().expect("cut").take() {
            sink.write_all(&bytes[..cut.min(bytes.len())])
                .map_err(|error| ProviderError::Storage(error.to_string()))?;
            return Err(ProviderError::Network("connection reset".into()));
        }
        crate::github::copy_bounded(&mut bytes.as_slice(), limit, sink, progress)
    }
}

fn distribution(os: &str, version: &str) -> Vec<(String, Vec<u8>, bool)> {
    let suffix = if os == "windows" { ".exe" } else { "" };
    vec![
        (
            format!("screenglow{suffix}"),
            format!("gui {version} {os}").into_bytes(),
            true,
        ),
        (
            format!("screenglow-cli{suffix}"),
            format!("cli {version} {os}").into_bytes(),
            true,
        ),
        (
            "README.txt".into(),
            format!("ScreenGlow {version}").into_bytes(),
            false,
        ),
    ]
}

/// Adds a signed release with Linux and Windows archives to `fixture`.
fn publish(
    fixture: &mut Fixture,
    key: &[u8],
    version: &str,
    prerelease: bool,
    edit: impl FnOnce(&mut Manifest),
) {
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let unique = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "screenglow-check-{}-{version}-{unique}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("directory");
    let mut artifacts = Vec::new();
    let mut assets = Vec::new();
    for os in ["linux", "windows"] {
        let files = distribution(os, version);
        let name = format!("{PRODUCT}-{version}-{os}-x86_64.zip");
        let path = root.join(&name);
        crate::archive::create(&path, &files).expect("archive");
        let bytes = fs::read(&path).expect("read archive");
        artifacts.push(Artifact {
            os: os.into(),
            arch: "x86_64".into(),
            target: format!("x86_64-{os}"),
            name: name.clone(),
            size: bytes.len() as u64,
            sha256: sha256_hex(&bytes),
            files: files
                .iter()
                .map(|(path, bytes, executable)| DistFile {
                    path: path.clone(),
                    size: bytes.len() as u64,
                    sha256: sha256_hex(bytes),
                    executable: *executable,
                })
                .collect(),
        });
        assets.push((name, bytes));
    }
    let _ = fs::remove_dir_all(&root);
    let mut manifest = Manifest {
        schema: SCHEMA,
        product: PRODUCT.into(),
        version: version.into(),
        prerelease,
        commit: "0".repeat(40),
        sglp_revision: "ca3d5cb97d9702afa3d075b64f9b6dc3dbe9ec3c".into(),
        toolchain: "rustc 1.97.1".into(),
        config_format: 3,
        notes: format!("What is new in {version}"),
        artifacts,
    };
    edit(&mut manifest);
    let manifest_bytes = manifest.encode();
    let signature = serde_json::to_vec(&signing::sign(key, &manifest_bytes).expect("signed")).expect("json");
    let parsed = Version::parse(version).expect("version");
    assets.push((manifest_name(&parsed), manifest_bytes));
    assets.push((signature_name(&parsed), signature));
    let mut release = Release {
        tag: format!("v{version}"),
        name: format!("ScreenGlow {version}"),
        draft: false,
        prerelease,
        notes: "GitHub notes".into(),
        assets: Vec::new(),
    };
    for (name, bytes) in assets {
        let url = format!("fixture://{version}/{name}");
        release.assets.push(Asset {
            name,
            size: bytes.len() as u64,
            url: url.clone(),
        });
        fixture.files.insert(url, bytes);
    }
    fixture.releases.push(release);
}

fn find(
    fixture: &Fixture,
    trusted: &TrustedKey,
    current: &str,
    channel: Channel,
) -> Result<Option<Candidate>, CheckError> {
    find_update(
        fixture,
        &fixture.releases,
        &Version::parse(current).expect("version"),
        channel,
        LINUX,
        std::slice::from_ref(trusted),
        3,
    )
}

#[expect(clippy::unnecessary_wraps, reason = "matches the free-space probe signature")]
fn plenty(_: &Path) -> io::Result<u64> {
    Ok(u64::MAX)
}

fn directory(name: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("screenglow-check-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&directory);
    directory
}

#[test]
fn a_new_stable_release_is_found_downloaded_and_staged() {
    let (key, trusted) = signing::generate().expect("key");
    let mut fixture = Fixture::default();
    publish(&mut fixture, &key, "0.2.0", false, |_| {});
    let candidate = find(&fixture, &trusted, "0.1.0", Channel::Stable)
        .expect("checked")
        .expect("an update");
    assert_eq!(candidate.version, Version::new(0, 2, 0));
    assert_eq!(candidate.notes(), "What is new in 0.2.0");
    assert_eq!(candidate.key_id, trusted.id);
    let root = directory("staged");
    let mut seen = Vec::new();
    let archive = download(&fixture, &candidate, LINUX, &root, &plenty, &mut |done, total| {
        seen.push((done, total));
        true
    })
    .expect("downloaded");
    assert!(seen.last().is_some_and(|(done, total)| done == total));
    let staging = root.join("staging");
    stage(&archive, &staging, candidate.artifact(LINUX).expect("linux")).expect("staged");
    assert_eq!(
        fs::read(staging.join("screenglow-cli")).expect("cli"),
        b"cli 0.2.0 linux"
    );
    // A second download reuses the verified archive.
    let again = download(&fixture, &candidate, LINUX, &root, &plenty, &mut |_, _| {
        panic!("no transfer")
    });
    assert_eq!(again.expect("reused"), archive);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn nothing_is_offered_when_up_to_date_or_only_prereleases_are_newer() {
    let (key, trusted) = signing::generate().expect("key");
    let mut fixture = Fixture::default();
    publish(&mut fixture, &key, "0.2.0", false, |_| {});
    publish(&mut fixture, &key, "0.3.0-beta.1", true, |_| {});
    assert!(
        find(&fixture, &trusted, "0.2.0", Channel::Stable)
            .expect("checked")
            .is_none()
    );
    let beta = find(&fixture, &trusted, "0.2.0", Channel::Prerelease)
        .expect("checked")
        .expect("prerelease");
    assert_eq!(beta.version.to_string(), "0.3.0-beta.1");
    // A GitHub release not marked as a prerelease whose signed manifest says it is one.
    let mut fixture = Fixture::default();
    publish(&mut fixture, &key, "0.4.0", false, |manifest| {
        manifest.prerelease = true;
    });
    assert!(
        find(&fixture, &trusted, "0.2.0", Channel::Stable)
            .expect("checked")
            .is_none()
    );
}

#[test]
fn replayed_tampered_or_untrusted_manifests_are_rejected() {
    let (key, trusted) = signing::generate().expect("key");
    let (other_key, _) = signing::generate().expect("other key");
    // A newer tag that serves an older (validly signed) manifest: a replay or downgrade.
    let mut fixture = Fixture::default();
    publish(&mut fixture, &key, "0.3.0", false, |manifest| {
        manifest.version = "0.0.5".into();
        for artifact in &mut manifest.artifacts {
            artifact.name = artifact.name.replace("0.3.0", "0.0.5");
        }
    });
    assert!(matches!(
        find(&fixture, &trusted, "0.1.0", Channel::Stable),
        Err(CheckError::VersionMismatch { .. })
    ));
    let mut fixture = Fixture::default();
    publish(&mut fixture, &other_key, "0.2.0", false, |_| {});
    assert!(matches!(
        find(&fixture, &trusted, "0.1.0", Channel::Stable),
        Err(CheckError::Signature(SignatureError::UntrustedKey(_)))
    ));
    let mut fixture = Fixture::default();
    publish(&mut fixture, &key, "0.2.0", false, |_| {});
    let manifest_url = fixture.releases[0]
        .asset("ScreenGlow-0.2.0-manifest.json")
        .expect("manifest")
        .url
        .clone();
    let tampered = String::from_utf8(fixture.files[&manifest_url].clone())
        .expect("text")
        .replace("What is new", "What is NEW");
    fixture.files.insert(manifest_url, tampered.into_bytes());
    assert!(matches!(
        find(&fixture, &trusted, "0.1.0", Channel::Stable),
        Err(CheckError::Signature(SignatureError::Invalid))
    ));
}

#[test]
fn platform_size_and_configuration_mismatches_are_rejected() {
    let (key, trusted) = signing::generate().expect("key");
    let mut fixture = Fixture::default();
    publish(&mut fixture, &key, "0.2.0", false, |manifest| {
        manifest.artifacts.retain(|artifact| artifact.os == "windows");
    });
    assert!(matches!(
        find(&fixture, &trusted, "0.1.0", Channel::Stable),
        Err(CheckError::Manifest(ManifestError::NoArtifact(_)))
    ));
    let mut fixture = Fixture::default();
    publish(&mut fixture, &key, "0.2.0", false, |manifest| {
        manifest.artifacts[0].size += 1;
    });
    assert!(matches!(
        find(&fixture, &trusted, "0.1.0", Channel::Stable),
        Err(CheckError::SizeMismatch(_))
    ));
    let mut fixture = Fixture::default();
    publish(&mut fixture, &key, "0.2.0", false, |manifest| {
        manifest.config_format = 2;
    });
    assert!(matches!(
        find(&fixture, &trusted, "0.1.0", Channel::Stable),
        Err(CheckError::IncompatibleConfig {
            release: 2,
            current: 3
        })
    ));
}

#[test]
fn corrupt_interrupted_or_oversized_downloads_leave_nothing_behind() {
    let (key, trusted) = signing::generate().expect("key");
    let mut fixture = Fixture::default();
    publish(&mut fixture, &key, "0.2.0", false, |_| {});
    let candidate = find(&fixture, &trusted, "0.1.0", Channel::Stable)
        .expect("checked")
        .expect("update");
    let root = directory("downloads");
    let archive_url = candidate
        .release
        .asset("ScreenGlow-0.2.0-linux-x86_64.zip")
        .expect("archive")
        .url
        .clone();

    // Interrupted: no partial file and no archive; a retry succeeds.
    *fixture.cut_after.lock().expect("cut") = Some(100);
    assert!(matches!(
        download(&fixture, &candidate, LINUX, &root, &plenty, &mut |_, _| true),
        Err(CheckError::Provider(ProviderError::Network(_)))
    ));
    assert_eq!(fs::read_dir(&root).expect("list").count(), 0);
    download(&fixture, &candidate, LINUX, &root, &plenty, &mut |_, _| true).expect("retry");
    fs::remove_dir_all(&root).expect("clean");

    // Corrupt bytes of the right size fail the SHA-256 check.
    let mut corrupt = fixture.files[&archive_url].clone();
    let middle = corrupt.len() / 2;
    corrupt[middle] ^= 0xff;
    fixture.files.insert(archive_url.clone(), corrupt);
    assert!(matches!(
        download(&fixture, &candidate, LINUX, &root, &plenty, &mut |_, _| true),
        Err(CheckError::Checksum(_))
    ));
    assert_eq!(fs::read_dir(&root).expect("list").count(), 0);

    // More bytes than signed are cut off.
    let mut longer = fixture.files[&archive_url].clone();
    longer.extend_from_slice(b"extra");
    fixture.files.insert(archive_url, longer);
    assert!(matches!(
        download(&fixture, &candidate, LINUX, &root, &plenty, &mut |_, _| true),
        Err(CheckError::Provider(ProviderError::TooLarge))
    ));

    // Too little space: nothing is transferred.
    assert!(matches!(
        download(
            &fixture,
            &candidate,
            LINUX,
            &root,
            &|_| Ok(1024),
            &mut |_, _| panic!("no transfer")
        ),
        Err(CheckError::DiskSpace(_))
    ));
    // Cancelled by the caller.
    let mut fixture = Fixture::default();
    publish(&mut fixture, &key, "0.2.0", false, |_| {});
    assert!(matches!(
        download(&fixture, &candidate, LINUX, &root, &plenty, &mut |_, _| false),
        Err(CheckError::Provider(ProviderError::Cancelled))
    ));
    let _ = fs::remove_dir_all(&root);
}

/// Serves a packaged release directory the way GitHub does: the release listing and the
/// `releases/download/<tag>/<asset>` files, over plain HTTP on the loopback interface.
fn serve_release(directory: &Path, version: &str) -> String {
    use std::io::{BufRead as _, BufReader};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let mut assets = Vec::new();
    for entry in fs::read_dir(directory).expect("release directory") {
        let entry = entry.expect("entry");
        let name = entry.file_name().to_string_lossy().into_owned();
        let extension = entry
            .path()
            .extension()
            .map(|extension| extension.to_string_lossy().to_ascii_lowercase());
        if matches!(extension.as_deref(), Some("zip" | "json" | "sig")) {
            assets.push(serde_json::json!({
                "name": name,
                "size": entry.metadata().expect("size").len(),
                "browser_download_url": format!("{base}/example/screenglow/releases/download/v{version}/{name}"),
            }));
        }
    }
    let listing = serde_json::json!([{
        "tag_name": format!("v{version}"), "name": format!("ScreenGlow {version}"),
        "draft": false, "prerelease": false, "body": "GitHub notes", "assets": assets,
    }])
    .to_string()
    .into_bytes();
    let directory = directory.to_owned();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut request = String::new();
            let _ = reader.read_line(&mut request);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let target = request.split_whitespace().nth(1).unwrap_or_default().to_owned();
            let body = if target.starts_with("/repos/example/screenglow/releases") {
                Some(listing.clone())
            } else {
                target
                    .rsplit('/')
                    .next()
                    .and_then(|name| fs::read(directory.join(name)).ok())
            };
            let head = match &body {
                Some(bytes) => format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.len()
                ),
                None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
            };
            let _ = stream.write_all(head.as_bytes());
            if let Some(bytes) = body {
                let _ = stream.write_all(&bytes);
            }
        }
    });
    base
}

/// The complete client pipeline against a release built by `tools/package-release.sh`:
///
/// ```text
/// SCREENGLOW_TEST_RELEASE_DIR=… SCREENGLOW_TEST_PUBLIC_KEY=<hex> \
///   cargo test -p screenglow-update -- --ignored packaged_release
/// ```
#[test]
#[ignore = "needs a packaged release directory and its test public key"]
fn packaged_release_installs_through_the_github_provider() {
    let release = PathBuf::from(std::env::var("SCREENGLOW_TEST_RELEASE_DIR").expect("release directory"));
    let key = TrustedKey::from_hex(&std::env::var("SCREENGLOW_TEST_PUBLIC_KEY").expect("public key"))
        .expect("hex key");
    let manifest = Manifest::parse(
        &fs::read(
            fs::read_dir(&release)
                .expect("list")
                .map(|entry| entry.expect("entry").path())
                .find(|path| path.to_string_lossy().ends_with("-manifest.json"))
                .expect("manifest"),
        )
        .expect("read"),
    )
    .expect("manifest");
    let base = serve_release(&release, &manifest.version);
    let repository = crate::trust::Repository::parse("example/screenglow").expect("repository");
    let github = crate::github::GitHub::for_test(&base, &repository);
    let crate::github::Listing::Fresh { releases, .. } = github.releases(None).expect("listing") else {
        panic!("expected a listing");
    };
    let candidate = find_update(
        &github,
        &releases,
        &Version::new(0, 0, 9),
        Channel::Stable,
        LINUX,
        std::slice::from_ref(&key),
        3,
    )
    .expect("checked")
    .expect("the packaged release is offered");
    assert_eq!(candidate.version.to_string(), manifest.version);
    for platform in [
        LINUX,
        Platform {
            os: "windows",
            arch: "x86_64",
        },
    ] {
        let root = directory(&format!("packaged-{}", platform.os));
        let archive =
            download(&github, &candidate, platform, &root, &plenty, &mut |_, _| true).expect("downloaded");
        let staging = root.join("staging");
        stage(
            &archive,
            &staging,
            candidate.artifact(platform).expect("artifact"),
        )
        .expect("staged");
        for file in &candidate.artifact(platform).expect("artifact").files {
            assert!(staging.join(&file.path).is_file(), "{}", file.path);
        }
        let _ = fs::remove_dir_all(&root);
    }
    // The same release is rejected without its key, and offered to no one already on it.
    assert!(
        find_update(
            &github,
            &releases,
            &Version::new(0, 0, 9),
            Channel::Stable,
            LINUX,
            &[],
            3
        )
        .is_err()
    );
    assert!(
        find_update(
            &github,
            &releases,
            &candidate.version,
            Channel::Stable,
            LINUX,
            &[key],
            3
        )
        .expect("checked")
        .is_none()
    );
}
