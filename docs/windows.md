# Ixtli para Windows 10

Ixtli publica el video del Android como una cámara DirectShow llamada **Ixtli**
en Windows 10 x64 (720p o 1080p). El micrófono virtual usa VB-CABLE.

1. Ejecuta `ixtli-<versión>-windows-x64-setup.exe`. Instala Ixtli, registra la
   cámara y agrega un acceso directo al menú Inicio. Necesita permisos de
   administrador durante la instalación.
2. Agrega al `PATH` las carpetas extraídas de [scrcpy para Windows](https://github.com/Genymobile/scrcpy/blob/master/doc/windows.md)
   y [FFmpeg](https://ffmpeg.org/download.html#build-windows), o coloca sus archivos
   junto a `ixtli.exe`. Ixtli usa ADB, `scrcpy.exe` para leer la versión del
   servidor, `scrcpy-server` de esa misma versión y `ffmpeg.exe`.
3. Abre **Ixtli** como usuario normal. Conecta el Android por USB, activa
   **Depuración USB** y acepta el aviso. En Ixtli, selecciona **Trasera** o
   **Frontal** y pulsa **Encender**. La **Vista previa** aparece dentro de
   la ventana. Puedes ocultarla sin interrumpir la cámara virtual.
   Hay una sola instancia de Ixtli por sesión de Windows.
4. Una vez que Ixtli muestre **En vivo**, abre Meet en un navegador de
   64 bits, ve a **Configuración → Video** y elige **Ixtli**. Si Meet estaba
   abierto antes del registro, vuelve a abrir la pestaña.

Para desinstalar, cierra Ixtli y las aplicaciones que usan la cámara y quita
Ixtli desde **Configuración → Aplicaciones**. Si usas el ZIP portátil, extráelo
completo y ejecuta `.\registrar-camara.ps1` desde PowerShell x64 como
administrador para registrar la cámara. Usa `-Quitar` para retirarla.

En **Vista previa de salida** elige la **Posición del celular**. Usa **De pie**
para sostenerlo en vertical, o la miniatura que indique hacia qué lado apunta
su borde superior. Ixtli compensa el giro según la lente seleccionada. **Completa**
conserva la imagen entera y **Rellenar** recorta los bordes para ocupar el cuadro.
La vista previa muestra el mismo encuadre que recibe la cámara virtual.
**Auto** sigue el sensor de orientación cuando está disponible. Si Android
expone varios lentes, el selector **Lente** aparece debajo de **Cámara**.
Puedes cambiar el lado, el lente y el encuadre con la cámara encendida.
La captura se actualiza mientras la cámara virtual conserva el mismo formato.

Con la cámara apagada puedes cambiar **Calidad** y **Formato de salida**.
**16:9** es el formato predeterminado. También puedes elegir **4:3** o **9:16**.
En **Ajustes avanzados** puedes usar **Ángulo** y **Espejo**. El modo ahorro
busca una resolución de captura cercana a 480p y un perfil de 15 o 24 fps
que admita el teléfono. Usa 2 Mb/s y conserva el tamaño de salida elegido.
En Windows limita el video de salida a unos 15 fps y reintenta abrir la
cámara si la transmisión se interrumpe. Si cambias el formato, la calidad o
los fps con Meet abierto, vuelve a seleccionar la cámara para que negocie
el formato nuevo.

## Micrófono y pausa automática

1. Instala [VB-CABLE](https://vb-audio.com/Cable/) y habilita sus dos dispositivos
   en la configuración de sonido de Windows.
2. Activa **Usar el micrófono del celular**. Si Ixtli está apagado, pulsa **Encender**.
3. Cuando Ixtli muestre **Micrófono activo**, elige **CABLE Output** como micrófono
   de tu videollamada. El audio del celular se envía a **CABLE Input**.

Con **Pausa automática** activada, Ixtli apaga la cámara del celular después
de diez segundos sin vista previa ni una aplicación leyendo video. Se reanuda
al abrir la cámara **Ixtli** en la videollamada o activar **Mostrar vista previa**.
El micrófono sigue funcionando durante la pausa. Para usarla con una instalación
anterior, actualiza también el filtro DirectShow con el instalador o el ZIP.

En la tarjeta **Teléfono**, abre **Ayuda con permisos** para consultar los
pasos de USB, autorización del equipo, acceso a la cámara en Android y
permisos de Meet. Si algo falla, la tarjeta **Diagnóstico** muestra lo que
Ixtli observó, los pasos para corregirlo y una acción para volver a comprobar.
Si ADB no detecta el teléfono, la app guía la revisión del cable de datos y
de la depuración USB. Cuando Android reporta que falta autorizar la
computadora, muestra ese paso específico. La vinculación por Wi-Fi muestra
si la búsqueda caducó o si hace falta introducir la dirección de conexión.

Cuando llega el primer cuadro, Ixtli muestra en Android **Ixtli está usando
la cámara**. Si Android permite descartar el aviso y lo deslizas, Ixtli lo
vuelve a mostrar mientras siga llegando video. Al detener la cámara, el aviso
se retira. Si se pierde la conexión, caduca en segundos. Para que Android
pueda mostrarlo, permite las notificaciones del canal **Cámara de Ixtli**.

Para vincular por WiFi, abre **Vincular con QR** en Ixtli y escanea desde
**Opciones de desarrollador → Depuración inalámbrica → Vincular dispositivo con
código QR** en Android. Los dos equipos deben estar en la misma red. Si Ixtli
pide una dirección al terminar de vincular, usa la **Dirección IP y puerto** de
la pantalla principal de Depuración inalámbrica.

También puedes elegir **Vincular dispositivo con código de vinculación** en
Android e introducir en Ixtli la dirección y el código de seis dígitos que
muestra esa pantalla.

La configuración de vinculación se guarda en `%APPDATA%\ixtli`.

## Actualizaciones y aportaciones

Ixtli busca versiones estables al abrirse y cada seis horas mientras está abierto.
En **Actualizaciones** también puedes comprobarlas manualmente. Si hay un
instalador para Windows x64, puedes descargarlo. Ixtli compara el tamaño y el
SHA-256 con los que publica GitHub Releases. Con la cámara apagada, **Cerrar e
instalar** cierra Ixtli y abre el instalador de Windows para que lo confirmes.

El flujo de GitHub construye el instalador y lo adjunta a las publicaciones
de versiones con una etiqueta como `v0.2.5`, que debe coincidir con `Cargo.toml`.

**Donar** muestra los enlaces configurados de PayPal y Ko-fi. Para activarlos
en los próximos instaladores, configura las variables del repositorio
`IXTLI_PAYPAL_URL` e `IXTLI_KOFI_URL`. En una compilación local usa las mismas
variables de entorno antes de ejecutar `cargo build`.

Para compilar con Rust y las herramientas de C++ de Visual Studio:

```powershell
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = '-C target-feature=+crt-static'
cargo test --locked --target x86_64-pc-windows-msvc
cargo build --locked --release --target x86_64-pc-windows-msvc
.\compilar-camara-windows.ps1
.\compilar-aviso-android.ps1 -AndroidJar C:\Android\platforms\android-35\android.jar -R8Jar C:\Android\build-tools\35.0.0\lib\d8.jar
.\empaquetar-windows.ps1 -Executable target/x86_64-pc-windows-msvc/release/ixtli.exe
.\compilar-instalador-windows.ps1 -Executable target/x86_64-pc-windows-msvc/release/ixtli.exe
```

Para generar el instalador, usa un JDK y el SDK de Android para compilar el
aviso, y agrega `ISCC.exe` de Inno Setup al `PATH` o indica su ruta con
`-Compiler`.

El filtro usa [Softcam 1.8.1](https://github.com/tshino/softcam/tree/v1.8.1)
(MIT) con una identidad y una memoria compartida propias de Ixtli.
Se puede compilar con MinGW-w64 x64 mediante
`.\compilar-camara-windows.ps1 -MinGWBin C:\ruta\a\mingw64\bin`.
