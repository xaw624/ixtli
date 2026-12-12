use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const RELEASE_URL: &str = "https://github.com/xaw624/ixtli/releases";
const MAX_INSTALLER_SIZE: u64 = 128 * 1024 * 1024;

// Solo devuelve los campos que necesita Ixtli para identificar el instalador.
const READ_RELEASE: &str = r#"
$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
try {
    $release = Invoke-RestMethod -Uri 'https://api.github.com/repos/xaw624/ixtli/releases/latest' `
        -Headers @{ Accept = 'application/vnd.github+json'; 'X-GitHub-Api-Version' = '2022-11-28' } `
        -UserAgent 'Ixtli-Windows' -TimeoutSec 12
} catch {
    if ([int]$_.Exception.Response.StatusCode -eq 404) { exit 0 }
    throw
}
if ($release.draft -or $release.prerelease -or $release.tag_name -cnotmatch '^v[0-9]+\.[0-9]+\.[0-9]+\z') { exit 0 }
$release.tag_name
$name = 'ixtli-' + $release.tag_name.Substring(1) + '-windows-x64-setup.exe'
$asset = @($release.assets | Where-Object { $_.state -ceq 'uploaded' -and $_.name -ceq $name })
if ($asset.Count -eq 1) {
    $asset[0].digest
    $asset[0].size
}
"#;

const DOWNLOAD: &str = r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
Invoke-WebRequest -UseBasicParsing -Uri $env:IXTLI_ASSET_URL -OutFile $env:IXTLI_ASSET_TEMP `
    -TimeoutSec 45 -MaximumRedirection 5 -ErrorAction Stop
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version([u32; 3]);

impl Version {
    fn parse(value: &str) -> Option<Self> {
        let mut segments = value.split('.');
        let mut numbers = [0; 3];
        for number in &mut numbers {
            let part = segments.next()?;
            if !part.bytes().all(|byte| byte.is_ascii_digit()) || (part.len() > 1 && part.starts_with('0')) {
                return None;
            }
            *number = part.parse().ok()?;
        }
        segments.next().is_none().then_some(Self(numbers))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Release {
    version: String,
    digest: String,
    size: u64,
}

impl Release {
    pub(super) fn version(&self) -> &str {
        &self.version
    }

    fn filename(&self) -> String {
        format!("ixtli-{}-windows-x64-setup.exe", self.version)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Check {
    Current,
    NoRelease,
    Available(Release),
}

pub(super) fn check() -> Result<Check, String> {
    let output = script_output(&mut powershell(READ_RELEASE)?)
        .map_err(|_| "No pude consultar GitHub Releases. Revisa tu conexión e inténtalo de nuevo.".to_string())?;
    let current = Version::parse(env!("CARGO_PKG_VERSION")).ok_or("Versión local desconocida.")?;
    parse_release(&output, current)
}

fn parse_release(output: &str, current: Version) -> Result<Check, String> {
    let mut lines = output.lines();
    let Some(tag) = lines.next() else { return Ok(Check::NoRelease); };
    let Some(version) = tag.trim().strip_prefix('v') else { return Ok(Check::NoRelease); };
    let Some(remote) = Version::parse(version) else { return Ok(Check::NoRelease); };
    if remote <= current {
        return Ok(Check::Current);
    }
    let digest = lines.next().and_then(|line| line.trim().strip_prefix("sha256:"))
        .filter(|value| value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()));
    let size = lines.next().and_then(|line| line.trim().parse::<u64>().ok())
        .filter(|bytes| (1..=MAX_INSTALLER_SIZE).contains(bytes));
    match (digest, size) {
        (Some(digest), Some(size)) if lines.next().is_none() => Ok(Check::Available(Release {
            version: version.into(), digest: digest.to_ascii_lowercase(), size,
        })),
        _ => Err("Esta publicación aún no tiene un instalador verificable para Windows x64.".into()),
    }
}

#[derive(Clone, Debug)]
pub(super) struct Installer {
    release: Release,
    path: PathBuf,
}

impl Installer {
    pub(super) fn version(&self) -> &str {
        self.release.version()
    }

    pub(super) fn launch(self) -> Result<(), String> {
        verify_file(&self.path, &self.release)?;
        shell_open(self.path.as_os_str(), "runas").map_err(|_| "No se abrió el instalador de Ixtli.".into())
    }
}

pub(super) fn download(release: Release) -> Result<Installer, String> {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).filter(|path| path.is_absolute())
        .ok_or("No encontré la carpeta local de Windows para descargas.")?;
    let base = base.join("Ixtli").join("Actualizaciones");
    fs::create_dir_all(&base).map_err(|_| "No pude crear la carpeta de actualizaciones.")?;
    let random = getrandom::u64().map_err(|_| "No pude preparar la descarga.")?;
    let folder = base.join(format!("{}-{random:016x}", release.version));
    fs::create_dir(&folder).map_err(|_| "No pude crear la carpeta para este instalador.")?;
    let path = folder.join(release.filename());
    let temp = folder.join("instalador.part");
    let url = format!("{RELEASE_URL}/download/v{}/{}", release.version, release.filename());
    let result = (|| {
        script_output(powershell(DOWNLOAD)?.env("IXTLI_ASSET_URL", url).env("IXTLI_ASSET_TEMP", &temp))
            .map_err(|_| "La descarga falló. Revisa tu conexión y vuelve a intentarlo.".to_string())?;
        verify_file(&temp, &release)?;
        fs::rename(&temp, &path).map_err(|_| "No pude guardar el instalador verificado.".to_string())
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(temp);
        let _ = fs::remove_dir(folder);
        return Err(error);
    }
    Ok(Installer { release, path })
}

fn verify_file(path: &Path, release: &Release) -> Result<(), String> {
    let message = "El instalador no coincide con el archivo publicado en GitHub.";
    let file = fs::File::open(path).map_err(|_| message)?;
    if !file.metadata().is_ok_and(|metadata| metadata.is_file() && metadata.len() == release.size) {
        return Err(message.into());
    }
    let mut bytes = Vec::new();
    file.take(release.size + 1).read_to_end(&mut bytes).map_err(|_| message)?;
    if bytes.len() as u64 != release.size {
        return Err(message.into());
    }
    let hash = windows_sha256(&bytes).ok_or("Windows no pudo verificar el SHA-256 del instalador.")?;
    let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    if hex.eq_ignore_ascii_case(&release.digest) { Ok(()) } else { Err(message.into()) }
}

type Algorithm = *mut std::ffi::c_void;

#[link(name = "bcrypt")]
extern "system" {
    fn BCryptOpenAlgorithmProvider(out: *mut Algorithm, id: *const u16, implementation: *const u16, flags: u32) -> i32;
    fn BCryptHash(algorithm: Algorithm, secret: *const u8, secret_size: u32, input: *const u8,
        input_size: u32, output: *mut u8, output_size: u32) -> i32;
    fn BCryptCloseAlgorithmProvider(algorithm: Algorithm, flags: u32) -> i32;
}

fn windows_sha256(bytes: &[u8]) -> Option<[u8; 32]> {
    let size = u32::try_from(bytes.len()).ok()?;
    let sha: Vec<_> = "SHA256".encode_utf16().chain([0]).collect();
    let mut algorithm = std::ptr::null_mut();
    let mut hash = [0; 32];
    // SAFETY: el identificador termina en cero y el búfer de salida tiene los 32 bytes de SHA-256.
    // BCryptHash no modifica la entrada y el proveedor se cierra al terminar.
    unsafe {
        if BCryptOpenAlgorithmProvider(&mut algorithm, sha.as_ptr(), std::ptr::null(), 0) < 0 {
            return None;
        }
        let status = BCryptHash(algorithm, std::ptr::null(), 0, bytes.as_ptr(), size, hash.as_mut_ptr(), 32);
        BCryptCloseAlgorithmProvider(algorithm, 0);
        (status >= 0).then_some(hash)
    }
}

fn powershell(script: &str) -> Result<Command, String> {
    let system = std::env::var_os("SystemRoot").map(PathBuf::from).filter(|path| path.is_absolute())
        .ok_or("No encontré la carpeta del sistema de Windows.")?;
    let exe = system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut command = super::command(exe.as_os_str());
    command.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", script]);
    Ok(command)
}

fn script_output(command: &mut Command) -> Result<String, String> {
    let output = command.output().map_err(|_| "No pude abrir PowerShell para comprobar la actualización.")?;
    if !output.status.success() { return Err("Windows no pudo completar la comprobación.".into()); }
    String::from_utf8(output.stdout).map_err(|_| "La comprobación devolvió datos inválidos.".into())
}

#[derive(Clone, Copy)]
pub(super) enum Donation {
    PayPal,
    Kofi,
}

impl Donation {
    pub(super) fn url(self) -> Option<&'static str> {
        let (url, allowed) = match self {
            Self::PayPal => (option_env!("IXTLI_PAYPAL_URL")?, &["paypal.me", "www.paypal.com", "paypal.com"][..]),
            Self::Kofi => (option_env!("IXTLI_KOFI_URL")?, &["ko-fi.com", "www.ko-fi.com"][..]),
        };
        let url = url.trim();
        let (host, path) = url.strip_prefix("https://")?.split_once('/')?;
        (allowed.contains(&host) && !path.is_empty() && !url.contains('\\')
            && !url.chars().any(|c| c.is_whitespace() || c.is_control())).then_some(url)
    }
}

pub(super) fn open_link(url: &str) -> Result<(), String> {
    shell_open(OsStr::new(url), "open").map_err(|_| "Windows no pudo abrir el navegador.".into())
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(window: *mut std::ffi::c_void, verb: *const u16, file: *const u16,
        arguments: *const u16, directory: *const u16, show: i32) -> isize;
}

fn shell_open(file: &OsStr, verb: &str) -> Result<(), ()> {
    let file: Vec<_> = file.encode_wide().chain([0]).collect();
    let verb: Vec<_> = verb.encode_utf16().chain([0]).collect();
    // SAFETY: Windows recibe las dos cadenas terminadas en cero durante la llamada.
    let code = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), 1) };
    if code > 32 { Ok(()) } else { Err(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_offers_a_newer_stable_version_with_a_verified_windows_asset() {
        let current = Version([0, 2, 9]);
        let sha = "ab".repeat(32);
        let metadata = format!("v0.2.10\nsha256:{sha}\n42\n");
        let Check::Available(release) = parse_release(&metadata, current).unwrap() else { panic!("falta la actualización"); };
        assert_eq!(release.filename(), "ixtli-0.2.10-windows-x64-setup.exe");
        assert_eq!(parse_release("v0.2.9\n", current), Ok(Check::Current));
        assert_eq!(parse_release("v0.2.10-beta.1", current), Ok(Check::NoRelease));
        assert_eq!(parse_release("", current), Ok(Check::NoRelease));
        assert!(parse_release("v0.2.10\n", current).is_err());
        assert!(parse_release(&format!("v0.2.10\nsha256:{sha}\n{}\n", MAX_INSTALLER_SIZE + 1), current).is_err());
    }

    #[test]
    fn refuses_a_download_with_the_same_size_but_different_contents() {
        let path = std::env::temp_dir().join(format!("ixtli-verificar-{:016x}.part", getrandom::u64().unwrap()));
        let release = Release {
            version: "0.2.10".into(),
            digest: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
            size: 3,
        };
        fs::write(&path, b"abc").unwrap();
        let original = verify_file(&path, &release);
        fs::write(&path, b"xyz").unwrap();
        let changed = verify_file(&path, &release);
        fs::remove_file(path).unwrap();
        assert!(original.is_ok(), "{original:?}");
        assert!(changed.is_err());
    }
}
