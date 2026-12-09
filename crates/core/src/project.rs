use serde::Serialize;
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const MARKERS: &[(&str, &str)] = &[
    ("package.json", "node"),
    ("package-lock.json", "npm"),
    ("npm-shrinkwrap.json", "npm"),
    ("pnpm-lock.yaml", "pnpm"),
    ("yarn.lock", "yarn"),
    ("bun.lock", "bun"),
    ("bun.lockb", "bun"),
    ("Cargo.toml", "rust"),
    ("Cargo.lock", "rust-lock"),
    ("pubspec.yaml", "dart"),
    ("pubspec.lock", "dart-lock"),
    (".metadata", "flutter-metadata"),
    ("pyproject.toml", "python"),
    ("requirements.txt", "python"),
    ("Pipfile", "python"),
    ("setup.py", "python"),
    ("uv.lock", "python-lock"),
    ("poetry.lock", "python-lock"),
    ("pom.xml", "maven"),
    ("build.gradle", "gradle"),
    ("build.gradle.kts", "gradle"),
    ("settings.gradle", "gradle"),
    ("settings.gradle.kts", "gradle"),
    ("go.mod", "go"),
    ("go.sum", "go-lock"),
    ("composer.json", "php"),
    ("Gemfile", "ruby"),
    ("Package.swift", "swift"),
    ("mix.exs", "elixir"),
    ("build.sbt", "scala"),
    ("stack.yaml", "haskell"),
    ("build.zig", "zig"),
    ("meson.build", "meson"),
    ("DESCRIPTION", "r"),
    ("renv.lock", "r-lock"),
    ("v.mod", "v"),
    ("tauri.conf.json", "tauri"),
    ("angular.json", "angular"),
    ("nx.json", "nx"),
    ("turbo.json", "turborepo"),
    ("pnpm-workspace.yaml", "monorepo"),
    ("CMakeLists.txt", "cmake"),
    ("Makefile", "make"),
    ("deno.json", "deno"),
    ("deno.jsonc", "deno"),
    ("mmaeterm.tasks.json", "tasks"),
    ("mmaeterm.http.json", "http"),
    ("mmaeterm.health.json", "health"),
    ("Dockerfile", "docker"),
    ("compose.yaml", "compose"),
    ("compose.yml", "compose"),
    ("docker-compose.yaml", "compose"),
    ("docker-compose.yml", "compose"),
    ("prisma/schema.prisma", "prisma"),
    ("prisma.config.ts", "prisma"),
    (".nvmrc", "nvm"),
    (".node-version", "node-version"),
    (".tool-versions", "asdf"),
    (".python-version", "python-version"),
    ("rust-toolchain.toml", "rust-toolchain"),
    (".env", "environment"),
    (".env.local", "environment"),
    (".env.example", "environment"),
    (".env.development", "environment"),
    (".env.production", "environment"),
];

#[derive(Serialize)]
pub struct Project {
    pub directory: PathBuf,
    pub root: PathBuf,
    pub name: String,
    pub git_root: Option<PathBuf>,
    pub markers: Vec<Marker>,
    pub package_manager: Option<String>,
    pub scripts: Vec<String>,
    pub technologies: Vec<&'static str>,
    pub frameworks: Vec<&'static str>,
    pub languages: Vec<&'static str>,
    pub structure: Vec<&'static str>,
    pub recommended_tools: Vec<&'static str>,
    pub actions: Vec<Action>,
    pub node_requirement: Option<NodeRequirement>,
    pub warnings: Vec<String>,
}

#[derive(Serialize)]
pub struct Marker {
    pub kind: &'static str,
    pub file: String,
}

#[derive(Clone, Copy, Serialize)]
pub struct Action {
    pub id: &'static str,
    pub label: &'static str,
    pub program: &'static str,
    pub args: &'static [&'static str],
    pub description: &'static str,
    pub timeout_seconds: u32,
}

const ACTIONS: &[(&str, Action)] = &[
    (
        "flutter",
        Action {
            id: "flutter-devices",
            label: "Dispositivos Flutter",
            program: "flutter",
            args: &["devices"],
            description: "Lista dispositivos disponibles para ejecutar la aplicación.",
            timeout_seconds: 120,
        },
    ),
    (
        "flutter",
        Action {
            id: "flutter-analyze",
            label: "Analizar Flutter",
            program: "flutter",
            args: &["analyze"],
            description: "Comprueba el código y muestra problemas estáticos.",
            timeout_seconds: 600,
        },
    ),
    (
        "flutter",
        Action {
            id: "flutter-test",
            label: "Pruebas Flutter",
            program: "flutter",
            args: &["test"],
            description: "Ejecuta las pruebas definidas en el proyecto.",
            timeout_seconds: 600,
        },
    ),
    (
        "flutter",
        Action {
            id: "flutter-pub-get",
            label: "Resolver dependencias Flutter",
            program: "flutter",
            args: &["pub", "get"],
            description: "Descarga dependencias y puede actualizar el lockfile.",
            timeout_seconds: 600,
        },
    ),
    (
        "dart",
        Action {
            id: "dart-analyze",
            label: "Analizar Dart",
            program: "dart",
            args: &["analyze"],
            description: "Comprueba el código Dart.",
            timeout_seconds: 600,
        },
    ),
    (
        "dart",
        Action {
            id: "dart-test",
            label: "Pruebas Dart",
            program: "dart",
            args: &["test"],
            description: "Ejecuta las pruebas Dart.",
            timeout_seconds: 600,
        },
    ),
    (
        "rust",
        Action {
            id: "cargo-check",
            label: "Comprobar Rust",
            program: "cargo",
            args: &["check"],
            description: "Comprueba la compilación del proyecto.",
            timeout_seconds: 600,
        },
    ),
    (
        "rust",
        Action {
            id: "cargo-test",
            label: "Pruebas Rust",
            program: "cargo",
            args: &["test"],
            description: "Compila y ejecuta las pruebas.",
            timeout_seconds: 600,
        },
    ),
    (
        "rust",
        Action {
            id: "cargo-build",
            label: "Compilar Rust",
            program: "cargo",
            args: &["build"],
            description: "Genera los binarios del proyecto.",
            timeout_seconds: 600,
        },
    ),
    (
        "python",
        Action {
            id: "python-test",
            label: "Pruebas unittest",
            program: "python",
            args: &["-m", "unittest", "discover"],
            description: "Busca y ejecuta pruebas unittest de Python.",
            timeout_seconds: 600,
        },
    ),
    (
        "go",
        Action {
            id: "go-test",
            label: "Pruebas Go",
            program: "go",
            args: &["test", "./..."],
            description: "Ejecuta las pruebas de todos los paquetes.",
            timeout_seconds: 600,
        },
    ),
    (
        "dotnet",
        Action {
            id: "dotnet-build",
            label: "Compilar .NET",
            program: "dotnet",
            args: &["build"],
            description: "Compila la solución o proyecto .NET.",
            timeout_seconds: 600,
        },
    ),
    (
        "dotnet",
        Action {
            id: "dotnet-test",
            label: "Pruebas .NET",
            program: "dotnet",
            args: &["test"],
            description: "Ejecuta las pruebas .NET.",
            timeout_seconds: 600,
        },
    ),
    (
        "deno",
        Action {
            id: "deno-test",
            label: "Pruebas Deno",
            program: "deno",
            args: &["test"],
            description: "Ejecuta pruebas de Deno con sus permisos predeterminados.",
            timeout_seconds: 600,
        },
    ),
];

fn root_marker(path: &Path) -> bool {
    MARKERS.iter().any(|(file, kind)| {
        matches!(
            *kind,
            "node"
                | "rust"
                | "dart"
                | "python"
                | "maven"
                | "gradle"
                | "go"
                | "php"
                | "ruby"
                | "swift"
                | "elixir"
                | "scala"
                | "haskell"
                | "zig"
                | "meson"
                | "v"
                | "r"
                | "cmake"
                | "make"
                | "deno"
                | "tasks"
                | "compose"
                | "docker"
                | "prisma"
                | "angular"
                | "nx"
                | "monorepo"
                | "turborepo"
                | "tauri"
        ) && path.join(file).is_file()
    }) || dotnet_markers(path).next().is_some()
}

fn dotnet_markers(path: &Path) -> impl Iterator<Item = Marker> {
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .take(2048)
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let extension = entry.path().extension()?.to_str()?.to_ascii_lowercase();
            if !matches!(
                extension.as_str(),
                "sln" | "slnx" | "csproj" | "fsproj" | "vbproj"
            ) || !entry.file_type().ok()?.is_file()
            {
                return None;
            }
            Some(Marker {
                kind: "dotnet",
                file: entry.file_name().to_string_lossy().into_owned(),
            })
        })
}

fn source_languages(root: &Path) -> Vec<&'static str> {
    let mut languages = Vec::new();
    for directory in [
        root.to_path_buf(),
        root.join("src"),
        root.join("lib"),
        root.join("app"),
    ] {
        for entry in fs::read_dir(directory)
            .into_iter()
            .flatten()
            .take(512)
            .flatten()
        {
            if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
                continue;
            }
            let path = entry.path();
            let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
                continue;
            };
            let language = match extension.to_ascii_lowercase().as_str() {
                "js" | "mjs" | "cjs" | "jsx" => "JavaScript",
                "ts" | "tsx" | "mts" | "cts" => "TypeScript",
                "dart" => "Dart",
                "py" => "Python",
                "rs" => "Rust",
                "go" => "Go",
                "java" => "Java",
                "kt" | "kts" => "Kotlin",
                "cs" => "C#",
                "fs" => "F#",
                "c" | "h" => "C",
                "cpp" | "cc" | "cxx" | "hpp" => "C++",
                "php" => "PHP",
                "rb" => "Ruby",
                "swift" => "Swift",
                "lua" => "Lua",
                "ex" | "exs" => "Elixir",
                "hs" => "Haskell",
                "scala" => "Scala",
                "zig" => "Zig",
                "r" => "R",
                "sql" => "SQL",
                "html" => "HTML",
                "css" => "CSS",
                "ps1" => "PowerShell",
                "sh" => "Shell",
                "bat" | "cmd" => "Batch",
                _ => continue,
            };
            if !languages.contains(&language) {
                languages.push(language);
            }
        }
    }
    languages.sort_unstable();
    languages
}

fn manifest_frameworks(root: &Path, markers: &[Marker]) -> Vec<&'static str> {
    let mut result = Vec::new();
    for marker in markers {
        let candidates: &[(&str, &str)] = match marker.kind {
            "python" => &[
                ("django", "Django"),
                ("fastapi", "FastAPI"),
                ("flask", "Flask"),
                ("pytest", "pytest"),
            ],
            "rust" => &[
                ("tauri", "Tauri"),
                ("axum", "Axum"),
                ("actix-web", "Actix Web"),
                ("rocket", "Rocket"),
            ],
            "maven" | "gradle" => &[
                ("spring-boot", "Spring Boot"),
                ("org.springframework.boot", "Spring Boot"),
                ("com.android.application", "Android"),
                ("com.android.library", "Android"),
            ],
            "php" => &[
                ("laravel/framework", "Laravel"),
                ("symfony/framework-bundle", "Symfony"),
                ("slim/slim", "Slim"),
            ],
            "dotnet" => &[
                ("microsoft.net.sdk.web", "ASP.NET Core"),
                ("microsoft.maui", ".NET MAUI"),
            ],
            _ => continue,
        };
        let Ok(bytes) = read_limited(&root.join(&marker.file), 1024 * 1024) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
        for (needle, label) in candidates {
            let found = text.match_indices(needle).any(|(start, matched)| {
                let identifier =
                    |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/');
                !text[..start].chars().next_back().is_some_and(identifier)
                    && !text[start + matched.len()..]
                        .chars()
                        .next()
                        .is_some_and(identifier)
            });
            if found && !result.contains(label) {
                result.push(*label);
            }
        }
    }
    result
}

fn pubspec_info(root: &Path, warnings: &mut Vec<String>) -> (Option<String>, bool) {
    if !root.join("pubspec.yaml").is_file() {
        return (None, false);
    }
    match read_limited(&root.join("pubspec.yaml"), 1024 * 1024) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            let name = text.lines().find_map(|line| {
                let line = line.trim_start_matches('\u{feff}');
                let name = line
                    .strip_prefix("name:")?
                    .split('#')
                    .next()?
                    .trim()
                    .trim_matches(['\'', '"']);
                (!name.is_empty()
                    && name.len() <= 128
                    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
                .then(|| name.to_owned())
            });
            let flutter = root.join(".metadata").is_file()
                || text.lines().any(|line| {
                    let line = line.split('#').next().unwrap_or("").trim();
                    line == "sdk: flutter"
                        || line == "sdk: 'flutter'"
                        || line == "sdk: \"flutter\""
                        || line.starts_with("flutter: {sdk: flutter")
                });
            (name, flutter)
        }
        Err(error) => {
            warnings.push(format!("pubspec.yaml: {error}"));
            (None, root.join(".metadata").is_file())
        }
    }
}

#[derive(Serialize)]
pub struct NodeRequirement {
    pub source: &'static str,
    pub version: String,
}

pub fn inspect(directory: &Path) -> io::Result<Project> {
    inspect_bounded(directory, None)
}

pub fn inspect_bounded(directory: &Path, boundary: Option<&Path>) -> io::Result<Project> {
    let directory = std::path::absolute(directory)?;
    if !fs::metadata(&directory)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "La ruta no es una carpeta",
        ));
    }
    let boundary = boundary.map(std::path::absolute).transpose()?;
    if boundary
        .as_ref()
        .is_some_and(|root| !directory.starts_with(root) || !root.is_dir())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "La carpeta no pertenece al workspace indicado.",
        ));
    }
    let ancestors = || {
        directory
            .ancestors()
            .take_while(|path| boundary.as_ref().is_none_or(|root| path.starts_with(root)))
    };
    let git_root = ancestors().find(|path| {
        let git = path.join(".git");
        git.is_dir() || git.is_file()
    });
    let root = ancestors()
        .find(|path| Some(*path) == git_root || root_marker(path))
        .unwrap_or_else(|| boundary.as_deref().unwrap_or(&directory));
    let mut markers: Vec<_> = MARKERS
        .iter()
        .filter_map(|&(file, kind)| {
            root.join(file).is_file().then_some(Marker {
                kind,
                file: file.into(),
            })
        })
        .collect();
    markers.extend(dotnet_markers(root));
    let mut warnings = Vec::new();
    let (dart_name, flutter) = pubspec_info(root, &mut warnings);
    let manifest = match read_limited(&root.join("package.json"), 4 * 1024 * 1024) {
        Ok(bytes) => {
            let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
            match serde_json::from_slice::<Value>(bytes) {
                Ok(value) if value.is_object() => Some(value),
                Ok(_) => {
                    warnings.push("package.json debe ser un objeto JSON.".into());
                    None
                }
                Err(error) => {
                    warnings.push(format!("package.json no se pudo interpretar: {error}"));
                    None
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            warnings.push(format!("package.json: {error}"));
            None
        }
    };

    let name = text_property(manifest.as_ref(), "name")
        .map(str::to_owned)
        .or(dart_name)
        .unwrap_or_else(|| {
            root.file_name().map_or_else(
                || root.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            )
        });
    let scripts = manifest
        .as_ref()
        .and_then(|value| value["scripts"].as_object())
        .map(|scripts| {
            scripts
                .iter()
                .filter(|(_, value)| value.is_string())
                .map(|(name, _)| name.clone())
                .collect()
        })
        .unwrap_or_default();
    let mut locked: Vec<_> = markers
        .iter()
        .filter(|marker| matches!(marker.kind, "npm" | "pnpm" | "yarn" | "bun"))
        .map(|marker| marker.kind)
        .collect();
    locked.sort_unstable();
    locked.dedup();
    let declared = text_property(manifest.as_ref(), "packageManager")
        .and_then(|text| text.split_once('@'))
        .map(|(manager, _)| manager)
        .filter(|manager| matches!(*manager, "npm" | "pnpm" | "yarn" | "bun"));
    if locked.len() > 1
        || declared.is_some_and(|manager| !locked.is_empty() && !locked.contains(&manager))
    {
        warnings.push(
            "Hay archivos de bloqueo de gestores distintos; revisa cuál usa el proyecto.".into(),
        );
    }
    let package_manager = declared
        .or_else(|| (locked.len() == 1).then(|| locked[0]))
        .or_else(|| (locked.is_empty() && manifest.is_some()).then_some("npm"))
        .map(str::to_owned);

    let mut technologies = Vec::new();
    for kind in [
        "node", "rust", "dart", "python", "maven", "gradle", "go", "dotnet", "php", "ruby",
        "swift", "elixir", "scala", "haskell", "zig", "meson", "v", "r", "cmake", "make", "deno",
        "docker", "compose", "prisma",
    ] {
        if markers.iter().any(|marker| marker.kind == kind) && !(kind == "dart" && flutter) {
            technologies.push(kind);
        }
    }
    if flutter {
        technologies.insert(0, "flutter");
    }
    let mut frameworks = Vec::new();
    for (package, framework) in [
        ("next", "Next.js"),
        ("react", "React"),
        ("react-native", "React Native"),
        ("expo", "Expo"),
        ("vue", "Vue"),
        ("nuxt", "Nuxt"),
        ("@angular/core", "Angular"),
        ("svelte", "Svelte"),
        ("@sveltejs/kit", "SvelteKit"),
        ("astro", "Astro"),
        ("vite", "Vite"),
        ("express", "Express"),
        ("fastify", "Fastify"),
        ("@nestjs/core", "NestJS"),
        ("electron", "Electron"),
        ("@tauri-apps/api", "Tauri"),
        ("typescript", "TypeScript"),
        ("playwright", "Playwright"),
        ("vitest", "Vitest"),
    ] {
        if manifest.as_ref().is_some_and(|manifest| {
            ["dependencies", "devDependencies", "peerDependencies"]
                .iter()
                .any(|section| {
                    manifest
                        .get(section)
                        .and_then(Value::as_object)
                        .is_some_and(|deps| deps.contains_key(package))
                })
        }) {
            frameworks.push(framework);
        }
    }
    for (kind, label) in [
        ("angular", "Angular"),
        ("nx", "Nx"),
        ("turborepo", "Turborepo"),
        ("tauri", "Tauri"),
    ] {
        if markers.iter().any(|marker| marker.kind == kind) && !frameworks.contains(&label) {
            frameworks.push(label);
        }
    }
    for framework in manifest_frameworks(root, &markers) {
        if !frameworks.contains(&framework) {
            frameworks.push(framework);
        }
    }
    let structure = [
        "src",
        "lib",
        "app",
        "apps",
        "packages",
        "test",
        "tests",
        "android",
        "ios",
        "web",
        "windows",
        "linux",
        "macos",
        "backend",
        "frontend",
        "server",
        "client",
        "docs",
        "prisma",
        "migrations",
        "public",
        "assets",
        "components",
        "config",
    ]
    .into_iter()
    .filter(|folder| root.join(folder).is_dir())
    .collect();
    let mut recommended_tools = Vec::new();
    for (kind, tools) in [
        ("flutter", &["flutter", "dart", "java"][..]),
        ("dart", &["dart"][..]),
        ("node", &["node", "npm"][..]),
        ("rust", &["rustc", "cargo"][..]),
        ("python", &["python"][..]),
        ("maven", &["java", "mvn"][..]),
        ("gradle", &["java", "gradle"][..]),
        ("go", &["go"][..]),
        ("dotnet", &["dotnet"][..]),
        ("php", &["php", "composer"][..]),
        ("ruby", &["ruby"][..]),
        ("swift", &["swift"][..]),
        ("elixir", &["elixir", "mix"][..]),
        ("scala", &["java", "sbt"][..]),
        ("haskell", &["ghc", "stack"][..]),
        ("zig", &["zig"][..]),
        ("meson", &["meson"][..]),
        ("v", &["v"][..]),
        ("r", &["Rscript"][..]),
        ("cmake", &["cmake"][..]),
        ("make", &["make"][..]),
        ("deno", &["deno"][..]),
        ("docker", &["docker"][..]),
        ("compose", &["docker"][..]),
        ("prisma", &["node", "npm", "psql"][..]),
    ] {
        if technologies.contains(&kind) {
            for tool in tools {
                if !recommended_tools.contains(tool) {
                    recommended_tools.push(tool);
                }
            }
        }
    }
    if let Some(manager) = package_manager.as_deref()
        && let Some(tool) = ["npm", "pnpm", "yarn", "bun"]
            .into_iter()
            .find(|tool| *tool == manager)
        && !recommended_tools.contains(&tool)
    {
        recommended_tools.push(tool);
    }
    let actions = ACTIONS
        .iter()
        .filter(|(kind, _)| technologies.contains(kind))
        .map(|(_, action)| *action)
        .collect();

    let node_requirement = [".nvmrc", ".node-version", ".tool-versions"]
        .into_iter()
        .find_map(|source| {
            if !root.join(source).is_file() {
                return None;
            }
            match read_limited(&root.join(source), 4096).and_then(|bytes| {
                String::from_utf8(bytes)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
            }) {
                Ok(value) => {
                    let version = value
                        .lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty() && !line.starts_with('#'))
                        .find_map(|line| {
                            if source == ".tool-versions" {
                                let mut fields = line.split_whitespace();
                                matches!(fields.next(), Some("nodejs" | "node"))
                                    .then(|| fields.next())
                                    .flatten()
                            } else {
                                Some(line)
                            }
                        })?;
                    Some(NodeRequirement {
                        source,
                        version: version.to_owned(),
                    })
                }
                Err(error) => {
                    warnings.push(format!("{source}: {error}"));
                    None
                }
            }
        })
        .or_else(|| {
            let manifest = manifest.as_ref()?;
            [
                ("package.json#volta.node", "volta"),
                ("package.json#engines.node", "engines"),
            ]
            .into_iter()
            .find_map(|(source, section)| {
                let version = manifest.get(section)?.get("node")?.as_str()?.trim();
                (!version.is_empty()).then(|| NodeRequirement {
                    source,
                    version: version.to_owned(),
                })
            })
        });

    Ok(Project {
        directory: directory.clone(),
        root: root.to_path_buf(),
        name,
        git_root: git_root.map(Path::to_path_buf),
        markers,
        package_manager,
        scripts,
        technologies,
        frameworks,
        languages: source_languages(root),
        structure,
        recommended_tools,
        actions,
        node_requirement,
        warnings,
    })
}

fn text_property<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a str> {
    value?
        .get(key)?
        .as_str()
        .filter(|text| !text.trim().is_empty())
}

fn read_limited(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "El archivo supera el tamaño admitido",
        ));
    }
    Ok(bytes)
}
