use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::PathBuf,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

static LOG_LOCK: Mutex<()> = Mutex::new(());

pub fn log(message: &str) {
    let _guard = LOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Err(error) = append_entry(message) {
        eprintln!("No se pudo escribir el registro del launcher: {error}");
    }
}

fn append_entry(message: &str) -> io::Result<()> {
    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA no está definido"))?;
    let directory = PathBuf::from(local_app_data).join("BXCommunityStudio");
    fs::create_dir_all(&directory)?;

    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| io::Error::new(io::ErrorKind::Other, error))?;
    let message = message.lines().collect::<Vec<_>>().join(" ");
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join("launcher.log"))?;
    writeln!(
        file,
        "[{}.{:03} UTC] {message}",
        elapsed.as_secs(),
        elapsed.subsec_millis()
    )
}
