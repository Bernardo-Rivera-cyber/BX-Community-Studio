mod catalog;

slint::include_modules!();

use slint::ComponentHandle;
use std::error::Error;
use std::thread;

fn main() -> Result<(), Box<dyn Error>> {
    let window = MainWindow::new()?;
    let weak_window = window.as_weak();

    thread::Builder::new()
        .name("catalog-check".to_owned())
        .spawn(move || {
            let result = catalog::load_nightfallcraft();
            if let Err(error) = weak_window.upgrade_in_event_loop(move |window| match result {
                Ok(Some(pack)) => {
                    window.set_connection_status("Conectado a Cloudflare".into());
                    window.set_pack_status("Instancia encontrada".into());
                    window.set_pack_title(pack.name.into());
                    window.set_pack_description(pack.description.into());
                    window.set_pack_version(pack.version.into());
                    window.set_minecraft_version(pack.minecraft_version.into());
                    window.set_loader(pack.loader.into());
                }
                Ok(None) => {
                    window.set_connection_status("Conectado a Cloudflare".into());
                    window.set_pack_status("No aparece en el catálogo".into());
                    window.set_pack_title("NightfallCraft no está publicado".into());
                    window.set_pack_description(
                        "El catálogo respondió, pero no tiene una instancia activa de NightfallCraft."
                            .into(),
                    );
                }
                Err(error) => {
                    window.set_connection_status("Sin conexión al catálogo".into());
                    window.set_pack_status("No se pudo consultar".into());
                    window.set_pack_title("NightfallCraft".into());
                    window.set_pack_description(error.into());
                }
            }) {
                eprintln!("No se pudo actualizar el estado del catálogo: {error}");
            }
        })?;

    window.run()?;
    Ok(())
}
