# MMaeTerm

Terminal nativa en Rust para desarrollo en Windows. MMaeTerm reúne una aplicación de escritorio, una CLI y una extensión para VS Code que compartirán el motor y las herramientas de proyecto. El funcionamiento básico de la terminal será local y los módulos de IA se activarán bajo demanda.

## Ventana de escritorio para Windows

Abre mmaeterm-desktop.exe para iniciar CMD en una ventana de MMaeTerm. Escribe comandos en la cuadrícula, ajusta el tamaño de la ventana y usa la rueda para consultar la salida anterior. Escribe exit para cerrar el panel activo. Si era el único de la pestaña, también se cierra la pestaña. La ventana se cierra al terminar la última sesión.

~~~cmd
"C:\Proyectos\Terminal\target\release\mmaeterm-desktop.exe" cmd --cwd "C:\Proyectos\Terminal"
~~~

Usa + para elegir el shell de otra pestaña. Cada pestaña conserva su sesión y su historial.

Pulsa **Buscar** o **Ctrl+Shift+F** para buscar en la salida del panel activo y su historial retenido. **Enter** o **F3** avanza, **↑** vuelve a la coincidencia anterior y **Esc** cierra la barra. **Copiar** o **Ctrl+Shift+C** copia la coincidencia activa. La copia de una selección conserva los enlaces y rutas que la terminal partió visualmente.

**F11** activa la pantalla completa en el monitor actual. Pulsa F11 de nuevo para recuperar el tamaño, la posición y los controles de la ventana.

Pulsa **Ctrl+K** (atajo configurable con `mmaeterm history config --palette ATAJO`) para abrir la **paleta de acciones global** con búsqueda difusa sobre acciones de escritorio, historial persistente, favoritos, snippets, alias, scripts de `package.json`, tareas y catálogo de comandos. Dentro de la paleta, pulsa **Tab** para activar el autocompletado contextual de comandos, subcomandos, opciones, scripts y rutas; **Enter** ejecuta la acción o inserta el comando en el panel activo para revisarlo antes de lanzarlo.

### Herramientas y temas

Abre **Herramientas** en la barra superior o pulsa **Ctrl+Shift+U**. En una ventana ancha, el panel comparte espacio con la terminal. En una ventana estrecha, ocupa temporalmente el área de trabajo. Pulsa Esc o vuelve a hacer clic en **Herramientas** para cerrarlo.

- **Puertos** muestra los servicios TCP asociados a la carpeta inicial de la sesión activa. Busca por puerto, nombre, proceso u origen desde el campo de búsqueda o con `/`. **Ver sistema** cambia el alcance. Selecciona una fila para **Inspeccionar** (ejecutable, propietario, identidad y argumentos saneados), copiar su dirección, abrir un puerto HTTP local o **Detener** el proceso con confirmación y revalidación de identidad.
- **Docker** muestra los contenedores, logs, métricas, terminal interna y controles de ciclo de vida. Si hay un archivo Compose en el proyecto, aparece una fila con el stack y sus acciones.
- **Entorno** muestra las versiones de las herramientas del proyecto. **Git** muestra la rama y los cambios, con diffs de trabajo y preparados donde corresponda.
- **Temas** permite comparar muestras y aplicar Menta Nocturna, Mandarina Solar, Órbita Azul, Cereza Láser, Cristal Ártico, Papel Lunar, Uva Cósmica o Café de Medianoche. **Acento propio** abre el selector de color de Windows para el tema activo. El fondo, la barra y la selección cambian al aplicar. La elección se guarda en el perfil de Windows.
- **Tareas** reúne los scripts npm, las tareas configuradas y las acciones del proyecto. Elige **Ver plan** y luego **Abrir ejecución** para confirmar en una pestaña dedicada. El historial muestra etapas, resultados y cancelación de ejecuciones activas.
- **Comandos** permite buscar por categoría o texto con `/`. Selecciona **Preparar** para editar los argumentos de `mmaeterm`, **Revisar** para comprobarlos y **Ejecutar** para abrir una pestaña de salida. Las pestañas de salida conservan el resultado y el código al terminar.
- **Recursos** muestra gráficas de CPU y RAM de Windows y los procesos ordenados por uso. Puedes pausar, cambiar la frecuencia entre 1, 2 y 5 segundos, y retener 30, 60 o 120 muestras durante la sesión. **Historial** muestra las muestras conservadas.
- **Consumo** muestra tokens observados de Codex, agrupados por modelo y nivel, y su actividad diaria. Abre la vista después de seleccionar la fuente local.
- **HTTP** muestra las peticiones guardadas del proyecto. **Abrir cliente HTTP** lanza una pestaña para cambiar de entorno, revisar una petición y examinar su respuesta.
- **Salud** reúne las comprobaciones locales del proyecto. **Abrir monitor de salud** abre la vista para hacer una muestra, vigilar cambios y consultar alertas.
- **Registros** abre el centro de npm, tareas administradas y Docker en una pestaña de la terminal.
- **Workspaces** abre carpetas mediante el selector de Windows y recupera perfiles en ventanas nuevas. Usa **Guardar como** para crear un perfil con la distribución actual, o **Ctrl+Shift+S** para actualizar el perfil de la ventana.

Con el panel enfocado, usa 1 a 9 para cambiar de pestaña, 0 para Consumo y ↑/↓ para seleccionar. En Workspaces, `f` abre el selector de carpetas. En Temas, Enter aplica la opción seleccionada y la tecla `a` abre el selector de acento.

| Atajo | Acción |
|---|---|
| Ctrl+Shift+T | Abrir otra pestaña con el shell de inicio. |
| Ctrl+Shift+N | Abrir el selector de shells. |
| Ctrl+Tab / Ctrl+Shift+Tab | Ir a la pestaña siguiente o anterior. |
| Ctrl+Shift+R | Renombrar la pestaña activa. Enter guarda y Esc cancela. |
| Ctrl+Shift+W | Cerrar la pestaña activa tras confirmar. |

El prototipo usa ConPTY, un parser VT y la fuente Consolas de Windows. La aplicación admite PowerShell y CMD como opciones de inicio. La compatibilidad completa con WSL, IME y aplicaciones TUI sigue en evaluación.

### Paneles y portapapeles

Los dos botones junto a + dividen la pestaña en paneles laterales o apilados. Cada panel tiene su shell y su historial. Haz clic en el panel donde quieres escribir o usa Ctrl+Shift+O. Arrastra el divisor para ajustar el tamaño. Cambiar la orientación conserva las dos sesiones abiertas.

| Atajo | Acción |
|---|---|
| Ctrl+Shift+D / Ctrl+Shift+H | Dividir en paneles laterales o apilados. |
| Ctrl+Shift+Flechas | Mover el divisor en el eje de la división actual. |
| Ctrl+Shift+O | Cambiar el foco al otro panel. |
| Ctrl+Shift+X | Cerrar el panel activo con confirmación. |
| Ctrl+Shift+C | Copiar el texto que selecciones con el ratón. |
| Ctrl+Shift+V | Pegar texto en el panel activo. El pegado de varias líneas pide confirmación. |

El pegado usa bracketed paste cuando el shell lo activa y retira caracteres de control del portapapeles. Ctrl+C conserva su función de interrumpir comandos.

## CLI para Windows

`mmaeterm shell` inicia el shell en la terminal anfitriona. Allí puedes ejecutar comandos, conservar la carpeta de trabajo y salir con `exit`. `mmaeterm probe` abre una sesión ConPTY independiente, ejecuta CMD y comprueba la captura de su salida. La opción --pty abre un shell interactivo mediante ConPTY. Escribe comandos y redimensiona la ventana durante la sesión. La salida se dibuja en la terminal anfitriona.

```powershell
cargo run --locked -- probe
cargo run --locked -- shell --pty cmd --cwd "C:\Proyectos\Terminal"
cargo run --locked -- shell powershell
```

`powershell` abre Windows PowerShell 5.1. `pwsh` busca PowerShell 7 en `PATH` y `wsl` requiere una distribución instalada. El prototipo aún requiere validar WSL y las aplicaciones de pantalla completa.

## Integración con VS Code

MMaeTerm 0.26.0 incluye una extensión autocontenida para VS Code en Windows x64. Instala el paquete con **Extensions: Install from VSIX** o desde CMD.

~~~cmd
code --install-extension "C:\Proyectos\Terminal\target\release\mmaeterm-vscode-0.26.0-win32-x64.vsix"
~~~

En el desplegable de perfiles junto al botón + de la terminal integrada aparecen **MMaeTerm (PowerShell)**, **MMaeTerm (CMD)**, **MMaeTerm (PowerShell 7)** y **MMaeTerm (WSL)**. Para elegir uno como predeterminado, usa **Terminal: Select Default Profile**. Los perfiles usan los shells reales mediante ConPTY y el renderizador integrado de VS Code.

Abre un perfil MMaeTerm dentro de tu proyecto y ejecuta `mmaeterm ui`, o usa **MMaeTerm: Abrir consola** desde la paleta. Las pestañas **Puertos**, **Docker**, **Entorno**, **Tareas**, **Git**, **Comandos**, **Recursos**, **Consumo**, **HTTP**, **Salud** y **Registros** se abren dentro de la terminal. Haz clic en ellas o muévete con Tab y las flechas. Pulsa `q` para volver al shell.

Desde un perfil MMaeTerm puedes abrir **Comandos** con `mmaeterm commands`. Escribe `/` para filtrar por categoría o texto. Selecciona un comando con Enter para ver sus opciones y editar los argumentos. Pulsa Enter para revisarlos y `s` para ejecutar en la carpeta del proyecto. La salida aparece en la misma terminal.

La consola detecta el proyecto desde la carpeta de trabajo, incluso al abrirla en una subcarpeta. Reconoce manifiestos de Flutter/Dart, Node, Python, Rust, Java, Go, .NET y otros ecosistemas. Usa `mmaeterm ui --cwd RUTA` para trabajar con otra carpeta. En Tareas puedes elegir un script npm, una acción sugerida o una tarea configurada. La ejecución muestra su plan y solicita confirmación.

Los workspaces guardados se consultan con `mmaeterm workspace list` y se abren en Desktop con `mmaeterm workspace open NOMBRE`. Puedes usar la consola interactiva desde un proyecto aunque todavía no lo hayas guardado como workspace.

La extensión incluye el CLI y Desktop de la misma versión. Si tienes otra instalación, puedes seleccionar su CLI mediante la configuración de usuario `mmaeterm.corePath`. La extensión verifica la compatibilidad del protocolo local con `mmaeterm capabilities --json`. El código de la extensión y su empaquetador están en `extensions/vscode`.

## Cliente HTTP

Desde el proyecto, `mmaeterm http init` crea una plantilla editable llamada `mmaeterm.http.json`. Una colección contiene peticiones y entornos. Usa **MMaeTerm: Abrir cliente HTTP** en la paleta de VS Code o **Herramientas → HTTP → Abrir cliente HTTP** en escritorio. En la consola, **e** cambia el entorno, **Enter** abre la vista previa y **s** envía.

~~~cmd
mmaeterm http init
mmaeterm http list
mmaeterm http plan salud --env local
mmaeterm http run salud --env local
mmaeterm http GET http://127.0.0.1:3000/health --json
~~~

La plantilla incluye una petición y dos entornos de ejemplo. Ajusta el puerto y la ruta a tu servicio. Puedes guardar objetos JSON en `body` y referencias como `{{base}}` en la URL. Para una cabecera que necesita un secreto, guarda el nombre de la variable, por ejemplo `"X-API-Key": {"env":"MI_API_KEY"}`. Para Bearer usa `"bearer_env": "MI_TOKEN"`. Define esas variables en el entorno de la terminal que envía la petición.

El informe muestra estado, duración, cabeceras y cuerpo. Los errores HTTP conservan su respuesta. El transporte usa curl de Windows y conserva la verificación TLS. Presenta las redirecciones para revisión. La respuesta admite hasta 1 MiB y el tiempo de espera se puede ajustar de 1 a 30 segundos. En scripts, `--yes` autoriza el envío y `--json` devuelve el informe completo.

## Salud del proyecto

Ejecuta `mmaeterm health init` en tu proyecto para crear `mmaeterm.health.json`. La plantilla apunta al puerto local 4321 y a `/health`. Ajusta la URL al endpoint real de tu servicio. Puedes configurar comprobaciones independientes de HTTP, TCP y tareas de MMaeTerm.

~~~cmd
mmaeterm health init
mmaeterm health plan
mmaeterm health check
mmaeterm ui health
~~~

En la vista Salud, **r** hace una comprobación, **p** inicia o pausa el monitor y **a** muestra las alertas si están activadas. **l** recarga la configuración y pausa el monitor. Cambiar de vista pausa el seguimiento periódico. En VS Code también puedes abrir **MMaeTerm: Abrir Salud del proyecto**.

Usa el tipo `task` para comprobar si un paso ejecutado mediante `mmaeterm tasks run` sigue activo. Por ejemplo, `{"type":"task","task":"api"}` verifica el paso `api`. Con `{"type":"task_port","task":"api","address":"127.0.0.1:4321"}` compruebas si ese puerto pertenece al proceso o a un descendiente de la tarea. Si pertenece a otro proceso, aparece un conflicto.

Las comprobaciones HTTP y TCP usan direcciones locales de loopback, como `127.0.0.1` o `[::1]`. HTTP espera un código 2xx por defecto y admite un código explícito con `status`. Con `"alerts":true` y `"failure_threshold":2`, una caída o un conflicto emite un aviso tras dos muestras consecutivas. La recuperación aparece al volver a un estado disponible.

Para pruebas o scripts, `mmaeterm health wait --timeout 30 --json` espera que todas las comprobaciones estén disponibles. `check` y `wait` usan código de salida 2 cuando la comprobación termina sin estar disponible. `mmaeterm health watch --samples 5 --json` produce una línea JSON por muestra con las alertas correspondientes.

## Centro de registros

Ejecuta una tarea con `--record-logs` o elige **Guardar salida** en la pestaña Tareas. La captura es local y optativa por ejecución. Guarda hasta 512 KiB de los mensajes que las tareas escriben en stdout y stderr. Evita activar la captura en tareas que impriman credenciales. MMaeTerm conserva la captura junto a su entrada del historial.

~~~cmd
mmaeterm project run dev --record-logs
mmaeterm tasks run api --record-logs
mmaeterm ui logs
mmaeterm logs --source npm --level error --since 60 --contains conexión
mmaeterm logs --container mi-api --container mi-base --limit 50
mmaeterm logs --session ID --json
mmaeterm logs report --output diagnostico.json
~~~

Abre **MMaeTerm: Abrir centro de registros** en VS Code o **Herramientas → Registros** en escritorio. Pulsa **r** para actualizar, **/** para buscar texto, **o** para cambiar de origen, **n** para cambiar de nivel, **t** para alternar el intervalo y **s** para filtrar por la sesión de la línea seleccionada. **Enter** muestra el mensaje completo que se capturó. La severidad se estima con el prefijo del mensaje y su canal. La vista reciente consulta hasta 20 ejecuciones con captura.

En la pestaña Docker, selecciona un contenedor y pulsa **j** para añadirlo a Registros. Puedes consultar hasta tres contenedores elegidos, con hasta 300 líneas recientes por contenedor. MMaeTerm consulta esa salida bajo demanda y la muestra en UTC. [Documentación de Docker sobre registros](https://docs.docker.com/reference/cli/docker/container/logs/).

El informe incluye tecnologías detectadas, disponibilidad de herramientas, cantidad de puertos del proyecto, comprobaciones de salud configuradas y estado de las últimas ejecuciones. Sus campos están limitados a etiquetas conocidas, estados y totales. Las rutas, los argumentos, las variables de entorno y el contenido de los registros quedan fuera del informe. `--output` crea un archivo nuevo y rechaza destinos existentes.

## Consumo local de Codex

Selecciona la carpeta de sesiones para que **Herramientas → Consumo** en escritorio y **MMaeTerm: Consultar consumo de Codex** en VS Code puedan leerla bajo demanda. También puedes pasar un archivo `rollout-*.jsonl` o directorio con `--source` para una sola consulta. La configuración guarda la ruta elegida. `source clear` retira esa selección.

~~~cmd
mmaeterm usage source set --codex-local
mmaeterm ui usage
mmaeterm usage --days 7
mmaeterm usage --from 2026-12-01 --until 2026-12-08 --json
mmaeterm usage --days all --csv > consumo.csv
~~~

Los periodos son inclusivos y usan UTC. En la consola, **p** cambia entre 7, 30, 90 días y todo el historial accesible. La caché forma parte de la entrada, y el razonamiento forma parte de la salida. La fecha de lectura y la procedencia acompañan las cifras. El modelo y el nivel se atribuyen al contexto de turno que aporta el registro.

La lectura procesa estadísticas locales de Codex y descarta prompts, contenido de respuestas, rutas de trabajo e identificadores en los reportes. Los registros por respuesta tienen prioridad en los hilos con formatos mixtos, lo que puede omitir eventos antiguos. Se informan los truncamientos, formatos incompletos y límites de lectura. Los valores sin datos aparecen como **N/D**, incluida la modalidad de pago y cualquier gasto facturado. Esta lectura no consulta cuentas, cuotas ni historiales de otros proveedores.

## Usar el comando mmaeterm desde CMD o PowerShell

Las terminales MMaeTerm de VS Code incluyen automáticamente la CLI en su PATH. Para utilizar el ejecutable directo desde una sesión de CMD normal, añade su carpeta al PATH de esa sesión:

~~~cmd
set "PATH=C:\Proyectos\Terminal\target\release;%PATH%"
mmaeterm --version
mmaeterm ports --recent --limit 10
~~~

Para conservarlo entre sesiones, abre **Editar las variables de entorno de esta cuenta** desde el menú Inicio de Windows. En las variables de usuario, edita Path, agrega `C:\Proyectos\Terminal\target\release` y guarda. Abre una terminal nueva para que surta efecto.

## Historial, snippets y autocompletado

MMaeTerm conserva un historial persistente local con exclusión voluntaria (`--disable`, espacio inicial, patrones personalizados y filtro automático de secretos), búsqueda difusa, biblioteca de favoritos/snippets/alias y autocompletado contextual:

~~~cmd
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" history "dkr cmp" --frequent
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" history config --exclude-add "login" --palette "Ctrl+Shift+P"
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" snippets add gst "git status --short" --kind alias --desc "Estado rápido"
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" snippets frequent
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" complete "npm run " --cwd "C:\ruta\proyecto"
~~~

En Desktop, el historial ignora automáticamente los paneles en pantalla alternativa (como `vim`, `fzf` o agentes TUI) y los comandos con espacio inicial o credenciales detectadas.

## Diagnóstico del entorno, proyecto y puertos

### Ejecuciones y recursos

La pestaña **Tareas** muestra las ejecuciones recientes del proyecto y permite consultar sus etapas o cancelar una ejecución activa de MMaeTerm. Windows cierra el trabajo asignado a esa tarea, incluidos sus descendientes. El historial local conserva hasta 200 ejecuciones finalizadas y las activas como metadatos de ejecución.

~~~cmd
mmaeterm tasks history
mmaeterm tasks history --all --status running
mmaeterm tasks run-info ID
mmaeterm tasks cancel ID
~~~

`mmaeterm monitor` abre **Recursos** con CPU y RAM de Windows, gráficas recientes y una lista de procesos. Pulsa `p` para pausar, `m` para cambiar el orden entre CPU y RAM, y `h` para consultar el historial de la sesión. Por defecto toma una muestra cada 2 segundos, conserva 30 en memoria y deja de iniciar muestras al cambiar de pestaña.

~~~cmd
mmaeterm monitor --interval-ms 1000 --samples 60
mmaeterm processes --sort cpu --limit 20
mmaeterm processes --sort memory --limit 20 --sample-ms 500
mmaeterm processes --tree 1234 --json
~~~

En **Puertos** se muestran primero los listeners TCP del proyecto. MMaeTerm asocia los procesos de las tareas activas y sus descendientes. También reconoce algunos procesos Node con scripts de ruta absoluta. Pulsa `g` para ver explícitamente el sistema, o `Enter` para abrir en el navegador un listener local seleccionado. Se comprueba que siga disponible antes de abrir la URL.

Ejemplos para ejecutar desde CMD en cualquier carpeta:

~~~cmd
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" doctor --cwd "C:\Proyectos\Terminal"
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" project inspect --cwd "C:\Proyectos\Terminal"
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" ports 3000
~~~

- doctor muestra herramientas en PATH, sus versiones cuando puede consultarlas y advertencias de Node si existe .nvmrc o .node-version. Detectar Docker en PATH solo verifica el cliente.
- project inspect ubica la raíz del proyecto y su repositorio Git. Detecta manifiestos y lista los nombres de scripts, archivos de bloqueo, Docker, Compose, Prisma y archivos .env. Los scripts y el contenido de .env no se ejecutan ni se muestran.
- ports consulta los puertos TCP en espera y los sockets UDP de Windows. Opciones: --tcp, --udp, --port, --pid, --process, --state y --all. LISTEN indica un TCP en espera, ESTABLISHED una conexión y BOUND un socket UDP asociado a un puerto. Los procesos protegidos pueden mostrar acceso denegado. El comando opera en modo lectura.

Los tres comandos aceptan --json. Los argumentos inválidos devuelven 2. Un fallo de consulta devuelve 1; ports también devuelve 1 cuando hay una tabla inaccesible y conserva los resultados parciales. Un informe completo devuelve 0 aunque doctor marque herramientas ausentes.

## Puertos recientes y etiquetas

MMaeTerm marca **Docker** cuando el motor local confirma la misma dirección, puerto y protocolo. La vista muestra el nombre del contenedor y, en escritorio, su puerto interno. Los servicios de Compose aparecen en el proyecto si Docker informa una carpeta de trabajo que coincide. Para un contenedor sin esa información, usa **Ver sistema**. La consulta conserva los servicios de Windows si Docker está apagado.

En CMD o PowerShell usa `mmaeterm ports --system --origin --details` para obtener esa información en texto, o añade `--json` para consultar los datos del contenedor.

Desde CMD puedes consultar un puerto concreto, reducir la lista a los 10 más recientes o ponerle un nombre que se recuerde:

~~~cmd
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" ports 4321 --details
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" ports inspect 4321
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" ports stop 4321
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" ports --system --tcp --recent --limit 10
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" ports label 4321 "Mi portfolio"
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" ports --project "portfolio"
~~~

`ports inspect` muestra la ruta del ejecutable, el propietario del proceso, su identidad temporal (`creation_id`) y los argumentos saneados redactando credenciales o tokens. `ports stop` revalida la identidad del proceso sobre su handle activo para evitar reciclaje de PID, bloquea procesos críticos del sistema, de MMaeTerm y proxies de Docker/WSL, e intenta primero una detención controlada con confirmación; la terminación forzada (`--force`) solo se ofrece como segunda opción explícita con advertencia.

El orden reciente usa la apertura del socket cuando Windows comparte ese dato. Las entradas sin hora conocida quedan al final. La tabla muestra el nombre del ejecutable y agrega el proyecto de Node cuando encuentra un script con ruta absoluta que pertenece a un proyecto. Para ver la ruta del ejecutable usa --details o --json.

Las etiquetas se guardan por protocolo y puerto para el usuario de Windows. TCP es el predeterminado. Añade --udp para etiquetar UDP, y usa ports unlabel 4321 para quitar la etiqueta de TCP. El nombre sigue apareciendo si otro proceso reutiliza ese puerto.

## Git y Docker

~~~cmd
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" git status --cwd "C:\ruta\al\repositorio"
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" git diff --staged --cwd "C:\ruta\al\repositorio"
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" docker inventory
~~~

En **Git** dentro de `mmaeterm ui git`, selecciona un archivo para ver los cambios de trabajo o los preparados. Selecciona el encabezado **Fragmento** para preparar o retirar solo ese bloque. Si el archivo es nuevo, binario, fue renombrado o usa filtros Git, usa la operación por archivo. En escritorio, **Herramientas → Git → Abrir consola Git** abre las mismas acciones en una pestaña.

La vista **Conflicto** explica el tipo de conflicto y permite comparar la base y los lados disponibles. Edita el archivo y luego elige **Marcar resuelto** para preparar el resultado. **Commit**, **Ramas**, **Pull** y **Push** piden confirmación. Pull requiere un árbol limpio y solo hace avance rápido. Push usa la rama de seguimiento, envía el commit revisado y conserva las reglas de avance del remoto.

~~~cmd
mmaeterm git diff --path "src/main.rs" --hunks
mmaeterm git stage "src/main.rs" --hunk 2
mmaeterm git conflict "src/main.rs"
mmaeterm git resolve "src/main.rs"
mmaeterm git commit -m "Corrige el inicio"
mmaeterm git branches
mmaeterm git switch mi-rama
mmaeterm git pull
mmaeterm git push
~~~

Las rutas de las acciones son relativas a la raíz del repositorio. Si un script actúa a partir de un diff previo, pasa la revisión que muestra el encabezado con `--revision ID`. Git puede ejecutar los filtros, hooks y mecanismos de autenticación configurados durante una acción confirmada. La inspección evita filtros externos y omite credenciales de las URLs que muestra.

`mmaeterm docker` abre los contenedores del motor local. Selecciona una fila y usa **Logs** (`l`), **stderr** (`b`), **Métricas** (`m`) o **Terminal** (`t`). La terminal interna usa `sh` en contenedores Linux y `cmd.exe` en Windows. Escribe `exit` para salir del contenedor. Las métricas muestran una muestra bajo demanda. Las acciones de ciclo de vida piden confirmación y requieren el motor local. El inventario de imágenes, redes y volúmenes está en `mmaeterm docker inventory`.

~~~cmd
mmaeterm docker start mi-api
mmaeterm docker stop mi-api
mmaeterm docker logs mi-api --tail 100 --since 30m --contains error --stream stderr
mmaeterm docker stats mi-api --json
mmaeterm docker exec mi-api --shell bash
~~~

También están disponibles `pause`, `resume` y `restart`. En automatizaciones, `--yes` confirma explícitamente la acción.

Desde un proyecto Compose, selecciona **Stack Compose** y abre el plan. Verás los servicios, sus puertos publicados y posibles ocupaciones detectadas en Windows. Un puerto ocupado puede pertenecer al mismo stack. Los rangos quedan sin verificar y los puertos automáticos se resuelven al arrancar.

~~~cmd
mmaeterm docker compose plan
mmaeterm docker compose up
mmaeterm docker compose restart
mmaeterm docker compose down
~~~

Puedes indicar un archivo local con `--file`. MMaeTerm revisa la configuración y comprueba que el nombre y el archivo correspondan al stack antes de operar. Trabaja con un solo archivo principal. **Levantar** usa imágenes locales y puede reemplazar contenedores. **Bajar** elimina contenedores y redes del stack y conserva imágenes y volúmenes. Los tres controles piden confirmación.

## Workspaces y lanzamiento de proyectos

Los workspaces guardan hasta 12 pestañas con sus shells, títulos, carpetas iniciales y pestaña activa. Se almacenan en el perfil local de Windows. Desde CMD, por ejemplo:

~~~cmd
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" workspace add portfolio --cwd "C:\ruta\portfolio" --shell cmd
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" workspace tab-add portfolio --cwd "C:\ruta\backend" --shell powershell --title Backend
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" workspace list
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" workspace open portfolio
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" workspace open --last
~~~

En un workspace abierto, **Ctrl+Shift+S** guarda la pestaña activa, las divisiones y su proporción, el tamaño de ventana, la apariencia y la herramienta visible. Al reabrirlo, MMaeTerm inicia sesiones nuevas desde las carpetas guardadas. Los perfiles creados antes de 0.17.0 también se abren. Si quedan sesiones abiertas, cerrar la ventana pide confirmación.

~~~cmd
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" workspace show portfolio
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" workspace default portfolio --shell cmd
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" workspace active portfolio 2
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" workspace export portfolio portfolio.json
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" workspace import portfolio.json --name portfolio-copia
~~~

Los perfiles exportados contienen rutas, títulos, shells, distribución y apariencia. La importación valida la estructura y exige un nombre disponible. Usa workspace --help para consultar todas las opciones.

## Scripts npm y flujos automatizados

Desde la carpeta de un proyecto Node, project run permite ejecutar un script declarado en package.json con salida en directo. Usa Ctrl+C para cancelar. Puedes configurar el tiempo máximo con --timeout y variables de entorno con --env CLAVE=VALOR. El valor no aparece en la vista previa. La ejecución requiere confirmar el plan o pasar --yes explícitamente.

~~~cmd
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" project inspect --cwd "C:\ruta\portfolio"
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" project run build --cwd "C:\ruta\portfolio" --timeout 180
~~~

Para organizar varios servicios o pasos de lint, test y build, crea mmaeterm.tasks.json en la raíz de tu proyecto. Un ejemplo para un proyecto que ya define esos tres scripts en package.json:

~~~json
{
  "version": 1,
  "tasks": {
    "lint": {
      "program": "npm",
      "args": ["run", "lint"],
      "timeout_seconds": 120
    },
    "test": {
      "program": "npm",
      "args": ["run", "test"],
      "timeout_seconds": 180,
      "env": { "NODE_ENV": "test" }
    },
    "build": {
      "program": "npm",
      "args": ["run", "build"],
      "depends_on": ["lint", "test"],
      "timeout_seconds": 300
    }
  }
}
~~~

~~~cmd
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" tasks list --cwd "C:\ruta\portfolio"
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" tasks plan build --cwd "C:\ruta\portfolio"
"C:\Proyectos\Terminal\target\release\mmaeterm.exe" tasks run build --cwd "C:\ruta\portfolio"
~~~

Lint y test se ejecutan en paralelo. Build espera a que ambos terminen correctamente. Cada paso admite un ejecutable de PATH, argumentos, una carpeta relativa cwd, dependencias, variables de entorno, puertos esperados (`ports`) y un tiempo de espera (300 segundos por defecto). Cuando una tarea declara `ports`, `tasks plan` y la vista previa comprueban conflictos de puertos ocupados antes de arrancar los servicios. Se ejecutan hasta cuatro tareas en paralelo por etapa. Si falla una, se omiten las etapas siguientes. MMaeTerm agrupa los procesos de cada tarea y cierra sus descendientes al finalizar, cancelar o agotar el tiempo. El resumen muestra estado y duración. Usa tasks plan --json para integrar el plan con otras herramientas. Guarda en la configuración solamente variables y argumentos que se puedan compartir sin exponer credenciales.

## Compilación y pruebas

En Windows, instala Rust mediante [rustup](https://rust-lang.org/tools/install/) y usa la cadena MSVC con las herramientas de C++ y el SDK de Windows, o una cadena GNU con MinGW-w64. `rust-toolchain.toml` fija la versión de Rust y `Cargo.lock` fija las dependencias.

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --workspace --release --locked
.\target\release\mmaeterm.exe probe
```

El workspace contiene `crates/core` para iniciar shells, `crates/pty` para las sesiones ConPTY y `apps/cli` para la interfaz de comandos. El [checklist maestro](MMaeTerm_CHECKLIST_MAESTRO.md) conserva el alcance y los criterios de aceptación de las 13 etapas. El parser y el historial acotado están en crates/terminal. La ventana y el renderizado por software están en apps/desktop.

El flujo [Windows de GitHub Actions](.github/workflows/windows.yml) comprueba formato, Clippy, pruebas Rust y Node y empaquetado VSIX en cada pull request y en los cambios a `main`. También se puede ejecutar manualmente desde Actions.
