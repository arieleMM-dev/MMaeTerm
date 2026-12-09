# MMaeTerm para VS Code

MMaeTerm 0.26.0 para Windows x64. En el desplegable junto al botón + de la terminal integrada encontrarás los perfiles **MMaeTerm (PowerShell)**, **MMaeTerm (CMD)**, **MMaeTerm (PowerShell 7)** y **MMaeTerm (WSL)**. También puedes elegir uno con **Terminal: Select Default Profile**.

## Consola interactiva

Abre un perfil MMaeTerm en la carpeta de tu proyecto y ejecuta `mmaeterm ui`. También puedes abrirla desde la paleta con **MMaeTerm: Abrir consola**. Cambia de pestaña con clic, Tab o las flechas. Pulsa `q` para volver al shell.

- **Puertos** muestra los servicios TCP asociados al proyecto y su origen. Pulsa `g` para consultar los puertos de todo Windows, `i` para inspeccionar ejecutable/propietario/argumentos saneados y `d` para detener un proceso verificado con confirmación. En la CLI, `mmaeterm ports inspect PUERTO` y `mmaeterm ports stop PUERTO` exponen el mismo control seguro.
- **Docker** permite iniciar, detener, pausar, reanudar y reiniciar contenedores con confirmación, y consultar sus logs. Docker Engine debe estar en ejecución.
- **Entorno** muestra versiones y disponibilidad de herramientas del proyecto.
- **Tareas** reúne acciones sugeridas, scripts npm, tareas configuradas e historial. Las tareas muestran un plan antes de ejecutarse.
- **Git** muestra la rama, los cambios y el diff del archivo seleccionado.
- **Comandos** permite buscar de forma difusa por categoría, editar argumentos y revisar el comando antes de ejecutarlo. Ábrelo con `mmaeterm commands` en un perfil MMaeTerm. Desde el shell también dispones de `mmaeterm history`, `mmaeterm snippets` y `mmaeterm complete`.
- **Recursos** muestra CPU, RAM y procesos en vivo con pausa, orden e historial de la sesión. Ábrelo con `mmaeterm monitor`.
- **Consumo** muestra el historial local de tokens de Codex por modelo y nivel. Selecciona la fuente con `mmaeterm usage source set --codex-local` y abre **MMaeTerm: Consultar consumo de Codex** desde la paleta. Los datos de facturación ausentes aparecen como N/D.
- **HTTP** permite revisar, enviar e inspeccionar las peticiones del proyecto. Crea una colección con `mmaeterm http init` y abre **MMaeTerm: Abrir cliente HTTP** desde la paleta.
- **Salud** comprueba la disponibilidad de tus servicios locales y permite activar alertas. Configúrala con `mmaeterm health init` y abre **MMaeTerm: Abrir Salud del proyecto**.
- **Registros** reúne la salida de tareas y npm capturada con `--record-logs` y los contenedores que elijas. Abre **MMaeTerm: Abrir centro de registros** desde la paleta.

Puedes abrir una pestaña directamente con `mmaeterm ports`, `mmaeterm docker`, `mmaeterm doctor`, `mmaeterm tasks` o `mmaeterm git`. Los comandos `mmaeterm workspace list` y `mmaeterm processes` se usan desde el shell.

## Configuración

Las terminales de Windows incluyen el directorio del núcleo en PATH. En WSL usa `mmaeterm.exe` si la interoperabilidad de Windows está activada y el ejecutable está disponible en PATH. Para usar otra instalación compatible, indica la ruta absoluta de `mmaeterm.exe` en el ajuste de usuario `mmaeterm.corePath`. La extensión requiere una ventana local y de confianza.

## Desarrollar

Compila el workspace Rust en release y ejecuta `extensions/vscode/package.ps1` desde PowerShell. Instala el paquete local con **Extensions: Install from VSIX**. Para verificarlo, ejecuta `node --test extensions/vscode/test/core.test.js` y `extensions/vscode/test/run.ps1 -VsixPath target/release/mmaeterm-vscode-0.26.0-win32-x64.vsix`. Añade `-WithWsl` si hay una distribución WSL configurada.
