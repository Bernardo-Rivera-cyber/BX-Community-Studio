use crate::{auth::MinecraftAccount, catalog::PackInfo, settings::LauncherSettings};
use rayon::prelude::*;
use serde_json::Value;
use sha1::{Digest, Sha1};
use sha2::Sha256;
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Mutex,
};
use url::Url;
use zip::ZipArchive;

const MOJANG_VERSION_MANIFEST: &str =
    "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
#[cfg(windows)]
const ADOPTIUM_JRE_API: &str = "https://api.adoptium.net/v3/assets/latest/17/hotspot?architecture=x64&image_type=jre&os=windows&vendor=eclipse";
#[cfg(not(windows))]
const ADOPTIUM_JRE_API: &str = "https://api.adoptium.net/v3/assets/latest/17/hotspot?architecture=x64&image_type=jre&os=linux&vendor=eclipse";
const MAX_JSON_BYTES: u64 = 16 * 1024 * 1024;
const MAX_DOWNLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;

pub fn install_and_launch(
    pack: &PackInfo,
    account: &MinecraftAccount,
    settings: &LauncherSettings,
    set_status: impl Fn(&str) + Sync,
) -> Result<Child, String> {
    if !pack.loader.eq_ignore_ascii_case("forge") {
        return Err(format!(
            "El cargador {} todavía no está soportado.",
            pack.loader
        ));
    }

    let root = instance_root(&pack.id, &settings.installation_path())?;
    fs::create_dir_all(&root)
        .map_err(|error| format!("No se pudo crear la carpeta de la instancia: {error}"))?;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(settings.concurrent_downloads)
        .build()
        .map_err(|error| format!("No se pudo configurar las descargas: {error}"))?;
    let config = ureq::Agent::config_builder()
        .ip_family(if settings.force_ipv4 {
            ureq::config::IpFamily::Ipv4Only
        } else {
            ureq::config::IpFamily::Any
        })
        .timeout_connect(Some(std::time::Duration::from_secs(20)))
        .build();
    let agent: ureq::Agent = config.into();

    set_status("Comprobando los archivos publicados…");
    sync_files(pack, &root, &agent, &pool, &set_status)?;

    set_status("Preparando Java 17…");
    let java = ensure_java(&root, &agent)?;

    set_status("Preparando Minecraft y Forge…");
    let forge_id = format!("{}-forge-{}", pack.minecraft_version, pack.loader_version);
    install_forge_if_missing(pack, &root, &java, &forge_id, &agent)?;
    let base_metadata = install_minecraft_base(&pack.minecraft_version, &root, &agent)?;
    let forge_metadata = read_version(&root, &forge_id)?;
    let libraries = ensure_libraries(&base_metadata, &forge_metadata, &root, &agent, &pool)?;
    let assets_index = ensure_assets(&base_metadata, &root, &agent, &pool)?;
    let natives = prepare_natives(&forge_metadata, &root, &forge_id)?;

    set_status("Iniciando Minecraft…");
    let child = launch_game(
        &java,
        &root,
        &forge_id,
        &base_metadata,
        &forge_metadata,
        &assets_index,
        &libraries,
        &natives,
        account,
        settings,
    )?;
    fs::write(root.join(".pack-version"), &pack.version).map_err(|error| {
        format!("Minecraft inició, pero no se pudo guardar la versión: {error}")
    })?;
    Ok(child)
}

pub fn action_label(pack: &PackInfo, settings: &LauncherSettings) -> &'static str {
    let Ok(root) = instance_root(&pack.id, &settings.installation_path()) else {
        return "Instalar";
    };
    let forge_id = format!("{}-forge-{}", pack.minecraft_version, pack.loader_version);
    if !version_json_path(&root, &forge_id).is_file() {
        return "Instalar";
    }
    if fs::read_to_string(root.join(".pack-version")).is_ok_and(|version| version == pack.version) {
        "Jugar"
    } else {
        "Actualizar"
    }
}

pub fn instance_installed(pack: &PackInfo, settings: &LauncherSettings) -> bool {
    instance_root(&pack.id, &settings.installation_path()).is_ok_and(|root| {
        version_json_path(
            &root,
            &format!("{}-forge-{}", pack.minecraft_version, pack.loader_version),
        )
        .is_file()
    })
}

pub fn uninstall_instance(pack: &PackInfo, settings: &LauncherSettings) -> Result<(), String> {
    let root = instance_root(&pack.id, &settings.installation_path())?;
    if !root.is_dir() {
        return Err("No se encontró la carpeta de esta instancia.".to_owned());
    }
    fs::remove_dir_all(&root)
        .map_err(|error| format!("No se pudo desinstalar la instancia: {error}"))
}

fn instance_root(id: &str, installation_dir: &Path) -> Result<PathBuf, String> {
    if !valid_instance_id(id) {
        return Err("El ID de la instancia no es válido.".to_owned());
    }
    let legacy_root = crate::settings::data_dir()
        .ok_or_else(|| "No se encontró la carpeta de datos.".to_owned())?
        .join("BXCommunityStudio")
        .join("instances")
        .join(id);
    if legacy_root.is_dir() {
        return Ok(legacy_root);
    }
    Ok(installation_dir.join("instances").join(id))
}

fn valid_instance_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && id
            .bytes()
            .last()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

const RESERVED_DIRS: [&str; 5] = ["assets", "libraries", "natives", "runtime", "versions"];

fn safe_manifest_path(path: &str) -> bool {
    let mut parts = path.split('/');
    let reserved = path
        .split('/')
        .next()
        .is_some_and(|first| RESERVED_DIRS.iter().any(|dir| first.eq_ignore_ascii_case(dir)));
    !reserved
        && parts.all(|part| {
            !part.is_empty() && part != "." && part != ".." && !part.contains(['\\', ':'])
        })
}

/// Preferencias del jugador: se instalan una vez y solo se reemplazan cuando el
/// autor publica una versión distinta de ese archivo.
fn is_personal_file(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    matches!(
        path.as_str(),
        "options.txt"
            | "optionsof.txt"
            | "optionsshaders.txt"
            | "config/oculus.properties"
            | "config/embeddium-options.json"
            | "config/chloride-client.json"
    ) || (path.starts_with("config/")
        && (path.ends_with("-client.toml") || path.ends_with("-client.properties")))
        || path.starts_with("config/jei/")
        || path.starts_with("config/voicechat/")
        || (path.starts_with("shaderpacks/") && path.ends_with(".txt"))
}

fn sync_files(
    pack: &PackInfo,
    root: &Path,
    agent: &ureq::Agent,
    pool: &rayon::ThreadPool,
    set_status: &(impl Fn(&str) + Sync),
) -> Result<(), String> {
    set_status(&format!("Consultando el manifiesto de {}…", pack.name));
    let manifest_url = Url::parse(&pack.manifest_url)
        .map_err(|error| format!("La URL del manifiesto no es válida: {error}"))?;
    let manifest = fetch_json(agent, manifest_url.as_str(), MAX_JSON_BYTES)?;
    if manifest["id"].as_str() != Some(pack.id.as_str()) {
        return Err("El manifiesto no coincide con la instancia seleccionada.".to_owned());
    }
    if manifest["mcVersion"].as_str() != Some(pack.minecraft_version.as_str())
        || manifest["loaderVersion"].as_str() != Some(pack.loader_version.as_str())
    {
        return Err("Las versiones del manifiesto y del catálogo no coinciden.".to_owned());
    }

    // Una entrada inválida detiene todo: nunca se borra con una lista incompleta.
    let files = manifest["files"]
        .as_array()
        .ok_or_else(|| "El manifiesto no contiene una lista de archivos.".to_owned())?
        .iter()
        .map(|file| {
            let path = file["path"]
                .as_str()
                .filter(|path| safe_manifest_path(path))
                .ok_or_else(|| format!("Ruta no válida en el manifiesto: {}", file["path"]))?;
            let hash = file["sha1"]
                .as_str()
                .filter(|hash| hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or_else(|| format!("SHA-1 no válido para {path}"))?;
            let size = file["size"]
                .as_u64()
                .ok_or_else(|| format!("Tamaño no válido para {path}"))?;
            Ok((path.to_owned(), hash.to_ascii_lowercase(), size))
        })
        .collect::<Result<Vec<_>, String>>()?;
    if files.is_empty() {
        return Err("El manifiesto no contiene archivos.".to_owned());
    }

    let applied_path = root.join(".bx-applied.json");
    let applied: std::collections::HashMap<String, String> = fs::read(&applied_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();

    let total = files.len();
    let completed = Mutex::new(0_usize);
    set_status(&format!("Revisando archivos: 0/{total}…"));
    pool.install(|| {
        files.par_iter().try_for_each(|(path, hash, size)| {
            let mut url = manifest_url.clone();
            url.path_segments_mut()
                .map_err(|()| "La URL del manifiesto no admite rutas.".to_owned())?
                .pop()
                .extend(path.split('/'));
            let destination = root.join(path);
            // Sin registro previo, el archivo existente se considera del jugador.
            let keep_player_copy = is_personal_file(path)
                && destination.is_file()
                && applied.get(path).is_none_or(|previous| previous == hash);
            if !keep_player_copy {
                download_verified(agent, url.as_str(), &destination, Some(hash), Some(*size))
                    .map_err(|error| format!("{path}: {error}"))?;
            }

            let mut completed = completed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *completed += 1;
            set_status(&format!("Archivos verificados: {}/{total}", *completed));
            Ok::<(), String>(())
        })
    })
    .map_err(|error: String| format!("No se pudo sincronizar el modpack: {error}"))?;

    let published = files
        .iter()
        .filter(|(path, _, _)| is_personal_file(path))
        .map(|(path, hash, _)| (path.clone(), hash.clone()))
        .collect::<std::collections::HashMap<_, _>>();
    let bytes = serde_json::to_vec(&published)
        .map_err(|error| format!("No se pudo preparar el registro de ajustes: {error}"))?;
    fs::write(&applied_path, bytes)
        .map_err(|error| format!("No se pudo guardar el registro de ajustes: {error}"))?;

    let expected = files
        .iter()
        .map(|(path, _, _)| path.to_lowercase())
        .collect::<HashSet<_>>();
    remove_unlisted(root, "mods", "jar", false, &expected)?;
    // shaderpacks es libre: cada jugador puede usar los shaders que quiera.
    remove_unlisted(root, "resourcepacks", "zip", true, &expected)
}

/// Quita de `folder` los archivos con `extension` (y, si se pide, las carpetas)
/// que no aparecen en el manifiesto.
fn remove_unlisted(
    root: &Path,
    folder: &str,
    extension: &str,
    remove_directories: bool,
    expected: &HashSet<String>,
) -> Result<(), String> {
    let directory = root.join(folder);
    if !directory.is_dir() {
        return Ok(());
    }
    let fail = |error: io::Error| format!("No se pudo limpiar {folder}: {error}");
    for entry in fs::read_dir(&directory).map_err(fail)? {
        let entry = entry.map_err(fail)?;
        let relative = format!("{folder}/{}", entry.file_name().to_string_lossy()).to_lowercase();
        if entry.file_type().map_err(fail)?.is_dir() {
            let prefix = format!("{relative}/");
            if remove_directories && !expected.iter().any(|path| path.starts_with(&prefix)) {
                fs::remove_dir_all(entry.path()).map_err(fail)?;
            }
        } else if entry
            .path()
            .extension()
            .is_some_and(|found| found.eq_ignore_ascii_case(extension))
            && !expected.contains(&relative)
        {
            fs::remove_file(entry.path()).map_err(fail)?;
        }
    }
    Ok(())
}

fn ensure_java(root: &Path, agent: &ureq::Agent) -> Result<PathBuf, String> {
    if let Some(java) = find_java_on_path() {
        if java_version(&java).is_ok_and(|version| version == 17) {
            return Ok(java);
        }
    }

    let runtime_dir = root.join("runtime").join("java17");
    if let Some(java) = find_java_executable(&runtime_dir) {
        return Ok(java);
    }

    let runtime_info = fetch_json(agent, ADOPTIUM_JRE_API, 1024 * 1024)?;
    let runtime = runtime_info
        .as_array()
        .and_then(|items| items.first())
        .ok_or_else(|| "Adoptium no ofreció un runtime Java 17.".to_owned())?;
    let package = &runtime["binary"]["package"];
    let url = package["link"]
        .as_str()
        .filter(|url| url.starts_with("https://"))
        .ok_or_else(|| "Adoptium devolvió una URL de descarga no válida.".to_owned())?;
    let checksum = package["checksum"]
        .as_str()
        .ok_or_else(|| "Adoptium no publicó el SHA-256 del runtime.".to_owned())?;
    let archive_path = root.join("runtime").join("java17.download");
    download_verified_sha256(agent, url, &archive_path, checksum)?;
    extract_runtime(&archive_path, &runtime_dir)?;
    fs::remove_file(&archive_path)
        .map_err(|error| format!("No se pudo retirar el archivo temporal de Java: {error}"))?;
    find_java_executable(&runtime_dir)
        .ok_or_else(|| "El runtime descargado no contiene Java.".to_owned())
}

fn find_java_on_path() -> Option<PathBuf> {
    let java = if cfg!(windows) { "java.exe" } else { "java" };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|directory| directory.join(java))
        .find(|path| path.is_file())
}

fn find_java_executable(root: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) { "java.exe" } else { "java" };
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let entries = fs::read_dir(directory).ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.file_name().is_some_and(|candidate| candidate == name) {
                return Some(path);
            }
        }
    }
    None
}

fn java_version(java: &Path) -> Result<u32, String> {
    let output = quiet_command(java.as_ref())
        .arg("-version")
        .output()
        .map_err(|error| format!("No se pudo ejecutar Java: {error}"))?;
    let text = String::from_utf8_lossy(&output.stderr);
    let version = text
        .split('"')
        .nth(1)
        .and_then(|value| value.split('.').next())
        .and_then(|value| value.parse::<u32>().ok())
        .ok_or_else(|| "No se pudo identificar la versión de Java instalada.".to_owned())?;
    Ok(version)
}

fn install_forge_if_missing(
    pack: &PackInfo,
    root: &Path,
    java: &Path,
    forge_id: &str,
    agent: &ureq::Agent,
) -> Result<(), String> {
    let profile = version_json_path(root, forge_id);
    if profile.is_file() {
        return Ok(());
    }

    let installer_url = format!(
        "https://maven.minecraftforge.net/net/minecraftforge/forge/{}-{}/forge-{}-{}-installer.jar",
        pack.minecraft_version, pack.loader_version, pack.minecraft_version, pack.loader_version
    );
    let installer = root.join(format!(".forge-{}-installer.jar", pack.loader_version));
    download_verified(agent, &installer_url, &installer, None, None)?;

    let profiles = root.join("launcher_profiles.json");
    if !profiles.exists() {
        fs::write(&profiles, br#"{"profiles":{},"settings":{},"version":3}"#)
            .map_err(|error| format!("No se pudo preparar Forge: {error}"))?;
    }
    let output = quiet_command(java.as_ref())
        .arg("-jar")
        .arg(&installer)
        .arg("--installClient")
        .arg(root)
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("No se pudo ejecutar el instalador oficial de Forge: {error}"))?;
    let _ = fs::remove_file(&installer);
    if !output.status.success() || !profile.is_file() {
        let details = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "Forge no terminó de instalarse correctamente. {}",
            details.chars().take(500).collect::<String>()
        ));
    }
    Ok(())
}

fn install_minecraft_base(
    version: &str,
    root: &Path,
    agent: &ureq::Agent,
) -> Result<Value, String> {
    let manifest = fetch_json(agent, MOJANG_VERSION_MANIFEST, 8 * 1024 * 1024)?;
    let version_entry = manifest["versions"]
        .as_array()
        .and_then(|versions| {
            versions
                .iter()
                .find(|entry| entry["id"].as_str() == Some(version))
        })
        .ok_or_else(|| format!("Minecraft {version} no aparece en el manifiesto oficial."))?;
    let metadata_url = version_entry["url"]
        .as_str()
        .ok_or_else(|| "El manifiesto oficial no publicó la URL de la versión.".to_owned())?;
    let metadata = fetch_json(agent, metadata_url, MAX_JSON_BYTES)?;
    let metadata_path = version_json_path(root, version);
    fs::create_dir_all(metadata_path.parent().unwrap())
        .map_err(|error| format!("No se pudo crear la carpeta de versiones: {error}"))?;
    fs::write(
        &metadata_path,
        serde_json::to_vec_pretty(&metadata).map_err(|error| error.to_string())?,
    )
    .map_err(|error| format!("No se pudo guardar la versión oficial: {error}"))?;

    let client = &metadata["downloads"]["client"];
    let client_url = required_json_string(client, "url")?;
    let client_hash = required_json_string(client, "sha1")?;
    let client_size = client["size"].as_u64();
    download_verified(
        agent,
        &client_url,
        &root
            .join("versions")
            .join(version)
            .join(format!("{version}.jar")),
        Some(&client_hash),
        client_size,
    )?;
    Ok(metadata)
}

fn read_version(root: &Path, id: &str) -> Result<Value, String> {
    let path = version_json_path(root, id);
    let bytes = fs::read(&path).map_err(|error| {
        format!(
            "No se pudo leer el perfil de Forge {}: {error}",
            path.display()
        )
    })?;
    serde_json::from_slice(&bytes)
        .map_err(|error| format!("El perfil de Forge no es JSON válido: {error}"))
}

fn version_json_path(root: &Path, id: &str) -> PathBuf {
    root.join("versions").join(id).join(format!("{id}.json"))
}

fn ensure_libraries(
    base: &Value,
    forge: &Value,
    root: &Path,
    agent: &ureq::Agent,
    pool: &rayon::ThreadPool,
) -> Result<Vec<PathBuf>, String> {
    let libraries_dir = root.join("libraries");
    fs::create_dir_all(&libraries_dir).map_err(|error| error.to_string())?;
    let mut files: HashMap<PathBuf, (String, Option<String>, Option<u64>)> = HashMap::new();
    let mut classpath = Vec::new();

    for library in combined_libraries(base, forge) {
        if !library_allowed(library) {
            continue;
        }
        if let Some(artifact) = library
            .get("downloads")
            .and_then(|downloads| downloads.get("artifact"))
        {
            let path = required_json_string(artifact, "path")?;
            add_library_file(&mut files, &libraries_dir, artifact)?;
            classpath.push(libraries_dir.join(path));
        }
        if let Some(classifiers) = library
            .get("downloads")
            .and_then(|downloads| downloads.get("classifiers"))
        {
            if let Some(native) = native_classifier(library) {
                if let Some(artifact) = classifiers.get(native) {
                    add_library_file(&mut files, &libraries_dir, artifact)?;
                }
            }
        }
    }

    let tasks = files.into_iter().collect::<Vec<_>>();
    pool.install(|| {
        tasks.par_iter().try_for_each(|(path, (url, hash, size))| {
            download_verified(agent, url, path, hash.as_deref(), *size)
        })
    })?;
    classpath.sort();
    classpath.dedup();
    Ok(classpath)
}

fn combined_libraries<'a>(base: &'a Value, forge: &'a Value) -> Vec<&'a Value> {
    base["libraries"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(forge["libraries"].as_array().into_iter().flatten())
        .collect()
}

fn add_library_file(
    files: &mut HashMap<PathBuf, (String, Option<String>, Option<u64>)>,
    libraries_dir: &Path,
    artifact: &Value,
) -> Result<(), String> {
    let path = required_json_string(artifact, "path")?;
    if Path::new(&path).components().any(|component| {
        matches!(
            component,
            std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_)
        )
    }) {
        return Err("La ruta de una biblioteca de Minecraft no es segura.".to_owned());
    }
    let url = required_json_string(artifact, "url")?;
    if !url.starts_with("https://") {
        return Err("Minecraft publicó una biblioteca sin HTTPS.".to_owned());
    }
    let destination = libraries_dir.join(path);
    files.insert(
        destination,
        (
            url,
            artifact["sha1"].as_str().map(str::to_owned),
            artifact["size"].as_u64(),
        ),
    );
    Ok(())
}

fn library_allowed(library: &Value) -> bool {
    let Some(rules) = library["rules"].as_array() else {
        return true;
    };
    let mut allowed = false;
    for rule in rules {
        if rule_matches(rule) {
            allowed = rule["action"].as_str() == Some("allow");
        }
    }
    allowed
}

fn rule_matches(rule: &Value) -> bool {
    let os = &rule["os"];
    if let Some(name) = os["name"].as_str() {
        let current = if cfg!(windows) {
            "windows"
        } else if cfg!(target_os = "linux") {
            "linux"
        } else {
            "osx"
        };
        if name != current {
            return false;
        }
    }
    if let Some(architecture) = os["arch"].as_str() {
        let current = std::env::consts::ARCH;
        if architecture == "x86" && current != "x86" {
            return false;
        }
        if architecture == "x86_64" && current != "x86_64" {
            return false;
        }
    }
    rule.get("features")
        .and_then(Value::as_object)
        .map(|features| {
            features
                .values()
                .all(|value| value.as_bool() == Some(false))
        })
        .unwrap_or(true)
}

fn native_classifier(library: &Value) -> Option<&str> {
    let natives = library.get("natives")?;
    let key = if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "osx"
    };
    natives[key].as_str()
}

fn ensure_assets(
    base: &Value,
    root: &Path,
    agent: &ureq::Agent,
    pool: &rayon::ThreadPool,
) -> Result<String, String> {
    let index = &base["assetIndex"];
    let index_id = required_json_string(index, "id")?;
    let index_url = required_json_string(index, "url")?;
    let index_hash = required_json_string(index, "sha1")?;
    let index_path = root
        .join("assets")
        .join("indexes")
        .join(format!("{index_id}.json"));
    download_verified(
        agent,
        &index_url,
        &index_path,
        Some(&index_hash),
        index["size"].as_u64(),
    )?;
    let asset_index: Value = serde_json::from_slice(
        &fs::read(&index_path)
            .map_err(|error| format!("No se pudo leer el índice de recursos: {error}"))?,
    )
    .map_err(|error| format!("El índice de recursos no es válido: {error}"))?;
    let objects = asset_index["objects"]
        .as_object()
        .ok_or_else(|| "El índice de recursos no contiene objetos.".to_owned())?;
    let assets = objects
        .values()
        .map(|object| {
            let hash = required_json_string(object, "hash")?;
            if hash.len() < 2 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err("Minecraft publicó un hash de recurso no válido.".to_owned());
            }
            let size = object["size"].as_u64();
            let url = format!(
                "https://resources.download.minecraft.net/{}/{}",
                &hash[..2],
                hash
            );
            Ok((hash.to_owned(), url, size))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let objects_dir = root.join("assets").join("objects");
    pool.install(|| {
        assets.par_iter().try_for_each(|(hash, url, size)| {
            let destination = objects_dir.join(&hash[..2]).join(hash);
            download_verified(agent, url, &destination, Some(hash), *size)
        })
    })?;
    Ok(index_id)
}

fn prepare_natives(forge: &Value, root: &Path, version: &str) -> Result<PathBuf, String> {
    let natives_dir = root.join("natives").join(version);
    fs::create_dir_all(&natives_dir)
        .map_err(|error| format!("No se pudo crear la carpeta de bibliotecas nativas: {error}"))?;
    for library in forge["libraries"].as_array().into_iter().flatten() {
        if !library_allowed(library) {
            continue;
        }
        let Some(classifier) = native_classifier(library) else {
            continue;
        };
        let Some(artifact) = library["downloads"]["classifiers"].get(classifier) else {
            continue;
        };
        let path = required_json_string(artifact, "path")?;
        let archive = root.join("libraries").join(path);
        extract_native_archive(&archive, &natives_dir)?;
    }
    Ok(natives_dir)
}

fn extract_native_archive(archive: &Path, destination: &Path) -> Result<(), String> {
    let file = File::open(archive)
        .map_err(|error| format!("No se pudo abrir una biblioteca nativa: {error}"))?;
    let mut zip = ZipArchive::new(file)
        .map_err(|error| format!("Una biblioteca nativa no es un ZIP válido: {error}"))?;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(|error| error.to_string())?;
        if entry.is_dir() || entry.name().starts_with("META-INF/") {
            continue;
        }
        let Some(relative) = entry.enclosed_name() else {
            return Err("Una biblioteca nativa contiene una ruta no segura.".to_owned());
        };
        let output = destination.join(relative);
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let mut target = File::create(output).map_err(|error| error.to_string())?;
        io::copy(&mut entry, &mut target).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn launch_game(
    java: &Path,
    root: &Path,
    version_id: &str,
    base: &Value,
    forge: &Value,
    assets_index: &str,
    libraries: &[PathBuf],
    natives: &Path,
    account: &MinecraftAccount,
    settings: &LauncherSettings,
) -> Result<Child, String> {
    let minecraft_version = required_json_string(forge, "inheritsFrom")?;
    let base_jar = root
        .join("versions")
        .join(&minecraft_version)
        .join(format!("{minecraft_version}.jar"));
    // Forge ignora en el classpath el jar que lleva su propio id de versión.
    let game_jar = root
        .join("versions")
        .join(version_id)
        .join(format!("{version_id}.jar"));
    fs::copy(&base_jar, &game_jar)
        .map_err(|error| format!("No se pudo preparar el jar del juego: {error}"))?;
    let mut classpath = libraries
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    classpath.push(game_jar.to_string_lossy().into_owned());
    let classpath = classpath.join(if cfg!(windows) { ";" } else { ":" });

    let variables = HashMap::from([
        ("auth_player_name", account.name.clone()),
        ("version_name", version_id.to_owned()),
        ("game_directory", root.to_string_lossy().into_owned()),
        (
            "assets_root",
            root.join("assets").to_string_lossy().into_owned(),
        ),
        ("assets_index_name", assets_index.to_owned()),
        ("auth_uuid", account.uuid.clone()),
        ("auth_access_token", account.access_token.clone()),
        ("clientid", String::new()),
        ("auth_xuid", String::new()),
        ("user_type", "msa".to_owned()),
        ("version_type", "release".to_owned()),
        ("natives_directory", natives.to_string_lossy().into_owned()),
        ("launcher_name", "BXCommunityStudio".to_owned()),
        ("launcher_version", env!("CARGO_PKG_VERSION").to_owned()),
        ("classpath", classpath),
        (
            "classpath_separator",
            if cfg!(windows) {
                ";".to_owned()
            } else {
                ":".to_owned()
            },
        ),
        (
            "library_directory",
            root.join("libraries").to_string_lossy().into_owned(),
        ),
        ("user_properties", "{}".to_owned()),
    ]);

    let mut arguments = vec![format!("-Xmx{}M", settings.memory_mb)];
    arguments.extend(resolve_arguments(&base["arguments"]["jvm"], &variables));
    arguments.extend(resolve_arguments(&forge["arguments"]["jvm"], &variables));
    arguments.push(required_json_string(forge, "mainClass")?);
    arguments.extend(resolve_arguments(&base["arguments"]["game"], &variables));
    arguments.extend(resolve_arguments(&forge["arguments"]["game"], &variables));
    if settings.fullscreen {
        arguments.push("--fullscreen".to_owned());
    } else {
        arguments.extend([
            "--width".to_owned(),
            settings.window_width.to_string(),
            "--height".to_owned(),
            settings.window_height.to_string(),
        ]);
    }

    let logs_dir = root.join("logs");
    fs::create_dir_all(&logs_dir)
        .map_err(|error| format!("No se pudo crear la carpeta de registros: {error}"))?;
    let stdout = OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs_dir.join("launcher-stdout.log"))
        .map_err(|error| format!("No se pudo guardar la salida de Java: {error}"))?;
    let stderr = OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs_dir.join("launcher-stderr.log"))
        .map_err(|error| format!("No se pudo guardar los errores de Java: {error}"))?;
    let child = quiet_command(java.as_ref())
        .args(arguments)
        .current_dir(root)
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .spawn()
        .map_err(|error| format!("No se pudo abrir Minecraft: {error}"))?;
    crate::diagnostics::log(&format!("Minecraft iniciado con PID {}.", child.id()));
    Ok(child)
}

fn resolve_arguments(value: &Value, variables: &HashMap<&str, String>) -> Vec<String> {
    let mut result = Vec::new();
    let Some(arguments) = value.as_array() else {
        return result;
    };
    for argument in arguments {
        let values = if let Some(text) = argument.as_str() {
            vec![text.to_owned()]
        } else if argument["rules"].is_array() && library_allowed(argument) {
            argument["value"]
                .as_str()
                .map(|value| vec![value.to_owned()])
                .or_else(|| {
                    argument["value"].as_array().map(|values| {
                        values
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        for mut value in values {
            for (key, replacement) in variables {
                value = value.replace(&format!("${{{key}}}"), replacement);
            }
            result.push(value);
        }
    }
    result
}

fn fetch_json(agent: &ureq::Agent, url: &str, max_bytes: u64) -> Result<Value, String> {
    if !url.starts_with("https://") {
        return Err("Se rechazó una URL que no usa HTTPS.".to_owned());
    }
    let mut response = agent
        .get(url)
        .call()
        .map_err(|error| format!("No se pudo descargar información del juego: {error}"))?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(max_bytes)
        .read_to_vec()
        .map_err(|error| format!("La respuesta del juego excede el límite: {error}"))?;
    serde_json::from_slice(&bytes)
        .map_err(|error| format!("La metadata del juego no es JSON válido: {error}"))
}

fn required_json_string(value: &Value, key: &str) -> Result<String, String> {
    value[key]
        .as_str()
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("La metadata de Minecraft no contiene {key}."))
}

fn download_verified(
    agent: &ureq::Agent,
    url: &str,
    destination: &Path,
    sha1: Option<&str>,
    expected_size: Option<u64>,
) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("Se rechazó una descarga que no usa HTTPS.".to_owned());
    }
    if expected_size.is_some_and(|size| size > MAX_DOWNLOAD_BYTES) {
        return Err("El archivo excede el tamaño máximo permitido.".to_owned());
    }
    if destination.is_file()
        && expected_size.map_or(true, |size| {
            fs::metadata(destination).is_ok_and(|m| m.len() == size)
        })
        && sha1.map_or(true, |hash| {
            file_sha1(destination).is_ok_and(|current| current == hash)
        })
    {
        return Ok(());
    }

    let parent = destination
        .parent()
        .ok_or_else(|| "La ruta de instalación no tiene carpeta padre.".to_owned())?;
    fs::create_dir_all(parent).map_err(|error| format!("No se pudo crear una carpeta: {error}"))?;
    let temporary = destination.with_extension(format!(
        "{}.part",
        destination
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
    ));
    let mut response = agent
        .get(url)
        .call()
        .map_err(|error| format!("No se pudo descargar un archivo del modpack/juego: {error}"))?;
    let mut output = File::create(&temporary)
        .map_err(|error| format!("No se pudo guardar una descarga temporal: {error}"))?;
    let copied = io::copy(&mut response.body_mut().as_reader(), &mut output)
        .map_err(|error| format!("La descarga se interrumpió: {error}"))?;
    output.flush().map_err(|error| error.to_string())?;
    if copied > MAX_DOWNLOAD_BYTES || expected_size.is_some_and(|size| size != copied) {
        let _ = fs::remove_file(&temporary);
        return Err("El tamaño descargado no coincide con la metadata publicada.".to_owned());
    }
    if let Some(expected) = sha1 {
        if file_sha1(&temporary)? != expected.to_ascii_lowercase() {
            let _ = fs::remove_file(&temporary);
            return Err("La verificación SHA-1 de un archivo descargado falló.".to_owned());
        }
    }
    fs::rename(&temporary, destination)
        .map_err(|error| format!("No se pudo instalar un archivo descargado: {error}"))
}

fn download_verified_sha256(
    agent: &ureq::Agent,
    url: &str,
    destination: &Path,
    expected: &str,
) -> Result<(), String> {
    if destination.is_file() && file_sha256(destination)? == expected.to_ascii_lowercase() {
        return Ok(());
    }
    if destination.exists() {
        fs::remove_file(destination)
            .map_err(|error| format!("No se pudo retirar el runtime incompleto: {error}"))?;
    }
    download_verified(agent, url, destination, None, None)?;
    if file_sha256(destination)? != expected.to_ascii_lowercase() {
        let _ = fs::remove_file(destination);
        return Err("La verificación SHA-256 del runtime de Java falló.".to_owned());
    }
    Ok(())
}

fn file_sha1(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|error| error.to_string())?;
    let mut digest = Sha1::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn file_sha256(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|error| error.to_string())?;
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

#[cfg(windows)]
fn extract_runtime(archive: &Path, destination: &Path) -> Result<(), String> {
    extract_zip_safely(archive, destination)
}

/// En Linux Adoptium publica .tar.gz; `unpack` rechaza rutas fuera del destino.
#[cfg(not(windows))]
fn extract_runtime(archive: &Path, destination: &Path) -> Result<(), String> {
    let file = File::open(archive).map_err(|error| error.to_string())?;
    if destination.exists() {
        fs::remove_dir_all(destination).map_err(|error| error.to_string())?;
    }
    fs::create_dir_all(destination).map_err(|error| error.to_string())?;
    tar::Archive::new(flate2::read::GzDecoder::new(file))
        .unpack(destination)
        .map_err(|error| format!("No se pudo extraer Java: {error}"))
}

/// Evita que Java abra una ventana de consola en Windows.
fn quiet_command(program: &Path) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command
}

#[cfg(windows)]
fn extract_zip_safely(archive_path: &Path, destination: &Path) -> Result<(), String> {
    let file = File::open(archive_path).map_err(|error| error.to_string())?;
    let mut archive = ZipArchive::new(file)
        .map_err(|error| format!("El runtime de Java no es un ZIP válido: {error}"))?;
    let stage = destination.with_extension("staging");
    if stage.exists() {
        fs::remove_dir_all(&stage).map_err(|error| error.to_string())?;
    }
    fs::create_dir_all(&stage).map_err(|error| error.to_string())?;
    let mut expanded = 0_u64;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|error| error.to_string())?;
        expanded = expanded.saturating_add(entry.size());
        if expanded > MAX_DOWNLOAD_BYTES {
            return Err("El runtime comprimido excede el límite de extracción.".to_owned());
        }
        let Some(relative) = entry.enclosed_name() else {
            return Err("El archivo de Java contiene una ruta no segura.".to_owned());
        };
        let output = stage.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(output).map_err(|error| error.to_string())?;
        } else {
            if let Some(parent) = output.parent() {
                fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            let mut file = File::create(output).map_err(|error| error.to_string())?;
            io::copy(&mut entry, &mut file).map_err(|error| error.to_string())?;
        }
    }
    if destination.exists() {
        fs::remove_dir_all(destination).map_err(|error| error.to_string())?;
    }
    fs::rename(&stage, destination).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{is_personal_file, safe_manifest_path, valid_instance_id};

    #[test]
    fn separates_player_preferences_from_official_files() {
        assert!(is_personal_file("config/oculus.properties"));
        assert!(is_personal_file("config/epicfight-client.toml"));
        assert!(!is_personal_file("config/epicfight-common.toml"));
        assert!(!is_personal_file("mods/a.jar"));
    }

    #[test]
    fn rejects_unsafe_manifest_paths() {
        assert!(safe_manifest_path("resourcepacks/§9Pack #1.zip"));
        assert!(!safe_manifest_path("../fuera.txt"));
        assert!(!safe_manifest_path("mods//a.jar"));
        assert!(!safe_manifest_path("C:/a.jar"));
        assert!(!safe_manifest_path("versions/a.json"));
    }

    #[test]
    fn accepts_versioned_instance_ids_without_path_traversal() {
        assert!(valid_instance_id("nightfallcraft-casket-1.9"));
        assert!(valid_instance_id("pack_alpha-2.0.1"));
        assert!(!valid_instance_id(""));
        assert!(!valid_instance_id("."));
        assert!(!valid_instance_id(".."));
        assert!(!valid_instance_id("../outside"));
        assert!(!valid_instance_id("pack/../../outside"));
    }
}
