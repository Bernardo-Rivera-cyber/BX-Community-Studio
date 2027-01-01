use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

const SETTINGS_FILE: &str = "settings.json";
const MIN_MEMORY_MB: u32 = 512;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct LauncherSettings {
    pub hide_launcher: bool,
    pub fullscreen: bool,
    pub window_width: u32,
    pub window_height: u32,
    pub memory_mb: u32,
    pub concurrent_downloads: usize,
    pub force_ipv4: bool,
    pub installation_dir: String,
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            hide_launcher: false,
            fullscreen: false,
            window_width: 1280,
            window_height: 720,
            memory_mb: 6144,
            concurrent_downloads: 10,
            force_ipv4: true,
            installation_dir: default_installation_dir().to_string_lossy().into_owned(),
        }
    }
}

impl LauncherSettings {
    pub fn load() -> Result<Self, String> {
        let path = settings_file_path()?;
        if !path.is_file() {
            let mut settings = Self::default();
            settings.clamp_values();
            return Ok(settings);
        }
        let bytes =
            fs::read(&path).map_err(|error| format!("No se pudieron leer los ajustes: {error}"))?;
        let mut settings: Self = serde_json::from_slice(&bytes)
            .map_err(|error| format!("El archivo de ajustes no es válido: {error}"))?;
        settings.clamp_values();
        if settings.installation_dir.trim().is_empty() {
            settings.installation_dir = default_installation_dir().to_string_lossy().into_owned();
        }
        Ok(settings)
    }

    pub fn save(&self) -> Result<(), String> {
        let path = settings_file_path()?;
        let parent = path
            .parent()
            .ok_or_else(|| "No se encontró la carpeta de ajustes.".to_owned())?;
        fs::create_dir_all(parent)
            .map_err(|error| format!("No se pudo crear la carpeta de ajustes: {error}"))?;
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|error| format!("No se pudieron preparar los ajustes: {error}"))?;
        fs::write(path, bytes)
            .map_err(|error| format!("No se pudieron guardar los ajustes: {error}"))
    }

    pub fn installation_path(&self) -> PathBuf {
        PathBuf::from(&self.installation_dir)
    }

    pub fn set_memory_mb(&mut self, value: f32) {
        self.memory_mb = value.round() as u32;
        self.clamp_values();
    }

    pub fn set_concurrent_downloads(&mut self, value: f32) {
        self.concurrent_downloads = value.round() as usize;
        self.clamp_values();
    }

    pub fn set_installation_path(&mut self, path: &Path) -> Result<(), String> {
        if !path.is_dir() {
            return Err("Selecciona una carpeta existente.".to_owned());
        }
        self.installation_dir = path.to_string_lossy().into_owned();
        Ok(())
    }

    fn clamp_values(&mut self) {
        self.window_width = self.window_width.clamp(640, 7680);
        self.window_height = self.window_height.clamp(360, 4320);
        self.memory_mb = self.memory_mb.clamp(MIN_MEMORY_MB, maximum_memory_mb());
        self.concurrent_downloads = self.concurrent_downloads.clamp(1, 32);
    }
}

/// Carpeta base de datos del usuario: LOCALAPPDATA en Windows y XDG en Linux.
pub fn data_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })
    }
}

pub fn default_installation_dir() -> PathBuf {
    data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("BXCommunityStudio")
}

pub fn maximum_memory_mb() -> u32 {
    physical_memory_mb()
        .map(|total| total.saturating_sub(2048).clamp(MIN_MEMORY_MB, 32 * 1024))
        .unwrap_or(12_288)
}

fn settings_file_path() -> Result<PathBuf, String> {
    let base = data_dir().ok_or_else(|| "No se encontró la carpeta de datos.".to_owned())?;
    Ok(base.join("BXCommunityStudio").join(SETTINGS_FILE))
}

#[cfg(windows)]
fn physical_memory_mb() -> Option<u32> {
    #[repr(C)]
    struct MemoryStatusEx {
        length: u32,
        memory_load: u32,
        total_physical: u64,
        available_physical: u64,
        total_page_file: u64,
        available_page_file: u64,
        total_virtual: u64,
        available_virtual: u64,
        available_extended_virtual: u64,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
    }

    let mut status = MemoryStatusEx {
        length: std::mem::size_of::<MemoryStatusEx>() as u32,
        memory_load: 0,
        total_physical: 0,
        available_physical: 0,
        total_page_file: 0,
        available_page_file: 0,
        total_virtual: 0,
        available_virtual: 0,
        available_extended_virtual: 0,
    };
    let succeeded = unsafe { GlobalMemoryStatusEx(&mut status) } != 0;
    succeeded.then(|| (status.total_physical / (1024 * 1024)) as u32)
}

#[cfg(not(windows))]
fn physical_memory_mb() -> Option<u32> {
    let memory = fs::read_to_string("/proc/meminfo").ok()?;
    let kilobytes = memory
        .lines()
        .find(|line| line.starts_with("MemTotal:"))?
        .split_whitespace()
        .nth(1)?
        .parse::<u64>()
        .ok()?;
    Some((kilobytes / 1024) as u32)
}

#[cfg(test)]
mod tests {
    use super::{LauncherSettings, maximum_memory_mb};

    #[test]
    fn clamps_invalid_preferences_to_supported_values() {
        let mut settings = LauncherSettings {
            window_width: 0,
            window_height: u32::MAX,
            memory_mb: u32::MAX,
            concurrent_downloads: 0,
            ..LauncherSettings::default()
        };

        settings.clamp_values();

        assert_eq!(settings.window_width, 640);
        assert_eq!(settings.window_height, 4320);
        assert_eq!(settings.memory_mb, maximum_memory_mb());
        assert_eq!(settings.concurrent_downloads, 1);
    }
}
