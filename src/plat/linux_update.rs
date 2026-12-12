//! Actualizaciones Linux desde GitHub Releases.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use flate2::read::GzDecoder;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::update::{self, Version, MAX_INSTALLER_SIZE, RELEASE_URL};

const API: &str = "https://api.github.com/repos/xaw624/ixtli/releases/latest";

#[derive(Clone, Debug)]
enum Target {
    Debian(String),
    Portable(PathBuf),
}

impl Target {
    fn running() -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|_| "No pude localizar el ejecutable de Ixtli.")?;
        if exe == Path::new("/usr/bin/ixtli") {
            let output = Command::new("/usr/bin/dpkg-query")
                .args(["-W", "-f=${db:Status-Status} ${Architecture}", "ixtli"])
                .output();
            if let Ok(output) = output {
                if output.status.success() {
                    let status = String::from_utf8_lossy(&output.stdout);
                    if let Some(arch) = status.strip_prefix("installed ") {
                        let arch = arch.trim();
                        if !arch.is_empty() && arch.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-') {
                            return Ok(Self::Debian(arch.into()));
                        }
                    }
                }
            }
        }
        if std::env::consts::ARCH == "x86_64" {
            return Ok(Self::Portable(exe));
        }
        Err("No hay un binario portátil de Ixtli para esta arquitectura.".into())
    }

    fn filename(&self, version: &str) -> String {
        match self {
            Self::Debian(arch) => format!("ixtli_{version}_{arch}.deb"),
            Self::Portable(_) => "ixtli-linux-x86_64.tar.gz".into(),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Release {
    version: String,
    digest: String,
    size: u64,
    target: Target,
}

impl Release {
    pub(crate) fn version(&self) -> &str {
        &self.version
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Check {
    Current,
    NoRelease,
    Available(Release),
}

#[derive(Deserialize)]
struct Publication {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
    digest: Option<String>,
    size: u64,
}

pub(crate) fn check() -> Result<Check, String> {
    let output = curl().args([
        "--max-time", "15", "--max-filesize", "1048576",
        "--header", "Accept: application/vnd.github+json",
        "--header", "X-GitHub-Api-Version: 2022-11-28",
        "--write-out", "\n%{http_code}", API,
    ]).output().map_err(|_| "No pude abrir curl para consultar actualizaciones.")?;
    let unavailable = "No pude consultar GitHub Releases. Revisa tu conexión e inténtalo de nuevo.";
    let out = std::str::from_utf8(&output.stdout).map_err(|_| unavailable)?;
    if !output.status.success() {
        return Err(unavailable.into());
    }
    let (body, status) = out.rsplit_once('\n').ok_or(unavailable)?;
    match status {
        "404" => Ok(Check::NoRelease),
        "200" => {
            let current = Version::parse(env!("CARGO_PKG_VERSION")).ok_or("Versión local desconocida.")?;
            parse_release(body, current, Target::running)
        }
        _ => Err(unavailable.into()),
    }
}

fn parse_release(body: &str, current: Version, target: impl FnOnce() -> Result<Target, String>) -> Result<Check, String> {
    let publication: Publication = serde_json::from_str(body)
        .map_err(|_| "GitHub devolvió una publicación inválida.")?;
    let Some(version) = publication.tag_name.strip_prefix('v') else { return Ok(Check::NoRelease) };
    let Some(remote) = Version::parse(version) else { return Ok(Check::NoRelease) };
    if publication.draft || publication.prerelease {
        return Ok(Check::NoRelease);
    }
    if remote <= current {
        return Ok(Check::Current);
    }
    let target = target()?;
    let name = target.filename(version);
    let mut assets = publication.assets.iter().filter(|asset| asset.state == "uploaded" && asset.name == name);
    let missing = "La publicación aún no tiene un archivo verificable para esta instalación de Linux.";
    let asset = assets.next().ok_or(missing)?;
    let digest = asset.digest.as_deref().and_then(update::digest).ok_or(missing)?;
    if assets.next().is_some() || !(1..=MAX_INSTALLER_SIZE).contains(&asset.size) {
        return Err(missing.into());
    }
    Ok(Check::Available(Release {
        version: version.into(), digest: digest.to_ascii_lowercase(), size: asset.size, target,
    }))
}

fn curl() -> Command {
    let mut command = Command::new("/usr/bin/curl");
    // Ignora .curlrc y permite únicamente HTTPS, incluida la redirección a la descarga.
    command.args([
        "--disable", "--silent", "--show-error", "--location", "--max-redirs", "5",
        "--proto", "=https", "--proto-redir", "=https", "--user-agent", "Ixtli-Linux",
    ]).stdin(Stdio::null());
    command
}

#[derive(Clone, Debug)]
pub(crate) struct Installer {
    release: Release,
    download: Arc<Download>,
}

#[derive(Debug)]
struct Download {
    directory: PathBuf,
    path: PathBuf,
}

impl Drop for Download {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_dir(&self.directory);
    }
}

pub(crate) fn download(release: Release) -> Result<Installer, String> {
    let id = getrandom::u64().map_err(|_| "No pude preparar la descarga.")?;
    let directory = std::env::temp_dir().join(format!("ixtli-actualizacion-{id:016x}"));
    fs::DirBuilder::new().mode(0o700).create(&directory)
        .map_err(|_| "No pude crear una carpeta privada para la descarga.")?;
    let filename = release.target.filename(&release.version);
    let download = Arc::new(Download { path: directory.join(&filename), directory });
    let url = format!("{RELEASE_URL}/download/v{}/{filename}", release.version);
    let status = curl().args([
        "--fail", "--max-time", "120", "--max-filesize", &release.size.to_string(), "--output",
    ]).arg(&download.path).arg(url).status()
        .map_err(|_| "No pude iniciar la descarga de la actualización.")?;
    if !status.success() {
        return Err("Falló la descarga. Revisa tu conexión y vuelve a intentarlo.".into());
    }
    verified_file(&download.path, &release)?;
    Ok(Installer { release, download })
}

impl Installer {
    pub(crate) fn version(&self) -> &str {
        self.release.version()
    }

    pub(crate) fn install(&self) -> Result<(), String> {
        let file = verified_file(&self.download.path, &self.release)?;
        match &self.release.target {
            Target::Debian(_) => {
                let path = self.download.path.canonicalize().map_err(|_| "No encontré el paquete descargado.")?;
                // pkexec pide autorización y ejecuta APT con el paquete local verificado.
                let output = Command::new("/usr/bin/pkexec")
                    .args(["/usr/bin/apt-get", "--assume-yes", "--no-remove", "install"])
                    .arg(path).stdin(Stdio::null()).output()
                    .map_err(|_| "Instala pkexec para autorizar la actualización desde Ixtli.")?;
                match output.status.code() {
                    Some(0) => Ok(()),
                    Some(126 | 127) => Err("No se autorizó la instalación de la actualización.".into()),
                    _ => {
                        let stderr = String::from_utf8_lossy(&output.stderr);
                        let detail = stderr.lines().find(|line| line.starts_with("E:"));
                        Err(detail.map_or_else(
                            || "APT no pudo instalar la actualización.".into(),
                            |line| format!("APT no pudo instalar la actualización. {line}"),
                        ))
                    }
                }
            }
            Target::Portable(exe) => fs::metadata("/proc/self/exe")
                .and_then(|running| replace_portable(exe, &running, file))
                .map_err(|error| format!("No pude reemplazar el ejecutable de Ixtli. {error}")),
        }
    }
}

fn verified_file(path: &Path, release: &Release) -> Result<File, String> {
    let invalid = "El tamaño o el SHA-256 no coincide con lo publicado en GitHub.";
    let mut file = File::open(path).map_err(|_| invalid)?;
    let metadata = file.metadata().map_err(|_| invalid)?;
    if !metadata.is_file() || metadata.len() != release.size {
        return Err(invalid.into());
    }
    let mut digest = Sha256::new();
    let size = io::copy(&mut (&mut file).take(release.size + 1), &mut digest).map_err(|_| invalid)?;
    if size != release.size || format!("{:x}", digest.finalize()) != release.digest {
        return Err(invalid.into());
    }
    file.rewind().map_err(|_| invalid)?;
    Ok(file)
}

fn replace_portable(exe: &Path, running: &fs::Metadata, file: File) -> io::Result<()> {
    let original = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(exe)?;
    // SAFETY: el descriptor es del archivo abierto y se mantiene hasta el reemplazo.
    if unsafe { libc::flock(original.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(io::Error::other("Ya hay otra actualización de Ixtli en curso."));
    }
    let check_original = || -> io::Result<()> {
        let info = fs::symlink_metadata(exe)?;
        if !info.is_file() || info.ino() != running.ino() || info.dev() != running.dev() {
            return Err(io::Error::other("El ejecutable cambió. Cierra y vuelve a abrir Ixtli."));
        }
        Ok(())
    };
    check_original()?;
    let id = getrandom::u64().map_err(|_| io::Error::other("No pude preparar el archivo temporal."))?;
    let staged = exe.with_file_name(format!(".ixtli-actualizacion-{id:016x}"));
    let mut output = OpenOptions::new().create_new(true).write(true).mode(0o600).open(&staged)?;
    let result = (|| {
        let mut archive = tar::Archive::new(GzDecoder::new(file));
        let mut entries = archive.entries()?;
        let mut entry = entries.next().transpose()?.ok_or_else(|| io::Error::other("El archivo está vacío."))?;
        let size = entry.size();
        if entry.path()? != Path::new("ixtli") || !entry.header().entry_type().is_file()
            || !(20..=MAX_INSTALLER_SIZE).contains(&size)
        {
            return Err(io::Error::other("El archivo no contiene el ejecutable esperado."));
        }
        let mut elf = [0; 20];
        entry.read_exact(&mut elf)?;
        if elf[..6] != *b"\x7fELF\x02\x01" || u16::from_le_bytes([elf[18], elf[19]]) != 62 {
            return Err(io::Error::other("El archivo no es un ejecutable de Linux x86-64."));
        }
        output.write_all(&elf)?;
        if io::copy(&mut entry, &mut output)? != size - elf.len() as u64 {
            return Err(io::Error::other("El ejecutable está incompleto."));
        }
        drop(entry);
        if entries.next().is_some() {
            return Err(io::Error::other("El archivo contiene más de un ejecutable."));
        }
        output.set_permissions(fs::Permissions::from_mode(running.permissions().mode() & 0o777))?;
        output.sync_all()?;
        drop(output);
        check_original()?;
        fs::rename(&staged, exe)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use serde_json::json;

    #[test]
    fn selects_only_the_requested_linux_artifact() {
        let asset = |name: &str, digest: Option<String>| {
            json!({"name": name, "state": "uploaded", "digest": digest, "size": 42})
        };
        let sha = format!("sha256:{}", "a".repeat(64));
        let publication = |assets| json!({
            "tag_name": "v0.2.10", "draft": false, "prerelease": false, "assets": assets,
        }).to_string();
        let current = Version::parse("0.2.9").unwrap();
        let deb = || Ok(Target::Debian("amd64".into()));
        let windows = asset("ixtli-0.2.10-windows-x64-setup.exe", Some(sha.clone()));
        assert!(parse_release(&publication(vec![windows.clone()]), current, deb).is_err());
        let published = asset("ixtli_0.2.10_amd64.deb", Some(sha));
        let body = publication(vec![windows, published.clone()]);
        assert!(matches!(parse_release(&body, current, deb), Ok(Check::Available(_))));
        assert!(matches!(parse_release(&body, Version::parse("0.2.10").unwrap(), deb), Ok(Check::Current)));
        assert!(parse_release(&publication(vec![published.clone(), published]), current, deb).is_err());
    }

    #[test]
    fn rejects_tampering_and_replaces_a_portable_executable_atomically() {
        let directory = std::env::temp_dir().join(format!("ixtli-test-{:016x}", getrandom::u64().unwrap()));
        fs::DirBuilder::new().mode(0o700).create(&directory).unwrap();
        let download = Arc::new(Download { path: directory.join("package.tar.gz"), directory });
        let exe = download.directory.join("ixtli");
        fs::write(&exe, b"original").unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        let running = fs::metadata(&exe).unwrap();
        let mut binary = [0; 24];
        binary[..6].copy_from_slice(b"\x7fELF\x02\x01");
        binary[18] = 62;
        let mut archive = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o755);
        header.set_size(binary.len() as u64);
        header.set_cksum();
        archive.append_data(&mut header, "ixtli", binary.as_slice()).unwrap();
        let package = archive.into_inner().unwrap().finish().unwrap();
        let release = Release {
            version: "0.2.10".into(), digest: format!("{:x}", Sha256::digest(&package)),
            size: package.len() as u64, target: Target::Portable(exe.clone()),
        };
        let mut bad = package.clone();
        bad[0] ^= 1;
        fs::write(&download.path, bad).unwrap();
        assert!(verified_file(&download.path, &release).is_err());
        assert_eq!(fs::read(&exe).unwrap(), b"original");
        fs::write(&download.path, &package).unwrap();
        replace_portable(&exe, &running, verified_file(&download.path, &release).unwrap()).unwrap();
        assert_eq!(fs::metadata(&exe).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(fs::read(&exe).unwrap(), binary);
        assert!(replace_portable(&exe, &running, verified_file(&download.path, &release).unwrap()).is_err());
        fs::remove_file(exe).unwrap();
    }
}
