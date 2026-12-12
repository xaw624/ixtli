//! El motor: un hilo que vigila el sistema y maneja la sesión de scrcpy,
//! para que ni la ventana ni la terminal se queden esperando.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::audio;
use crate::config::{self, Aspect, Capture, Motor, Options, Remembered, Rotation, PAUSE_AFTER};
use crate::direct::{self, Direct};
use crate::measure::{self, Battery};
use crate::pairing::{self, Pairing, Progress};
use crate::relay::{self, Filler, Relay};
use crate::session::{ScreenOff, Session, LOST_WIFI};
use crate::sys::{self, DeviceState, Deps, Link, Phone, PhoneCamera, VirtualCam};

/// Cada cuánto se intenta reconectar sin cable el teléfono recordado.
const RECONNECT_EVERY: Duration = Duration::from_secs(10);

/// Cada cuánto se lee la batería del teléfono. Cada lectura abre un proceso
/// en el teléfono, y la batería cambia despacio.
const BATTERY_EVERY: Duration = Duration::from_secs(60);
/// Cada cuánto se revisa qué programas usan la cámara «Ixtli». Revisar los
/// procesos cuesta decenas de milisegundos, así que normalmente se revisa
/// cuando el sistema avisa (inotify) que alguien abrió o cerró «Ixtli», y por
/// si acaso cada 10 segundos.
const USERS_EVERY: Duration = Duration::from_secs(10);
/// Sin el aviso del sistema, cada 2 segundos, y en pausa cada 700 ms para
/// reanudarla pronto.
const USERS_EVERY_UNWATCHED: Duration = Duration::from_secs(2);
const USERS_EVERY_PAUSED: Duration = Duration::from_millis(700);

/// Cada cuánto se pregunta al teléfono su posición (giro automático) mientras
/// alguien ve la cámara: una videollamada o la vista previa. Cada pregunta
/// abre un proceso en el teléfono.
const TURN_EVERY: Duration = Duration::from_millis(1500);
/// Lo mismo, cuando nadie la ve. Al abrirla alguien se pregunta enseguida.
const TURN_EVERY_UNWATCHED: Duration = Duration::from_secs(10);
/// Por WiFi, mientras lleguen cuadros del teléfono no se le pregunta nada. Si
/// dejan de llegar durante este tiempo, se le pregunta si sigue ahí (aun en
/// modo ahorro llega un cuadro cada 66 ms).
const FRAMES_FRESH: Duration = Duration::from_secs(1);
/// Cada cuánto se le pregunta, mientras no lleguen cuadros.
const PING_EVERY: Duration = Duration::from_secs(3);
/// Lo mismo con la cámara en pausa: no llegan cuadros, pero no hay prisa.
const PING_EVERY_PAUSED: Duration = Duration::from_secs(10);

/// El puente hacia la cámara «Ixtli» (ver `relay.rs`). Se enciende con la
/// primera sesión y sigue mientras Ixtli esté abierto, para que las
/// videollamadas no pierdan la cámara al apagarla o al cambiar algo.
static RELAY: Mutex<Option<Relay>> = Mutex::new(None);

/// Giro y espejo con que el puente acomoda los cuadros del motor propio.
fn relay_turn(degrees: u16, mirror: bool) {
    if let Some(relay) = RELAY.lock().unwrap().as_ref() {
        relay.set_turn(degrees, mirror);
    }
}

/// Qué manda el puente mientras no llega video: negro, la imagen de pausa o
/// el último cuadro.
fn relay_filler(filler: Filler) {
    if let Some(relay) = RELAY.lock().unwrap().as_ref() {
        relay.set_filler(filler);
    }
}

/// Deja el puente escribiendo en «Ixtli» con el tamaño y encuadre elegidos.
fn relay_to(public: &VirtualCam, internal: &VirtualCam, options: &Options) {
    let mut relay = RELAY.lock().unwrap();
    let relay = relay.get_or_insert_with(|| Relay::start(public.clone(), internal.clone()));
    relay.set_fill(options.fill_frame);
    relay.set_size(Some(options.output_size()));
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Off,
    Starting,
    Live,
}

/// Foto del estado actual, para mostrarla en pantalla.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// Falso hasta que termina la primera revisión del sistema.
    pub checked: bool,
    pub deps: Deps,
    pub phone: Phone,
    pub cam: Option<VirtualCam>,
    pub phase: Phase,
    /// El micrófono del teléfono está en uso en esta sesión.
    pub mic: bool,
    /// Lo que se le pidió a la cámara del teléfono en la sesión en vivo.
    pub capture: Option<Capture>,
    /// En la sesión en vivo, el video lo trae el motor propio (no scrcpy).
    pub own_motor: bool,
    /// La cámara del teléfono está apagada porque nadie usa «Ixtli» (pausa
    /// automática). Sigue «en vivo»: se prende sola al abrirla alguien.
    pub paused: bool,
    /// La batería del teléfono conectado, si se pudo leer.
    pub battery: Option<Battery>,
    /// Las cámaras del teléfono conectado, cuando ya se leyeron.
    pub cameras: Option<Vec<PhoneCamera>>,
    /// La pantalla del teléfono está apagada por Ixtli en la sesión en vivo.
    pub screen_off: bool,
    /// Existe la cámara interna: «Ixtli» tiene un tamaño fijo y solo la
    /// calidad lo cambia. Sin ella, cada cambio de imagen cambia el tamaño.
    pub fixed_size: bool,
    /// Otros programas que tienen abierta la cámara «Ixtli» (por ejemplo, el
    /// navegador de una videollamada). Mientras tanto no se puede cambiar su
    /// tamaño.
    pub cam_users: Vec<String>,
    /// Último problema, ya explicado para el usuario.
    pub error: Option<String>,
    pub wifi: WifiStatus,
}

/// La conexión sin cable.
#[derive(Clone, Debug, Default)]
pub struct WifiStatus {
    /// El teléfono que se conectó por WiFi alguna vez.
    pub remembered: Option<Remembered>,
    /// Ese teléfono está conectado por la red ahora mismo.
    pub connected: bool,
    /// Se está pasando el teléfono a WiFi.
    pub busy: bool,
    /// Por qué no se pudo conectar la última vez.
    pub problem: Option<String>,
    /// Vinculación con código QR en curso.
    pub pairing: Option<PairingView>,
}

#[derive(Clone, Debug)]
pub struct PairingView {
    /// Texto del código QR; `None` si se vincula con el código de 6 dígitos.
    pub qr: Option<String>,
    pub progress: Progress,
    /// Dirección de un teléfono que espera código, visto en la red.
    pub suggestion: Option<String>,
}

enum Order {
    Start(Options),
    Stop,
    LoadModule,
    RestartAdb,
    WifiConnect,
    WifiForget,
    PairStart,
    PairCode(String, String),
    PairAddress(String),
    PairCancel,
    Quit,
}

#[derive(Clone)]
pub struct Engine {
    orders: Sender<Order>,
    shared: Arc<Mutex<Snapshot>>,
    worker: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl Engine {
    pub fn spawn() -> Engine {
        let (orders, inbox) = mpsc::channel();
        let mut first = Snapshot::default();
        first.wifi.remembered = config::load_phone();
        let shared = Arc::new(Mutex::new(first));
        let worker = {
            let shared = shared.clone();
            thread::spawn(move || work(inbox, shared))
        };
        Engine {
            orders,
            shared,
            worker: Arc::new(Mutex::new(Some(worker))),
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        self.shared.lock().unwrap().clone()
    }

    /// Enciende (o reinicia con otras opciones) la cámara.
    pub fn start(&self, options: Options) {
        {
            let mut state = self.shared.lock().unwrap();
            state.phase = Phase::Starting;
            state.error = None;
        }
        let _ = self.orders.send(Order::Start(options));
    }

    pub fn stop(&self) {
        self.shared.lock().unwrap().phase = Phase::Off;
        let _ = self.orders.send(Order::Stop);
    }

    pub fn load_module(&self) {
        let _ = self.orders.send(Order::LoadModule);
    }

    pub fn restart_adb(&self) {
        let _ = self.orders.send(Order::RestartAdb);
    }

    /// Pasa a WiFi el teléfono conectado por USB y lo recuerda.
    pub fn wifi_connect(&self) {
        {
            let mut state = self.shared.lock().unwrap();
            state.wifi.busy = true;
            state.wifi.problem = None;
        }
        let _ = self.orders.send(Order::WifiConnect);
    }

    /// Olvida el teléfono recordado y lo desconecta de la red.
    pub fn wifi_forget(&self) {
        let _ = self.orders.send(Order::WifiForget);
    }

    /// Empieza a vincular un teléfono con código QR (o genera otro código).
    pub fn pair_start(&self) {
        let _ = self.orders.send(Order::PairStart);
    }

    /// Vincula con la dirección y el código de 6 dígitos que muestra el teléfono.
    pub fn pair_code(&self, addr: String, code: String) {
        let _ = self.orders.send(Order::PairCode(addr, code));
    }

    /// Conecta el teléfono ya vinculado por su «Dirección IP y puerto».
    pub fn pair_address(&self, addr: String) {
        let _ = self.orders.send(Order::PairAddress(addr));
    }

    pub fn pair_cancel(&self) {
        self.shared.lock().unwrap().wifi.pairing = None;
        let _ = self.orders.send(Order::PairCancel);
    }

    /// Apaga todo y espera a que el hilo termine de limpiar.
    pub fn shutdown(&self) {
        let _ = self.orders.send(Order::Quit);
        if let Some(worker) = self.worker.lock().unwrap().take() {
            let _ = worker.join();
        }
    }
}

fn update(shared: &Mutex<Snapshot>, change: impl FnOnce(&mut Snapshot)) {
    change(&mut shared.lock().unwrap());
}

/// Alguien ve la cámara: un programa la tiene abierta o se ve la vista previa.
fn watched(shared: &Mutex<Snapshot>) -> bool {
    !shared.lock().unwrap().cam_users.is_empty() || relay::preview_watched()
}

fn work(inbox: Receiver<Order>, shared: Arc<Mutex<Snapshot>>) {
    let mut session: Option<Running> = None;
    let mut deps_checked: Option<Instant> = None;
    let mut remembered = shared.lock().unwrap().wifi.remembered.clone();
    let mut last_reconnect: Option<Instant> = None;
    let mut pairing: Option<Pairing> = None;
    // A qué teléfono y cuándo se le leyó la batería por última vez.
    let mut battery_read: Option<(String, Instant)> = None;
    // A qué teléfono se le pidió ya la lista de cámaras.
    let mut cameras_asked: Option<String> = None;
    // Cuándo se revisó por última vez quién usa la cámara «Ixtli».
    let mut users_checked: Option<Instant> = None;
    // Aviso de que alguien abrió o cerró la cámara «Ixtli».
    let mut opens: Option<sys::OpenWatch> = None;

    loop {
        // --- Revisar el sistema -------------------------------------------
        let deps_ready = shared.lock().unwrap().deps.ready();
        let deps_stale = deps_checked.is_none_or(|at| at.elapsed() > Duration::from_secs(10));
        if deps_stale || !deps_ready {
            let deps = Deps::check();
            update(&shared, |state| state.deps = deps);
            deps_checked = Some(Instant::now());
        }

        match &mut session {
            // Con la cámara encendida solo se vigila a scrcpy.
            Some(running) => match running.session.finished() {
                Some(outcome) => {
                    let (options, link, with_mic) =
                        (running.options, running.link, running.session.with_mic());
                    end(&mut session, true);
                    // Si se desconectó el cable pero el teléfono sigue por
                    // WiFi, la cámara continúa sin cable.
                    let wifi = remembered
                        .as_ref()
                        .filter(|_| outcome.is_err() && link == Link::Usb)
                        .and_then(|phone| {
                            pairing::matching(phone, &sys::devices())
                                .into_iter()
                                .find(|device| device.state == DeviceState::Ready)
                        });
                    let reopened = match wifi {
                        Some(device) => Some(open(&options, &device.serial, Link::Wifi, with_mic)),
                        None => {
                            if with_mic {
                                audio::remove();
                            }
                            None
                        }
                    };
                    match reopened {
                        Some(Ok(running)) => {
                            session = Some(running);
                            update(&shared, |state| state.phase = Phase::Starting);
                        }
                        Some(Err(problem)) => update(&shared, |state| {
                            state.phase = Phase::Off;
                            state.mic = false;
                            state.error = Some(problem);
                        }),
                        None => update(&shared, |state| {
                            state.phase = Phase::Off;
                            state.mic = false;
                            state.error = outcome.err();
                        }),
                    }
                }
                // Por WiFi la red se puede caer sin que scrcpy se entere.
                None if running.lost() => {
                    end(&mut session, false);
                    update(&shared, |state| {
                        state.phase = Phase::Off;
                        state.mic = false;
                        state.wifi.connected = false;
                        state.error = Some(LOST_WIFI.to_string());
                    });
                }
                // En pausa: se reanuda en cuanto alguien abre la cámara.
                None if running.session.is_paused() => {
                    if watched(&shared) || !running.options.auto_pause {
                        if let Err(problem) = running.resume() {
                            end(&mut session, false);
                            update(&shared, |state| {
                                state.phase = Phase::Off;
                                state.mic = false;
                                state.error = Some(problem);
                            });
                        }
                    }
                }
                None if running.session.is_live() => {
                    let capture = running.capture.clone();
                    let screen_off = running.screen.as_mut().is_some_and(ScreenOff::running);
                    let own_motor = running.session.is_own();
                    if own_motor {
                        relay_filler(Filler::Black);
                    }
                    update(&shared, |state| {
                        state.phase = Phase::Live;
                        state.capture = Some(capture);
                        state.screen_off = screen_off;
                        state.own_motor = own_motor;
                    });
                    // La pantalla se apaga hasta ahora, con la cámara ya en
                    // vivo: si los dos scrcpy arrancan juntos, se estorban.
                    if running.options.screen_off && !running.screen_tried {
                        running.screen_tried = true;
                        running.screen = ScreenOff::start(&running.serial).ok();
                    }
                    // Giro automático: si el teléfono cambió de posición, el
                    // motor propio gira la imagen en el puente; con scrcpy se
                    // reabre la cámara con el giro nuevo (tarda un par de segundos).
                    let watched = watched(&shared);
                    if running.idle(watched) {
                        running.pause();
                        continue;
                    }
                    let turn = running.turned(watched);
                    if let (Some(degrees), true) = (turn, running.session.is_own()) {
                        relay_turn(degrees, running.options.mirror);
                        running.degrees = degrees;
                    } else if turn.is_some() {
                        let (options, serial, link) =
                            (running.options, running.serial.clone(), running.link);
                        // La pantalla se queda apagada mientras se reabre.
                        let screen = running.screen.take();
                        let screen_tried = running.screen_tried;
                        end(&mut session, true);
                        match open(&options, &serial, link, true) {
                            Ok(mut reopened) => {
                                reopened.screen = screen;
                                reopened.screen_tried = screen_tried;
                                session = Some(reopened);
                                update(&shared, |state| state.phase = Phase::Starting);
                            }
                            Err(problem) => {
                                if let Some(screen) = screen {
                                    screen.stop();
                                }
                                update(&shared, |state| {
                                    state.phase = Phase::Off;
                                    state.mic = false;
                                    state.error = Some(problem);
                                })
                            }
                        }
                    }
                }
                None => {}
            },
            None => {
                let has_adb = shared.lock().unwrap().deps.adb;
                look_for_phone(&shared, has_adb, remembered.as_ref());
                update(&shared, |state| state.checked = true);
                if let Some(job) = &mut pairing {
                    let progress = job.step();
                    let suggestion = job.suggestion();
                    match &progress {
                        Progress::Done(phone) => {
                            if let Some(old) = remembered.as_ref().filter(|old| old.addr != phone.addr) {
                                pairing::disconnect(old);
                            }
                            remember(&shared, &mut remembered, phone.clone());
                            pairing = None;
                            look_for_phone(&shared, has_adb, remembered.as_ref());
                        }
                        Progress::Failed(_) | Progress::DiscoveryTimeout => pairing = None,
                        Progress::Waiting | Progress::Connecting | Progress::NeedAddress(_) => {}
                    }
                    update(&shared, |state| {
                        if let Some(view) = &mut state.wifi.pairing {
                            view.progress = progress;
                            view.suggestion = suggestion;
                        }
                    });
                }
                // Sin teléfono listo, se busca sin cable el que se recuerda.
                let missing = !matches!(shared.lock().unwrap().phone, Phone::Ready { .. });
                let due = last_reconnect.is_none_or(|at| at.elapsed() >= RECONNECT_EVERY);
                if let (true, true, true, Some(phone)) = (has_adb, missing, due, &remembered) {
                    last_reconnect = Some(Instant::now());
                    let result = pairing::reconnect(phone);
                    update(&shared, |state| state.wifi.problem = result.err());
                    look_for_phone(&shared, has_adb, remembered.as_ref());
                }
            }
        }
        update(&shared, |state| state.checked = true);

        // --- Batería del teléfono -----------------------------------------
        let serial = match &shared.lock().unwrap().phone {
            Phone::Ready { serial, .. } => Some(serial.clone()),
            _ => None,
        };
        match serial {
            Some(serial) => {
                // La lista de cámaras tarda un par de segundos: se pide aparte
                // para no detener al motor.
                if cameras_asked.as_ref() != Some(&serial) {
                    cameras_asked = Some(serial.clone());
                    update(&shared, |state| state.cameras = None);
                    let shared = shared.clone();
                    let serial = serial.clone();
                    thread::spawn(move || {
                        let cameras = sys::phone_cameras(&serial);
                        update(&shared, |state| {
                            let same = matches!(&state.phone, Phone::Ready { serial: now, .. } if *now == serial);
                            if same {
                                state.cameras = cameras;
                            }
                        });
                    });
                }
                // Se lee al aparecer el teléfono (o al cambiar de cable a WiFi)
                // y después cada minuto.
                let due = battery_read
                    .as_ref()
                    .is_none_or(|(read, at)| *read != serial || at.elapsed() >= BATTERY_EVERY);
                if due {
                    let battery = measure::battery(&serial);
                    update(&shared, |state| state.battery = battery);
                    battery_read = Some((serial, Instant::now()));
                }
            }
            None => {
                battery_read = None;
                cameras_asked = None;
                update(&shared, |state| {
                    state.battery = None;
                    state.cameras = None;
                });
            }
        }

        let paused = session.as_ref().is_some_and(|running| running.session.is_paused());
        update(&shared, |state| state.paused = paused);

        // --- Quién usa la cámara «Ixtli» -----------------------------------
        let cam = shared.lock().unwrap().cam.clone();
        if opens.as_ref().map(|watch| &watch.path) != cam.as_ref().map(|cam| &cam.path) {
            opens = cam.as_ref().and_then(|cam| sys::OpenWatch::new(&cam.path));
        }
        let changed = opens.as_ref().is_some_and(sys::OpenWatch::changed);
        let users_every = match (&opens, paused) {
            (Some(_), _) => USERS_EVERY,
            (None, false) => USERS_EVERY_UNWATCHED,
            (None, true) => USERS_EVERY_PAUSED,
        };
        if changed || users_checked.is_none_or(|at| at.elapsed() >= users_every) {
            let users = cam.as_ref().map(sys::cam_users).unwrap_or_default();
            update(&shared, |state| state.cam_users = users);
            users_checked = Some(Instant::now());
        }

        // --- Esperar la siguiente orden -----------------------------------
        let phase = shared.lock().unwrap().phase;
        let pause = match (&session, phase) {
            (None, _) if pairing.is_some() => Duration::from_millis(800),
            (Some(_), _) if paused => Duration::from_millis(350),
            (Some(_), Phase::Live) => Duration::from_millis(1000),
            (Some(_), _) => Duration::from_millis(200),
            (None, _) => Duration::from_millis(1500),
        };
        match inbox.recv_timeout(pause) {
            // Con el motor propio, el giro y el espejo cambian en el puente
            // sin reabrir la cámara, y el ángulo solo reinicia el video. La
            // vista previa no le importa al motor.
            Ok(Order::Start(options))
                if session.as_ref().is_some_and(|running| running.change(&options) != Change::Reopen) =>
            {
                let mut problem = None;
                if let Some(running) = &mut session {
                    let restream = running.change(&options) == Change::Restream;
                    let quarters = match options.rotation {
                        Rotation::Auto => sys::phone_rotation(&running.serial),
                        Rotation::Fixed(_) => None,
                    };
                    running.degrees = options.rotation.degrees(options.facing, quarters);
                    running.options = options;
                    running.last_turn_check = Instant::now();
                    if let Some(relay) = RELAY.lock().unwrap().as_ref() {
                        relay.set_fill(options.fill_frame);
                    }
                    if running.session.is_own() {
                        relay_turn(running.degrees, options.mirror);
                    }
                    // En pausa, el ángulo nuevo se usa al reanudar.
                    if restream && !running.session.is_paused() {
                        problem = running.restream().err();
                    }
                }
                if problem.is_some() {
                    end(&mut session, false);
                }
                update(&shared, |state| {
                    if problem.is_some() {
                        state.phase = Phase::Off;
                        state.mic = false;
                    }
                    state.error = problem;
                });
            }
            Ok(Order::Start(options)) => {
                // Si el micrófono sigue en uso se conserva, para que la
                // videollamada no lo pierda al cambiar una opción.
                let keep_mic = options.mic && session.as_ref().is_some_and(|s| s.session.with_mic());
                // La pantalla se queda apagada mientras se reabre con las
                // opciones nuevas, como con el giro: si no, se prende un
                // momento en cada cambio de cámara o de lente.
                let screen = session
                    .as_mut()
                    .and_then(|running| running.screen.take().map(|screen| (running.serial.clone(), screen)));
                end(&mut session, keep_mic);
                match begin(&options, keep_mic, remembered.as_ref()) {
                    Ok(mut started) => {
                        if let Some((serial, screen)) = screen {
                            if options.screen_off && started.serial == serial {
                                started.screen = Some(screen);
                                started.screen_tried = true;
                            } else {
                                screen.stop();
                            }
                        }
                        session = Some(started);
                        update(&shared, |state| {
                            state.phase = Phase::Starting;
                            state.mic = options.mic;
                            state.error = None;
                        });
                    }
                    Err(problem) => {
                        if let Some((_, screen)) = screen {
                            screen.stop();
                        }
                        update(&shared, |state| {
                            state.phase = Phase::Off;
                            state.mic = false;
                            state.error = Some(problem);
                        })
                    }
                }
            }
            Ok(Order::Stop) => {
                end(&mut session, false);
                update(&shared, |state| {
                    state.phase = Phase::Off;
                    state.mic = false;
                    state.error = None;
                });
            }
            Ok(Order::LoadModule) => {
                let result = if sys::virtual_cam().is_some() && sys::internal_cam().is_some() {
                    Ok(())
                } else {
                    sys::load_module().map(|_| ())
                };
                update(&shared, |state| state.error = result.err());
            }
            Ok(Order::RestartAdb) => sys::restart_adb(),
            Ok(Order::WifiConnect) => {
                let result = if session.is_some() {
                    Err("Apaga la cámara antes de pasar a WiFi.".to_string())
                } else {
                    match sys::phone() {
                        Phone::Ready { serial, model, link: Link::Usb } => {
                            sys::wifi_enable(&serial)
                                .map(|addr| Remembered { addr, model, paired: false, last: None })
                        }
                        Phone::Ready { link: Link::Wifi, .. } => {
                            Err("El teléfono ya está conectado por WiFi.".to_string())
                        }
                        _ => Err("Conecta el teléfono por USB para pasarlo a WiFi.".to_string()),
                    }
                };
                match result {
                    Ok(phone) => {
                        // Si cambió de IP, se suelta la dirección vieja.
                        if let Some(old) = remembered.as_ref().filter(|old| old.addr != phone.addr) {
                            pairing::disconnect(old);
                        }
                        remember(&shared, &mut remembered, phone);
                    }
                    Err(problem) => update(&shared, |state| {
                        state.wifi.busy = false;
                        state.wifi.problem = Some(problem);
                    }),
                }
                let has_adb = shared.lock().unwrap().deps.adb;
                if session.is_none() {
                    look_for_phone(&shared, has_adb, remembered.as_ref());
                }
            }
            Ok(Order::WifiForget) => {
                if let Some(phone) = remembered.take() {
                    if session.as_ref().is_some_and(|running| running.link == Link::Wifi) {
                        end(&mut session, false);
                        update(&shared, |state| {
                            state.phase = Phase::Off;
                            state.mic = false;
                        });
                    }
                    pairing::disconnect(&phone);
                }
                config::save_phone(None);
                update(&shared, |state| state.wifi = WifiStatus::default());
            }
            Ok(Order::PairStart) => {
                let job = Pairing::new();
                let view = PairingView {
                    qr: Some(job.qr_text()),
                    progress: Progress::Waiting,
                    suggestion: None,
                };
                pairing = Some(job);
                update(&shared, |state| {
                    state.wifi.pairing = Some(view);
                    state.wifi.problem = None;
                });
            }
            Ok(Order::PairCode(addr, code)) => {
                match &mut pairing {
                    Some(job) => job.use_code(addr, code),
                    None => pairing = Some(Pairing::with_code(addr, code)),
                }
                update(&shared, |state| {
                    state.wifi.pairing = Some(PairingView {
                        qr: None,
                        progress: Progress::Connecting,
                        suggestion: None,
                    });
                    state.wifi.problem = None;
                });
            }
            Ok(Order::PairAddress(addr)) => {
                if let Some(job) = &mut pairing {
                    job.set_connect_addr(addr);
                    update(&shared, |state| {
                        if let Some(view) = &mut state.wifi.pairing {
                            view.progress = Progress::Connecting;
                        }
                    });
                }
            }
            Ok(Order::PairCancel) => pairing = None,
            Ok(Order::Quit) | Err(RecvTimeoutError::Disconnected) => {
                end(&mut session, false);
                break;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Guarda el teléfono que se acaba de conectar sin cable.
fn remember(shared: &Mutex<Snapshot>, remembered: &mut Option<Remembered>, phone: Remembered) {
    config::save_phone(Some(&phone));
    *remembered = Some(phone.clone());
    update(shared, |state| {
        let pairing = state.wifi.pairing.take();
        state.wifi = WifiStatus {
            remembered: Some(phone),
            connected: true,
            busy: false,
            problem: None,
            pairing,
        }
    });
}

/// Revisa qué teléfono hay y si el recordado está conectado por WiFi.
fn look_for_phone(shared: &Mutex<Snapshot>, has_adb: bool, remembered: Option<&Remembered>) {
    let devices = if has_adb { sys::devices() } else { Vec::new() };
    let phone = sys::pick(&devices);
    let connected = remembered.is_some_and(|wanted| {
        pairing::matching(wanted, &devices)
            .iter()
            .any(|device| device.state == DeviceState::Ready)
    });
    let cam = sys::virtual_cam();
    let fixed_size = sys::internal_cam().is_some();
    update(shared, |state| {
        state.phone = phone;
        state.cam = cam;
        state.fixed_size = fixed_size;
        state.wifi.connected = connected;
        if connected {
            state.wifi.problem = None;
        }
    });
}

/// Quién trae el video en una sesión.
enum Video {
    Scrcpy(Session),
    Own(Direct),
}

impl Video {
    fn is_own(&self) -> bool {
        matches!(self, Video::Own(_))
    }

    fn is_paused(&self) -> bool {
        matches!(self, Video::Own(direct) if direct.is_paused())
    }

    fn is_live(&self) -> bool {
        match self {
            Video::Scrcpy(session) => session.is_live(),
            Video::Own(direct) => direct.is_live(),
        }
    }

    fn finished(&mut self) -> Option<Result<(), String>> {
        match self {
            Video::Scrcpy(session) => session.finished(),
            Video::Own(direct) => direct.finished(),
        }
    }

    fn with_mic(&self) -> bool {
        match self {
            Video::Scrcpy(session) => session.with_mic,
            Video::Own(direct) => direct.with_mic,
        }
    }

    fn stop(self) {
        match self {
            Video::Scrcpy(session) => session.stop(),
            Video::Own(direct) => direct.stop(),
        }
    }
}

/// Una sesión abierta, con lo necesario para reabrirla si hay que girarla.
struct Running {
    session: Video,
    /// Giro con el que se está mandando la imagen.
    degrees: u16,
    options: Options,
    serial: String,
    link: Link,
    capture: Capture,
    /// El scrcpy que mantiene apagada la pantalla, si se pidió.
    screen: Option<ScreenOff>,
    /// Ya se intentó apagar la pantalla en esta sesión.
    screen_tried: bool,
    last_turn_check: Instant,
    /// Alguien veía la cámara en la revisión anterior del giro.
    watched: bool,
    /// Cuándo se le preguntó al teléfono si sigue ahí. `None` mientras
    /// llegan cuadros: si dejan de llegar, se le pregunta enseguida.
    last_ping: Option<Instant>,
    missed_pings: u8,
    /// Desde cuándo nadie ve la cámara (para la pausa automática).
    unwatched_since: Option<Instant>,
}

impl Running {
    /// Qué hay que hacer para pasar a las opciones nuevas.
    fn change(&self, new: &Options) -> Change {
        change(&self.options, new, self.session.is_own())
    }

    /// Por WiFi: el teléfono dejó de responder. Mientras lleguen cuadros al
    /// puente no se le pregunta nada. Si dejan de llegar (o no hay puente,
    /// con el módulo viejo), pregunta enseguida y luego cada 3 segundos, y lo
    /// da por perdido después de dos intentos sin respuesta.
    fn lost(&mut self) -> bool {
        if self.link != Link::Wifi {
            return false;
        }
        if relay::receiving(FRAMES_FRESH) {
            self.missed_pings = 0;
            self.last_ping = None;
            return false;
        }
        let every = if self.session.is_paused() { PING_EVERY_PAUSED } else { PING_EVERY };
        if self.last_ping.is_some_and(|at| at.elapsed() < every) {
            return false;
        }
        self.missed_pings = if sys::reachable(&self.serial) { 0 } else { self.missed_pings + 1 };
        self.last_ping = Some(Instant::now());
        self.missed_pings >= 2
    }

    /// Pausa automática: con el motor propio, nadie ve la cámara desde hace
    /// `PAUSE_AFTER`.
    fn idle(&mut self, watched: bool) -> bool {
        if watched || !self.options.auto_pause || !self.session.is_own() {
            self.unwatched_since = None;
            return false;
        }
        let since = *self.unwatched_since.get_or_insert_with(Instant::now);
        pause_due(since.elapsed())
    }

    /// Apaga la cámara del teléfono; «Ixtli» muestra la imagen de pausa.
    fn pause(&mut self) {
        relay_filler(Filler::Pause);
        if let Video::Own(direct) = &mut self.session {
            direct.pause();
        }
        self.unwatched_since = None;
    }

    /// Vuelve a prender la cámara del teléfono. El giro se lee antes de que
    /// lleguen los cuadros, por si el teléfono se movió durante la pausa.
    /// La imagen de pausa sigue hasta que llega el primer cuadro.
    fn resume(&mut self) -> Result<(), String> {
        if let Rotation::Auto = self.options.rotation {
            if let Some(quarters) = sys::phone_rotation(&self.serial) {
                self.degrees = self.options.rotation.degrees(self.options.facing, Some(quarters));
            }
        }
        relay_turn(self.degrees, self.options.mirror);
        if let Video::Own(direct) = &mut self.session {
            direct.resume(&self.options, &self.capture)?;
        }
        self.last_turn_check = Instant::now();
        self.watched = true;
        // Hasta que vuelvan los cuadros, se espera como al abrir.
        self.last_ping = Some(Instant::now());
        self.missed_pings = 0;
        Ok(())
    }

    /// Vuelve a arrancar el video del motor propio con las opciones actuales
    /// (otro ángulo). Mientras tanto, «Ixtli» repite el último cuadro.
    fn restream(&mut self) -> Result<(), String> {
        relay_filler(Filler::Hold);
        if let Video::Own(direct) = &mut self.session {
            direct.restart(&self.options, &self.capture)?;
        }
        self.last_ping = Some(Instant::now());
        self.missed_pings = 0;
        Ok(())
    }

    /// Con giro automático: el teléfono ya no está en la posición con la que
    /// se está mandando la imagen; devuelve el giro nuevo. Pregunta al teléfono como mucho cada 1.5 segundos
    /// si alguien ve la cámara (`watched`), o cada 10 si nadie la ve; cuando
    /// alguien la empieza a ver, pregunta enseguida.
    ///
    /// Con la pantalla apagada por Ixtli el sensor sigue activo (el teléfono
    /// sigue despierto; comprobado en el moto g34).
    fn turned(&mut self, watched: bool) -> Option<u16> {
        let started_watching = watched && !self.watched;
        self.watched = watched;
        if self.options.rotation != Rotation::Auto {
            return None;
        }
        if !turn_due(watched, started_watching, self.last_turn_check.elapsed()) {
            return None;
        }
        self.last_turn_check = Instant::now();
        // Sin dato del sensor no se toca nada.
        let quarters = sys::phone_rotation(&self.serial)?;
        let degrees = self.options.rotation.degrees(self.options.facing, Some(quarters));
        (degrees != self.degrees).then_some(degrees)
    }
}

/// Qué hace falta para cambiar de opciones con la cámara encendida.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    /// Nada, o solo el giro y el espejo del puente.
    Keep,
    /// Volver a arrancar el video del motor propio (el ángulo lo gira el
    /// teléfono). El micrófono sigue.
    Restream,
    /// Cerrar y volver a abrir la cámara.
    Reopen,
}

/// Pasar de `old` a `new`: la vista previa, el encuadre y la pausa automática
/// nunca reabren. Con el motor propio (`own`), el giro y el espejo cambian en el
/// puente y el ángulo reinicia solo el video; lo demás reabre.
fn change(old: &Options, new: &Options, own: bool) -> Change {
    let same = |options: &Options| Options {
        preview: new.preview, auto_pause: new.auto_pause, fill_frame: new.fill_frame, ..*options
    } == *new;
    if same(old) {
        return Change::Keep;
    }
    let turn_only = Options { rotation: new.rotation, mirror: new.mirror, angle: new.angle, ..*old };
    if !own || !same(&turn_only) {
        return Change::Reopen;
    }
    if direct::server_angle(old) == direct::server_angle(new) {
        Change::Keep
    } else {
        Change::Restream
    }
}

/// Ya pasó suficiente tiempo sin nadie viendo la cámara para pausarla.
fn pause_due(unwatched_for: Duration) -> bool {
    unwatched_for >= PAUSE_AFTER
}

/// Toca preguntar la posición del teléfono: enseguida si alguien acaba de
/// abrir la cámara; si no, cada 1.5 s mientras alguien la ve y cada 10 s si no.
fn turn_due(watched: bool, started_watching: bool, since_last: Duration) -> bool {
    started_watching || since_last >= if watched { TURN_EVERY } else { TURN_EVERY_UNWATCHED }
}

/// Deja todo listo y abre scrcpy. Cada paso que falla explica qué hacer.
fn begin(options: &Options, mic_ready: bool, remembered: Option<&Remembered>) -> Result<Running, String> {
    let checked = (|| {
        let deps = Deps::check();
        if let Some(problem) = deps.problem(options.mic) {
            return Err(problem);
        }
        let mut phone = sys::phone();
        // Sin cable, se intenta con el teléfono recordado.
        if let (false, Some(wanted)) = (matches!(phone, Phone::Ready { .. }), remembered) {
            match pairing::reconnect(wanted) {
                Ok(()) => phone = sys::phone(),
                Err(problem) if phone == Phone::Missing => {
                    return Err(format!("No encontré el teléfono por USB ni por WiFi. {problem}"))
                }
                Err(_) => {}
            }
        }
        match phone {
            Phone::Ready { serial, link, .. } => Ok((serial, link)),
            other => Err(other.advice().to_string()),
        }
    })();
    match checked {
        Ok((serial, link)) => open(options, &serial, link, mic_ready),
        Err(problem) => {
            if mic_ready {
                audio::remove();
            }
            Err(problem)
        }
    }
}

/// Abre scrcpy hacia la cámara virtual. Si falla, no deja el micrófono puesto.
fn open(options: &Options, serial: &str, link: Link, mic_ready: bool) -> Result<Running, String> {
    let opened = (|| {
        let cam = match sys::virtual_cam() {
            Some(cam) => cam,
            None => sys::load_module()?,
        };
        // Con la cámara interna, scrcpy escribe ahí y el puente copia a
        // «Ixtli» con tamaño fijo. Sin ella (módulo viejo), scrcpy escribe
        // directo en «Ixtli».
        let internal = sys::internal_cam();
        if internal.is_none() && (options.aspect != Aspect::Wide || options.fill_frame) {
            return Err("Actualiza v4l2loopback para usar otro formato de salida o encuadre.".into());
        }
        let sink = internal.clone().unwrap_or_else(|| cam.clone());
        // Otro programa (u otro Ixtli) ya manda video: no se le estorba.
        let relay_here = RELAY.lock().unwrap().is_some();
        if sink.streaming() || (internal.is_some() && !relay_here && cam.streaming()) {
            return Err(format!(
                "La cámara virtual «{}» ya está recibiendo video de otro programa (¿otro Ixtli, o scrcpy abierto en una terminal?). Ciérralo e intenta otra vez.",
                cam.label
            ));
        }
        if let Some(internal) = &internal {
            relay_to(&cam, internal, options);
        }
        if options.mic && !mic_ready {
            audio::create()?;
        }
        let quarters = match options.rotation {
            Rotation::Auto => sys::phone_rotation(serial),
            Rotation::Fixed(_) => None,
        };
        let degrees = options.rotation.degrees(options.facing, quarters);
        // El modo ahorro y el lente necesitan saber qué cámaras hay.
        let cameras = options.needs_cameras().then(|| sys::phone_cameras(serial)).flatten();
        let capture = options.capture(cameras.as_deref());
        // El motor propio necesita el puente (cámara interna) y el servidor de
        // scrcpy en la computadora.
        let own = options.motor == Motor::Own && internal.is_some() && direct::server().is_some();
        let video = if own {
            relay_turn(degrees, options.mirror);
            Video::Own(Direct::start(serial, link, &cam, options, &capture)?)
        } else {
            Video::Scrcpy(Session::start(serial, link, &sink, options, &capture, degrees)?)
        };
        Ok((video, capture, degrees))
    })();
    match opened {
        Ok((session, capture, degrees)) => Ok(Running {
            session,
            degrees,
            options: *options,
            serial: serial.to_string(),
            link,
            capture,
            // La pantalla se apaga cuando la cámara ya está en vivo (ver el
            // motor). Si no se puede, la cámara sigue con la pantalla prendida.
            screen: None,
            screen_tried: false,
            last_turn_check: Instant::now(),
            // Recién abierta, el giro está al día: no hace falta preguntar
            // enseguida aunque alguien la esté viendo.
            watched: true,
            // Al abrir todavía no llegan cuadros: se espera un poco antes
            // de preguntar, como antes.
            last_ping: Some(Instant::now()),
            missed_pings: 0,
            unwatched_since: None,
        }),
        Err(problem) => {
            if options.mic {
                audio::remove();
            }
            Err(problem)
        }
    }
}

/// Cierra la sesión (si hay). El micrófono virtual se quita salvo que la
/// siguiente sesión lo vaya a seguir usando.
fn end(session: &mut Option<Running>, keep_mic: bool) {
    relay_filler(Filler::Black);
    if let Some(running) = session.take() {
        let with_mic = running.session.with_mic();
        // Primero se prende la pantalla, por si la cámara tarda en cerrar.
        if let Some(screen) = running.screen {
            screen.stop();
        }
        running.session.stop();
        if with_mic && !keep_mic {
            audio::remove();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Quality;

    #[test]
    fn what_needs_reopening() {
        use Change::*;
        let old = Options::default();
        let preview = Options { preview: false, auto_pause: false, ..old };
        let turned = Options { rotation: Rotation::Fixed(90), mirror: true, ..old };
        let quality = Options { quality: Quality::FullHd, ..old };
        let angle = Options { angle: 10, ..old };
        let fill = Options { fill_frame: true, ..old };
        let aspect = Options { aspect: Aspect::Portrait, ..old };
        // La vista previa y la pausa automática nunca reabren.
        assert_eq!(change(&old, &preview, false), Keep);
        assert_eq!(change(&old, &preview, true), Keep);
        assert_eq!(change(&old, &fill, false), Keep);
        assert_eq!(change(&old, &fill, true), Keep);
        assert_eq!(change(&old, &aspect, false), Reopen);
        assert_eq!(change(&old, &aspect, true), Reopen);
        // El giro y el espejo, solo con el motor propio.
        assert_eq!(change(&old, &turned, false), Reopen);
        assert_eq!(change(&old, &turned, true), Keep);
        // El ángulo reinicia solo el video del motor propio.
        assert_eq!(change(&old, &angle, false), Reopen);
        assert_eq!(change(&old, &angle, true), Restream);
        // Con ángulo, el espejo también: el teléfono lo gira al revés.
        assert_eq!(change(&angle, &Options { mirror: true, ..angle }, true), Restream);
        assert_eq!(change(&angle, &Options { rotation: Rotation::Fixed(180), ..angle }, true), Keep);
        // Lo demás siempre reabre.
        assert_eq!(change(&old, &quality, true), Reopen);
        assert_eq!(change(&old, &Options { quality: Quality::FullHd, ..angle }, true), Reopen);
    }

    #[test]
    fn pauses_after_ten_quiet_seconds() {
        assert!(!pause_due(Duration::from_secs(9)));
        assert!(pause_due(Duration::from_secs(10)));
    }

    #[test]
    fn turn_checks_slow_down_without_viewers() {
        let secs = Duration::from_secs;
        // Alguien ve la cámara: cada 1.5 s.
        assert!(!turn_due(true, false, Duration::from_millis(1000)));
        assert!(turn_due(true, false, secs(2)));
        // Nadie la ve: cada 10 s.
        assert!(!turn_due(false, false, secs(2)));
        assert!(!turn_due(false, false, secs(9)));
        assert!(turn_due(false, false, secs(10)));
        // La acaban de abrir: enseguida.
        assert!(turn_due(true, true, Duration::ZERO));
    }
}
