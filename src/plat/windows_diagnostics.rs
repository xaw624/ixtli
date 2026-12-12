use crate::direct::{StreamError, StreamProblem};
use crate::sys::{Failure, Link, Phone};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Issue {
    NoPhone,
    Authorize,
    UsbAccess,
    Offline,
    MissingAdb,
    AdbTimeout,
    AdbError,
    WifiDiscovery,
    WifiPair,
    WifiAddress,
    WifiReconnect,
    Transport(Link),
    Scrcpy,
    Decoder,
    VirtualCamera,
    AndroidVersion,
    CameraBlocked,
    CameraBusy,
    CaptureFormat,
    NoVideo,
}

#[derive(Clone, Debug)]
pub(super) struct Diagnostic {
    pub(super) issue: Issue,
    pub(super) detail: Option<String>,
}

impl Diagnostic {
    pub(super) fn new(issue: Issue) -> Self {
        Self { issue, detail: None }
    }

    pub(super) fn with_detail(issue: Issue, detail: impl Into<String>) -> Self {
        Self { issue, detail: Some(detail.into()) }
    }

    pub(super) fn adb(failure: Failure) -> Self {
        if failure.timed_out {
            Self::new(Issue::AdbTimeout)
        } else {
            Self::with_detail(Issue::AdbError, failure.message)
        }
    }

    pub(super) fn for_phone(phone: &Phone) -> Option<Self> {
        let issue = match phone {
            Phone::Missing => Issue::NoPhone,
            Phone::Unauthorized => Issue::Authorize,
            Phone::NoPermission => Issue::UsbAccess,
            Phone::Offline => Issue::Offline,
            Phone::Ready { .. } => return None,
        };
        Some(Self::new(issue))
    }

    pub(super) fn capture(error: StreamError, link: Link) -> Self {
        let issue = match error.problem {
            StreamProblem::Scrcpy => Issue::Scrcpy,
            StreamProblem::Transport => Issue::Transport(link),
            StreamProblem::Authorization => Issue::Authorize,
            StreamProblem::Decoder => Issue::Decoder,
            StreamProblem::AndroidVersion => Issue::AndroidVersion,
            StreamProblem::CameraBlocked => Issue::CameraBlocked,
            StreamProblem::CameraBusy => Issue::CameraBusy,
            StreamProblem::CaptureFormat => Issue::CaptureFormat,
            StreamProblem::Unknown => Issue::NoVideo,
        };
        Self::with_detail(issue, error.detail)
    }
}

impl Issue {
    pub(super) fn guidance(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::NoPhone => ("ADB no detectó ningún celular", &[
                "Si usas USB, conecta el teléfono desbloqueado con un cable de datos. Si solo carga, prueba otro cable y otro puerto.",
                "En Ajustes, busca Opciones de desarrollador y confirma que Depuración USB esté activa. Si todavía no aparece ese menú, abre la guía USB.",
                "Si prefieres Wi-Fi, activa Depuración inalámbrica en Android y usa Vincular con QR.",
            ]),
            Self::Authorize => ("Falta autorizar la depuración en Android", &[
                "Desbloquea el teléfono y busca el aviso de depuración. Si estás usando USB y no aparece, vuelve a conectar el cable.",
                "Acepta el aviso si reconoces esta computadora. Ixtli vuelve a comprobar la conexión automáticamente.",
            ]),
            Self::UsbAccess => ("ADB reportó un problema de acceso por USB", &[
                "Desconecta el teléfono, desbloquéalo y vuelve a conectarlo. Comprueba que Windows lo reconozca como dispositivo USB.",
                "Si Windows muestra un error para ese dispositivo, revisa su controlador en el Administrador de dispositivos.",
            ]),
            Self::Offline => ("El celular aparece en ADB, pero no responde", &[
                "Desbloquea el teléfono y vuelve a conectar el cable. Si sigue sin responder, prueba otro puerto y vuelve a revisar.",
            ]),
            Self::MissingAdb => ("Ixtli no encuentra adb.exe", &[
                "Agrega la carpeta de scrcpy o Platform Tools al PATH, donde esté adb.exe con sus archivos, o colócalos junto a ixtli.exe.",
                "Cierra Ixtli y vuelve a abrirlo para que lea el PATH actualizado.",
            ]),
            Self::AdbTimeout => ("ADB tardó demasiado en responder", &[
                "Espera unos segundos y pulsa Revisar de nuevo. Si el problema continúa, cierra otras herramientas que usen ADB y vuelve a abrir Ixtli.",
            ]),
            Self::AdbError => ("No se pudo consultar ADB", &[
                "Revisa el detalle y comprueba que la carpeta de ADB esté completa. Luego pulsa Revisar de nuevo.",
            ]),
            Self::WifiDiscovery => ("No se detectó el celular por Wi-Fi", &[
                "Conecta el celular y la computadora a la misma red local. En Android, activa Depuración inalámbrica.",
                "Genera otro QR y escanéalo desde Vincular dispositivo con código QR, dentro de Depuración inalámbrica.",
            ]),
            Self::WifiPair => ("La vinculación por Wi-Fi falló", &[
                "Comprueba que Depuración inalámbrica siga activa y que ambos equipos estén en la misma red. Genera otro QR si el intento anterior caducó.",
            ]),
            Self::WifiAddress => ("El celular está vinculado, pero no se abrió la conexión", &[
                "En la pantalla principal de Depuración inalámbrica, copia la Dirección IP y puerto en el campo de arriba. El puerto de conexión puede ser distinto al de vinculación.",
            ]),
            Self::WifiReconnect => ("No se pudo reconectar el celular por Wi-Fi", &[
                "Revisa la red y la depuración inalámbrica. Pulsa Reconectar por WiFi. Si la dirección cambió, vuelve a vincularlo con QR.",
            ]),
            Self::Transport(Link::Usb) => ("Falló la comunicación por USB", &[
                "Vuelve a conectar el cable de datos y espera a que Ixtli detecte el celular. Después intenta encender la cámara.",
            ]),
            Self::Transport(Link::Wifi) => ("Falló la comunicación por Wi-Fi", &[
                "Comprueba que ambos equipos siguen en la misma red y que Depuración inalámbrica siga activa. Vuelve a conectar el teléfono.",
            ]),
            Self::Scrcpy => ("Ixtli no pudo preparar scrcpy", &[
                "Comprueba que scrcpy.exe y scrcpy-server estén juntos, sean de la misma versión y que la carpeta de scrcpy esté en el PATH.",
            ]),
            Self::Decoder => ("Ixtli no pudo iniciar el decodificador de video", &[
                "Comprueba que FFmpeg para Windows esté disponible en el PATH o junto a ixtli.exe. Reinicia Ixtli si cambiaste el PATH.",
            ]),
            Self::VirtualCamera => ("No se pudo iniciar la cámara virtual de Windows", &[
                "Cierra las ventanas de Ixtli y vuelve a abrir la app. Si el detalle menciona la DLL, ejecuta de nuevo el instalador.",
            ]),
            Self::AndroidVersion => ("La captura requiere Android 12 o posterior", &[
                "Consulta la versión en Ajustes → Acerca del teléfono. Si es anterior, actualiza Android o usa otro celular.",
            ]),
            Self::CameraBlocked => ("Android reportó que la cámara está bloqueada", &[
                "Abre los ajustes rápidos de Android y comprueba que Acceso a la cámara esté activo. Luego vuelve a encender Ixtli.",
            ]),
            Self::CameraBusy => ("Android reportó que la cámara está ocupada", &[
                "Cierra la cámara y cualquier app del teléfono que la esté utilizando. Luego vuelve a encender Ixtli.",
            ]),
            Self::CaptureFormat => ("La cámara rechazó el formato de video", &[
                "Con la cámara apagada, elige 720p y desactiva Modo ahorro si está activo. Luego prueba de nuevo.",
            ]),
            Self::NoVideo => ("No se pudo determinar por qué se detuvo el video", &[
                "Comprueba que Android permita el acceso a la cámara y que ninguna otra app la esté usando. Prueba a encender Ixtli a 720p.",
            ]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorization_is_distinct_from_no_usb_device() {
        for (phone, issue) in [
            (Phone::Missing, Issue::NoPhone),
            (Phone::Unauthorized, Issue::Authorize),
            (Phone::NoPermission, Issue::UsbAccess),
            (Phone::Offline, Issue::Offline),
        ] {
            assert_eq!(Diagnostic::for_phone(&phone).unwrap().issue, issue);
        }
    }

    #[test]
    fn connection_failure_keeps_the_link_used_by_the_stream() {
        let error = StreamError { problem: StreamProblem::Transport, detail: "test".into() };
        assert_eq!(Diagnostic::capture(error, Link::Wifi).issue, Issue::Transport(Link::Wifi));
    }
}
