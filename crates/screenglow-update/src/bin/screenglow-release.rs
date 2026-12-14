//! `screenglow-release`: packages, describes, signs and verifies ScreenGlow releases.
//!
//! ```text
//! screenglow-release keygen --private-key FILE
//! screenglow-release public-key --private-key FILE
//! screenglow-release package --version V --os OS --arch ARCH --target TRIPLE --input DIR --output DIR FILE...
//! screenglow-release manifest --version V --commit SHA --sglp-revision SHA --toolchain TEXT
//!                             --config-format N --notes FILE [--prerelease] --output FILE ARTIFACT_JSON...
//! screenglow-release sign --private-key FILE --manifest FILE
//! screenglow-release inspect --manifest FILE --artifacts DIR
//! screenglow-release verify --public-key HEX --manifest FILE [--artifacts DIR]
//! ```
//!
//! The private key is a hex-encoded PKCS#8 Ed25519 document read from a file that only the
//! release job can read; it is never printed, logged or stored in the repository.

use std::collections::HashMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use screenglow_update::manifest::{ARCHIVE_ROOT, Artifact, DistFile, Manifest, SCHEMA};
use screenglow_update::signature::{self, TrustedKey, signing};
use screenglow_update::{PRODUCT, from_hex, sha256_hex, to_hex};

type Result<T> = std::result::Result<T, String>;

/// Parsed `--name value` options, `--flag` switches and positional arguments.
struct Arguments {
    options: HashMap<String, String>,
    flags: Vec<String>,
    positional: Vec<String>,
}

impl Arguments {
    fn parse(arguments: impl Iterator<Item = String>, switches: &[&str]) -> Result<Self> {
        let mut parsed = Self {
            options: HashMap::new(),
            flags: Vec::new(),
            positional: Vec::new(),
        };
        let mut arguments = arguments.peekable();
        while let Some(argument) = arguments.next() {
            if let Some(name) = argument.strip_prefix("--") {
                if switches.contains(&name) {
                    parsed.flags.push(name.to_owned());
                } else {
                    let value = arguments
                        .next()
                        .ok_or_else(|| format!("--{name} needs a value"))?;
                    parsed.options.insert(name.to_owned(), value);
                }
            } else {
                parsed.positional.push(argument);
            }
        }
        Ok(parsed)
    }

    fn required(&self, name: &str) -> Result<&str> {
        self.options
            .get(name)
            .map(String::as_str)
            .ok_or_else(|| format!("missing --{name}"))
    }
}

fn read_private_key(path: &str) -> Result<Vec<u8>> {
    let text = fs::read_to_string(path).map_err(|error| format!("cannot read the private key: {error}"))?;
    from_hex(&text).ok_or_else(|| "the private key file is not hex".to_owned())
}

fn keygen(arguments: &Arguments) -> Result<()> {
    let path = arguments.required("private-key")?;
    let (private_key, public) = signing::generate()?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|error| format!("cannot create {path} (it must not exist): {error}"))?;
    file.write_all(to_hex(&private_key).as_bytes())
        .and_then(|()| file.write_all(b"\n"))
        .map_err(|error| error.to_string())?;
    print_public(&public);
    Ok(())
}

fn print_public(public: &TrustedKey) {
    println!("public key: {}", to_hex(&public.public_key));
    println!("key id:     {}", public.id);
}

fn package(arguments: &Arguments) -> Result<()> {
    let version = arguments.required("version")?;
    let os = arguments.required("os")?;
    let arch = arguments.required("arch")?;
    let input = Path::new(arguments.required("input")?);
    let output = Path::new(arguments.required("output")?);
    if arguments.positional.is_empty() {
        return Err("name the distribution files to package".into());
    }
    let mut files = Vec::new();
    for name in &arguments.positional {
        let bytes = fs::read(input.join(name)).map_err(|error| format!("{name}: {error}"))?;
        let executable = name.starts_with("screenglow");
        files.push((name.clone(), bytes, executable));
    }
    fs::create_dir_all(output).map_err(|error| error.to_string())?;
    let name = format!("{PRODUCT}-{version}-{os}-{arch}.zip");
    let archive = output.join(&name);
    screenglow_update::archive::create(&archive, &files).map_err(|error| error.to_string())?;
    let bytes = fs::read(&archive).map_err(|error| error.to_string())?;
    let artifact = Artifact {
        os: os.into(),
        arch: arch.into(),
        target: arguments.required("target")?.into(),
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
    };
    let description = output.join(format!("{name}.artifact.json"));
    let mut text = serde_json::to_vec_pretty(&artifact).map_err(|error| error.to_string())?;
    text.push(b'\n');
    fs::write(&description, text).map_err(|error| error.to_string())?;
    println!("{}  {}", artifact.sha256, archive.display());
    println!(
        "entries are {ARCHIVE_ROOT}/<file>; description: {}",
        description.display()
    );
    Ok(())
}

fn manifest(arguments: &Arguments) -> Result<()> {
    let notes =
        fs::read_to_string(arguments.required("notes")?).map_err(|error| format!("notes: {error}"))?;
    let mut artifacts = Vec::new();
    for path in &arguments.positional {
        let text = fs::read(path).map_err(|error| format!("{path}: {error}"))?;
        artifacts
            .push(serde_json::from_slice::<Artifact>(&text).map_err(|error| format!("{path}: {error}"))?);
    }
    artifacts.sort_by(|first, second| (&first.os, &first.arch).cmp(&(&second.os, &second.arch)));
    let manifest = Manifest {
        schema: SCHEMA,
        product: PRODUCT.into(),
        version: arguments.required("version")?.into(),
        prerelease: arguments.flags.iter().any(|flag| flag == "prerelease"),
        commit: arguments.required("commit")?.into(),
        sglp_revision: arguments.required("sglp-revision")?.into(),
        toolchain: arguments.required("toolchain")?.into(),
        config_format: arguments
            .required("config-format")?
            .parse()
            .map_err(|_| "--config-format must be a number".to_owned())?,
        notes: notes.trim().to_owned(),
        artifacts,
    };
    let bytes = manifest.encode();
    // The same validation the application applies after verifying the signature.
    Manifest::parse(&bytes).map_err(|error| error.to_string())?;
    let output = arguments.required("output")?;
    fs::write(output, bytes).map_err(|error| error.to_string())?;
    println!("wrote {output}");
    Ok(())
}

fn sign(arguments: &Arguments) -> Result<()> {
    let private_key = read_private_key(arguments.required("private-key")?)?;
    let path = PathBuf::from(arguments.required("manifest")?);
    let bytes = fs::read(&path).map_err(|error| error.to_string())?;
    Manifest::parse(&bytes).map_err(|error| error.to_string())?;
    let signature = signing::sign(&private_key, &bytes)?;
    let mut text = serde_json::to_vec_pretty(&signature).map_err(|error| error.to_string())?;
    text.push(b'\n');
    let mut output = path.into_os_string();
    output.push(".sig");
    fs::write(&output, text).map_err(|error| error.to_string())?;
    println!(
        "signed with key {}: {}",
        signature.key_id,
        PathBuf::from(output).display()
    );
    Ok(())
}

fn verify(arguments: &Arguments) -> Result<()> {
    let key = TrustedKey::from_hex(arguments.required("public-key")?)
        .ok_or_else(|| "--public-key must be 64 hex digits".to_owned())?;
    let path = PathBuf::from(arguments.required("manifest")?);
    let bytes = fs::read(&path).map_err(|error| error.to_string())?;
    let mut signature_path = path.as_os_str().to_owned();
    signature_path.push(".sig");
    let signature_bytes = fs::read(&signature_path).map_err(|error| format!("signature: {error}"))?;
    let key_id = signature::verify(&bytes, &signature_bytes, &[key]).map_err(|error| error.to_string())?;
    let manifest = Manifest::parse(&bytes).map_err(|error| error.to_string())?;
    println!(
        "{} {}: signature by {key_id} is valid",
        manifest.product, manifest.version
    );
    if let Some(directory) = arguments.options.get("artifacts") {
        inspect_artifacts(&manifest, Path::new(directory))?;
    }
    Ok(())
}

/// Checks an (unsigned or signed) manifest against the archives without any key.
fn inspect(arguments: &Arguments) -> Result<()> {
    let bytes = fs::read(arguments.required("manifest")?).map_err(|error| error.to_string())?;
    let manifest = Manifest::parse(&bytes).map_err(|error| error.to_string())?;
    println!(
        "{} {}: manifest is well formed",
        manifest.product, manifest.version
    );
    inspect_artifacts(&manifest, Path::new(arguments.required("artifacts")?))
}

/// Verifies every archive's size and SHA-256, extracts it with the application's checks
/// (layout, per-file size and SHA-256) and checks the license files and build provenance.
fn inspect_artifacts(manifest: &Manifest, directory: &Path) -> Result<()> {
    for artifact in &manifest.artifacts {
        let archive = directory.join(&artifact.name);
        let file = fs::File::open(&archive).map_err(|error| format!("{}: {error}", artifact.name))?;
        let (digest, size) = screenglow_update::sha256_reader(file).map_err(|error| error.to_string())?;
        if digest != artifact.sha256 || size != artifact.size {
            return Err(format!("{} does not match the manifest", artifact.name));
        }
        let staging = std::env::temp_dir().join(format!(
            "screenglow-release-inspect-{}-{}",
            std::process::id(),
            artifact.name
        ));
        let _ = fs::remove_dir_all(&staging);
        let result = (|| {
            screenglow_update::archive::extract(&archive, &staging, artifact)
                .map_err(|error| error.to_string())?;
            for required in [
                "LICENSE.txt",
                "THIRD_PARTY_NOTICES.txt",
                "BUILD_INFO.txt",
                "README.txt",
            ] {
                if artifact.file(required).is_none() {
                    return Err(format!("{} lacks {required}", artifact.name));
                }
            }
            let info =
                fs::read_to_string(staging.join("BUILD_INFO.txt")).map_err(|error| error.to_string())?;
            for expected in [
                format!("ScreenGlow {}", manifest.version),
                format!("Source commit: {}", manifest.commit),
                format!("SGLP dependency revision: {}", manifest.sglp_revision),
                format!("Target: {}", artifact.target),
            ] {
                if !info.lines().any(|line| line == expected) {
                    return Err(format!("{}: BUILD_INFO.txt lacks {expected:?}", artifact.name));
                }
            }
            Ok(())
        })();
        let _ = fs::remove_dir_all(&staging);
        result?;
        println!(
            "{}: archive and {} files match; license, notices and provenance present",
            artifact.name,
            artifact.files.len()
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    let mut arguments = std::env::args().skip(1);
    let command = arguments.next().unwrap_or_default();
    let result = Arguments::parse(arguments, &["prerelease"]).and_then(|parsed| match command.as_str() {
        "keygen" => keygen(&parsed),
        "public-key" => read_private_key(parsed.required("private-key")?)
            .and_then(|key| signing::public_key(&key))
            .map(|public| print_public(&public)),
        "package" => package(&parsed),
        "manifest" => manifest(&parsed),
        "sign" => sign(&parsed),
        "verify" => verify(&parsed),
        "inspect" => inspect(&parsed),
        _ => Err(
            "usage: screenglow-release keygen|public-key|package|manifest|inspect|sign|verify (see the source header)"
                .into(),
        ),
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("screenglow-release: {error}");
            ExitCode::FAILURE
        }
    }
}
