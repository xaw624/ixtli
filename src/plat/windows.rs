use std::ffi::OsStr;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use iced::widget::{column, horizontal_space, image, row, slider, text, text_input, toggler};
use iced::{Alignment, Element, Length, Size, Subscription, Task};

use super::windows_camera::{Event as VideoEvent, Video, PREVIEW_EVERY};
use super::windows_audio::DRIVER_URL;
use super::windows_diagnostics::{Diagnostic, Issue};
use super::windows_update::{self, Check, Donation, Installer};
use crate::config::{self, Aspect, Facing, Options, Quality, Remembered, Rotation};
use crate::interface::{
    self, form_button, small_button, Power, AMBER, BOLD, DESKTOP_LAYOUT, GRAY, JADE, MUTED,
    RED, WINDOW_WIDTH,
};
use crate::pairing::{self, Pairing, Progress};
use crate::sys::{self, Link, Phone, PhoneCamera};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

type Handle = *mut std::ffi::c_void;

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(attributes: Handle, initial_owner: i32, name: *const u16) -> Handle;
    fn CloseHandle(handle: Handle) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(window: Handle, message: *const u16, title: *const u16, style: u32) -> i32;
}

struct Instance(Handle);

impl Instance {
    fn open() -> std::io::Result<Option<Self>> {
        let name: Vec<u16> = "Local\\Ixtli.Windows.App.v1\0".encode_utf16().collect();
        // SAFETY: Windows recibe un nombre terminado en cero y atributos por defecto.
        let handle = unsafe { CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr()) };
        let error = std::io::Error::last_os_error();
        if handle.is_null() {
            return Err(error);
        }
        let instance = Self(handle);
        Ok((error.raw_os_error() != Some(183)).then_some(instance))
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: este objeto es el único dueño del handle devuelto por Windows.
        unsafe { CloseHandle(self.0) };
    }
}

fn notice(message: &str) {
    let message: Vec<_> = message.encode_utf16().chain([0]).collect();
    let title: Vec<_> = "Ixtli\0".encode_utf16().collect();
    // SAFETY: ambos textos están terminados en cero y viven hasta que cierra el aviso.
    unsafe { MessageBoxW(std::ptr::null_mut(), message.as_ptr(), title.as_ptr(), 0x40) };
}

pub(crate) fn tool_path(name: &str) -> Option<PathBuf> {
    let beside_exe = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(name)));
    let path = std::env::var_os("PATH").unwrap_or_default();
    beside_exe
        .into_iter()
        .chain(std::env::split_paths(&path).map(|dir| dir.join(name)))
        .find(|candidate| candidate.is_absolute() && candidate.is_file())
}

pub fn command(bin: &OsStr) -> Command {
    let program = match bin.to_str() {
        Some("adb") => Some("adb.exe"),
        Some("ffmpeg") => Some("ffmpeg.exe"),
        Some("scrcpy") => Some("scrcpy.exe"),
        _ => None,
    };
    let mut command = if let Some(name) = program {
        // No se busca en el directorio de trabajo: puede ser una carpeta ajena.
        let path = tool_path(name).unwrap_or_else(|| {
            std::env::current_exe()
                .unwrap_or_else(|_| PathBuf::from(r"C:\ixtli.exe"))
                .with_file_name(name)
        });
        Command::new(path)
    } else {
        Command::new(bin)
    };
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

pub fn config_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

pub fn run(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        None => {
            let instance = match Instance::open() {
                Ok(Some(instance)) => instance,
                Ok(None) => {
                    notice("Ixtli ya está abierto. Usa la ventana que tienes abierta.");
                    return ExitCode::SUCCESS;
                }
                Err(error) => {
                    notice(&format!("No pude iniciar Ixtli: {error}"));
                    return ExitCode::FAILURE;
                }
            };
            let installer = Arc::new(Mutex::new(None::<Installer>));
            let pending = installer.clone();
            let result = iced::application("Ixtli", App::update, App::view)
                .theme(|_| interface::theme())
                .subscription(App::subscription)
                .window(iced::window::Settings {
                    size: Size::new(WINDOW_WIDTH, 640.0),
                    min_size: Some(Size::new(440.0, 480.0)),
                    icon: iced::window::icon::from_file_data(
                        include_bytes!("../../assets/ixtli-windows.png"), None,
                    ).ok(),
                    ..Default::default()
                })
                .run_with(move || {
                    let mut app = App::new(pending);
                    let task = Task::batch([app.probe(), app.check_updates()]);
                    (app, task)
                });
            if let Err(error) = result {
                eprintln!("{error}");
                return ExitCode::FAILURE;
            }
            drop(instance);
            if let Some(installer) = installer.lock().unwrap().take() {
                if let Err(error) = installer.launch() {
                    notice(&error);
                    return ExitCode::FAILURE;
                }
            }
            ExitCode::SUCCESS
        }
        Some("--version" | "-V") => {
            println!("ixtli {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("estado") => match phone_status() {
            Ok(phone @ Phone::Ready { .. }) => {
                println!("{}", describe(&Ok(phone)));
                ExitCode::SUCCESS
            }
            other => {
                eprintln!("{}", describe(&other));
                ExitCode::FAILURE
            }
        },
        Some("actualizaciones") => match windows_update::check() {
            Ok(Check::Current) => { println!("Ixtli está al día."); ExitCode::SUCCESS }
            Ok(Check::NoRelease) => { println!("Todavía no hay una publicación estable."); ExitCode::SUCCESS }
            Ok(Check::Available(release)) => { println!("Ixtli {} disponible.", release.version()); ExitCode::SUCCESS }
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        },
        Some("--help" | "-h") => {
            println!("Ixtli para Windows\n  ixtli                  Abre la ventana\n  ixtli estado           Detecta el teléfono\n  ixtli actualizaciones  Consulta GitHub Releases\n  ixtli --version");
            ExitCode::SUCCESS
        }
        Some(_) => {
            eprintln!("Opción no disponible en Windows. Usa ixtli --help.");
            ExitCode::FAILURE
        }
    }
}

fn phone_status() -> Result<Phone, Diagnostic> {
    if tool_path("adb.exe").is_none() {
        return Err(Diagnostic::new(Issue::MissingAdb));
    }
    sys::detect_phone().map_err(Diagnostic::adb)
}

fn describe(status: &Result<Phone, Diagnostic>) -> String {
    match status {
        Ok(Phone::Ready { model, link, .. }) => {
            let connection = if *link == Link::Usb { "USB" } else { "WiFi" };
            format!("{model} conectado por {connection}")
        }
        Ok(phone) => phone.advice().into(),
        Err(problem) => match &problem.detail {
            Some(detail) => format!("{} — {detail}", problem.issue.guidance().0),
            None => problem.issue.guidance().0.into(),
        },
    }
}

fn background<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    done: impl Fn(Option<T>) -> Message + Send + 'static,
) -> Task<Message> {
    let (send, receive) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = send.send(work());
    });
    Task::perform(receive, move |result| done(result.ok()))
}

struct App {
    status: Option<Result<Phone, Diagnostic>>,
    probing: bool,
    camera_list: Option<(String, Vec<PhoneCamera>)>,
    camera_scan: Option<(String, Instant)>,
    pairing: Option<Pairing>,
    pairing_busy: bool,
    progress: Option<Progress>,
    qr: Option<image::Handle>,
    address: String,
    pair_address: String,
    pair_code: String,
    remembered: Option<Remembered>,
    reconnecting: bool,
    reconnect_error: Option<String>,
    video: Option<Video>,
    phase: Phase,
    options: Options,
    angle_draft: i16,
    picture: Option<image::Handle>,
    help: Help,
    notice_unavailable: bool,
    pause_unavailable: bool,
    microphone: Option<Result<(), String>>,
    advanced: bool,
    window_width: f32,
    update: UpdateState,
    update_panel: bool,
    support_panel: bool,
    support_note: Option<&'static str>,
    pending_installer: Arc<Mutex<Option<Installer>>>,
}

#[derive(Default)]
enum UpdateState {
    #[default]
    Idle,
    Checking,
    Checked(Check),
    Downloading(String),
    Downloaded(Installer),
    Failed(String),
}

#[derive(Default)]
enum Phase {
    #[default]
    Off,
    Starting,
    Recovering,
    Reframing,
    Live,
    Paused,
    Stopping,
    Failed(Diagnostic),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Topic {
    Usb,
    Authorize,
    Camera,
    Meet,
    Tools,
}

#[derive(Default)]
enum Help {
    #[default]
    Closed,
    Open(Topic),
}

impl Topic {
    fn guide(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::Usb => ("Conecta el celular por USB", &[
                "Abre Ajustes y busca Número de compilación. Normalmente está en Acerca del teléfono o Información de software. La ruta puede variar según el modelo.",
                "Toca Número de compilación siete veces. Vuelve a Ajustes, abre Opciones de desarrollador y activa Depuración USB.",
                "Conecta un cable USB de datos, desbloquea el celular y acepta el aviso de depuración para esta computadora. Si no aparece, reconecta el cable.",
            ]),
            Self::Authorize => ("Autoriza esta computadora en Android", &[
                "Desbloquea el celular y busca el aviso «¿Permitir depuración USB?». Si no aparece, desconecta y vuelve a conectar el cable.",
                "Pulsa Permitir si reconoces esta computadora. Ixtli detectará el cambio y habilitará Encender.",
            ]),
            Self::Camera => ("Revisa el acceso a la cámara en Android", &[
                "Desliza dos veces desde arriba para abrir los ajustes rápidos. Si Acceso a la cámara está desactivado, actívalo.",
                "Si otro programa usa la cámara del celular, ciérralo. Vuelve a Ixtli y pulsa Encender.",
            ]),
            Self::Meet => ("Permite que Meet use la cámara Ixtli", &[
                "Enciende Ixtli y espera a que muestre En vivo.",
                "En Google Meet, abre los permisos del sitio desde el icono a la izquierda de la dirección. En Cámara elige Permitir y recarga la pestaña.",
                "Abre Configuración → Video y elige Ixtli. Si Windows bloquea el acceso, revisa Configuración → Privacidad → Cámara → Permitir que las aplicaciones de escritorio accedan a la cámara.",
            ]),
            Self::Tools => ("Comprueba las herramientas de Windows", &[
                "Comprueba que Windows pueda encontrar scrcpy, ADB y FFmpeg. Agrega las carpetas de scrcpy y FFmpeg al PATH de tu usuario o coloca sus archivos junto a ixtli.exe.",
                "Cierra Ixtli y vuelve a abrirlo. Si lo abres desde Inicio y aún ve el PATH anterior, cierra sesión en Windows y vuelve a entrar.",
            ]),
        }
    }
}

#[derive(Clone)]
enum Message {
    Tick,
    Frame,
    Detected(Result<Phone, Diagnostic>),
    Cameras(String, Option<Vec<PhoneCamera>>),
    CheckConnection,
    StartPairing,
    Cancel,
    PairStep(Option<(Pairing, Progress)>),
    PairAddress(String),
    PairCode(String),
    PairManually,
    Address(String),
    ConnectAddress,
    Reconnect,
    Reconnected(Result<(), String>),
    PickFacing(Facing),
    PickLens(Option<u16>),
    PickQuality(Quality),
    PickAspect(Aspect),
    PickRotation(Rotation),
    SetFill(bool),
    ToggleAdvanced,
    SetMirror(bool),
    SetAngle(i16),
    ApplyAngle,
    SetSaver(bool),
    SetAutoPause(bool),
    SetMic(bool),
    OpenAudioDriver,
    ShowPreview(bool),
    ShowHelp(Topic),
    HideHelp,
    Power,
    Resized(f32),
    ToggleUpdates,
    CheckUpdates,
    CheckedUpdate(Result<Check, String>),
    DownloadUpdate,
    DownloadedUpdate(Result<Installer, String>),
    InstallUpdate,
    ToggleSupport,
    Donate(Donation),
}

impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Los mensajes de vinculación pueden contener la contraseña del QR.
        f.write_str("Mensaje de Ixtli")
    }
}

impl App {
    fn new(pending_installer: Arc<Mutex<Option<Installer>>>) -> Self {
        let options = config::load();
        Self {
            status: None,
            probing: false,
            camera_list: None,
            camera_scan: None,
            pairing: None,
            pairing_busy: false,
            progress: None,
            qr: None,
            address: String::new(),
            pair_address: String::new(),
            pair_code: String::new(),
            remembered: config::load_phone(),
            reconnecting: false,
            reconnect_error: None,
            video: None,
            phase: Phase::Off,
            angle_draft: options.angle,
            options,
            picture: None,
            help: Help::default(),
            notice_unavailable: false,
            pause_unavailable: false,
            microphone: None,
            advanced: false,
            window_width: WINDOW_WIDTH,
            update: UpdateState::default(),
            update_panel: false,
            support_panel: false,
            support_note: None,
            pending_installer,
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        let status = Subscription::batch([
            iced::time::every(Duration::from_secs(1)).map(|_| Message::Tick),
            iced::time::every(crate::update::CHECK_EVERY).map(|_| Message::CheckUpdates),
            iced::window::resize_events().map(|(_, size)| Message::Resized(size.width)),
        ]);
        if self.video.is_some() {
            Subscription::batch([
                status,
                iced::time::every(PREVIEW_EVERY).map(|_| Message::Frame),
            ])
        } else {
            status
        }
    }

    fn check_updates(&mut self) -> Task<Message> {
        if matches!(self.update, UpdateState::Checking | UpdateState::Downloading(_) | UpdateState::Downloaded(_)) {
            return Task::none();
        }
        self.update = UpdateState::Checking;
        background(windows_update::check, |result| {
            Message::CheckedUpdate(result.unwrap_or_else(|| Err("No se completó la consulta de actualizaciones.".into())))
        })
    }

    fn probe(&mut self) -> Task<Message> {
        if self.probing {
            return Task::none();
        }
        self.probing = true;
        background(phone_status, |result| {
            Message::Detected(result.unwrap_or_else(|| Err(Diagnostic::new(Issue::AdbError))))
        })
    }

    fn cameras(&self) -> Option<&[PhoneCamera]> {
        let Some(Ok(Phone::Ready { serial, .. })) = &self.status else { return None };
        let (id, cameras) = self.camera_list.as_ref()?;
        (id == serial).then_some(cameras.as_slice())
    }

    fn probe_cameras(&mut self) -> Task<Message> {
        let Some(Ok(Phone::Ready { serial, .. })) = &self.status else { return Task::none() };
        if self.cameras().is_some() || self.video.is_some()
            || self.camera_scan.as_ref().is_some_and(|(id, started)| {
                id == serial && started.elapsed() < Duration::from_secs(30)
            })
        {
            return Task::none();
        }
        self.camera_scan = Some((serial.clone(), Instant::now()));
        let serial = serial.clone();
        let requested = serial.clone();
        background(move || sys::phone_cameras(&requested), move |cameras| {
            Message::Cameras(serial.clone(), cameras.flatten())
        })
    }

    fn pair_step(&mut self) -> Task<Message> {
        let Some(mut pairing) = self.pairing.take() else {
            return Task::none();
        };
        self.pairing_busy = true;
        background(
            move || {
                let progress = pairing.step();
                (pairing, progress)
            },
            Message::PairStep,
        )
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Resized(width) => self.window_width = width,
            Message::ToggleUpdates => {
                self.update_panel = !self.update_panel;
                if self.update_panel {
                    self.support_panel = false;
                }
                if self.update_panel && matches!(self.update, UpdateState::Idle) {
                    return self.check_updates();
                }
            }
            Message::CheckUpdates => return self.check_updates(),
            Message::CheckedUpdate(result) => {
                if matches!(&result, Ok(Check::Available(_))) {
                    self.update_panel = true;
                }
                self.update = match result {
                    Ok(check) => UpdateState::Checked(check),
                    Err(error) => UpdateState::Failed(error),
                };
            }
            Message::DownloadUpdate => {
                if let UpdateState::Checked(Check::Available(release)) = &self.update {
                    let release = release.clone();
                    self.update = UpdateState::Downloading(release.version().into());
                    return background(move || windows_update::download(release), |result| {
                        Message::DownloadedUpdate(result.unwrap_or_else(|| Err("No se completó la descarga.".into())))
                    });
                }
            }
            Message::DownloadedUpdate(result) => {
                self.update = match result {
                    Ok(installer) => UpdateState::Downloaded(installer),
                    Err(error) => UpdateState::Failed(error),
                };
            }
            Message::InstallUpdate if self.video.is_none() => {
                if let UpdateState::Downloaded(installer) = &self.update {
                    *self.pending_installer.lock().unwrap() = Some(installer.clone());
                    return iced::exit();
                }
            }
            Message::ToggleSupport => {
                self.support_panel = !self.support_panel;
                if self.support_panel {
                    self.update_panel = false;
                }
            }
            Message::Donate(provider) => {
                self.support_note = match provider.url() {
                    Some(url) if windows_update::open_link(url).is_ok() => None,
                    Some(_) => Some("Windows no pudo abrir el enlace de donación."),
                    None => None,
                };
            }
            Message::Tick => {
                let pair = if matches!(
                    self.progress,
                    Some(Progress::Waiting | Progress::Connecting)
                ) {
                    self.pair_step()
                } else {
                    Task::none()
                };
                return Task::batch([self.probe(), pair]);
            }
            Message::Frame => self.poll_video(),
            Message::CheckConnection => return self.probe(),
            Message::Detected(status) => {
                self.status = Some(status);
                self.probing = false;
                return self.probe_cameras();
            }
            Message::Cameras(serial, Some(cameras)) => {
                if matches!(&self.status, Some(Ok(Phone::Ready { serial: current, .. })) if *current == serial) {
                    self.camera_list = Some((serial, cameras));
                }
            }
            Message::StartPairing if !self.pairing_busy && !self.reconnecting => {
                let pairing = Pairing::new();
                self.qr = pairing::render_qr(&pairing.qr_text());
                self.address.clear();
                self.pair_address.clear();
                self.pair_code.clear();
                self.reconnect_error = None;
                self.pairing = Some(pairing);
                self.progress = Some(Progress::Waiting);
                return self.pair_step();
            }
            Message::Cancel => {
                self.pairing = None;
                self.progress = None;
                self.qr = None;
                self.pair_code.clear();
            }
            Message::PairAddress(address) => self.pair_address = address,
            Message::PairCode(code) => {
                self.pair_code = code.chars().filter(char::is_ascii_digit).take(6).collect();
            }
            Message::PairManually if self.can_pair_manually() => {
                self.pairing = Some(Pairing::with_code(
                    self.pair_address.trim().into(), std::mem::take(&mut self.pair_code),
                ));
                self.qr = None;
                self.address.clear();
                self.progress = Some(Progress::Connecting);
                return self.pair_step();
            }
            Message::PairStep(result) => {
                self.pairing_busy = false;
                if self.progress.is_none() {
                    return Task::none();
                }
                let Some((pairing, progress)) = result else {
                    self.progress =
                        Some(Progress::Failed("No pude completar la vinculación.".into()));
                    self.qr = None;
                    return Task::none();
                };
                if let Progress::Done(phone) = &progress {
                    config::save_phone(Some(phone));
                    self.remembered = Some(phone.clone());
                }
                if !matches!(progress, Progress::Waiting) {
                    self.qr = None;
                }
                if matches!(
                    progress,
                    Progress::Waiting | Progress::Connecting | Progress::NeedAddress(_)
                ) {
                    self.pairing = Some(pairing);
                }
                self.progress = Some(progress);
            }
            Message::Address(value) => self.address = value,
            Message::ConnectAddress if sys::valid_addr(self.address.trim()) => {
                if let Some(pairing) = self.pairing.as_mut() {
                    pairing.set_connect_addr(self.address.trim().to_owned());
                    self.progress = Some(Progress::Connecting);
                    return self.pair_step();
                }
            }
            Message::Reconnect
                if !self.reconnecting && self.progress.is_none() && !self.pairing_busy =>
            {
                if let Some(phone) = self.remembered.clone() {
                    self.reconnecting = true;
                    self.reconnect_error = None;
                    return background(
                        move || pairing::reconnect(&phone),
                        |result| {
                            Message::Reconnected(
                                result.unwrap_or_else(|| {
                                    Err("No pude reconectar el teléfono.".into())
                                }),
                            )
                        },
                    );
                }
            }
            Message::Reconnected(result) => {
                self.reconnecting = false;
                self.reconnect_error = result.err();
                return self.probe();
            }
            Message::ShowHelp(topic) => self.help = Help::Open(topic),
            Message::HideHelp => self.help = Help::Closed,
            Message::PickFacing(facing) => self.set_framing(|options| options.change_facing(facing)),
            Message::PickLens(lens) => self.set_framing(|options| options.lens = lens),
            Message::PickQuality(quality) => {
                self.set_video_option(|options| options.quality = quality)
            }
            Message::PickAspect(aspect) => self.set_video_option(|options| options.aspect = aspect),
            Message::PickRotation(rotation) => {
                self.set_framing(|options| options.rotation = rotation);
            }
            Message::SetFill(fill) => self.set_framing(|options| options.fill_frame = fill),
            Message::ToggleAdvanced => self.advanced = !self.advanced,
            Message::SetMirror(mirror) => self.set_framing(|options| options.mirror = mirror),
            Message::SetAngle(angle) => self.angle_draft = config::clamp_angle(angle),
            Message::ApplyAngle => {
                let angle = self.angle_draft;
                self.set_framing(|options| options.angle = angle);
                self.angle_draft = self.options.angle;
            }
            Message::SetSaver(saver) => self.set_video_option(|options| options.saver = saver),
            Message::SetAutoPause(pause) => {
                self.options.auto_pause = pause;
                config::save(&self.options);
                if let Some(video) = &self.video {
                    video.set_auto_pause(pause);
                }
            }
            Message::SetMic(mic) if !matches!(self.phase, Phase::Stopping) => {
                self.microphone = None;
                self.options.mic = mic;
                config::save(&self.options);
                if let Some(video) = &self.video {
                    video.set_microphone(mic);
                }
            }
            Message::OpenAudioDriver => {
                if let Err(error) = windows_update::open_link(DRIVER_URL) {
                    self.microphone = Some(Err(error));
                }
            }
            Message::ShowPreview(wanted) => {
                self.options.preview = wanted;
                config::save(&self.options);
                self.picture = None;
                if let Some(video) = &self.video {
                    video.set_preview(wanted && !matches!(self.phase, Phase::Stopping));
                }
            }
            Message::Power if !matches!(self.phase, Phase::Stopping) => {
                if let Some(video) = &self.video {
                    self.phase = Phase::Stopping;
                    self.picture = None;
                    video.set_preview(false);
                    video.stop();
                } else if let Some(Ok(Phone::Ready { serial, link, .. })) = &self.status {
                    self.notice_unavailable = false;
                    self.pause_unavailable = false;
                    self.microphone = None;
                    self.phase = Phase::Starting;
                    self.video = Some(Video::start(serial.clone(), *link, self.options));
                }
            }
            _ => {}
        }
        Task::none()
    }

    fn poll_video(&mut self) {
        use std::sync::mpsc::TryRecvError;
        let Some(video) = &self.video else { return };
        loop {
            match video.events.try_recv() {
                Ok(VideoEvent::Live) => {
                    self.notice_unavailable = false;
                    if matches!(self.phase, Phase::Starting | Phase::Recovering | Phase::Reframing) {
                        self.phase = Phase::Live;
                    }
                }
                Ok(VideoEvent::Recovering) => {
                    if !matches!(self.phase, Phase::Stopping) {
                        self.phase = Phase::Recovering;
                        self.picture = None;
                    }
                }
                Ok(VideoEvent::Paused) if !matches!(self.phase, Phase::Stopping) => {
                    self.phase = Phase::Paused;
                    self.picture = None;
                }
                Ok(VideoEvent::Resuming) if !matches!(self.phase, Phase::Stopping) => {
                    self.phase = Phase::Starting;
                }
                Ok(VideoEvent::Paused | VideoEvent::Resuming) => {}
                Ok(VideoEvent::PauseUnavailable) => self.pause_unavailable = true,
                Ok(VideoEvent::Microphone(result)) if self.options.mic => self.microphone = Some(result),
                Ok(VideoEvent::Microphone(_)) => {}
                Ok(VideoEvent::NoticeUnavailable) => self.notice_unavailable = true,
                Ok(VideoEvent::Finished(result)) => {
                    self.finish_video(result);
                    return;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.finish_video(Err(Diagnostic::with_detail(Issue::NoVideo, "Se cerró la captura de video.")));
                    return;
                }
            }
        }
        if self.options.preview && matches!(self.phase, Phase::Live) {
            if let Some(frame) = video.next_preview() {
                self.picture = Some(frame);
            }
        }
    }

    fn finish_video(&mut self, result: Result<(), Diagnostic>) {
        self.video = None;
        self.picture = None;
        if matches!(self.microphone, Some(Ok(()))) {
            self.microphone = None;
        }
        self.phase = match result {
            Ok(()) => Phase::Off,
            Err(problem) => Phase::Failed(problem),
        };
    }

    fn view(&self) -> Element<'_, Message> {
        let desktop = self.window_width >= DESKTOP_LAYOUT;
        let toolbar = row![
            interface::header("Tu celular como cámara web"),
            horizontal_space(),
            small_button("Actualizaciones", Message::ToggleUpdates),
            small_button("Donar", Message::ToggleSupport),
        ].spacing(8).align_y(Alignment::Center);
        let main = column![self.status_card(), self.power_button()]
            .push_maybe(self.update_panel.then(|| self.update_card()))
            .push_maybe(self.support_panel.then(|| self.support_card()))
            .push(self.preview_card(desktop))
            .spacing(12);
        let controls = column![self.phone_card()]
            .push_maybe(
                self.progress
                    .as_ref()
                    .map(|progress| self.pair_view(progress)),
            )
            .push_maybe(self.diagnostic().map(|report| self.diagnostic_card(report)))
            .push_maybe(self.help_topic().map(|topic| self.help_card(topic)))
            .push(self.framing_card())
            .push(self.options_card())
            .spacing(12);
        interface::layout(desktop, toolbar.into(), main, controls)
    }

    fn update_card(&self) -> Element<'_, Message> {
        let (detail, action) = match &self.update {
            UpdateState::Idle => ("Consulta las publicaciones de Ixtli en GitHub.".into(), None),
            UpdateState::Checking => ("Buscando actualizaciones…".into(), None),
            UpdateState::Checked(Check::Current) => ("Estás usando la versión más reciente.".into(), None),
            UpdateState::Checked(Check::NoRelease) => ("Todavía no hay una publicación estable en GitHub.".into(), None),
            UpdateState::Checked(Check::Available(release)) => (
                format!("Ixtli {} está disponible.", release.version()),
                Some(("Descargar", Some(Message::DownloadUpdate))),
            ),
            UpdateState::Downloading(version) => (format!("Descargando Ixtli {version}…"), None),
            UpdateState::Downloaded(installer) => (
                if self.video.is_some() {
                    format!("Ixtli {} está listo. Apaga la cámara para instalarlo.", installer.version())
                } else {
                    format!("Ixtli {} está listo. Se cerrará Ixtli y se abrirá el instalador.", installer.version())
                },
                Some(("Cerrar e instalar", self.video.is_none().then_some(Message::InstallUpdate))),
            ),
            UpdateState::Failed(error) => (error.clone(), None),
        };
        let show_check = !matches!(self.update, UpdateState::Checking | UpdateState::Downloading(_) | UpdateState::Downloaded(_));
        let mut controls = row![].spacing(8);
        if show_check {
            controls = controls.push(small_button("Buscar de nuevo", Message::CheckUpdates));
        }
        let show_controls = show_check || action.is_some();
        if let Some((label, message)) = action {
            controls = controls.push(form_button(label, message));
        }
        interface::card(column![
            interface::option_row("Actualizaciones", text(env!("CARGO_PKG_VERSION")).size(13).color(MUTED).into()),
            text(detail).size(13),
        ].spacing(8).push_maybe(show_controls.then_some(controls)))
    }

    fn support_card(&self) -> Element<'_, Message> {
        let paypal = Donation::PayPal;
        let kofi = Donation::Kofi;
        let configured = paypal.url().is_some() || kofi.url().is_some();
        interface::card(column![
            text("Aportación voluntaria").size(16).font(BOLD),
            text(if configured { "Elige dónde quieres aportar a Ixtli." } else { "Los enlaces de PayPal y Ko-fi aún no están configurados." }).size(13).color(MUTED),
            row![
                form_button("PayPal", paypal.url().map(|_| Message::Donate(paypal))),
                form_button("Ko-fi", kofi.url().map(|_| Message::Donate(kofi))),
            ].spacing(8),
        ].spacing(8).push_maybe(self.support_note.map(|note| text(note).size(13))))
    }

    fn suggested_help(&self) -> Topic {
        match self.diagnostic().map(|report| report.issue) {
            Some(Issue::Authorize) => Topic::Authorize,
            Some(Issue::MissingAdb | Issue::AdbTimeout | Issue::AdbError | Issue::Scrcpy | Issue::Decoder) => Topic::Tools,
            Some(Issue::CameraBlocked | Issue::CameraBusy | Issue::CaptureFormat | Issue::NoVideo) => Topic::Camera,
            _ => Topic::Usb,
        }
    }

    fn diagnostic(&self) -> Option<Diagnostic> {
        if let Some(Err(report)) = &self.status {
            return Some(report.clone());
        }
        if let Some(detail) = &self.reconnect_error {
            return Some(Diagnostic::with_detail(Issue::WifiReconnect, detail));
        }
        if self.progress.as_ref().is_some_and(|progress| !matches!(progress, Progress::Done(_))) {
            return None;
        }
        if let Some(Ok(phone @ (Phone::Unauthorized | Phone::NoPermission | Phone::Offline))) = &self.status {
            return Diagnostic::for_phone(phone);
        }
        if let Phase::Failed(report) = &self.phase {
            return Some(report.clone());
        }
        self.status.as_ref().and_then(|status| status.as_ref().ok()).and_then(Diagnostic::for_phone)
    }

    fn help_topic(&self) -> Option<Topic> {
        match self.help {
            Help::Closed => None,
            Help::Open(topic) => Some(topic),
        }
    }

    fn diagnostic_card(&self, report: Diagnostic) -> Element<'_, Message> {
        let action = match report.issue {
            Issue::WifiReconnect => form_button("Reconectar por WiFi", (!self.reconnecting).then_some(Message::Reconnect)),
            _ if matches!(self.phase, Phase::Failed(_)) && self.can_start() => {
                form_button("Reintentar video", self.video.is_none().then_some(Message::Power))
            }
            _ => form_button(
                if self.probing { "Revisando…" } else { "Revisar de nuevo" },
                (!self.probing).then_some(Message::CheckConnection),
            ),
        };
        interface::card(diagnostic_steps(report).push(action))
    }

    fn help_card(&self, topic: Topic) -> Element<'_, Message> {
        let (title, steps) = topic.guide();
        let tabs = row![
            form_button("USB", Some(Message::ShowHelp(Topic::Usb))),
            form_button("Autorizar", Some(Message::ShowHelp(Topic::Authorize))),
            form_button("Android", Some(Message::ShowHelp(Topic::Camera))),
            form_button("Meet", Some(Message::ShowHelp(Topic::Meet))),
        ].spacing(6);
        let mut body = column![text("Guía de permisos").size(16).font(BOLD), tabs, text(title).size(14).font(BOLD)].spacing(8);
        for (index, step) in steps.iter().enumerate() {
            body = body.push(text(format!("{}. {}", index + 1, step)).size(13));
        }
        interface::card(body.push(row![
            form_button("Herramientas", Some(Message::ShowHelp(Topic::Tools))),
            form_button("Ocultar guía", Some(Message::HideHelp)),
        ].spacing(8)))
    }

    fn status_card(&self) -> Element<'_, Message> {
        let (color, title, detail) = match &self.phase {
            Phase::Off if self.status.is_none() => {
                (GRAY, "Revisando…", "Buscando tu teléfono.".into())
            }
            Phase::Off if self.can_start() => (
                GRAY,
                "Apagado",
                "Todo listo. Presiona «Encender» cuando quieras.".into(),
            ),
            Phase::Off => (
                GRAY,
                "Apagado",
                "Revisa la tarjeta Teléfono para conectar tu celular.".into(),
            ),
            Phase::Starting => (
                AMBER,
                "Conectando…",
                "Abriendo la cámara del teléfono.".into(),
            ),
            Phase::Recovering => (
                AMBER,
                "Reconectando…",
                "Esperando que el teléfono reanude el video.".into(),
            ),
            Phase::Reframing => (AMBER, "Aplicando encuadre…", "Actualizando la imagen de Ixtli.".into()),
            Phase::Live => (
                JADE,
                "En vivo",
                "En tu videollamada elige la cámara «Ixtli».".into(),
            ),
            Phase::Paused => (
                AMBER,
                "En pausa",
                "Abre la cámara «Ixtli» en una videollamada o activa la vista previa para reanudar.".into(),
            ),
            Phase::Stopping => (
                AMBER,
                "Apagando…",
                "Cerrando la captura del teléfono.".into(),
            ),
            Phase::Failed(_) => (RED, "No se pudo mostrar el video", "Revisa el diagnóstico para continuar.".into()),
        };
        let warning = (matches!(self.phase, Phase::Live) && self.notice_unavailable)
            .then(|| "El aviso de Ixtli no está disponible. El indicador de cámara de Android sigue activo.".into());
        interface::status_card(color, title, detail, warning)
    }

    fn phone_card(&self) -> Element<'_, Message> {
        let status = match &self.status {
            Some(ready @ Ok(Phone::Ready { .. })) => describe(ready),
            Some(_) => "Sin conexión".into(),
            None => "Buscando el teléfono…".into(),
        };
        let mut body = column![
            text("Teléfono").size(16).font(BOLD),
            text(status).size(13).color(MUTED)
        ]
        .spacing(8);
        if self.progress.is_none() {
            let ready =
                matches!(self.status, Some(Ok(_))) && !self.pairing_busy && !self.reconnecting;
            let mut actions = row![form_button(
                "Vincular con QR",
                ready.then_some(Message::StartPairing)
            )]
            .spacing(8);
            if self.remembered.is_some() && self.reconnect_error.is_none() {
                actions = actions.push(form_button(
                    "Reconectar por WiFi",
                    ready.then_some(Message::Reconnect),
                ));
            }
            body = body.push(actions);
        }
        if self.reconnecting {
            body = body.push(text("Buscando el teléfono recordado…"));
        }
        if self.help_topic().is_none() {
            let topic = self.suggested_help();
            body = body.push(form_button("Ayuda con permisos", Some(Message::ShowHelp(topic))));
        }
        interface::card(body)
    }

    fn options_card(&self) -> Element<'_, Message> {
        let idle = self.video.is_none();
        let framing = self.can_set_framing();
        let sides = interface::segmented(
            &[(Facing::Front, "Frontal"), (Facing::Back, "Trasera")],
            self.options.facing,
            Message::PickFacing,
            framing,
        );
        let quality = interface::segmented(
            &[(Quality::Hd, "720p"), (Quality::FullHd, "1080p")],
            self.options.quality,
            Message::PickQuality,
            idle,
        );
        let mut angle = row![].spacing(8);
        if framing {
            angle = angle.push(
                slider(-180..=180, self.angle_draft, Message::SetAngle)
                    .on_release(Message::ApplyAngle).width(120),
            );
        }
        let angle = angle.push(text(format!("{}°", self.angle_draft)).size(13));
        let mut controls = column![
            interface::option_row("Cámara", sides),
        ]
        .push_maybe(interface::lens_row(self.cameras(), &self.options, Message::PickLens, framing))
        .push(interface::option_row("Calidad", quality))
        .push(
            toggler(self.options.saver)
                .label("Modo ahorro")
                .text_size(15)
                .on_toggle_maybe(idle.then_some(Message::SetSaver)),
        )
        .push(
            toggler(self.options.preview)
                .label("Mostrar vista previa")
                .text_size(15)
                .on_toggle(Message::ShowPreview),
        )
        .push(
            toggler(self.options.auto_pause)
                .label("Pausa automática")
                .text_size(15)
                .on_toggle_maybe((!self.pause_unavailable || idle).then_some(Message::SetAutoPause)),
        )
        .push(
            toggler(self.options.mic)
                .label("Usar el micrófono del celular")
                .text_size(15)
                .on_toggle_maybe((!matches!(self.phase, Phase::Stopping)).then_some(Message::SetMic)),
        )
        .push(small_button(if self.advanced { "Ocultar avanzados" } else { "Ajustes avanzados" }, Message::ToggleAdvanced))
        .spacing(12);
        if self.pause_unavailable && !idle {
            controls = controls.push(text("Reinstala el filtro Ixtli para usar la pausa automática.").size(13).color(AMBER));
        }
        if self.options.mic {
            let note = match &self.microphone {
                Some(Ok(())) => text("Micrófono activo. Elige «CABLE Output» en tu videollamada.").color(JADE),
                Some(Err(error)) => text(error).color(AMBER),
                None if idle => text("Usa VB-CABLE y elige «CABLE Output» en tu videollamada.").color(MUTED),
                None => text("Conectando el micrófono…").color(MUTED),
            };
            controls = controls.push(note.size(13));
            if !matches!(self.microphone, Some(Ok(()))) {
                controls = controls.push(small_button("Obtener VB-CABLE", Message::OpenAudioDriver));
            }
        }
        if self.advanced {
            controls = controls.push(
                column![
                interface::option_row("Ángulo", angle.into()),
                toggler(self.options.mirror)
                    .label("Espejo")
                    .text_size(15)
                    .on_toggle_maybe(framing.then_some(Message::SetMirror)),
                ].spacing(12),
            );
        }
        interface::card(controls)
    }

    fn preview_card(&self, desktop: bool) -> Element<'_, Message> {
        let note = if !self.options.preview {
            "Vista previa desactivada"
        } else if self.video.is_none() {
            "La cámara está apagada"
        } else {
            "Esperando la imagen del celular…"
        };
        interface::preview_card(self.picture.as_ref(), self.options.output_size(), note, desktop, None)
    }

    fn framing_card(&self) -> Element<'_, Message> {
        let enabled = self.can_set_framing();
        interface::card(interface::phone_position(&self.options, Message::PickRotation, enabled)
            .push(interface::output_format(self.options.aspect, Message::PickAspect, self.video.is_none()))
            .push(interface::framing_mode(self.options.fill_frame, Message::SetFill, enabled)))
    }

    fn can_set_framing(&self) -> bool {
        self.video.is_none() || matches!(self.phase, Phase::Live)
    }

    fn set_framing(&mut self, change: impl FnOnce(&mut Options)) {
        if !self.can_set_framing() {
            return;
        }
        let before = self.options;
        change(&mut self.options);
        if before == self.options {
            return;
        }
        config::save(&self.options);
        if let Some(video) = &self.video {
            self.phase = Phase::Reframing;
            video.set_framing(&self.options);
        }
    }

    fn set_video_option(&mut self, change: impl FnOnce(&mut Options)) {
        if self.video.is_none() {
            change(&mut self.options);
            config::save(&self.options);
        }
    }

    fn can_start(&self) -> bool {
        matches!(self.status, Some(Ok(Phone::Ready { .. })))
    }

    fn power_button(&self) -> Element<'_, Message> {
        let (phase, enabled) = match self.phase {
            Phase::Off | Phase::Failed(_) => (Power::Off, self.can_start()),
            Phase::Starting | Phase::Recovering | Phase::Reframing => (Power::Starting, true),
            Phase::Live | Phase::Paused => (Power::Live, true),
            Phase::Stopping => (Power::Stopping, false),
        };
        interface::power_button(phase, enabled.then_some(Message::Power))
    }

    fn pair_view<'a>(&'a self, progress: &'a Progress) -> Element<'a, Message> {
        let mut contents = column![].spacing(10);
        match progress {
            Progress::Waiting => {
                contents = contents.push(text("Buscando el celular por Wi-Fi…").size(16).font(BOLD));
                contents = contents.push(text(
                    "En Android, abre Depuración inalámbrica → Vincular dispositivo con código QR. Usa el lector de esa pantalla en la misma red WiFi.",
                ));
                if let Some(qr) = &self.qr {
                    contents = contents.push(image(qr.clone()).width(240).height(240));
                }
            }
            Progress::Connecting => {
                contents = contents.push(text("Vinculando y conectando el teléfono…"))
            }
            Progress::NeedAddress(error) => {
                let action =
                    sys::valid_addr(self.address.trim()).then_some(Message::ConnectAddress);
                let mut address = text_input("IP:puerto", &self.address).on_input(Message::Address);
                if action.is_some() {
                    address = address.on_submit(Message::ConnectAddress);
                }
                contents = contents
                    .push(row![address, form_button("Conectar", action)].spacing(8))
                    .push(diagnostic_steps(Diagnostic { issue: Issue::WifiAddress, detail: error.clone() }));
            }
            Progress::Done(phone) => {
                contents = contents.push(text(format!(
                    "{} vinculado y conectado por WiFi.",
                    phone.model
                )));
            }
            Progress::Failed(error) => {
                contents = contents.push(diagnostic_steps(Diagnostic::with_detail(Issue::WifiPair, error)));
            }
            Progress::DiscoveryTimeout => {
                contents = contents.push(diagnostic_steps(Diagnostic::new(Issue::WifiDiscovery)));
            }
        }
        let failed = matches!(progress, Progress::Failed(_) | Progress::DiscoveryTimeout);
        if failed || matches!(progress, Progress::Waiting) {
            contents = contents.push(
                text("Para usar un código, abre «Vincular dispositivo con código de vinculación» en Android.")
                    .size(13).color(MUTED),
            ).push(row![
                text_input("IP:puerto", &self.pair_address).on_input(Message::PairAddress)
                    .width(Length::FillPortion(3)),
                text_input("Código", &self.pair_code).on_input(Message::PairCode)
                    .on_submit(Message::PairManually).width(Length::FillPortion(2)),
                form_button("Vincular", self.can_pair_manually().then_some(Message::PairManually)),
            ].spacing(6).align_y(Alignment::Center));
        }
        let label = if failed || matches!(progress, Progress::Done(_)) {
            "Cerrar"
        } else {
            "Cancelar"
        };
        let mut actions = row![small_button(label, Message::Cancel)].spacing(8);
        if failed {
            actions = actions.push(form_button("Generar otro QR", Some(Message::StartPairing)));
        }
        interface::card(contents.push(actions))
    }

    fn can_pair_manually(&self) -> bool {
        !self.pairing_busy && !self.reconnecting
            && matches!(self.progress, Some(Progress::Waiting | Progress::Failed(_) | Progress::DiscoveryTimeout))
            && self.pair_code.len() == 6 && sys::valid_addr(self.pair_address.trim())
    }
}

fn diagnostic_steps(report: Diagnostic) -> iced::widget::Column<'static, Message> {
    let (title, steps) = report.issue.guidance();
    let mut body = column![text("Diagnóstico").size(13).color(AMBER), text(title).size(16).font(BOLD)].spacing(8);
    for (index, step) in steps.iter().enumerate() {
        body = body.push(text(format!("{}. {step}", index + 1)).size(13));
    }
    if let Some(detail) = report.detail {
        body = body.push(text(format!("Detalle — {detail}")).size(12).color(MUTED));
    }
    body
}
