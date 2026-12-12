//! Cámaras virtuales, dependencias y bloqueo de procesos en Linux.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use super::{run, Failure};

/// Etiqueta que Ixtli le pone a la cámara virtual cuando la crea.
pub const CAM_LABEL: &str = "Ixtli";
const CAM_NUMBER: u32 = 10;
/// Cámara virtual interna: scrcpy escribe aquí y el puente (`relay.rs`) copia
/// el video a «Ixtli» con un tamaño fijo. Sin espacios en el nombre, porque
/// va en las opciones del módulo.
pub const INTERNAL_LABEL: &str = "Ixtli-interna";
const INTERNAL_NUMBER: u32 = 11;

/// Ixtli usa opciones de scrcpy (girar la imagen, no abrir ventana) que
/// existen desde la versión 3.0.
const MIN_SCRCPY: (u32, u32) = (3, 0);

/// Busca un programa en el PATH y en los directorios de administración,
/// que en Debian no están en el PATH de los usuarios normales.
pub fn which(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain([PathBuf::from("/usr/sbin"), PathBuf::from("/sbin")])
        .map(|dir| dir.join(bin))
        .find(|candidate| candidate.is_file())
}

// ---------------------------------------------------------------------------
// Programas necesarios
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Tool {
    #[default]
    Missing,
    /// Instalado, pero en una versión sin soporte de cámara.
    TooOld(String),
    Ok,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Deps {
    pub scrcpy: Tool,
    pub adb: bool,
    /// Solo hace falta para el micrófono.
    pub pactl: bool,
    /// El módulo v4l2loopback está instalado (cargado o no).
    pub module: bool,
}

impl Deps {
    pub fn check() -> Deps {
        let scrcpy = match which("scrcpy") {
            None => Tool::Missing,
            Some(bin) => match run(bin, &["--version"])
                .ok()
                .as_deref()
                .and_then(scrcpy_version)
            {
                Some((major, minor, text)) if (major, minor) < MIN_SCRCPY => Tool::TooOld(text),
                // Si no se pudo leer la versión, se deja intentar.
                _ => Tool::Ok,
            },
        };
        Deps {
            scrcpy,
            adb: which("adb").is_some(),
            pactl: which("pactl").is_some(),
            module: module_installed(),
        }
    }

    /// Lo indispensable para la cámara está instalado.
    pub fn ready(&self) -> bool {
        self.scrcpy == Tool::Ok && self.adb && self.module
    }

    /// Paquetes (con su nombre en Debian/Ubuntu) que faltan.
    pub fn missing_packages(&self) -> Vec<&'static str> {
        let mut packages = Vec::new();
        if self.scrcpy == Tool::Missing {
            packages.push("scrcpy");
        }
        if !self.adb {
            packages.push("adb");
        }
        if !self.module {
            packages.push("v4l2loopback-dkms");
        }
        if !self.pactl {
            packages.push("pulseaudio-utils");
        }
        packages
    }

    pub fn install_command(&self) -> String {
        format!("sudo apt install {}", self.missing_packages().join(" "))
    }

    /// Explica qué falta, o `None` si se puede encender.
    pub fn problem(&self, need_mic: bool) -> Option<String> {
        if let Tool::TooOld(version) = &self.scrcpy {
            return Some(format!(
                "Tu scrcpy ({version}) es muy viejo: se necesita la versión {}.{} o una más nueva.",
                MIN_SCRCPY.0, MIN_SCRCPY.1
            ));
        }
        if !self.ready() {
            return Some(format!(
                "Falta instalar: {}.",
                self.missing_packages().join(", ")
            ));
        }
        if need_mic && !self.pactl {
            return Some(
                "Para el micrófono falta instalar pulseaudio-utils (o apaga la opción del micrófono)."
                    .to_string(),
            );
        }
        None
    }
}

/// La versión del programa scrcpy instalado, por ejemplo «3.3.4».
pub fn scrcpy_version_text() -> Option<String> {
    let bin = which("scrcpy")?;
    run(bin, &["--version"])
        .ok()
        .as_deref()
        .and_then(scrcpy_version)
        .map(|(_, _, text)| text)
}

/// De "scrcpy 3.3.4 <https://...>" saca (3, 3, "3.3.4").
pub(super) fn scrcpy_version(output: &str) -> Option<(u32, u32, String)> {
    let version = output
        .lines()
        .next()?
        .strip_prefix("scrcpy ")?
        .split_whitespace()
        .next()?
        .trim_start_matches('v');
    let mut numbers = version.split('.').map(|n| n.parse::<u32>().ok());
    let major = numbers.next()??;
    let minor = numbers.next().flatten().unwrap_or(0);
    Some((major, minor, version.to_string()))
}

fn module_installed() -> bool {
    if Path::new("/sys/module/v4l2loopback").exists() {
        return true;
    }
    let Ok(release) = fs::read_to_string("/proc/sys/kernel/osrelease") else {
        return false;
    };
    fs::read_to_string(format!("/lib/modules/{}/modules.dep", release.trim()))
        .map(|deps| deps.contains("v4l2loopback.ko"))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Turno para arrancar scrcpy
// ---------------------------------------------------------------------------

/// Carpeta en memoria para los archivos de trabajo de Ixtli.
pub fn runtime_dir() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) => PathBuf::from(dir).join("ixtli"),
        // SAFETY: getuid no falla.
        None => std::env::temp_dir().join(format!("ixtli-{}", unsafe { libc::getuid() })),
    }
}

/// El turno de un scrcpy que está arrancando. Se suelta al soltar el valor.
pub struct ScrcpyTurn {
    _lock: fs::File,
}

/// Espera su turno para arrancar un scrcpy (como mucho 20 segundos).
///
/// Cada scrcpy copia su programa al mismo archivo del teléfono
/// (`/data/local/tmp/scrcpy-server.jar`) y lo arranca. Si otro lo está
/// copiando en ese momento, Android cierra el que arranca (error FATAL en
/// app_process) y scrcpy dice «Server connection failed». Por eso solo
/// arranca uno a la vez, aunque haya dos Ixtli abiertos: el turno es un
/// candado de archivo (flock).
pub fn scrcpy_turn() -> Option<ScrcpyTurn> {
    let dir = runtime_dir();
    let _ = fs::create_dir_all(&dir);
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("scrcpy.lock"))
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        // SAFETY: el descriptor es válido mientras exista `lock`.
        if unsafe {
            libc::flock(
                std::os::fd::AsRawFd::as_raw_fd(&lock),
                libc::LOCK_EX | libc::LOCK_NB,
            )
        } == 0
        {
            return Some(ScrcpyTurn { _lock: lock });
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

// ---------------------------------------------------------------------------
// Cámara virtual (v4l2loopback)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct VirtualCam {
    /// Por ejemplo `/dev/video10`.
    pub path: PathBuf,
    /// Nombre con el que aparece en las videollamadas.
    pub label: String,
    sysfs: PathBuf,
}

impl VirtualCam {
    /// Tamaño del video que está llegando, si es del formato que Ixtli sabe
    /// mostrar (YU12, el que usa scrcpy).
    pub fn frame_size(&self) -> Option<(usize, usize)> {
        let format = fs::read_to_string(self.sysfs.join("format")).ok()?;
        parse_format(&format)
    }

    /// Algún programa ya está enviando video a la cámara virtual.
    pub fn streaming(&self) -> bool {
        match fs::read_to_string(self.sysfs.join("state")) {
            Ok(state) => state.trim() == "capture",
            // Versiones viejas de v4l2loopback no tienen "state".
            Err(_) if !self.sysfs.join("state").exists() => {
                fs::read_to_string(self.sysfs.join("format"))
                    .map(|format| !format.trim().is_empty())
                    .unwrap_or(false)
            }
            Err(_) => false,
        }
    }
}

/// Avisa cuando algún programa abre o cierra un archivo (con inotify), para no
/// revisar todos los procesos a cada rato: revisarlos cuesta decenas de
/// milisegundos.
pub struct OpenWatch {
    fd: std::os::fd::OwnedFd,
    pub path: PathBuf,
}

impl OpenWatch {
    pub fn new(path: &Path) -> Option<OpenWatch> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: llamadas sin punteros, salvo `name`, válido durante la llamada.
        unsafe {
            let raw = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
            if raw < 0 {
                return None;
            }
            let fd = OwnedFd::from_raw_fd(raw);
            (libc::inotify_add_watch(
                fd.as_raw_fd(),
                name.as_ptr(),
                libc::IN_OPEN | libc::IN_CLOSE,
            ) >= 0)
                .then(|| OpenWatch {
                    fd,
                    path: path.to_path_buf(),
                })
        }
    }

    /// Alguien abrió o cerró el archivo desde la última llamada.
    pub fn changed(&self) -> bool {
        use std::os::fd::AsRawFd;
        let mut events = [0u8; 1024];
        let mut any = false;
        loop {
            // SAFETY: `events` es válido y mide lo que se dice.
            let read = unsafe {
                libc::read(
                    self.fd.as_raw_fd(),
                    events.as_mut_ptr().cast(),
                    events.len(),
                )
            };
            if read <= 0 {
                return any;
            }
            any = true;
        }
    }
}

/// De "YU12:1280x720@30" saca (1280, 720).
pub(super) fn parse_format(format: &str) -> Option<(usize, usize)> {
    let size = format.trim().strip_prefix("YU12:")?;
    let (width, rest) = size.split_once('x')?;
    let height = rest.split('@').next()?;
    let (width, height) = (width.parse().ok()?, height.parse().ok()?);
    (width > 0 && height > 0 && width <= 8192 && height <= 8192).then_some((width, height))
}

/// Busca una cámara virtual ya creada (no la interna). Prefiere la que creó Ixtli.
pub fn virtual_cam() -> Option<VirtualCam> {
    let mut cams = loopback_cams().0;
    cams.sort_by_key(|(number, cam)| (cam.label != CAM_LABEL, *number));
    cams.into_iter().next().map(|(_, cam)| cam)
}

/// Las cámaras de v4l2loopback (sin la interna), y la interna aparte.
fn loopback_cams() -> (Vec<(u32, VirtualCam)>, Option<VirtualCam>) {
    let Ok(entries) = fs::read_dir("/sys/devices/virtual/video4linux") else {
        return (Vec::new(), None);
    };
    let mut cams = Vec::new();
    let mut internal = None;
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().into_string().ok() else {
            continue;
        };
        let Some(number) = name
            .strip_prefix("video")
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let sysfs = entry.path();
        // "max_openers" solo existe en dispositivos de v4l2loopback.
        if !sysfs.join("max_openers").exists() {
            continue;
        }
        let Ok(label) = fs::read_to_string(sysfs.join("name")) else {
            continue;
        };
        let cam = VirtualCam {
            path: PathBuf::from(format!("/dev/{name}")),
            label: label.trim().to_string(),
            sysfs,
        };
        if cam.label == INTERNAL_LABEL {
            internal = Some(cam);
        } else {
            cams.push((number, cam));
        }
    }
    (cams, internal)
}

/// La cámara virtual interna, si el módulo se cargó con ella.
pub fn internal_cam() -> Option<VirtualCam> {
    loopback_cams().1
}

/// Las opciones del módulo: «Ixtli» y la interna.
fn module_options() -> [String; 4] {
    [
        "devices=2".to_string(),
        format!("video_nr={CAM_NUMBER},{INTERNAL_NUMBER}"),
        format!("card_label={CAM_LABEL},{INTERNAL_LABEL}"),
        "exclusive_caps=1,1".to_string(),
    ]
}

/// Comando para activar la cámara virtual a mano.
pub fn module_command() -> String {
    format!("sudo modprobe v4l2loopback {}", module_options().join(" "))
}

/// Carga el módulo v4l2loopback pidiendo la contraseña con una ventana
/// (pkexec). Si ya estaba cargado sin la cámara interna, lo vuelve a cargar.
pub fn load_module() -> Result<VirtualCam, String> {
    let manual = format!("Actívala a mano con: {}", module_command());
    let modprobe = which("modprobe").ok_or_else(|| format!("No encontré modprobe. {manual}"))?;
    let pkexec = which("pkexec").ok_or_else(|| format!("No encontré pkexec. {manual}"))?;
    let modprobe = modprobe.to_str().unwrap_or("modprobe").to_string();
    let load = format!("{modprobe} v4l2loopback {}", module_options().join(" "));
    let loaded = Path::new("/sys/module/v4l2loopback").exists();
    let script = if loaded {
        format!("{modprobe} -r v4l2loopback && {load}")
    } else {
        load
    };
    match run(pkexec, &["/bin/sh", "-c", &script]) {
        Ok(_) => {}
        // 126: se canceló la ventana. 127: contraseña incorrecta o sin permiso.
        Err(Failure { code: Some(126 | 127), .. }) => {
            return Err("No se dio permiso de administrador para activar la cámara virtual.".into())
        }
        Err(failure) if loaded && failure.message.to_lowercase().contains("in use") => {
            return Err(
                "La cámara virtual está abierta en otro programa. Cierra las videollamadas (o el navegador) e intenta otra vez."
                    .into(),
            )
        }
        Err(failure) => {
            return Err(format!(
                "No se pudo activar la cámara virtual: {}",
                failure.message
            ))
        }
    }
    // El dispositivo tarda un instante en aparecer con sus permisos.
    for _ in 0..20 {
        if let (Some(cam), Some(_)) = (virtual_cam(), internal_cam()) {
            return Ok(cam);
        }
        thread::sleep(Duration::from_millis(100));
    }
    virtual_cam().ok_or_else(|| "El módulo se cargó, pero la cámara virtual no apareció.".into())
}

/// Programas (aparte de Ixtli y scrcpy) que tienen abierta la cámara, por
/// ejemplo el navegador de una videollamada. Sin repetir nombres.
pub fn cam_users(cam: &VirtualCam) -> Vec<String> {
    let me = std::process::id();
    let mut users: Vec<String> = Vec::new();
    let Ok(processes) = fs::read_dir("/proc") else {
        return users;
    };
    for process in processes.flatten() {
        let Some(pid) = process
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == me {
            continue;
        }
        let Ok(fds) = fs::read_dir(process.path().join("fd")) else {
            continue;
        };
        if !fds
            .flatten()
            .any(|fd| fs::read_link(fd.path()).is_ok_and(|target| target == cam.path))
        {
            continue;
        }
        let name = fs::read_to_string(process.path().join("comm"))
            .unwrap_or_default()
            .trim()
            .to_string();
        if name.is_empty() || name == "ixtli" || name == "scrcpy" || users.contains(&name) {
            continue;
        }
        users.push(name);
    }
    users
}
