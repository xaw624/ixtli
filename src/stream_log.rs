//! Diagnósticos compartidos de los procesos de captura.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::sync::{Arc, Mutex};
use std::thread;

use crate::sys::Link;

pub(crate) const LOG_LINES: usize = 200;

/// Aviso cuando el teléfono deja de responder por la red.
pub const LOST_WIFI: &str =
    "Se perdió la conexión WiFi con el teléfono. Revisa que el teléfono y esta computadora sigan en la misma red.";

#[derive(Default)]
pub(crate) struct Log {
    pub(crate) lines: VecDeque<String>,
    pub(crate) last_error: Option<String>,
    pub(crate) last_warning: Option<String>,
    pub(crate) sink_started: bool,
    /// El servidor de scrcpy ya arrancó en el teléfono.
    pub(crate) server_started: bool,
}

impl Log {
    pub(crate) fn push(&mut self, line: String) {
        if line.contains("v4l2 sink started") {
            self.sink_started = true;
        }
        if line.contains("[server]") {
            self.server_started = true;
        }
        if line.contains("ERROR") {
            self.last_error = Some(line.clone());
        } else if line.contains("WARN") {
            self.last_warning = Some(line.clone());
        }
        if self.lines.len() == LOG_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }
}

pub(crate) fn pump(stream: impl Read + Send + 'static, log: Arc<Mutex<Log>>) {
    thread::spawn(move || {
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            log.lock().unwrap().push(line);
        }
    });
}

/// La cámara del teléfono no aceptó el tamaño o los cuadros pedidos.
pub(crate) fn camera_rejected(line: &str) -> bool {
    let lower = line.to_lowercase();
    lower.contains("camera device is currently in the error state")
        || lower.contains("not supported by hal")
}

/// Traduce los errores más comunes de scrcpy a algo que se pueda resolver.
pub(crate) fn explain(raw: &str, link: Link, saver: bool) -> String {
    let lower = raw.to_lowercase();
    // La cámara rechazó el tamaño al abrirse. scrcpy también dice «Device
    // disconnected», así que esto va antes que la conexión perdida.
    let rejected = camera_rejected(raw);
    let known = if lower.contains("not supported before android 12") {
        "Tu teléfono necesita Android 12 o más nuevo para compartir la cámara."
    } else if rejected
        || (lower.contains("camera")
            && (lower.contains("size") || lower.contains("no matching") || lower.contains("fps")))
    {
        if saver {
            "La cámara de tu teléfono no acepta el modo ahorro. Apágalo e intenta otra vez."
        } else {
            "La cámara de tu teléfono no acepta esa calidad. Prueba con 720p."
        }
    } else if lower.contains("device disconnected")
        || lower.contains("could not find any adb device")
    {
        match link {
            Link::Usb => "Se perdió la conexión con el teléfono. Revisa el cable USB.",
            Link::Wifi => LOST_WIFI,
        }
    } else if lower.contains("unauthorized") {
        "Falta aceptar el aviso de depuración USB en el teléfono."
    } else if lower.contains("v4l2") || lower.contains("failed to open output") {
        "No se pudo enviar el video a la cámara virtual. ¿La está usando otro programa?"
    } else {
        return format!("scrcpy se cerró con un error: {}", raw.trim());
    };
    known.to_string()
}
