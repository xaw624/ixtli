//! Consultas al sistema: programas instalados, teléfono y cámara virtual.

use std::io::{self, Read};
use std::process::Stdio;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use crate::config::Facing;
use crate::plat::command;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

pub struct Failure {
    pub code: Option<i32>,
    pub message: String,
    /// El programa no terminó a tiempo y se cerró a la fuerza.
    pub timed_out: bool,
}

/// Ejecuta un programa y devuelve su salida estándar.
pub fn run(bin: impl AsRef<std::ffi::OsStr>, args: &[&str]) -> Result<String, Failure> {
    let bin = bin.as_ref();
    let output = command(bin)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| launch_failure(bin, e))?;
    finish(output)
}

/// Como [`run`], pero si el programa tarda más de `limit` lo cierra. Sirve
/// para adb: con la red caída, sus comandos se pueden quedar esperando.
pub fn run_for(bin: impl AsRef<std::ffi::OsStr>, args: &[&str], limit: Duration) -> Result<String, Failure> {
    finish(output_for(bin.as_ref(), args, limit)?)
}

/// Ejecuta un programa con tiempo límite y devuelve toda su salida, haya
/// terminado bien o no.
fn output_for(bin: &std::ffi::OsStr, args: &[&str], limit: Duration) -> Result<std::process::Output, Failure> {
    let mut child = command(bin)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| launch_failure(bin, e))?;
    // Lee ambas tuberías mientras corre el proceso. La lista de lentes y
    // tamaños puede superar el búfer de la tubería de Windows.
    let collect = |mut pipe: Box<dyn Read + Send>| {
        thread::spawn(move || -> io::Result<Vec<u8>> {
            let mut bytes = Vec::new();
            pipe.read_to_end(&mut bytes)?;
            Ok(bytes)
        })
    };
    let stdout = collect(Box::new(child.stdout.take().unwrap()));
    let stderr = collect(Box::new(child.stderr.take().unwrap()));
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Failure {
                    code: None,
                    message: format!("{} no respondió a tiempo", bin.to_string_lossy()),
                    timed_out: true,
                });
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(launch_failure(bin, e));
            }
        }
    };
    let read = |reader: thread::JoinHandle<io::Result<Vec<u8>>>| {
        reader.join()
            .map_err(|_| io::Error::other("no se pudo leer la salida"))
            .and_then(|result| result)
            .map_err(|e| launch_failure(bin, e))
    };
    Ok(std::process::Output { status, stdout: read(stdout)?, stderr: read(stderr)? })
}

fn launch_failure(bin: &std::ffi::OsStr, error: std::io::Error) -> Failure {
    Failure {
        code: None,
        message: format!("{}: {error}", bin.to_string_lossy()),
        timed_out: false,
    }
}

fn finish(output: std::process::Output) -> Result<String, Failure> {
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if output.status.success() {
        return Ok(stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let message = stderr
        .lines()
        .chain(stdout.lines())
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("terminó con error")
        .to_string();
    Err(Failure {
        code: output.status.code(),
        message,
        timed_out: false,
    })
}

// ---------------------------------------------------------------------------
// Teléfono
// ---------------------------------------------------------------------------

/// Por dónde está conectado el teléfono.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Link {
    #[default]
    Usb,
    Wifi,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Phone {
    /// No hay ningún teléfono con depuración USB conectado.
    #[default]
    Missing,
    /// Conectado, pero falta aceptar el aviso de depuración USB.
    Unauthorized,
    /// Linux no deja usar el dispositivo USB (reglas udev).
    NoPermission,
    Offline,
    Ready {
        serial: String,
        model: String,
        link: Link,
    },
}

impl Phone {
    /// Qué tiene que hacer el usuario para que el teléfono quede listo.
    pub fn advice(&self) -> &'static str {
        match self {
            Phone::Missing => "Conecta tu teléfono por USB y activa la depuración USB.",
            Phone::Unauthorized => {
                "Desbloquea el teléfono y acepta el aviso «¿Permitir depuración USB?»."
            }
            Phone::NoPermission => {
                "El sistema no tiene permiso para usar el teléfono por USB. Desconéctalo y vuelve a conectarlo."
            }
            Phone::Offline => "El teléfono no responde. Desconéctalo y vuelve a conectarlo.",
            Phone::Ready { .. } => "Teléfono listo.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceState {
    Ready,
    Unauthorized,
    NoPermission,
    Offline,
    Other,
}

/// Un renglón de `adb devices -l`.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub serial: String,
    pub state: DeviceState,
    pub model: String,
    pub link: Link,
}

/// Los dispositivos que ve adb. Vacío si adb no responde.
pub fn devices() -> Vec<Device> {
    run_for("adb", &["devices", "-l"], Duration::from_secs(5))
        .map(|output| parse_devices(&output))
        .unwrap_or_default()
}

pub fn phone() -> Phone {
    pick(&devices())
}

#[cfg(windows)]
pub fn detect_phone() -> Result<Phone, Failure> {
    run_for("adb", &["devices", "-l"], Duration::from_secs(5))
        .map(|output| pick(&parse_devices(&output)))
}

/// Interpreta la salida de `adb devices -l`.
fn parse_devices(output: &str) -> Vec<Device> {
    output
        .lines()
        .skip_while(|line| !line.starts_with("List of devices"))
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let serial = fields.next()?.to_string();
            let state = match fields.next()? {
                "device" => DeviceState::Ready,
                "unauthorized" => DeviceState::Unauthorized,
                // "no permissions (...)" se parte en "no" y lo demás.
                "no" => DeviceState::NoPermission,
                "offline" | "authorizing" | "connecting" => DeviceState::Offline,
                _ => DeviceState::Other,
            };
            let rest: Vec<&str> = fields.collect();
            let model = rest
                .iter()
                .find_map(|field| field.strip_prefix("model:"))
                .unwrap_or("Android")
                .replace('_', "-");
            // ADB para Windows puede omitir el campo usb: incluso por cable.
            let usb = rest.iter().any(|field| field.starts_with("usb:"))
                || (cfg!(windows)
                    && !serial.contains(':')
                    && !serial.ends_with("._adb-tls-connect._tcp")
                    && !serial.starts_with("emulator-"));
            let link = if usb {
                Link::Usb
            } else {
                Link::Wifi
            };
            Some(Device { serial, state, model, link })
        })
        .collect()
}

/// Elige el teléfono que se va a usar. Si el mismo teléfono aparece por USB y
/// por WiFi se prefiere el cable, que es más rápido y estable. Si no hay
/// ninguno listo, devuelve el problema del que sí esté conectado.
///
/// Un teléfono por WiFi que no responde no cuenta como problema: adb lo
/// sigue intentando y Ixtli lo reconecta solo.
pub fn pick(devices: &[Device]) -> Phone {
    let ready = |link| {
        devices
            .iter()
            .find(|device| device.state == DeviceState::Ready && device.link == link)
    };
    if let Some(device) = ready(Link::Usb).or_else(|| ready(Link::Wifi)) {
        return Phone::Ready {
            serial: device.serial.clone(),
            model: device.model.clone(),
            link: device.link,
        };
    }
    let mut found = Phone::Missing;
    for device in devices {
        match device.state {
            DeviceState::Unauthorized => found = Phone::Unauthorized,
            DeviceState::NoPermission if found == Phone::Missing => found = Phone::NoPermission,
            DeviceState::Offline if found == Phone::Missing && device.link == Link::Usb => {
                found = Phone::Offline
            }
            _ => {}
        }
    }
    found
}

// ---------------------------------------------------------------------------
// Conexión por WiFi
// ---------------------------------------------------------------------------

/// Puerto en el que el teléfono escucha a adb por la red.
const WIFI_PORT: u16 = 5555;

/// Pasa a WiFi un teléfono conectado por USB: lee su IP, le pide a adb que
/// escuche por la red y se conecta. Devuelve la dirección (`IP:puerto`).
pub fn wifi_enable(serial: &str) -> Result<String, String> {
    let addresses = run_for(
        "adb",
        &["-s", serial, "shell", "ip -o -f inet addr show"],
        Duration::from_secs(5),
    )
    .map_err(|failure| format!("No pude leer la red del teléfono: {}", failure.message))?;
    let ip = parse_wifi_ip(&addresses)
        .ok_or("El teléfono no está conectado a una red WiFi. Conéctalo a la misma red que esta computadora.")?;
    let port = WIFI_PORT.to_string();
    run_for("adb", &["-s", serial, "tcpip", &port], Duration::from_secs(10))
        .map_err(|failure| format!("El teléfono no aceptó la conexión por WiFi: {}", failure.message))?;
    let addr = format!("{ip}:{WIFI_PORT}");
    // adb se reinicia en el teléfono para escuchar por la red: tarda un poco.
    let mut last = String::new();
    for _ in 0..5 {
        thread::sleep(Duration::from_millis(800));
        match wifi_connect(&addr) {
            Ok(()) => return Ok(addr),
            Err(problem) => last = problem,
        }
    }
    Err(last)
}

/// Se conecta a un teléfono que ya estuvo por WiFi.
pub fn wifi_connect(addr: &str) -> Result<(), String> {
    // Si adb lo tiene como "sin respuesta", hay que soltarlo para reintentar.
    if devices()
        .iter()
        .any(|device| device.serial == addr && device.state != DeviceState::Ready)
    {
        wifi_disconnect(addr);
    }
    let reply = run_for("adb", &["connect", addr], Duration::from_secs(5)).map_err(|failure| {
        if failure.timed_out {
            explain_connect("timed out")
        } else {
            explain_connect(&failure.message)
        }
    })?;
    let lower = reply.to_lowercase();
    if !lower.contains("connected to") || lower.contains("failed") || lower.contains("cannot") {
        return Err(explain_connect(&reply));
    }
    // Ya conectado: espera a que adb lo marque como listo.
    for _ in 0..10 {
        match devices().iter().find(|device| device.serial == addr).map(|device| device.state) {
            Some(DeviceState::Ready) => return Ok(()),
            Some(DeviceState::Unauthorized) => {
                return Err("Desbloquea el teléfono y acepta el aviso de depuración.".into())
            }
            _ => thread::sleep(Duration::from_millis(200)),
        }
    }
    Err(explain_connect("timed out"))
}

pub fn wifi_disconnect(addr: &str) {
    let _ = run_for("adb", &["disconnect", addr], Duration::from_secs(3));
}

/// El teléfono sigue respondiendo (sirve para notar que se cayó la red).
pub fn reachable(serial: &str) -> bool {
    run_for("adb", &["-s", serial, "shell", "echo", "ok"], Duration::from_secs(3))
        .is_ok_and(|output| output.trim() == "ok")
}

/// De `ip -o -f inet addr show` saca la IP de la red WiFi. Prefiere `wlan*`;
/// si el teléfono comparte su propia red (zona WiFi), usa esa.
fn parse_wifi_ip(output: &str) -> Option<String> {
    let mut found: Vec<(u8, String)> = output
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let interface = fields.nth(1)?;
            fields.find(|field| *field == "inet")?;
            let ip = fields.next()?.split('/').next()?.to_string();
            let rank = if interface.starts_with("wlan") {
                0
            } else if interface.contains("wlan") || interface.starts_with("ap") {
                1
            } else {
                return None;
            };
            Some((rank, ip))
        })
        .collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().next().map(|(_, ip)| ip)
}

// ---------------------------------------------------------------------------
// Depuración inalámbrica (Android 11 o más nuevo)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MdnsKind {
    /// El teléfono está esperando que lo vinculen.
    Pairing,
    /// Un teléfono con la depuración inalámbrica encendida.
    Connect,
    Other,
}

/// Un servicio que adb encontró en la red.
#[derive(Clone, Debug, PartialEq)]
pub struct MdnsService {
    pub name: String,
    pub kind: MdnsKind,
    /// `IP:puerto`.
    pub addr: String,
}

/// Lo que los teléfonos anuncian en la red (mDNS). Ixtli busca por su cuenta,
/// porque el adb de Debian viene sin esa búsqueda; también se suma lo que vea
/// un adb que sí la tenga (el de Google).
pub fn mdns_services() -> Vec<MdnsService> {
    let mut services = Vec::new();
    if let Some(browser) = browser() {
        // Recién encendida, la búsqueda tarda un momento en oír las respuestas.
        if let Some(wait) = FIRST_ANSWERS.checked_sub(browser.started.elapsed()) {
            thread::sleep(wait);
        }
        services = browser.services.lock().map(|list| list.clone()).unwrap_or_default();
    }
    let from_adb = run_for("adb", &["mdns", "services"], Duration::from_secs(4))
        .map(|output| parse_mdns(&output))
        .unwrap_or_default();
    for service in from_adb {
        if !services.contains(&service) {
            services.push(service);
        }
    }
    services
}

const CONNECT_TYPE: &str = "_adb-tls-connect._tcp.local.";
const PAIRING_TYPE: &str = "_adb-tls-pairing._tcp.local.";
/// Cuánto se espera la primera vez a que contesten los teléfonos.
const FIRST_ANSWERS: Duration = Duration::from_millis(1500);

/// La búsqueda en la red: se enciende la primera vez que hace falta y sigue
/// escuchando mientras Ixtli esté abierto.
struct Browser {
    _daemon: mdns_sd::ServiceDaemon,
    services: std::sync::Arc<Mutex<Vec<MdnsService>>>,
    started: Instant,
}

fn browser() -> Option<&'static Browser> {
    static BROWSER: std::sync::OnceLock<Option<Browser>> = std::sync::OnceLock::new();
    BROWSER
        .get_or_init(|| {
            let daemon = mdns_sd::ServiceDaemon::new().ok()?;
            let services = std::sync::Arc::new(Mutex::new(Vec::new()));
            for (kind_name, kind) in [(CONNECT_TYPE, MdnsKind::Connect), (PAIRING_TYPE, MdnsKind::Pairing)] {
                let events = daemon.browse(kind_name).ok()?;
                let services = std::sync::Arc::clone(&services);
                thread::spawn(move || {
                    while let Ok(event) = events.recv() {
                        let Ok(mut list) = services.lock() else { return };
                        match event {
                            mdns_sd::ServiceEvent::ServiceResolved(info) => {
                                let name = instance_name(info.get_fullname(), kind_name);
                                let ips: Vec<std::net::Ipv4Addr> = info.get_addresses_v4().into_iter().collect();
                                remember_service(&mut list, kind, &name, &ips, info.get_port());
                            }
                            mdns_sd::ServiceEvent::ServiceRemoved(_, fullname) => {
                                let name = instance_name(&fullname, kind_name);
                                list.retain(|service| !(service.kind == kind && service.name == name));
                            }
                            _ => {}
                        }
                    }
                });
            }
            Some(Browser { _daemon: daemon, services, started: Instant::now() })
        })
        .as_ref()
}

/// De «adb-ZY32-AbCd._adb-tls-connect._tcp.local.» saca «adb-ZY32-AbCd».
fn instance_name(fullname: &str, kind_name: &str) -> String {
    fullname.strip_suffix(kind_name).unwrap_or(fullname).trim_end_matches('.').to_string()
}

/// Guarda lo que anunció un teléfono, en lugar de lo que había anunciado antes
/// con ese nombre. Las direcciones de la red de casa van antes que las de una
/// VPN (100.64.0.0/10, como Tailscale).
fn remember_service(list: &mut Vec<MdnsService>, kind: MdnsKind, name: &str, ips: &[std::net::Ipv4Addr], port: u16) {
    list.retain(|service| !(service.kind == kind && service.name == name));
    let mut ips = ips.to_vec();
    ips.sort_by_key(|ip| (!ip.is_private(), *ip));
    for ip in ips {
        list.push(MdnsService { name: name.to_string(), kind, addr: format!("{ip}:{port}") });
    }
}

/// Interpreta `adb mdns services`: «nombre  tipo  IP:puerto» por renglón.
fn parse_mdns(output: &str) -> Vec<MdnsService> {
    let mut services: Vec<MdnsService> = output
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let [name, kind, addr] = fields[..] else { return None };
            let (ip, port) = addr.rsplit_once(':')?;
            port.parse::<u16>().ok()?;
            ip.trim_matches(['[', ']']).parse::<std::net::IpAddr>().ok()?;
            let kind = if kind.contains("_adb-tls-pairing") {
                MdnsKind::Pairing
            } else if kind.contains("_adb-tls-connect") {
                MdnsKind::Connect
            } else {
                MdnsKind::Other
            };
            Some(MdnsService { name: name.to_string(), kind, addr: addr.to_string() })
        })
        .collect();
    // Las direcciones IPv4 primero: son las que adb maneja sin problema.
    services.sort_by_key(|service| service.addr.matches(':').count() > 1);
    services
}

/// Vincula el teléfono con la contraseña del código QR. Devuelve el nombre
/// con el que el teléfono se anuncia en la red de ahí en adelante.
pub fn pair(addr: &str, password: &str) -> Result<String, String> {
    let reply = run_for("adb", &["pair", addr, password], Duration::from_secs(20)).map_err(|failure| {
        if failure.timed_out {
            "El teléfono no terminó de vincularse. Intenta otra vez.".to_string()
        } else {
            explain_pair(&failure.message)
        }
    })?;
    parse_pair(&reply).ok_or_else(|| explain_pair(&reply))
}

/// De «Successfully paired to 192.168.1.5:37123 [guid=adb-ZY32-AbCd]» saca el guid.
fn parse_pair(output: &str) -> Option<String> {
    let line = output.lines().find(|line| line.contains("Successfully paired"))?;
    let guid = line.split("guid=").nth(1)?.trim_end_matches(|c: char| c == ']' || c.is_whitespace());
    Some(guid.to_string()).filter(|guid| !guid.is_empty())
}

fn explain_pair(raw: &str) -> String {
    if raw.to_lowercase().contains("password") {
        "El teléfono rechazó el código. Genera otro e intenta de nuevo.".into()
    } else {
        format!("No se pudo vincular el teléfono: {}", raw.trim())
    }
}

/// Texto al azar para el código QR (sin letras que se confundan).
pub fn random_text(length: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut bytes = vec![0u8; length];
    getrandom::fill(&mut bytes).expect("No pude generar el código de vinculación");
    bytes
        .iter()
        .map(|byte| ALPHABET[*byte as usize % ALPHABET.len()] as char)
        .collect()
}

/// El texto tiene forma de `IP:puerto` (lo único que se le pasa a adb).
pub fn valid_addr(text: &str) -> bool {
    text.rsplit_once(':').is_some_and(|(ip, port)| {
        port.parse::<u16>().is_ok() && ip.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok()
    })
}

/// Traduce lo que dice `adb connect` cuando no se pudo conectar.
fn explain_connect(raw: &str) -> String {
    let lower = raw.to_lowercase();
    if lower.contains("refused") {
        "El teléfono no está escuchando por WiFi (pasa al reiniciarlo). Conéctalo por USB una vez y presiona «Conectar por WiFi».".into()
    } else if lower.contains("timed out")
        || lower.contains("no route")
        || lower.contains("unreachable")
        || lower.contains("host is down")
    {
        "No encuentro el teléfono en la red. Revisa que el teléfono y esta computadora estén en la misma red WiFi.".into()
    } else if lower.contains("authenticate") {
        "Desbloquea el teléfono y acepta el aviso de depuración.".into()
    } else {
        format!("No se pudo conectar por WiFi: {}", raw.trim())
    }
}

/// Cuánto está girado el teléfono, en cuartos de vuelta (0 = vertical).
///
/// Usa el sensor de orientación de Android, que solo está activo con el giro
/// automático encendido y la pantalla prendida. Si no, devuelve `None`.
pub fn phone_rotation(serial: &str) -> Option<u8> {
    let output = run_for(
        "adb",
        &["-s", serial, "shell", "dumpsys window | grep -A12 WindowOrientationListener"],
        Duration::from_secs(3),
    )
    .ok()?;
    parse_rotation(&output)
}

fn parse_rotation(dump: &str) -> Option<u8> {
    let value = |key: &str| {
        dump.lines()
            .find_map(|line| line.trim().strip_prefix(key)?.strip_prefix('='))
    };
    if value("mEnabled")? != "true" {
        return None;
    }
    // Android escribe "ROTATION_90" o el número de cuartos de vuelta.
    let quarters = |text: &str| -> Option<u8> {
        let text = text.trim();
        match text.strip_prefix("ROTATION_") {
            Some(degrees) => Some((degrees.parse::<u16>().ok()? / 90) as u8),
            None => text.parse::<u8>().ok(),
        }
        .filter(|quarters| *quarters < 4)
    };
    // La propuesta del sensor es lo más reciente; vale -1 mientras no cambia.
    value("mProposedRotation")
        .and_then(quarters)
        .or_else(|| value("mCurrentRotation").and_then(quarters))
}

/// Reinicia el servidor de adb. Suele destrabar un teléfono que sigue
/// "sin autorizar" después de aceptar el aviso.
pub fn restart_adb() {
    let _ = run("adb", &["kill-server"]);
    let _ = run("adb", &["start-server"]);
}

// ---------------------------------------------------------------------------
// Cámaras del teléfono
// ---------------------------------------------------------------------------

/// Una cámara del teléfono, según `scrcpy --list-camera-sizes`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhoneCamera {
    /// Número para `scrcpy --camera-id`.
    pub id: String,
    /// `None` si es externa o de un tipo que Ixtli no usa.
    pub facing: Option<Facing>,
    /// Tamaño del sensor, en píxeles.
    pub sensor: Option<(u32, u32)>,
    /// Cuadros por segundo que acepta (`fps=[15, 24, 30]`).
    pub fps: Vec<u16>,
    /// Tamaños de captura válidos, como los escribe scrcpy (ancho × alto).
    pub sizes: Vec<(u32, u32)>,
}

impl PhoneCamera {
    /// Megapíxeles del sensor, para distinguir un lente de otro.
    pub fn megapixels(&self) -> Option<u32> {
        let (w, h) = self.sensor?;
        Some(((u64::from(w) * u64::from(h) + 500_000) / 1_000_000) as u32)
    }
}

/// Las cámaras del teléfono. Preguntar tarda un par de segundos (scrcpy
/// copia su servidor al teléfono), así que la respuesta se guarda mientras
/// Ixtli siga abierto. `None` si no se pudo saber.
///
/// Si dos hilos preguntan a la vez, el segundo espera la respuesta del
/// primero en lugar de abrir otro scrcpy.
pub fn phone_cameras(serial: &str) -> Option<Vec<PhoneCamera>> {
    static KNOWN: Mutex<Vec<(String, Vec<PhoneCamera>)>> = Mutex::new(Vec::new());
    let mut known = KNOWN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((_, cameras)) = known.iter().find(|(id, _)| id == serial) {
        return Some(cameras.clone());
    }
    #[cfg(target_os = "linux")]
    let _turn = scrcpy_turn();
    let output = output_for(
        std::ffi::OsStr::new("scrcpy"),
        &["-s", serial, "--list-camera-sizes"],
        Duration::from_secs(15),
    )
    .ok()?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let cameras = parse_cameras(&text);
    if cameras.is_empty() {
        return None;
    }
    known.push((serial.to_string(), cameras.clone()));
    Some(cameras)
}

/// Lee la lista de scrcpy:
///
/// ```text
/// [server] INFO: List of cameras:
///     --camera-id=0    (back, 4000x3000, fps=[15, 24, 30])
///         - 1920x1080
///         - 1280x720
///       High speed capture (--camera-high-speed):
///         - 1920x1080 (fps=[120])
/// ```
///
/// Los tamaños de alta velocidad no sirven sin `--camera-high-speed`, así
/// que se ignoran.
fn parse_cameras(text: &str) -> Vec<PhoneCamera> {
    let mut cameras: Vec<PhoneCamera> = Vec::new();
    let mut high_speed = false;
    for line in text.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("--camera-id=") {
            let id = rest.split_whitespace().next().unwrap_or("").to_string();
            let details = rest.split_once('(').map(|(_, d)| d).unwrap_or("");
            let mut fields = details.split(',').map(str::trim);
            let facing = match fields.next() {
                Some("front") => Some(Facing::Front),
                Some("back") => Some(Facing::Back),
                _ => None,
            };
            let sensor = fields.next().and_then(|size| {
                let (w, h) = size.trim_end_matches(')').split_once('x')?;
                Some((w.parse().ok()?, h.parse().ok()?))
            });
            let fps = details
                .split_once("fps=[")
                .and_then(|(_, list)| list.split_once(']'))
                .map(|(list, _)| list.split(',').filter_map(|n| n.trim().parse().ok()).collect())
                .unwrap_or_default();
            cameras.push(PhoneCamera { id, facing, sensor, fps, sizes: Vec::new() });
            high_speed = false;
        } else if line.starts_with("High speed") {
            high_speed = true;
        } else if let (Some(size), Some(camera), false) = (line.strip_prefix("- "), cameras.last_mut(), high_speed) {
            if let Some((w, h)) = size.trim().split_once('x') {
                if let (Ok(w), Ok(h)) = (w.parse(), h.parse()) {
                    camera.sizes.push((w, h));
                }
            }
        }
    }
    cameras
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn notices_when_a_file_is_opened() {
        use std::fs;
        let path = std::env::temp_dir().join(format!("ixtli-abrir-{}", std::process::id()));
        fs::write(&path, b"x").unwrap();
        let watch = OpenWatch::new(&path).unwrap();
        assert!(!watch.changed());
        drop(fs::File::open(&path).unwrap());
        assert!(watch.changed());
        assert!(!watch.changed());
        let _ = fs::remove_file(&path);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn version() {
        use super::linux::scrcpy_version;
        assert_eq!(
            scrcpy_version("scrcpy 3.3.4 <https://github.com/Genymobile/scrcpy>\n"),
            Some((3, 3, "3.3.4".to_string()))
        );
        assert_eq!(scrcpy_version("scrcpy v2.4\n"), Some((2, 4, "2.4".to_string())));
        assert_eq!(scrcpy_version("scrcpy 1.25"), Some((1, 25, "1.25".to_string())));
        assert_eq!(scrcpy_version("otra cosa"), None);
    }

    #[test]
    fn camera_list() {
        let text = "\
[server] INFO: List of cameras:
    --camera-id=0    (back, 4000x3000, fps=[15, 24, 30])
        - 1920x1080
        - 1280x720
        - 864x480
      High speed capture (--camera-high-speed):
        - 1280x720 (fps=[120, 240])
    --camera-id=1    (front, 3264x2448, fps=[15, 30])
        - 1280x720
        - 640x480
    --camera-id=2    (external, 1920x1080)
        (none)
";
        let cameras = parse_cameras(text);
        assert_eq!(cameras.len(), 3);
        assert_eq!(cameras[0].id, "0");
        assert_eq!(cameras[0].sensor, Some((4000, 3000)));
        assert_eq!(cameras[0].megapixels(), Some(12));
        assert_eq!(cameras[2].id, "2");
        assert_eq!(cameras[2].sensor, Some((1920, 1080)));
        assert_eq!(cameras[0].facing, Some(Facing::Back));
        assert_eq!(cameras[0].fps, vec![15, 24, 30]);
        assert_eq!(cameras[0].sizes, vec![(1920, 1080), (1280, 720), (864, 480)]);
        assert_eq!(cameras[1].facing, Some(Facing::Front));
        assert_eq!(cameras[1].sizes, vec![(1280, 720), (640, 480)]);
        assert_eq!(cameras[2].facing, None);
        assert!(cameras[2].fps.is_empty() && cameras[2].sizes.is_empty());
        assert!(parse_cameras("ERROR: Could not find any ADB device").is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn video_format() {
        use super::linux::parse_format;
        assert_eq!(parse_format("YU12:720x1280@30\n"), Some((720, 1280)));
        assert_eq!(parse_format("YUYV:640x480@30"), None);
        assert_eq!(parse_format(""), None);
    }

    fn phone_from(output: &str) -> Phone {
        pick(&parse_devices(output))
    }

    #[test]
    fn device_ready() {
        let output = "List of devices attached\n\
            ABC123                 device usb:1-3 product:a57x model:SM_A576B device:a57x transport_id:1\n\n";
        assert_eq!(
            phone_from(output),
            Phone::Ready {
                serial: "ABC123".into(),
                model: "SM-A576B".into(),
                link: Link::Usb,
            }
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_adb_may_omit_usb_location() {
        let output = "List of devices attached\r\n\
            adb-ABC123-xy._adb-tls-connect._tcp device model:Pixel_8 transport_id:1\r\n\
            ABC123 device model:Pixel_8 transport_id:2\r\n";
        assert_eq!(parse_devices(output)[0].link, Link::Wifi);
        assert_eq!(parse_devices(output)[1].link, Link::Usb);
        assert!(matches!(phone_from(output), Phone::Ready { link: Link::Usb, .. }));
        assert_eq!(
            phone_from("List of devices attached\r\nABC123 unauthorized transport_id:1\r\n"),
            Phone::Unauthorized,
        );
    }

    #[test]
    fn device_problems() {
        assert_eq!(phone_from("List of devices attached\n\n"), Phone::Missing);
        assert_eq!(
            phone_from("List of devices attached\nABC123  unauthorized usb:1-3 transport_id:1\n"),
            Phone::Unauthorized
        );
        assert_eq!(
            phone_from("List of devices attached\nABC123  no permissions (user in plugdev group; are your udev rules wrong?); see [http://developer.android.com/tools/device.html]\n"),
            Phone::NoPermission
        );
        assert_eq!(
            phone_from("List of devices attached\nABC123  offline usb:1-3\n"),
            Phone::Offline
        );
    }

    #[test]
    fn usb_wins_over_wifi() {
        let output = "List of devices attached\n\
            192.168.1.75:5555      device product:a57x model:SM_A576B device:a57x transport_id:4\n\
            ABC123                 device usb:1-3 product:a57x model:SM_A576B device:a57x transport_id:3\n";
        assert_eq!(
            phone_from(output),
            Phone::Ready {
                serial: "ABC123".into(),
                model: "SM-A576B".into(),
                link: Link::Usb,
            }
        );
        let wifi_only = "List of devices attached\n\
            192.168.1.75:5555      device product:a57x model:SM_A576B device:a57x transport_id:4\n";
        assert_eq!(
            phone_from(wifi_only),
            Phone::Ready {
                serial: "192.168.1.75:5555".into(),
                model: "SM-A576B".into(),
                link: Link::Wifi,
            }
        );
        // Un teléfono por WiFi sin respuesta no es un problema que mostrar.
        assert_eq!(
            phone_from("List of devices attached\n192.168.1.75:5555  offline transport_id:4\n"),
            Phone::Missing
        );
    }

    #[test]
    fn wifi_ip() {
        let output = "1: lo    inet 127.0.0.1/8 scope host lo\\       valid_lft forever preferred_lft forever\n\
            12: rmnet_data0    inet 10.45.2.9/30 scope global rmnet_data0\\       valid_lft forever\n\
            30: wlan0    inet 192.168.1.75/24 brd 192.168.1.255 scope global wlan0\\       valid_lft forever\n";
        assert_eq!(parse_wifi_ip(output).as_deref(), Some("192.168.1.75"));
        let hotspot = "31: swlan0    inet 10.180.33.1/24 scope global swlan0\n";
        assert_eq!(parse_wifi_ip(hotspot).as_deref(), Some("10.180.33.1"));
        assert_eq!(parse_wifi_ip("1: lo    inet 127.0.0.1/8 scope host lo\n"), None);
    }

    #[test]
    fn mdns_own_search() {
        assert_eq!(instance_name("adb-ZY32-AbCd._adb-tls-connect._tcp.local.", CONNECT_TYPE), "adb-ZY32-AbCd");
        assert_eq!(instance_name("ixtli-k3m9px._adb-tls-pairing._tcp.local.", PAIRING_TYPE), "ixtli-k3m9px");
        let mut list = Vec::new();
        let vpn = std::net::Ipv4Addr::new(100, 91, 2, 3);
        let home = std::net::Ipv4Addr::new(192, 168, 1, 101);
        remember_service(&mut list, MdnsKind::Connect, "adb-ZY32-AbCd", &[vpn, home], 37211);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].addr, "192.168.1.101:37211");
        // Un anuncio nuevo del mismo teléfono reemplaza al anterior.
        remember_service(&mut list, MdnsKind::Connect, "adb-ZY32-AbCd", &[home], 40001);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].addr, "192.168.1.101:40001");
        remember_service(&mut list, MdnsKind::Pairing, "ixtli-k3m9px", &[home], 41875);
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn mdns_list() {
        let output = "List of discovered mdns services\n\
            adb-ZY32JG58TH-AbCdEf\t_adb-tls-connect._tcp\t192.168.1.101:37211\n\
            ixtli-k3m9px\t_adb-tls-pairing._tcp\t192.168.1.101:41875\n\
            adb-ZY32JG58TH-AbCdEf\t_adb-tls-connect._tcp\tfe80::1:37211\n\
            basura\n";
        let services = parse_mdns(output);
        assert_eq!(services.len(), 3);
        assert_eq!(services[0].kind, MdnsKind::Connect);
        assert_eq!(services[0].addr, "192.168.1.101:37211");
        assert_eq!(services[1].name, "ixtli-k3m9px");
        assert_eq!(services[1].kind, MdnsKind::Pairing);
        assert_eq!(services[2].addr, "fe80::1:37211");
    }

    #[test]
    fn pair_reply() {
        assert_eq!(
            parse_pair("Successfully paired to 192.168.1.101:41875 [guid=adb-ZY32JG58TH-AbCdEf]\n").as_deref(),
            Some("adb-ZY32JG58TH-AbCdEf")
        );
        assert_eq!(parse_pair("Failed: Wrong password or connection was dropped.\n"), None);
        assert!(explain_pair("Failed: Wrong password or connection was dropped.").contains("código"));
        let text = random_text(10);
        assert_eq!(text.len(), 10);
        assert!(text.chars().all(|c| c.is_ascii_alphanumeric()));
    }

    #[test]
    fn connect_errors() {
        assert!(explain_connect("failed to connect to '192.168.1.75:5555': Connection refused").contains("USB"));
        assert!(explain_connect("cannot connect to 192.168.1.75:5555: No route to host (113)").contains("misma red"));
        assert!(explain_connect("timed out").contains("misma red"));
    }

    #[test]
    fn rotation_from_sensor() {
        let off = "    WindowOrientationListener\n      mEnabled=false\n      mCurrentRotation=ROTATION_0\n";
        assert_eq!(parse_rotation(off), None);
        let steady = "    WindowOrientationListener\n      mEnabled=true\n      mCurrentRotation=ROTATION_90\n        mProposedRotation=-1\n";
        assert_eq!(parse_rotation(steady), Some(1));
        let turning = "      mEnabled=true\n      mCurrentRotation=ROTATION_0\n        mProposedRotation=3\n";
        assert_eq!(parse_rotation(turning), Some(3));
        assert_eq!(parse_rotation("nada"), None);
    }

    #[test]
    fn ready_device_wins() {
        let output = "* daemon started successfully\n\
            List of devices attached\n\
            AAA  unauthorized usb:1-1\n\
            BBB  device usb:1-2 model:Pixel_8\n";
        assert_eq!(
            phone_from(output),
            Phone::Ready {
                serial: "BBB".into(),
                model: "Pixel-8".into(),
                link: Link::Usb,
            }
        );
    }
}
