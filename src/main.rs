#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod auth;
mod catalog;
mod diagnostics;
mod game;
mod settings;
mod skin;

slint::include_modules!();

use auth::MinecraftAccount;
use catalog::PackInfo;
use settings::LauncherSettings;
use slint::{ComponentHandle, Weak};
use std::{
    error::Error,
    path::PathBuf,
    process::Child,
    sync::{Arc, Mutex},
    thread,
};

fn main() -> Result<(), Box<dyn Error>> {
    diagnostics::log("Launcher iniciado.");
    let window = MainWindow::new()?;
    let preferences =
        Arc::new(Mutex::new(LauncherSettings::load().map_err(|error| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, error)
        })?));
    let minecraft_running = Arc::new(Mutex::new(false));
    let installation_running = Arc::new(Mutex::new(false));
    apply_settings_to_window(&window, &preferences);
    let available_pack: Arc<Mutex<Option<PackInfo>>> = Arc::new(Mutex::new(None));
    let signed_in_account: Arc<Mutex<Option<MinecraftAccount>>> = Arc::new(Mutex::new(None));
    let pending_skin_file: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));

    let all_packs: Arc<Mutex<Vec<PackInfo>>> = Arc::new(Mutex::new(Vec::new()));
    let catalog_window = window.as_weak();
    let catalog_pack = Arc::clone(&available_pack);
    let catalog_list = Arc::clone(&all_packs);
    let catalog_settings = Arc::clone(&preferences);
    thread::Builder::new()
        .name("catalog-check".to_owned())
        .spawn(move || {
            diagnostics::log("Consultando el catálogo de BX.");
            let result = catalog::load_catalog();
            if let Err(error) = &result {
                diagnostics::log(&format!("Falló la consulta del catálogo: {error}"));
            }
            if let Err(error) = catalog_window.upgrade_in_event_loop(move |window| match result {
                Ok(packs) => {
                    window.set_connection_status("Conectado a Cloudflare".into());
                    let cards = packs
                        .iter()
                        .map(|pack| PackCard {
                            title: pack.name.clone().into(),
                            info: format!("{} · {}", pack.minecraft_version, pack.loader).into(),
                            active: pack.active,
                        })
                        .collect::<Vec<_>>();
                    window.set_packs(slint::ModelRc::new(slint::VecModel::from(cards)));
                    // Se destaca el primer modpack activo.
                    let index = packs.iter().position(|pack| pack.active).unwrap_or(0);
                    if let Some(pack) = packs.get(index) {
                        let settings = catalog_settings
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .clone();
                        show_pack(&window, index, pack, &settings);
                        *catalog_pack
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Some(pack.clone());
                    } else {
                        window.set_pack_status("El catálogo está vacío".into());
                    }
                    *catalog_list
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = packs;
                }
                Err(error) => {
                    window.set_connection_status("Sin conexión al catálogo".into());
                    window.set_pack_status("No se pudo consultar".into());
                    window.set_pack_description(error.into());
                }
            }) {
                eprintln!("No se pudo actualizar el estado del catálogo: {error}");
            }
        })?;

    let select_window = window.as_weak();
    let select_pack = Arc::clone(&available_pack);
    let select_list = Arc::clone(&all_packs);
    let select_settings = Arc::clone(&preferences);
    let select_installing = Arc::clone(&installation_running);
    window.on_pack_selected(move |index| {
        // No se cambia de modpack mientras hay una instalación en curso.
        if *select_installing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            return;
        }
        let (Some(window), Ok(index)) = (select_window.upgrade(), usize::try_from(index)) else {
            return;
        };
        let Some(pack) = select_list
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(index)
            .cloned()
        else {
            return;
        };
        let settings = select_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        show_pack(&window, index, &pack, &settings);
        window.set_action_status("".into());
        *select_pack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(pack);
    });

    let action_window = window.as_weak();
    let action_pack = Arc::clone(&available_pack);
    let action_account = Arc::clone(&signed_in_account);
    let action_settings = Arc::clone(&preferences);
    let game_running = Arc::clone(&minecraft_running);
    let installation_active = Arc::clone(&installation_running);
    window.on_play_clicked(move || {
        diagnostics::log("Se solicitó iniciar un modpack.");
        if *installation_active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            return;
        }
        if *game_running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            return;
        }
        *installation_active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        let worker_window = action_window.clone();
        let worker_pack = Arc::clone(&action_pack);
        let worker_account = Arc::clone(&action_account);
        let worker_settings = Arc::clone(&action_settings);
        let worker_running = Arc::clone(&game_running);
        let worker_installation = Arc::clone(&installation_active);
        if let Err(error) = worker_window.upgrade_in_event_loop(|window| {
            window.set_action_enabled(false);
            window.set_action_status("Conectando con Microsoft…".into());
        }) {
            eprintln!("No se pudo actualizar el estado de inicio: {error}");
        }

        if let Err(error) = thread::Builder::new()
            .name("minecraft-launch".to_owned())
            .spawn(move || {
                let result = (|| {
                    let pack = worker_pack
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone()
                        .ok_or_else(|| {
                            "Espera a que se cargue el catálogo desde Cloudflare.".to_owned()
                        })?;
                    if !pack.active {
                        return Err("Este evento ya finalizó.".to_owned());
                    }
                    let settings = worker_settings
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone();
                    let saved_account = worker_account
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone();
                    let account = match saved_account {
                        Some(account) => account,
                        None => {
                            diagnostics::log("Iniciando autenticación Microsoft para jugar.");
                            let account = auth::sign_in()?;
                            diagnostics::log("Autenticación de Minecraft completada.");
                            if let Err(error) = worker_window.upgrade_in_event_loop({
                                let name = account.name.clone();
                                move |window| {
                                    window
                                        .set_account_name(format!("Conectado como {name}").into());
                                    window.set_account_connected(true);
                                    window.set_action_status(
                                        "Validando e instalando la instancia…".into(),
                                    );
                                }
                            }) {
                                eprintln!("No se pudo actualizar el perfil de usuario: {error}");
                            }
                            *worker_account
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                Some(account.clone());
                            account
                        }
                    };

                    let progress_window = worker_window.clone();
                    let child = game::install_and_launch(&pack, &account, &settings, move |status| {
                        diagnostics::log(status);
                        let status = status.to_owned();
                        if let Err(error) = progress_window.upgrade_in_event_loop(move |window| {
                            window.set_action_status(status.into());
                        }) {
                            eprintln!("No se pudo actualizar el progreso: {error}");
                        }
                    })?;
                    Ok::<Child, String>(child)
                })();
                let (message, child) = match result {
                    Ok(child) => {
                        *worker_running
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
                        ("Minecraft se está iniciando.".to_owned(), Some(child))
                    }
                    Err(error) => (error, None),
                };
                *worker_installation
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = false;
                let launched = child.is_some();
                let hide_launcher = worker_settings
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .hide_launcher;
                diagnostics::log(&message);
                if let Err(error) = worker_window.upgrade_in_event_loop(move |window| {
                    window.set_action_status(message.into());
                    if launched {
                        window.set_action_label("Jugar".into());
                        if hide_launcher {
                            if let Err(error) = window.hide() {
                                diagnostics::log(&format!(
                                    "No se pudo ocultar la ventana del launcher: {error}"
                                ));
                            }
                        }
                    }
                    window.set_action_enabled(true);
                }) {
                    eprintln!("No se pudo mostrar el resultado de inicio: {error}");
                }

                if let Some(mut child) = child {
                    let monitor_window = worker_window.clone();
                    let monitor_running = Arc::clone(&worker_running);
                    if let Err(error) = thread::Builder::new()
                        .name("minecraft-process-monitor".to_owned())
                        .spawn(move || {
                            let message = match child.wait() {
                                Ok(status) if status.success() => {
                                    diagnostics::log("Minecraft se cerró normalmente.");
                                    "Minecraft se cerró.".to_owned()
                                }
                                Ok(status) => {
                                    diagnostics::log(&format!(
                                        "Minecraft terminó con el código {status}."
                                    ));
                                    format!(
                                        "Minecraft se cerró con error ({status}). Revisa los registros de la instancia."
                                    )
                                }
                                Err(error) => {
                                    diagnostics::log(&format!(
                                        "No se pudo supervisar el proceso de Minecraft: {error}"
                                    ));
                                    format!("No se pudo supervisar Minecraft: {error}")
                                }
                            };
                            *monitor_running
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) = false;
                            if let Err(error) =
                                monitor_window.upgrade_in_event_loop(move |window| {
                                    if let Err(error) = window.show() {
                                        diagnostics::log(&format!(
                                            "No se pudo volver a mostrar el launcher: {error}"
                                        ));
                                    }
                                    window.set_action_status(message.into());
                                })
                            {
                                eprintln!("No se pudo mostrar el cierre de Minecraft: {error}");
                            }
                        })
                    {
                        if let Err(show_error) = worker_window.upgrade_in_event_loop(|window| {
                            if let Err(error) = window.show() {
                                diagnostics::log(&format!(
                                    "No se pudo volver a mostrar el launcher: {error}"
                                ));
                            }
                        }) {
                            eprintln!("No se pudo mostrar el launcher: {show_error}");
                        }
                        let message = format!(
                            "Minecraft está iniciado, pero no se pudo supervisar su cierre: {error}"
                        );
                        diagnostics::log(&message);
                        if let Err(update_error) =
                            worker_window.upgrade_in_event_loop(move |window| {
                                window.set_action_status(message.into());
                            })
                        {
                            eprintln!(
                                "No se pudo mostrar el error del monitor de Minecraft: {update_error}"
                            );
                        }
                    }
                }
            })
        {
            *installation_active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = false;
            let message = format!("No se pudo iniciar el proceso: {error}");
            if let Err(update_error) = action_window.upgrade_in_event_loop(move |window| {
                window.set_action_status(message.into());
                window.set_action_enabled(true);
            }) {
                eprintln!("No se pudo mostrar el error de inicio: {update_error}");
            }
        }
    });

    let login_window = window.as_weak();
    let login_account = Arc::clone(&signed_in_account);
    window.on_login_clicked(move || {
        if login_account
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
        {
            return;
        }
        let worker_window = login_window.clone();
        let worker_account = Arc::clone(&login_account);
        diagnostics::log("Se solicitó iniciar sesión con Microsoft.");
        if let Err(error) = thread::Builder::new()
            .name("minecraft-login".to_owned())
            .spawn(move || {
                let result = auth::sign_in();
                if let Ok(account) = &result {
                    diagnostics::log("Autenticación de Minecraft completada.");
                    *worker_account
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(account.clone());
                }
                let status = result
                    .as_ref()
                    .map(|account| format!("Cuenta Microsoft conectada: {}", account.name))
                    .unwrap_or_else(|error| error.clone());
                if let Err(error) = &result {
                    diagnostics::log(&format!("Falló el inicio de sesión: {error}"));
                }
                let account_name = result
                    .ok()
                    .map(|account| account.name)
                    .unwrap_or_else(|| "Sin cuenta conectada".to_owned());
                if let Err(error) = worker_window.upgrade_in_event_loop(move |window| {
                    window.set_account_name(account_name.into());
                    window.set_account_connected(worker_account_present(&worker_account));
                    window.set_skin_status(status.into());
                }) {
                    eprintln!("No se pudo actualizar la cuenta: {error}");
                }
            })
        {
            eprintln!("No se pudo iniciar el inicio de sesión: {error}");
            if let Err(update_error) = login_window.upgrade_in_event_loop(|window| {
                window.set_skin_status("No se pudo iniciar el inicio de sesión.".into());
            }) {
                eprintln!("No se pudo mostrar el error de inicio de sesión: {update_error}");
            }
        }
    });

    let logout_account = Arc::clone(&signed_in_account);
    let logout_window = window.as_weak();
    window.on_logout_clicked(move || {
        diagnostics::log("Se cerró la sesión de Minecraft.");
        if let Err(error) = auth::forget_session() {
            diagnostics::log(&error);
        }
        *logout_account
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        if let Err(error) = logout_window.upgrade_in_event_loop(|window| {
            window.set_account_name("Sin cuenta conectada".into());
            window.set_account_connected(false);
            window.set_skin_status("Sesión cerrada.".into());
        }) {
            eprintln!("No se pudo actualizar el cierre de sesión: {error}");
        }
    });

    let skin_window = window.as_weak();
    let skin_pending_file = Arc::clone(&pending_skin_file);
    window.on_skin_clicked(move || {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Skin de Minecraft (PNG)", &["png"])
            .pick_file()
        {
            *skin_pending_file
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(path);
            if let Err(error) = skin_window.upgrade_in_event_loop(|window| {
                window.set_skin_dialog_error("Elige el modelo de brazos de tu skin.".into());
                window.set_skin_dialog_visible(true);
            }) {
                eprintln!("No se pudo abrir la selección de modelo: {error}");
            }
        }
    });

    let skin_upload_window = window.as_weak();
    let skin_upload_account = Arc::clone(&signed_in_account);
    let skin_upload_file = Arc::clone(&pending_skin_file);
    window.on_skin_upload_clicked(move |variant| {
        diagnostics::log("Se solicitó actualizar la skin de Minecraft.");
        let Some(path) = skin_upload_file
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        else {
            if let Err(error) = skin_upload_window.upgrade_in_event_loop(|window| {
                window.set_skin_dialog_error("Selecciona primero un archivo PNG.".into());
            }) {
                eprintln!("No se pudo mostrar el error de skin: {error}");
            }
            return;
        };

        let worker_window = skin_upload_window.clone();
        let worker_account = Arc::clone(&skin_upload_account);
        if let Err(error) = thread::Builder::new()
            .name("minecraft-skin-upload".to_owned())
            .spawn(move || {
                let result = (|| {
                    let saved_account = worker_account
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone();
                    let account = match saved_account {
                        Some(account) => account,
                        None => {
                            let account = auth::sign_in()?;
                            *worker_account
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                Some(account.clone());
                            account
                        }
                    };
                    let updated = auth::upload_skin(&account, &path, variant.as_str())?;
                    if let Some(saved) = worker_account
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .as_mut()
                    {
                        *saved = updated;
                    }
                    diagnostics::log("La API de Minecraft confirmó el cambio de skin.");
                    Ok::<String, String>(account.name)
                })();

                let (message, account_name, connected) = match result {
                    Ok(name) => (
                        format!("Skin actualizada en el perfil de Minecraft de {name}."),
                        format!("Conectado como {name}"),
                        true,
                    ),
                    Err(error) => (error, String::new(), false),
                };
                if !connected {
                    diagnostics::log(&format!("Falló la actualización de skin: {message}"));
                }
                if let Err(error) = worker_window.upgrade_in_event_loop(move |window| {
                    window.set_skin_status(message.into());
                    window.set_skin_dialog_error("".into());
                    window.set_skin_dialog_visible(false);
                    window.set_skin_enabled(true);
                    if connected {
                        window.set_account_name(account_name.into());
                        window.set_account_connected(true);
                    }
                }) {
                    eprintln!("No se pudo mostrar el resultado al cambiar la skin: {error}");
                }
            })
        {
            eprintln!("No se pudo iniciar la actualización de skin: {error}");
            if let Err(update_error) = skin_upload_window.upgrade_in_event_loop(|window| {
                window.set_skin_enabled(true);
                window.set_skin_dialog_error("No se pudo iniciar la actualización.".into());
            }) {
                eprintln!("No se pudo mostrar el error de skin: {update_error}");
            }
        } else if let Err(error) = skin_upload_window.upgrade_in_event_loop(|window| {
            window.set_skin_enabled(false);
            window.set_skin_dialog_error("Subiendo skin a Minecraft…".into());
        }) {
            eprintln!("No se pudo actualizar el estado de skin: {error}");
        }
    });

    let skin_cancel_window = window.as_weak();
    let skin_cancel_file = Arc::clone(&pending_skin_file);
    window.on_skin_cancel_clicked(move || {
        *skin_cancel_file
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        if let Err(error) = skin_cancel_window.upgrade_in_event_loop(|window| {
            window.set_skin_dialog_visible(false);
            window.set_skin_dialog_error("".into());
        }) {
            eprintln!("No se pudo cerrar el selector de skin: {error}");
        }
    });

    let settings_window = window.as_weak();
    window.on_settings_clicked(move |show| {
        if let Err(error) = settings_window.upgrade_in_event_loop(move |window| {
            window.set_settings_visible(show);
            if show {
                window.set_settings_section("Launcher".into());
            }
        }) {
            eprintln!("No se pudo abrir los ajustes: {error}");
        }
    });

    let settings_close_window = window.as_weak();
    window.on_settings_close_clicked(move || {
        if let Err(error) = settings_close_window.upgrade_in_event_loop(|window| {
            window.set_settings_visible(false);
            window.set_uninstall_confirm_visible(false);
        }) {
            eprintln!("No se pudo cerrar los ajustes: {error}");
        }
    });

    let settings_section_window = window.as_weak();
    window.on_settings_section_selected(move |section| {
        if let Err(error) = settings_section_window.upgrade_in_event_loop(move |window| {
            window.set_settings_section(section);
            window.set_settings_status("".into());
        }) {
            eprintln!("No se pudo cambiar el apartado de ajustes: {error}");
        }
    });

    let hide_window = window.as_weak();
    let hide_preferences = Arc::clone(&preferences);
    window.on_setting_hide_launcher_changed(move |value| {
        persist_settings_change(
            hide_window.clone(),
            Arc::clone(&hide_preferences),
            move |settings| {
                settings.hide_launcher = value;
                Ok(())
            },
        );
    });

    let fullscreen_window = window.as_weak();
    let fullscreen_preferences = Arc::clone(&preferences);
    window.on_setting_fullscreen_changed(move |value| {
        persist_settings_change(
            fullscreen_window.clone(),
            Arc::clone(&fullscreen_preferences),
            move |settings| {
                settings.fullscreen = value;
                Ok(())
            },
        );
    });

    let resolution_window = window.as_weak();
    let resolution_preferences = Arc::clone(&preferences);
    window.on_setting_resolution_changed(move |width, height| {
        persist_settings_change(
            resolution_window.clone(),
            Arc::clone(&resolution_preferences),
            move |settings| {
                settings.window_width = width.max(640).min(7680) as u32;
                settings.window_height = height.max(360).min(4320) as u32;
                Ok(())
            },
        );
    });

    let memory_window = window.as_weak();
    let memory_preferences = Arc::clone(&preferences);
    window.on_setting_memory_changed(move |value| {
        persist_settings_change(
            memory_window.clone(),
            Arc::clone(&memory_preferences),
            move |settings| {
                settings.set_memory_mb(value);
                Ok(())
            },
        );
    });

    let downloads_window = window.as_weak();
    let downloads_preferences = Arc::clone(&preferences);
    window.on_setting_downloads_changed(move |value| {
        persist_settings_change(
            downloads_window.clone(),
            Arc::clone(&downloads_preferences),
            move |settings| {
                settings.set_concurrent_downloads(value);
                Ok(())
            },
        );
    });

    let ipv4_window = window.as_weak();
    let ipv4_preferences = Arc::clone(&preferences);
    window.on_setting_force_ipv4_changed(move |value| {
        persist_settings_change(
            ipv4_window.clone(),
            Arc::clone(&ipv4_preferences),
            move |settings| {
                settings.force_ipv4 = value;
                Ok(())
            },
        );
    });

    let install_dir_window = window.as_weak();
    let install_dir_preferences = Arc::clone(&preferences);
    window.on_setting_choose_installation_dir(move || {
        let current = install_dir_preferences
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .installation_path();
        if let Some(path) = rfd::FileDialog::new().set_directory(current).pick_folder() {
            persist_settings_change(
                install_dir_window.clone(),
                Arc::clone(&install_dir_preferences),
                move |settings| settings.set_installation_path(&path),
            );
        }
    });

    let uninstall_window = window.as_weak();
    window.on_setting_uninstall_requested(move || {
        if let Err(error) = uninstall_window.upgrade_in_event_loop(|window| {
            window.set_uninstall_confirm_visible(true);
            window.set_settings_status("".into());
        }) {
            eprintln!("No se pudo mostrar la confirmación de desinstalación: {error}");
        }
    });

    let uninstall_window = window.as_weak();
    let uninstall_pack = Arc::clone(&available_pack);
    let uninstall_preferences = Arc::clone(&preferences);
    let uninstall_running = Arc::clone(&minecraft_running);
    let uninstall_installing = Arc::clone(&installation_running);
    window.on_setting_uninstall_confirmed(move |confirmed| {
        if !confirmed {
            if let Err(error) = uninstall_window.upgrade_in_event_loop(|window| {
                window.set_uninstall_confirm_visible(false);
            }) {
                eprintln!("No se pudo cerrar la confirmación: {error}");
            }
            return;
        }
        let is_busy = *uninstall_running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            || *uninstall_installing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        if is_busy {
            if let Err(error) = uninstall_window.upgrade_in_event_loop(|window| {
                window.set_uninstall_confirm_visible(false);
                window.set_settings_status(
                    "Espera a que termine la instalación y cierra Minecraft antes de desinstalar."
                        .into(),
                );
            }) {
                eprintln!("No se pudo mostrar el aviso de desinstalación: {error}");
            }
            return;
        }

        let Some(pack) = uninstall_pack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        else {
            if let Err(error) = uninstall_window.upgrade_in_event_loop(|window| {
                window.set_uninstall_confirm_visible(false);
                window.set_settings_status("No se encontró la instancia publicada.".into());
            }) {
                eprintln!("No se pudo mostrar el error de desinstalación: {error}");
            }
            return;
        };
        let settings = uninstall_preferences
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let worker_window = uninstall_window.clone();
        if let Err(error) = uninstall_window.upgrade_in_event_loop(|window| {
            window.set_uninstall_confirm_visible(false);
            window.set_settings_status("Desinstalando instancia…".into());
        }) {
            eprintln!("No se pudo actualizar el estado de desinstalación: {error}");
        }
        if let Err(error) = thread::Builder::new()
            .name("instance-uninstall".to_owned())
            .spawn(move || {
                let result = game::uninstall_instance(&pack, &settings);
                match &result {
                    Ok(()) => diagnostics::log("La instancia se desinstaló localmente."),
                    Err(error) => {
                        diagnostics::log(&format!("No se pudo desinstalar la instancia: {error}"))
                    }
                }
                if let Err(error) =
                    worker_window.upgrade_in_event_loop(move |window| match result {
                        Ok(()) => {
                            window.set_installed_instance(false);
                            window.set_action_label("Instalar".into());
                            window.set_settings_status("La instancia se desinstaló.".into());
                        }
                        Err(error) => window.set_settings_status(error.into()),
                    })
                {
                    eprintln!("No se pudo mostrar el resultado de desinstalación: {error}");
                }
            })
        {
            let message = format!("No se pudo iniciar la desinstalación: {error}");
            if let Err(update_error) = uninstall_window.upgrade_in_event_loop(move |window| {
                window.set_settings_status(message.into());
            }) {
                eprintln!("No se pudo mostrar el error de desinstalación: {update_error}");
            }
        }
    });

    let restore_account = Arc::clone(&signed_in_account);
    let restore_window = window.as_weak();
    thread::Builder::new()
        .name("session-restore".to_owned())
        .spawn(move || match auth::restore_session() {
            Ok(Some(account)) => {
                let name = account.name.clone();
                *restore_account
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(account);
                if let Err(error) = restore_window.upgrade_in_event_loop(move |window| {
                    window.set_account_name(name.into());
                    window.set_account_connected(true);
                }) {
                    eprintln!("No se pudo mostrar la sesión recuperada: {error}");
                }
            }
            Ok(None) => {}
            Err(error) => diagnostics::log(&error),
        })?;

    // Redibuja la skin y la recarga cuando cambia la cuenta o la skin.
    let preview_account = Arc::clone(&signed_in_account);
    let preview_window = window.as_weak();
    let downloaded: Arc<Mutex<Option<(String, skin::Skin)>>> = Arc::new(Mutex::new(None));
    let mut requested: Option<(String, bool)> = None;
    let mut current: Option<skin::Skin> = None;
    let started = std::time::Instant::now();
    let preview_timer = slint::Timer::default();
    preview_timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(16),
        move || {
            let Some(window) = preview_window.upgrade() else {
                return;
            };
            let wanted = preview_account
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .and_then(|account| account.skin.clone());
            if wanted != requested {
                requested = wanted.clone();
                if let Some((url, slim)) = wanted {
                    let target = Arc::clone(&downloaded);
                    thread::spawn(move || match skin::download(&url, slim) {
                        Ok(skin) => {
                            *target
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                Some((url, skin));
                        }
                        Err(error) => diagnostics::log(&error),
                    });
                } else {
                    current = None;
                    window.set_skin_preview(slint::Image::default());
                    window.set_skin_loaded(false);
                    window.set_avatar(slint::Image::default());
                }
            }
            let ready = downloaded
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some((url, skin)) = ready
                && requested.as_ref().is_some_and(|(wanted, _)| *wanted == url)
            {
                window.set_avatar(slint::Image::from_rgba8(skin::face(&skin)));
                current = Some(skin);
            }
            if let Some(skin) = &current {
                let frame = skin::render(skin, window.get_skin_yaw(), started.elapsed().as_secs_f32());
                window.set_skin_preview(slint::Image::from_rgba8(frame));
                window.set_skin_loaded(true);
            }
        },
    );

    window.run()?;
    Ok(())
}

fn show_pack(window: &MainWindow, index: usize, pack: &PackInfo, settings: &LauncherSettings) {
    let label = if pack.active {
        game::action_label(pack, settings)
    } else {
        "Finalizado"
    };
    window.set_selected_pack(index as i32);
    window.set_pack_playable(pack.active);
    window.set_pack_status(
        if pack.active {
            "Evento activo"
        } else {
            "Evento finalizado"
        }
        .into(),
    );
    window.set_pack_title(pack.name.clone().into());
    window.set_pack_description(pack.description.clone().into());
    window.set_pack_version(pack.version.clone().into());
    window.set_minecraft_version(pack.minecraft_version.clone().into());
    window.set_loader(format!("{} {}", pack.loader, pack.loader_version).into());
    window.set_action_label(label.into());
    window.set_installed_instance(game::instance_installed(pack, settings));
}

fn apply_settings_to_window(window: &MainWindow, preferences: &Arc<Mutex<LauncherSettings>>) {
    let settings = preferences
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    window.set_setting_hide_launcher(settings.hide_launcher);
    window.set_setting_fullscreen(settings.fullscreen);
    window.set_setting_window_width(settings.window_width as i32);
    window.set_setting_window_height(settings.window_height as i32);
    window.set_setting_memory_mb(settings.memory_mb as f32);
    window.set_setting_memory_label(format!("{} MB", settings.memory_mb).into());
    window.set_setting_max_memory_mb(settings::maximum_memory_mb() as i32);
    window.set_setting_concurrent_downloads(settings.concurrent_downloads as i32);
    window.set_setting_force_ipv4(settings.force_ipv4);
    window.set_setting_installation_dir(settings.installation_dir.into());
}

fn persist_settings_change(
    window: Weak<MainWindow>,
    preferences: Arc<Mutex<LauncherSettings>>,
    update: impl FnOnce(&mut LauncherSettings) -> Result<(), String> + Send + 'static,
) {
    let result = (|| {
        let mut current = preferences
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut updated = current.clone();
        update(&mut updated)?;
        updated.save()?;
        *current = updated.clone();
        Ok::<LauncherSettings, String>(updated)
    })();

    if let Err(error) = &result {
        diagnostics::log(&format!("No se pudieron guardar los ajustes: {error}"));
    }
    if let Err(error) = window.upgrade_in_event_loop(move |window| match result {
        Ok(settings) => {
            window.set_setting_hide_launcher(settings.hide_launcher);
            window.set_setting_fullscreen(settings.fullscreen);
            window.set_setting_window_width(settings.window_width as i32);
            window.set_setting_window_height(settings.window_height as i32);
            window.set_setting_memory_mb(settings.memory_mb as f32);
            window.set_setting_memory_label(format!("{} MB", settings.memory_mb).into());
            window.set_setting_max_memory_mb(settings::maximum_memory_mb() as i32);
            window.set_setting_concurrent_downloads(settings.concurrent_downloads as i32);
            window.set_setting_force_ipv4(settings.force_ipv4);
            window.set_setting_installation_dir(settings.installation_dir.into());
            window.set_settings_status("Ajustes guardados.".into());
        }
        Err(error) => window.set_settings_status(error.into()),
    }) {
        eprintln!("No se pudo actualizar la pantalla de ajustes: {error}");
    }
}

fn worker_account_present(account: &Arc<Mutex<Option<MinecraftAccount>>>) -> bool {
    account
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_some()
}
