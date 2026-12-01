//! Package authority for the fixed Linux planning commands.
use super::{resolve_executable_path, Path, PathBuf};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Component;

const MAX_CAPSULE_BYTES: u64 = 1024 * 1024;
const MAX_PROVIDER_BYTES: u64 = 512 * 1024;
const MAX_PLANNING_OBJECTS: usize = 250;
const SYSTEM_LIBRARIES: &str = "/usr/lib/x86_64-linux-gnu";

#[derive(Deserialize)]
struct Capsule {
    schema_version: u32,
    ffmpeg_planning_elf_sha256: Option<String>,
    executables: Executables,
}

#[derive(Deserialize)]
struct Executables {
    ffmpeg_sha256: String,
}

#[derive(Deserialize)]
struct Manifest {
    schema_version: u32,
    producer: PathBuf,
    interpreter: PathBuf,
    objects: Vec<ManifestObject>,
}

#[derive(Deserialize)]
struct ManifestObject {
    path: PathBuf,
    sha256: String,
}

pub(crate) struct FixedEnginePackage {
    pub(super) producer: PathBuf,
    pub(super) interpreter: PathBuf,
    pub(super) objects: BTreeMap<PathBuf, [u8; 32]>,
}

impl FixedEnginePackage {
    #[cfg(all(test, target_arch = "x86_64"))]
    pub(crate) fn change_expected_dependency_for_test(&mut self) {
        let (_, digest) = self
            .objects
            .iter_mut()
            .find(|(path, _)| **path != self.producer)
            .expect("audited package includes a system provider");
        digest[0] ^= 1;
    }

    pub(crate) fn interpreter(&self) -> &Path {
        &self.interpreter
    }

    /// This runs at runtime initialization, before any planning graph exists.
    /// An older or external package has no capability to carry into P.
    pub(crate) fn discover(locator: &str) -> io::Result<Option<Self>> {
        let producer = resolve_executable_path(locator)?;
        let root = producer.parent().ok_or_else(invalid)?;
        let provenance = root.join("provenance");
        let capsule_path = provenance.join("linux-dolby-package.json");
        match fs::symlink_metadata(&capsule_path) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
        for directory in provenance.ancestors() {
            let metadata = fs::symlink_metadata(directory)?;
            if !metadata.is_dir() || !trusted_metadata(&metadata) {
                return Err(invalid());
            }
        }
        let capsule: Capsule =
            serde_json::from_slice(&read_trusted(&capsule_path, MAX_CAPSULE_BYTES)?)?;
        let Some(manifest_digest) = capsule.ffmpeg_planning_elf_sha256 else {
            return Ok(None);
        };
        let bytes = read_trusted(
            &provenance.join("ffmpeg-planning-elf.json"),
            MAX_PROVIDER_BYTES,
        )?;
        if capsule.schema_version != 1
            || <[u8; 32]>::from(Sha256::digest(&bytes)) != digest(&manifest_digest)?
        {
            return Err(invalid());
        }
        let manifest: Manifest = serde_json::from_slice(&bytes)?;
        let shipping = read_trusted(
            &provenance.join("shipping-system-elf-sha256.txt"),
            MAX_PROVIDER_BYTES,
        )?;
        let shipping = parse_shipping(&shipping)?;
        Self::bind(
            root,
            &producer,
            manifest,
            digest(&capsule.executables.ffmpeg_sha256)?,
            &shipping,
        )
        .map(Some)
    }

    fn bind(
        root: &Path,
        producer: &Path,
        manifest: Manifest,
        producer_digest: [u8; 32],
        shipping: &BTreeMap<PathBuf, [u8; 32]>,
    ) -> io::Result<Self> {
        if manifest.schema_version != 1
            || manifest.producer != Path::new("ffmpeg")
            || root.join(&manifest.producer) != producer
            || !system_path(&manifest.interpreter)
            || !(2..=MAX_PLANNING_OBJECTS).contains(&manifest.objects.len())
        {
            return Err(invalid());
        }
        let mut objects = BTreeMap::new();
        for object in manifest.objects {
            let audited = digest(&object.sha256)?;
            let (path, expected) = if object.path.is_absolute() {
                if !system_path(&object.path) {
                    return Err(invalid());
                }
                let installed = *shipping.get(&object.path).ok_or_else(invalid)?;
                (object.path, installed)
            } else {
                if !normal_path(&object.path)
                    || (object.path != Path::new("ffmpeg") && !object.path.starts_with("lib"))
                {
                    return Err(invalid());
                }
                (root.join(object.path), audited)
            };
            if objects.insert(path, expected).is_some() {
                return Err(invalid());
            }
        }
        if objects.get(producer) != Some(&producer_digest)
            || !objects.contains_key(&manifest.interpreter)
        {
            return Err(invalid());
        }
        Ok(Self {
            producer: producer.to_owned(),
            interpreter: manifest.interpreter,
            objects,
        })
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid FFmpeg planning package authority",
    )
}

fn trusted_metadata(metadata: &fs::Metadata) -> bool {
    metadata.uid() == 0 && metadata.mode() & 0o022 == 0
}

fn normal_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path.as_os_str().len() <= 4096
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

fn system_path(path: &Path) -> bool {
    path.strip_prefix(SYSTEM_LIBRARIES).is_ok_and(normal_path)
}

fn digest(value: &str) -> io::Result<[u8; 32]> {
    let mut bytes = [0; 32];
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(invalid());
    }
    hex::decode_to_slice(value, &mut bytes).map_err(|_| invalid())?;
    Ok(bytes)
}

fn parse_shipping(bytes: &[u8]) -> io::Result<BTreeMap<PathBuf, [u8; 32]>> {
    let mut paths = BTreeMap::new();
    for line in std::str::from_utf8(bytes).map_err(|_| invalid())?.lines() {
        let (hash, value) = line.split_once("  ").ok_or_else(invalid)?;
        let path = PathBuf::from(value);
        if paths.len() == 512 || !system_path(&path) || paths.insert(path, digest(hash)?).is_some()
        {
            return Err(invalid());
        }
    }
    Ok(paths)
}

fn read_trusted(path: &Path, maximum: u64) -> io::Result<Vec<u8>> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || !trusted_metadata(&metadata) || metadata.len() > maximum {
        return Err(invalid());
    }
    let mut output = Vec::new();
    file.take(maximum + 1).read_to_end(&mut output)?;
    if output.is_empty() || output.len() as u64 > maximum {
        return Err(invalid());
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Manifest {
        Manifest {
            schema_version: 1,
            producer: PathBuf::from("ffmpeg"),
            interpreter: Path::new(SYSTEM_LIBRARIES).join("ld-linux-x86-64.so.2"),
            objects: [
                (PathBuf::from("ffmpeg"), "11".repeat(32)),
                (PathBuf::from("lib/libavcodec.so"), "22".repeat(32)),
                (
                    Path::new(SYSTEM_LIBRARIES).join("ld-linux-x86-64.so.2"),
                    "33".repeat(32),
                ),
            ]
            .into_iter()
            .map(|(path, sha256)| ManifestObject { path, sha256 })
            .collect(),
        }
    }

    #[test]
    fn planning_package_binds_the_installed_system_provider_without_widening_the_closure() {
        let root = Path::new("/opt/ffmpeg");
        let producer = root.join("ffmpeg");
        let interpreter = manifest().interpreter;
        let shipping = BTreeMap::from([
            (interpreter.clone(), [0x44; 32]),
            (Path::new(SYSTEM_LIBRARIES).join("unrelated.so"), [0x55; 32]),
        ]);
        let package = FixedEnginePackage::bind(root, &producer, manifest(), [0x11; 32], &shipping)
            .expect("producer's audited manifest plus the installed system checksum");
        assert_eq!(package.objects.len(), 3);
        assert_eq!(package.objects[&interpreter], [0x44; 32]);
        assert_eq!(package.objects[&root.join("lib/libavcodec.so")], [0x22; 32]);
        assert!(FixedEnginePackage::bind(
            root,
            &producer,
            manifest(),
            [0x11; 32],
            &BTreeMap::new()
        )
        .is_err());
        let mut escaped = manifest();
        escaped.objects[1].path = PathBuf::from("lib/../unexpected.so");
        assert!(FixedEnginePackage::bind(root, &producer, escaped, [0x11; 32], &shipping).is_err());
    }
}
