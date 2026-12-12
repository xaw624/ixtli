//! Lleva el audio PCM de scrcpy a la entrada de VB-CABLE por WASAPI.

use std::collections::VecDeque;
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_DeviceDesc;
use windows::Win32::Media::Audio::{
    eCapture, eRender, EDataFlow, IAudioClient, IAudioRenderClient, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_NOPERSIST,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE_ACTIVE, WAVEFORMATEX,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED, STGM_READ,
};

use crate::direct::Transport;
use crate::sys::Link;

const RATE: u32 = 48_000;
const FRAME: usize = 4; // Dos canales PCM de 16 bits.
const MAX_QUEUED: usize = RATE as usize * FRAME / 10;
pub(super) const DRIVER_URL: &str = "https://vb-audio.com/Cable/";

pub(super) struct Microphone {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Microphone {
    pub(super) fn start(serial: &str, link: Link, report: impl Fn(Result<(), String>) + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let signal = stop.clone();
        let serial = serial.to_owned();
        let worker = thread::spawn(move || {
            if let Err(error) = run(&serial, link, &signal, &report) {
                if !signal.load(Ordering::Relaxed) {
                    report(Err(error));
                }
            }
        });
        Self { stop, worker: Some(worker) }
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run(
    serial: &str, link: Link, stop: &AtomicBool, report: &impl Fn(Result<(), String>),
) -> Result<(), String> {
    let _com = Apartment::open().map_err(audio_error)?;
    let output = Render::open()?;
    if stop.load(Ordering::Relaxed) {
        return Ok(());
    }
    let mut transport = Transport::microphone(serial, link).map_err(|error| error.detail)?;
    transport.socket.set_nonblocking(true).map_err(|e| e.to_string())?;
    let mut queue = VecDeque::with_capacity(MAX_QUEUED + 4096);
    let mut bytes = [0; 4096];
    let mut last_data = Instant::now();
    let mut started = false;
    while !stop.load(Ordering::Relaxed) {
        // Limita cada ráfaga para que la salida y la señal de parada no se queden esperando.
        for _ in 0..8 {
            match transport.socket.read(&mut bytes) {
                Ok(0) => return Err("Se cerró el micrófono del celular.".into()),
                Ok(n) => {
                    queue.extend(&bytes[..n]);
                    let excess = queue.len().saturating_sub(MAX_QUEUED);
                    queue.drain(..excess / FRAME * FRAME);
                    last_data = Instant::now();
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("Se perdió el audio del celular. {e}")),
            }
        }
        if !started && queue.len() >= FRAME {
            output.play().map_err(audio_error)?;
            started = true;
            report(Ok(()));
        }
        if started {
            output.write(&mut queue).map_err(audio_error)?;
        }
        if last_data.elapsed() >= Duration::from_secs(5) {
            return Err("Dejó de llegar audio del celular.".into());
        }
        thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

fn audio_error(error: windows::core::Error) -> String {
    format!("Windows no pudo enviar audio a VB-CABLE. {error}")
}

struct Apartment;

impl Apartment {
    fn open() -> windows::core::Result<Self> {
        // SAFETY: el hilo es exclusivo del micrófono. El guard lo desinicializa al salir.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED)? };
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: las interfaces COM se liberan en el mismo hilo antes que este guard.
        unsafe { CoUninitialize() };
    }
}

struct Render {
    client: IAudioClient,
    render: IAudioRenderClient,
    frames: u32,
}

impl Render {
    fn open() -> Result<Self, String> {
        // SAFETY: COM está iniciado en este hilo y WASAPI copia el formato al inicializar.
        unsafe {
            let endpoints: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(audio_error)?;
            let output = cable(&endpoints, eRender).map_err(audio_error)?;
            let input = cable(&endpoints, eCapture).map_err(audio_error)?;
            let (Some(output), Some(_)) = (output, input) else {
                return Err("Instala o habilita VB-CABLE en Windows para usar el micrófono virtual.".into());
            };
            let client: IAudioClient = output.Activate(CLSCTX_ALL, None).map_err(audio_error)?;
            let format = WAVEFORMATEX {
                wFormatTag: 1, nChannels: 2, nSamplesPerSec: RATE,
                nAvgBytesPerSec: RATE * FRAME as u32, nBlockAlign: FRAME as u16,
                wBitsPerSample: 16, cbSize: 0,
            };
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
                    | AUDCLNT_STREAMFLAGS_NOPERSIST,
                300_000, 0, &format, None,
            ).map_err(audio_error)?;
            let frames = client.GetBufferSize().map_err(audio_error)?;
            let render = client.GetService().map_err(audio_error)?;
            Ok(Self { client, render, frames })
        }
    }

    fn play(&self) -> windows::core::Result<()> {
        // SAFETY: el cliente WASAPI se inicializó en este mismo hilo.
        unsafe { self.client.Start() }
    }

    fn write(&self, samples: &mut VecDeque<u8>) -> windows::core::Result<()> {
        // SAFETY: el tamaño proviene del búfer de este cliente. Toda llamada a
        // GetBuffer con tamaño positivo se empareja con una a ReleaseBuffer.
        unsafe {
            let frames = self.frames.saturating_sub(self.client.GetCurrentPadding()?);
            if frames == 0 {
                return Ok(());
            }
            let ptr = self.render.GetBuffer(frames)?;
            let target = std::slice::from_raw_parts_mut(ptr, frames as usize * FRAME);
            let count = (samples.len().min(target.len()) / FRAME) * FRAME;
            for (out, byte) in target[..count].iter_mut().zip(samples.drain(..count)) {
                *out = byte;
            }
            target[count..].fill(0);
            self.render.ReleaseBuffer(frames, 0)
        }
    }
}

impl Drop for Render {
    fn drop(&mut self) {
        // SAFETY: el cliente se libera en el mismo hilo que lo inicializó.
        let _ = unsafe { self.client.Stop() };
    }
}

fn cable(endpoints: &IMMDeviceEnumerator, flow: EDataFlow) -> windows::core::Result<Option<IMMDevice>> {
    // SAFETY: el almacén de propiedades es de solo lectura y la memoria COM se libera aquí.
    unsafe {
        let devices = endpoints.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
        for index in 0..devices.GetCount()? {
            let device = devices.Item(index)?;
            let mut value = match device.OpenPropertyStore(STGM_READ)
                .and_then(|store| store.GetValue(&PKEY_Device_DeviceDesc))
            {
                Ok(value) => value,
                Err(_) => continue,
            };
            let name = PropVariantToStringAlloc(&value);
            let _ = PropVariantClear(&mut value);
            if let Ok(name) = name {
                let description = name.to_string();
                CoTaskMemFree(Some(name.0.cast()));
                if description.is_ok_and(|desc| desc.eq_ignore_ascii_case("VB-Audio Virtual Cable")) {
                    return Ok(Some(device));
                }
            }
        }
    }
    Ok(None)
}
