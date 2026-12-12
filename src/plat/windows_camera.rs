//! Puente entre los cuadros decodificados y el filtro DirectShow de Ixtli.

use std::ffi::c_void;
use std::io::{self, Read, Write};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use iced::widget::image;
use libloading::os::windows::{
    Library, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
};

use super::windows_diagnostics::{Diagnostic, Issue};
use super::windows_audio::Microphone;
use crate::config::{Options, Rotation, PAUSE_AFTER};
use crate::direct::{Output, Stream};
use crate::plat::tool_path;
use crate::sys::{self, Link};

const DLL: &str = "ixtli-camera.dll";
pub(crate) const PREVIEW_EVERY: Duration = Duration::from_millis(100);
const PREVIEW_MAX_SIDE: usize = 640;
const START_TIMEOUT: Duration = Duration::from_secs(15);
const FRAME_TIMEOUT: Duration = Duration::from_secs(4);
const STABLE_AFTER: Duration = Duration::from_secs(30);
const MAX_RETRIES: u8 = 2;
const SAVER_FPS: u16 = 15;
const TURN_EVERY: Duration = Duration::from_millis(1500);

type Create = unsafe extern "C" fn(i32, i32, f32) -> *mut c_void;
type Delete = unsafe extern "C" fn(*mut c_void);
type SendFrame = unsafe extern "C" fn(*mut c_void, *const c_void);
type HasReader = unsafe extern "C" fn(*mut c_void) -> bool;

pub(crate) struct Camera {
    handle: *mut c_void,
    send: SendFrame,
    has_reader: Option<HasReader>,
    delete: Delete,
    _library: Library,
    preview: Arc<Preview>,
    width: usize,
    height: usize,
}

// Escribe un solo hilo a la vez. El filtro sincroniza la consulta de lectores
// con su memoria compartida y el último dueño libera el emisor.
unsafe impl Send for Camera {}
unsafe impl Sync for Camera {}

impl Camera {
    fn open(
        preview: Arc<Preview>,
        (width, height): (usize, usize),
        fps: u16,
    ) -> Result<Self, String> {
        let exe =
            std::env::current_exe().map_err(|e| format!("No pude localizar ixtli.exe: {e}"))?;
        let path = exe.with_file_name(DLL);
        if !path.is_file() {
            return Err(format!(
                "Falta {DLL} junto a ixtli.exe. Reinstala Ixtli o extrae el ZIP completo."
            ));
        }
        // SAFETY: se carga solo el filtro distribuido al lado del ejecutable,
        // con la ABI documentada de Softcam y sin buscar DLL en el directorio actual.
        unsafe {
            let library = Library::load_with_flags(
                &path,
                LOAD_LIBRARY_SEARCH_DEFAULT_DIRS | LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
            )
            .map_err(|e| format!("No pude cargar {DLL}: {e}"))?;
            let error = |e| format!("El filtro DirectShow no es compatible: {e}");
            let create = *library.get::<Create>(b"scCreateCamera").map_err(error)?;
            let delete = *library.get::<Delete>(b"scDeleteCamera").map_err(error)?;
            let send = *library.get::<SendFrame>(b"scSendFrame").map_err(error)?;
            let has_reader = library.get::<HasReader>(b"scHasActiveReader").ok().map(|symbol| *symbol);
            let handle = create(width as i32, height as i32, f32::from(fps));
            if handle.is_null() {
                return Err("No pude iniciar la cámara virtual Ixtli. Cierra otra instancia de Ixtli e inténtalo de nuevo.".into());
            }
            Ok(Self {
                handle,
                send,
                has_reader,
                delete,
                _library: library,
                preview,
                width,
                height,
            })
        }
    }

    fn watched(&self) -> bool {
        self.preview.wanted.load(Ordering::Relaxed)
            || self.has_reader.is_none_or(|read| {
                // SAFETY: este Camera mantiene vivo el emisor y su biblioteca.
                unsafe { read(self.handle) }
            })
    }

    fn show_pause(&self) {
        let mut frame = vec![24; self.width * self.height * 3];
        let bar = self.width.min(self.height) / 20;
        let middle = self.width / 2;
        for y in self.height / 2 - bar * 2..self.height / 2 + bar * 2 {
            let from = y * self.width;
            frame[(from + middle - bar * 2) * 3..(from + middle - bar) * 3].fill(200);
            frame[(from + middle + bar) * 3..(from + middle + bar * 2) * 3].fill(200);
        }
        // SAFETY: el lector de FFmpeg ya se cerró y el cuadro es BGR24.
        unsafe { (self.send)(self.handle, frame.as_ptr().cast()) };
    }

    pub(crate) fn feed(&self, mut source: impl Read, mut on_frame: impl FnMut()) -> io::Result<()> {
        let mut frame = vec![0; self.width * self.height * 3];
        let mut last_preview = None::<Instant>;
        while read_frame(&mut source, &mut frame)? {
            // SAFETY: el cuadro tiene los bytes BGR24 esperados por el filtro.
            unsafe { (self.send)(self.handle, frame.as_ptr().cast()) };
            on_frame();
            if self.preview.wanted.load(Ordering::Relaxed)
                && last_preview.is_none_or(|last| last.elapsed() >= PREVIEW_EVERY)
            {
                last_preview = Some(Instant::now());
                let handle = preview_image(&frame, self.width, self.height);
                // Solo se guarda el cuadro más reciente. El lector no espera a la ventana.
                *self.preview.latest.lock().unwrap() = Some(handle);
            }
        }
        Ok(())
    }
}

struct Preview {
    wanted: AtomicBool,
    latest: Mutex<Option<image::Handle>>,
    settings: Mutex<Options>,
}

fn preview_image(bgr: &[u8], width: usize, height: usize) -> image::Handle {
    let step = width.max(height).div_ceil(PREVIEW_MAX_SIDE);
    let (w, h) = (width.div_ceil(step), height.div_ceil(step));
    let mut rgba = Vec::with_capacity(w * h * 4);
    for row in (0..height).step_by(step) {
        for col in (0..width).step_by(step) {
            let pixel = (row * width + col) * 3;
            rgba.extend_from_slice(&[bgr[pixel + 2], bgr[pixel + 1], bgr[pixel], 255]);
        }
    }
    image::Handle::from_rgba(w as u32, h as u32, rgba)
}

impl Drop for Camera {
    fn drop(&mut self) {
        // SAFETY: este objeto conserva tanto el handle como la DLL hasta aquí.
        unsafe { (self.delete)(self.handle) };
    }
}

fn read_frame(mut source: impl Read, frame: &mut [u8]) -> io::Result<bool> {
    match source.read_exact(&mut frame[..1]) {
        Ok(()) => {
            source.read_exact(&mut frame[1..])?;
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) fn decoder_args(options: &Options, capture_fps: u16) -> Vec<String> {
    let (width, height) = options.output_size();
    let mut filters: Vec<&str> = Vec::new();
    let limit;
    if options.saver && capture_fps > SAVER_FPS {
        // Si la cámara no acepta 15 fps, descarta cuadros antes de convertirlos.
        limit = format!(r"select=lt(mod(n*{SAVER_FPS}\,{capture_fps})\,{SAVER_FPS})");
        filters.push(&limit);
    }
    filters.extend_from_slice(match options.rotation.degrees(options.facing, None) {
        90 => &["transpose=clock"],
        180 => &["hflip", "vflip"],
        270 => &["transpose=cclock"],
        _ => &[],
    });
    if options.mirror {
        filters.push("hflip");
    }
    let fit = if options.fill_frame {
        format!("scale={width}:{height}:force_original_aspect_ratio=increase:force_divisible_by=2,crop={width}:{height},setsar=1")
    } else {
        format!("scale={width}:{height}:force_original_aspect_ratio=decrease:force_divisible_by=2,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,setsar=1")
    };
    filters.push(&fit);
    vec![
        "-vf".into(),
        filters.join(","),
        "-pix_fmt".into(),
        "bgr24".into(),
        "-threads:v".into(),
        "1".into(),
        "-f".into(),
        "rawvideo".into(),
    ]
}

pub(super) enum Event {
    Live,
    Paused,
    Resuming,
    PauseUnavailable,
    Microphone(Result<(), String>),
    Recovering,
    NoticeUnavailable,
    Finished(Result<(), Diagnostic>),
}

pub(crate) struct Video {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub(super) events: mpsc::Receiver<Event>,
    preview: Arc<Preview>,
}

impl Video {
    pub(crate) fn start(serial: String, link: Link, options: Options) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let signal = stop.clone();
        let (send, events) = mpsc::channel();
        let preview = Arc::new(Preview {
            wanted: AtomicBool::new(options.preview),
            latest: Mutex::new(None),
            settings: Mutex::new(options),
        });
        let frame_output = preview.clone();
        let thread = thread::spawn(move || {
            let report = run_video(&serial, link, &options, &signal, &send, frame_output);
            let _ = send.send(Event::Finished(report));
        });
        Self {
            stop,
            thread: Some(thread),
            events,
            preview,
        }
    }

    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub(crate) fn set_preview(&self, enabled: bool) {
        self.preview.wanted.store(enabled, Ordering::Relaxed);
        if !enabled {
            self.preview.latest.lock().unwrap().take();
        }
    }

    pub(crate) fn next_preview(&self) -> Option<image::Handle> {
        self.preview.latest.lock().unwrap().take()
    }

    pub(crate) fn set_framing(&self, options: &Options) {
        *self.preview.settings.lock().unwrap() = *options;
    }

    pub(super) fn set_auto_pause(&self, pause: bool) {
        self.preview.settings.lock().unwrap().auto_pause = pause;
    }

    pub(super) fn set_microphone(&self, enabled: bool) {
        self.preview.settings.lock().unwrap().mic = enabled;
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        self.stop();
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
    }
}

struct PhoneNotice {
    child: Child,
    next_pulse: Instant,
}

impl PhoneNotice {
    fn start(serial: &str) -> Option<Self> {
        let local = std::env::current_exe().ok()?.with_file_name("ixtli-android.jar");
        if !local.is_file() {
            return None;
        }
        let remote = "/data/local/tmp/ixtli-android.jar";
        sys::run_for("adb", &["-s", serial, "push", local.to_str()?, remote], Duration::from_secs(3)).ok()?;
        let child = crate::plat::command("adb".as_ref())
            .args(["-s", serial, "shell", "-T"])
            .arg(format!("CLASSPATH={remote} app_process / ixtli.android.CameraNotice"))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        Some(Self { child, next_pulse: Instant::now() })
    }

    fn pulse(&mut self) -> io::Result<()> {
        let now = Instant::now();
        if now >= self.next_pulse {
            self.next_pulse = now + Duration::from_secs(1);
            self.child.stdin.as_mut().unwrap().write_all(b"\n")?;
        }
        Ok(())
    }
}

impl Drop for PhoneNotice {
    fn drop(&mut self) {
        // EOF pide al teléfono retirar el aviso. El vencimiento sirve si se corta ADB.
        drop(self.child.stdin.take());
        let until = Instant::now() + Duration::from_secs(1);
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < until {
            thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn run_video(
    serial: &str,
    link: Link,
    options: &Options,
    stop: &AtomicBool,
    events: &mpsc::Sender<Event>,
    preview: Arc<Preview>,
) -> Result<(), Diagnostic> {
    if tool_path("ffmpeg.exe").is_none() {
        return Err(Diagnostic::with_detail(Issue::Decoder, "No encontré ffmpeg.exe."));
    }
    let fps = if options.saver { SAVER_FPS } else { options.capture(None).fps };
    let camera = Camera::open(preview.clone(), options.output_size(), fps)
        .map_err(|detail| Diagnostic::with_detail(Issue::VirtualCamera, detail))?;
    let camera = Arc::new(camera);
    if camera.has_reader.is_none() {
        let _ = events.send(Event::PauseUnavailable);
    }
    let mut status = CaptureStatus::default();
    let mut needs_push = true;
    let mut was_auto = false;
    while !stop.load(Ordering::Relaxed) {
        let configured = *preview.settings.lock().unwrap();
        status.sync_microphone(configured.mic, serial, link, events);
        let mut active = configured;
        let auto = configured.rotation == Rotation::Auto;
        if auto {
            if !was_auto {
                status.device_quarters = sys::phone_rotation(serial);
            }
            active.rotation = Rotation::Fixed(
                configured.rotation.degrees(configured.facing, status.device_quarters),
            );
        }
        was_auto = auto;
        let cameras = active.needs_cameras().then(|| sys::phone_cameras(serial)).flatten();
        let capture = active.capture(cameras.as_deref());
        if stop.load(Ordering::Relaxed) {
            break;
        }
        preview.latest.lock().unwrap().take();
        let result = Stream::open(
            serial, link, &active, &capture, needs_push, Output::Camera(camera.clone()),
        )
        .map_err(|error| Diagnostic::capture(error, link))
        .and_then(|mut stream| {
            needs_push = false;
            monitor(&mut stream, serial, link, &configured, stop, events, &camera, &mut status)
        });
        match result {
            Ok(StreamEnd::Stop) => return Ok(()),
            Ok(StreamEnd::Pause) => {
                camera.show_pause();
                status.notice.take();
                let _ = events.send(Event::Paused);
                let mut last_check = Instant::now();
                let mut missed = 0;
                while !stop.load(Ordering::Relaxed) && !camera.watched() {
                    let settings = *preview.settings.lock().unwrap();
                    if !settings.auto_pause {
                        break;
                    }
                    status.sync_microphone(settings.mic, serial, link, events);
                    if last_check.elapsed() >= Duration::from_secs(10) {
                        missed = if sys::reachable(serial) { 0 } else { missed + 1 };
                        last_check = Instant::now();
                        if missed >= 2 {
                            return Err(Diagnostic::new(Issue::Transport(link)));
                        }
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                if !stop.load(Ordering::Relaxed) {
                    was_auto = false;
                    status.resuming = true;
                    status.retries = 0;
                    let _ = events.send(Event::Resuming);
                }
            }
            // El consumidor conserva el mismo filtro DirectShow y sus dimensiones.
            Ok(StreamEnd::ApplyFraming) => status.retries = 0,
            Err(_) if stop.load(Ordering::Relaxed) => return Ok(()),
            Err(ref problem) if status.had_video && status.retries < MAX_RETRIES
                && (options.saver || status.resuming && matches!(
                    problem.issue, Issue::CameraBusy | Issue::NoVideo | Issue::Transport(_),
                )) =>
            {
                status.retries += 1;
                let _ = events.send(Event::Recovering);
                for _ in 0..5 {
                    if stop.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
            Err(problem) => return Err(problem),
        }
    }
    Ok(())
}

enum StreamEnd {
    Stop,
    Pause,
    ApplyFraming,
}

#[derive(Default)]
struct CaptureStatus {
    had_video: bool,
    resuming: bool,
    retries: u8,
    notice: Option<PhoneNotice>,
    device_quarters: Option<u8>,
    microphone: Option<Microphone>,
}

impl CaptureStatus {
    fn sync_microphone(&mut self, enabled: bool, serial: &str, link: Link, events: &mpsc::Sender<Event>) {
        if !enabled {
            self.microphone.take();
        } else if self.microphone.is_none() {
            let events = events.clone();
            self.microphone = Some(Microphone::start(serial, link, move |result| {
                let _ = events.send(Event::Microphone(result));
            }));
        }
    }
}

fn monitor(
    stream: &mut Stream,
    serial: &str,
    link: Link,
    configured: &Options,
    stop: &AtomicBool,
    events: &mpsc::Sender<Event>,
    camera: &Camera,
    status: &mut CaptureStatus,
) -> Result<StreamEnd, Diagnostic> {
    let started = Instant::now();
    let mut first_frame = None::<Instant>;
    let mut last_frame = started;
    let mut last_turn = started;
    let mut unwatched_since = None::<Instant>;
    let active = configured.rotation.degrees(configured.facing, status.device_quarters);
    while !stop.load(Ordering::Relaxed) {
        let settings = *camera.preview.settings.lock().unwrap();
        let capture = Options { auto_pause: configured.auto_pause, mic: configured.mic, ..settings };
        if capture != *configured {
            return Ok(StreamEnd::ApplyFraming);
        }
        status.sync_microphone(settings.mic, serial, link, events);
        if let Some(problem) = stream.finished(link, configured.saver) {
            return Err(Diagnostic::capture(problem, link));
        }
        if stream.received_frame() {
            last_frame = Instant::now();
            if first_frame.is_none() {
                first_frame = Some(last_frame);
                status.had_video = true;
                status.resuming = false;
                let _ = events.send(Event::Live);
                if status.notice.is_none() {
                    status.notice = PhoneNotice::start(serial);
                }
                if status.notice.is_none() {
                    let _ = events.send(Event::NoticeUnavailable);
                }
            } else if first_frame.is_some_and(|first| first.elapsed() >= STABLE_AFTER) {
                status.retries = 0;
            }
            if status.notice.as_mut().is_some_and(|notice| notice.pulse().is_err()) {
                status.notice = None;
                let _ = events.send(Event::NoticeUnavailable);
            }
        } else if first_frame.is_none() && started.elapsed() >= START_TIMEOUT {
            return Err(Diagnostic::with_detail(Issue::NoVideo, "El teléfono se conectó, pero no llegaron cuadros de video."));
        } else if first_frame.is_some() && last_frame.elapsed() >= FRAME_TIMEOUT {
            return Err(Diagnostic::with_detail(Issue::NoVideo, "Dejaron de llegar cuadros de video."));
        }
        if first_frame.is_some() && settings.auto_pause && !camera.watched() {
            if unwatched_since.get_or_insert_with(Instant::now).elapsed() >= PAUSE_AFTER {
                return Ok(StreamEnd::Pause);
            }
        } else {
            unwatched_since = None;
        }
        if first_frame.is_some() && configured.rotation == Rotation::Auto && last_turn.elapsed() >= TURN_EVERY {
            status.device_quarters = sys::phone_rotation(serial).or(status.device_quarters);
            last_turn = Instant::now();
            let degrees = configured.rotation.degrees(configured.facing, status.device_quarters);
            if active != degrees {
                return Ok(StreamEnd::ApplyFraming);
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(StreamEnd::Stop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_converts_bgr_and_keeps_row_order() {
        let frame = preview_image(&[0, 0, 255, 255, 0, 0], 1, 2);
        let image::Handle::Rgba {
            width,
            height,
            pixels,
            ..
        } = frame
        else {
            panic!("se esperaba RGBA");
        };
        assert_eq!((width, height), (1, 2));
        assert_eq!(&pixels[..], &[255, 0, 0, 255, 0, 0, 255, 255]);
    }

    #[test]
    fn preview_downsamples_to_at_most_640_pixels() {
        let raw = vec![14; 1280 * 720 * 3];
        let frame = preview_image(&raw, 1280, 720);
        let image::Handle::Rgba {
            width,
            height,
            pixels,
            ..
        } = frame
        else {
            panic!("se esperaba RGBA");
        };
        assert_eq!((width, height), (640, 360));
        assert_eq!(pixels.len(), 640 * 360 * 4);
    }

    #[test]
    fn video_settings_apply_to_both_outputs() {
        use crate::config::{Quality, Rotation};
        let options = Options {
            quality: Quality::FullHd,
            rotation: Rotation::Fixed(90),
            mirror: true,
            saver: true,
            ..Options::default()
        };
        let capture = options.capture(None);
        assert_eq!(
            (capture.size.as_str(), capture.fps, capture.bit_rate),
            ("1280x720", 30, Some("2M"))
        );
        assert!(decoder_args(&options, capture.fps)[1].starts_with(r"select=lt(mod(n*15\,30)\,15),transpose=clock,hflip,scale=1920:1080:"));
        assert!(decoder_args(&options, 15)[1].starts_with("transpose=clock,hflip,scale=1920:1080:"));
        let normal = Options { saver: false, ..options };
        assert!(decoder_args(&normal, 30)[1].starts_with("transpose=clock,hflip,scale=1920:1080:"));
    }

    #[test]
    fn output_aspect_and_fill_do_not_change_the_phone_capture() {
        use crate::config::Aspect;
        let options = Options { aspect: Aspect::Portrait, fill_frame: true, ..Options::default() };
        assert_eq!(options.output_size(), (720, 1280));
        assert_eq!(options.capture(None).size, "1280x720");
        assert!(decoder_args(&options, 30)[1].contains("crop=720:1280,setsar=1"));
        let complete = Options { aspect: Aspect::Classic, fill_frame: false, ..options };
        assert_eq!(complete.output_size(), (960, 720));
        assert!(decoder_args(&complete, 30)[1].contains("pad=960:720:"));
    }

    #[test]
    fn only_delivers_complete_frames() {
        let mut source = &b"abcdefg"[..];
        let mut frame = [0; 3];
        assert!(read_frame(&mut source, &mut frame).unwrap());
        assert_eq!(&frame, b"abc");
        assert!(read_frame(&mut source, &mut frame).unwrap());
        assert_eq!(&frame, b"def");
        assert_eq!(
            read_frame(&mut source, &mut frame).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert!(!read_frame(&mut source, &mut frame).unwrap());
    }
}
