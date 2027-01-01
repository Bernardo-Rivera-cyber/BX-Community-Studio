use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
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
    let base = crate::settings::data_dir().ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "no hay carpeta de datos")
    })?;
    let directory = base.join("BXCommunityStudio");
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
