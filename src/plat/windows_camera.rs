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
use crate::config::{Capture, Options, Quality, Rotation};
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

type Create = unsafe extern "C" fn(i32, i32, f32) -> *mut c_void;
type Delete = unsafe extern "C" fn(*mut c_void);
type SendFrame = unsafe extern "C" fn(*mut c_void, *const c_void);

pub(crate) struct Camera {
    handle: *mut c_void,
    send: SendFrame,
    delete: Delete,
    _library: Library,
    preview: Arc<Preview>,
    width: usize,
    height: usize,
}

// Un solo lector usa el emisor a la vez. El mutex conserva el mismo emisor al
// reconectar, y el último dueño lo libera después de cerrar el lector.
unsafe impl Send for Camera {}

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
            let handle = create(width as i32, height as i32, f32::from(fps));
            if handle.is_null() {
                return Err("No pude iniciar la cámara virtual Ixtli. Cierra otra instancia de Ixtli e inténtalo de nuevo.".into());
            }
            Ok(Self {
                handle,
                send,
                delete,
                _library: library,
                preview,
                width,
                height,
            })
        }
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
    framing: Mutex<Framing>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Framing {
    rotation: Rotation,
    fill: bool,
}

impl From<&Options> for Framing {
    fn from(options: &Options) -> Self {
        Self { rotation: options.rotation, fill: options.fill_frame }
    }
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

pub(crate) fn decoder_args(options: &Options) -> Vec<String> {
    let (width, height) = output_size(options);
    let mut filters = Vec::new();
    if options.saver {
        // La cámara y el codificador de Android conservan el perfil normal.
        // Se descartan cuadros antes de girar, escalar y convertir a BGR.
        filters.push(r"select=not(mod(n\,2))");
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

pub(crate) enum Event {
    Live,
    Recovering,
    NoticeUnavailable,
    Finished(Result<(), Diagnostic>),
}

pub(crate) struct Video {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub(crate) events: mpsc::Receiver<Event>,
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
            framing: Mutex::new(Framing::from(&options)),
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
        *self.preview.framing.lock().unwrap() = Framing::from(options);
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

fn capture_settings(options: &Options) -> Capture {
    Capture {
        camera_id: None,
        size: output_quality(options).size().into(),
        fps: 30,
        bit_rate: options.saver.then_some("2M"),
    }
}

pub(super) fn output_quality(options: &Options) -> Quality {
    if options.saver {
        Quality::Hd
    } else {
        options.quality
    }
}

pub(super) fn output_size(options: &Options) -> (usize, usize) {
    options.aspect.frame(output_quality(options))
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
    let capture = capture_settings(options);
    let fps = if options.saver { 15 } else { capture.fps };
    let camera = Camera::open(preview.clone(), output_size(options), fps)
        .map_err(|detail| Diagnostic::with_detail(Issue::VirtualCamera, detail))?;
    let camera = Arc::new(Mutex::new(camera));
    let mut had_video = false;
    let mut retries = 0;
    let mut needs_push = true;
    let mut notice = None;
    while !stop.load(Ordering::Relaxed) {
        let framing = *preview.framing.lock().unwrap();
        let active = Options { rotation: framing.rotation, fill_frame: framing.fill, ..*options };
        preview.latest.lock().unwrap().take();
        let result = Stream::open(
            serial, link, &active, &capture, needs_push, Output::Camera(camera.clone()),
        )
        .map_err(|error| Diagnostic::capture(error, link))
        .and_then(|mut stream| {
            needs_push = false;
            monitor(&mut stream, serial, link, &active, stop, events, &mut had_video, &mut retries, &preview.framing, &mut notice)
        });
        match result {
            Ok(StreamEnd::Stop) => return Ok(()),
            // El consumidor conserva el mismo filtro DirectShow y sus dimensiones.
            Ok(StreamEnd::ApplyFraming) => retries = 0,
            Err(_) if stop.load(Ordering::Relaxed) => return Ok(()),
            Err(_) if options.saver && had_video && retries < MAX_RETRIES => {
                retries += 1;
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
    ApplyFraming,
}

fn monitor(
    stream: &mut Stream,
    serial: &str,
    link: Link,
    options: &Options,
    stop: &AtomicBool,
    events: &mpsc::Sender<Event>,
    had_video: &mut bool,
    retries: &mut u8,
    framing: &Mutex<Framing>,
    notice: &mut Option<PhoneNotice>,
) -> Result<StreamEnd, Diagnostic> {
    let started = Instant::now();
    let mut first_frame = None::<Instant>;
    let mut last_frame = started;
    let active = Framing::from(options);
    while !stop.load(Ordering::Relaxed) {
        if *framing.lock().unwrap() != active {
            return Ok(StreamEnd::ApplyFraming);
        }
        if let Some(problem) = stream.finished(link, options.saver) {
            return Err(Diagnostic::capture(problem, link));
        }
        if stream.received_frame() {
            last_frame = Instant::now();
            if first_frame.is_none() {
                first_frame = Some(last_frame);
                *had_video = true;
                let _ = events.send(Event::Live);
                if notice.is_none() {
                    *notice = PhoneNotice::start(serial);
                }
                if notice.is_none() {
                    let _ = events.send(Event::NoticeUnavailable);
                }
            } else if first_frame.is_some_and(|first| first.elapsed() >= STABLE_AFTER) {
                *retries = 0;
            }
            if notice.as_mut().is_some_and(|notice| notice.pulse().is_err()) {
                *notice = None;
                let _ = events.send(Event::NoticeUnavailable);
            }
        } else if first_frame.is_none() && started.elapsed() >= START_TIMEOUT {
            return Err(Diagnostic::with_detail(Issue::NoVideo, "El teléfono se conectó, pero no llegaron cuadros de video."));
        } else if first_frame.is_some() && last_frame.elapsed() >= FRAME_TIMEOUT {
            return Err(Diagnostic::with_detail(Issue::NoVideo, "Dejaron de llegar cuadros de video."));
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
        let capture = capture_settings(&options);
        assert_eq!(
            (capture.size.as_str(), capture.fps, capture.bit_rate),
            ("1280x720", 30, Some("2M"))
        );
        assert!(decoder_args(&options)[1].starts_with(r"select=not(mod(n\,2)),transpose=clock,hflip,scale=1280:720:"));
        let normal = Options { saver: false, ..options };
        assert!(decoder_args(&normal)[1].starts_with("transpose=clock,hflip,scale=1920:1080:"));
    }

    #[test]
    fn output_aspect_and_fill_do_not_change_the_phone_capture() {
        use crate::config::Aspect;
        let options = Options { aspect: Aspect::Portrait, fill_frame: true, ..Options::default() };
        assert_eq!(output_size(&options), (720, 1280));
        assert_eq!(capture_settings(&options).size, "1280x720");
        assert!(decoder_args(&options)[1].contains("crop=720:1280,setsar=1"));
        let complete = Options { aspect: Aspect::Classic, fill_frame: false, ..options };
        assert_eq!(output_size(&complete), (960, 720));
        assert!(decoder_args(&complete)[1].contains("pad=960:720:"));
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
