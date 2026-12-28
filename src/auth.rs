use base64::Engine;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};
use url::Url;
use uuid::Uuid;

const CLIENT_ID: &str = "da3de029-90a8-461e-9710-57b2917a63b0";
const OAUTH_ROOT: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/";

#[derive(Clone, Debug)]
pub struct MinecraftAccount {
    pub name: String,
    pub uuid: String,
    pub access_token: String,
    /// URL de la skin activa y si usa brazos delgados.
    pub skin: Option<(String, bool)>,
}

fn active_skin(profile: &Value) -> Option<(String, bool)> {
    let skin = profile["skins"]
        .as_array()?
        .iter()
        .find(|skin| skin["state"].as_str() == Some("ACTIVE"))?;
    Some((
        skin["url"].as_str()?.to_owned(),
        skin["variant"].as_str() == Some("SLIM"),
    ))
}

pub fn sign_in() -> Result<MinecraftAccount, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|error| format!("No se pudo preparar el retorno de Microsoft: {error}"))?;
    let port = listener
        .local_addr()
        .map_err(|error| format!("No se pudo obtener el puerto local: {error}"))?
        .port();
    listener
        .set_nonblocking(true)
        .map_err(|error| format!("No se pudo configurar el retorno local: {error}"))?;

    let redirect_uri = format!("http://localhost:{port}");
    let state = Uuid::new_v4().simple().to_string();
    let verifier = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(Sha256::digest(verifier.as_bytes()));

    let mut authorization = Url::parse(&format!("{OAUTH_ROOT}authorize"))
        .map_err(|error| format!("La URL de autenticación no es válida: {error}"))?;
    authorization.query_pairs_mut().extend_pairs([
        ("client_id", CLIENT_ID),
        ("response_type", "code"),
        ("redirect_uri", &redirect_uri),
        ("response_mode", "query"),
        ("scope", "XboxLive.signin offline_access"),
        ("prompt", "select_account"),
        ("state", &state),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ]);

    webbrowser::open(authorization.as_str())
        .map_err(|error| format!("No se pudo abrir el navegador de Microsoft: {error}"))?;
    let code = await_authorization_code(&listener, port, &state)?;
    let mut token_response = ureq::post(&format!("{OAUTH_ROOT}token"))
        .send_form([
            ("client_id", CLIENT_ID),
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
            ("code_verifier", verifier.as_str()),
            ("scope", "XboxLive.signin offline_access"),
        ])
        .map_err(|error| format!("Microsoft no aceptó el inicio de sesión: {error}"))?;
    let microsoft: Value = read_json(token_response.body_mut())?;
    let microsoft_token = required_string(&microsoft, "access_token")?;
    let account = minecraft_account(&microsoft_token)?;
    remember_session(&microsoft);
    Ok(account)
}

/// Recupera la sesión guardada sin abrir el navegador.
pub fn restore_session() -> Result<Option<MinecraftAccount>, String> {
    let Some(refresh_token) = session_store::load()? else {
        return Ok(None);
    };
    let mut response = ureq::post(&format!("{OAUTH_ROOT}token"))
        .send_form([
            ("client_id", CLIENT_ID),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token.as_str()),
            ("scope", "XboxLive.signin offline_access"),
        ])
        .map_err(|error| format!("No se pudo renovar la sesión de Microsoft: {error}"))?;
    let microsoft: Value = read_json(response.body_mut())?;
    let account = minecraft_account(&required_string(&microsoft, "access_token")?)?;
    remember_session(&microsoft);
    Ok(Some(account))
}

pub fn forget_session() -> Result<(), String> {
    session_store::delete()
}

/// No poder guardar la sesión no debe impedir jugar.
fn remember_session(microsoft: &Value) {
    if let Some(token) = microsoft["refresh_token"].as_str()
        && let Err(error) = session_store::save(token)
    {
        crate::diagnostics::log(&error);
    }
}

fn minecraft_account(microsoft_token: &str) -> Result<MinecraftAccount, String> {
    let xbox = post_json(
        "https://user.auth.xboxlive.com/user/authenticate",
        &json!({
            "Properties": {
                "AuthMethod": "RPS",
                "SiteName": "user.auth.xboxlive.com",
                "RpsTicket": format!("d={microsoft_token}")
            },
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT"
        }),
    )
    .map_err(|error| format!("Xbox Live rechazó la cuenta: {error}"))?;
    let xbox_token = required_string(&xbox, "Token")?;

    let xsts = post_json(
        "https://xsts.auth.xboxlive.com/xsts/authorize",
        &json!({
            "Properties": {
                "SandboxId": "RETAIL",
                "UserTokens": [xbox_token]
            },
            "RelyingParty": "rp://api.minecraftservices.com/",
            "TokenType": "JWT"
        }),
    )
    .map_err(|error| format!("Xbox Live no autorizó el acceso a Minecraft: {error}"))?;
    let xsts_token = required_string(&xsts, "Token")?;
    let user_hash = xsts["DisplayClaims"]["xui"][0]["uhs"]
        .as_str()
        .ok_or_else(|| "Xbox Live no devolvió el identificador de usuario.".to_owned())?;

    let minecraft = post_json(
        "https://api.minecraftservices.com/authentication/login_with_xbox",
        &json!({
            "identityToken": format!("XBL3.0 x={user_hash};{xsts_token}")
        }),
    )
    .map_err(|error| format!("Minecraft Services rechazó la autenticación: {error}"))?;
    let minecraft_token = required_string(&minecraft, "access_token")?;

    let entitlements = get_json(
        "https://api.minecraftservices.com/entitlements/mcstore",
        &minecraft_token,
    )?;
    let has_game = entitlements["items"].as_array().is_some_and(|items| {
        items.iter().any(|item| {
            matches!(
                item["name"].as_str(),
                Some("game_minecraft" | "product_minecraft")
            )
        })
    });
    if !has_game {
        return Err(
            "Esta cuenta no tiene una licencia de Minecraft Java Edition asociada.".to_owned(),
        );
    }

    let profile = get_json(
        "https://api.minecraftservices.com/minecraft/profile",
        &minecraft_token,
    )?;
    let name = required_string(&profile, "name")?;
    let uuid = required_string(&profile, "id")?.replace('-', "");
    if uuid.len() != 32 || !uuid.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("Minecraft Services devolvió un UUID de jugador no válido.".to_owned());
    }

    Ok(MinecraftAccount {
        name,
        uuid,
        access_token: minecraft_token,
        skin: active_skin(&profile),
    })
}

pub fn upload_skin(
    account: &MinecraftAccount,
    skin_path: &Path,
    variant: &str,
) -> Result<MinecraftAccount, String> {
    if !matches!(variant, "classic" | "slim") {
        return Err("El modelo de skin seleccionado no es válido.".to_owned());
    }
    let metadata = fs::metadata(skin_path)
        .map_err(|error| format!("No se pudo leer el archivo de skin: {error}"))?;
    if metadata.len() == 0 || metadata.len() > 4 * 1024 * 1024 {
        return Err("La skin debe pesar menos de 4 MiB.".to_owned());
    }
    let image = fs::read(skin_path)
        .map_err(|error| format!("No se pudo abrir el archivo de skin: {error}"))?;
    validate_skin_image(&image, variant)?;

    let boundary = format!("----BXCommunityStudio{}", Uuid::new_v4().simple());
    let mut body = Vec::with_capacity(image.len() + 256);
    write!(
        body,
        "--{boundary}\r\nContent-Disposition: form-data; name=\"variant\"\r\n\r\n{variant}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"skin.png\"\r\nContent-Type: image/png\r\n\r\n"
    )
    .map_err(|error| format!("No se pudo preparar el archivo de skin: {error}"))?;
    body.extend_from_slice(&image);
    write!(body, "\r\n--{boundary}--\r\n")
        .map_err(|error| format!("No se pudo preparar el archivo de skin: {error}"))?;

    let mut response = ureq::post("https://api.minecraftservices.com/minecraft/profile/skins")
        .header("Authorization", &format!("Bearer {}", account.access_token))
        .header(
            "Content-Type",
            &format!("multipart/form-data; boundary={boundary}"),
        )
        .send(body.as_slice())
        .map_err(|error| {
            format!(
                "Minecraft no pudo actualizar la skin: {}",
                service_error(
                    "https://api.minecraftservices.com/minecraft/profile/skins",
                    error
                )
            )
        })?;
    let profile = read_json(response.body_mut())?;
    let mut updated = account.clone();
    updated.skin = active_skin(&profile).or(updated.skin);
    Ok(updated)
}

fn validate_skin_image(image: &[u8], variant: &str) -> Result<(), String> {
    if image.len() < 24 || !image.starts_with(b"\x89PNG\r\n\x1a\n") || &image[12..16] != b"IHDR" {
        return Err("El archivo seleccionado no es una imagen PNG válida.".to_owned());
    }
    let width = u32::from_be_bytes(
        image[16..20]
            .try_into()
            .map_err(|_| "La cabecera PNG está incompleta.".to_owned())?,
    );
    let height = u32::from_be_bytes(
        image[20..24]
            .try_into()
            .map_err(|_| "La cabecera PNG está incompleta.".to_owned())?,
    );
    if width != 64 || !matches!(height, 32 | 64) || (height == 32 && variant == "slim") {
        return Err(
            "La skin debe ser PNG de 64×64; el formato clásico también admite 64×32.".to_owned(),
        );
    }
    Ok(())
}

fn await_authorization_code(
    listener: &TcpListener,
    port: u16,
    expected_state: &str,
) -> Result<String, String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(300);
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                return handle_callback(&mut stream, port, expected_state);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if std::time::Instant::now() >= deadline {
                    return Err(
                        "Se agotó el tiempo de espera del inicio de sesión Microsoft.".to_owned(),
                    );
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) => {
                return Err(format!("Falló el retorno local de Microsoft: {error}"));
            }
        }
    }
}

fn handle_callback(
    stream: &mut TcpStream,
    port: u16,
    expected_state: &str,
) -> Result<String, String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|error| format!("No se pudo leer el retorno de Microsoft: {error}"))?;
    let mut request = [0_u8; 8192];
    let bytes_read = stream
        .read(&mut request)
        .map_err(|error| format!("No se pudo leer el retorno de Microsoft: {error}"))?;
    let request = std::str::from_utf8(&request[..bytes_read])
        .map_err(|_| "Microsoft devolvió un retorno local no válido.".to_owned())?;
    let target = request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .ok_or_else(|| "Microsoft devolvió un retorno local incompleto.".to_owned())?;
    let callback = Url::parse(&format!("http://localhost:{port}{target}"))
        .map_err(|error| format!("El retorno de Microsoft no es válido: {error}"))?;
    if callback.host_str() != Some("localhost") || callback.port() != Some(port) {
        return Err("El retorno no llegó a la dirección local esperada.".to_owned());
    }

    let parameters: std::collections::HashMap<String, String> =
        callback.query_pairs().into_owned().collect();
    if parameters.get("state").map(String::as_str) != Some(expected_state) {
        return Err("La respuesta de autenticación no coincide con esta solicitud.".to_owned());
    }

    let response_body = "<!doctype html><meta charset=utf-8><title>BX Community Studio</title><p>Ya puedes volver a BX Community Studio.</p>";
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        response_body.len(),
        response_body
    );
    stream
        .write_all(response.as_bytes())
        .map_err(|error| format!("No se pudo cerrar el retorno de Microsoft: {error}"))?;

    if let Some(error) = parameters.get("error") {
        let description = parameters
            .get("error_description")
            .map(String::as_str)
            .unwrap_or("Microsoft rechazó la solicitud.");
        return Err(format!("{error}: {description}"));
    }
    parameters
        .get("code")
        .cloned()
        .filter(|code| !code.is_empty())
        .ok_or_else(|| "Microsoft no devolvió un código de autorización.".to_owned())
}

fn post_json(url: &str, body: &Value) -> Result<Value, String> {
    let mut response = ureq::post(url)
        .header("Content-Type", "application/json")
        .send(body.to_string().as_bytes())
        .map_err(|error| service_error(url, error))?;
    read_json(response.body_mut())
}

fn get_json(url: &str, bearer: &str) -> Result<Value, String> {
    let mut response = ureq::get(url)
        .header("Authorization", &format!("Bearer {bearer}"))
        .call()
        .map_err(|error| service_error(url, error))?;
    read_json(response.body_mut())
}

fn read_json(body: &mut ureq::Body) -> Result<Value, String> {
    let bytes = body
        .with_config()
        .limit(1024 * 1024)
        .read_to_vec()
        .map_err(|error| format!("No se pudo leer la respuesta de autenticación: {error}"))?;
    serde_json::from_slice(&bytes)
        .map_err(|error| format!("El servicio de autenticación devolvió JSON no válido: {error}"))
}

fn required_string(value: &Value, key: &str) -> Result<String, String> {
    value[key]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("La respuesta de autenticación no contiene {key}."))
}

fn service_error(url: &str, error: ureq::Error) -> String {
    let endpoint = Url::parse(url)
        .map(|url| format!("{}{}", url.host_str().unwrap_or("servicio"), url.path()))
        .unwrap_or_else(|_| "servicio de autenticación".to_owned());
    format!("{endpoint}: {error}")
}

#[cfg(test)]
mod tests {
    use super::validate_skin_image;

    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend_from_slice(&width.to_be_bytes());
        png.extend_from_slice(&height.to_be_bytes());
        png
    }

    #[test]
    fn accepts_supported_skin_dimensions_and_models() {
        assert!(validate_skin_image(&png_header(64, 64), "classic").is_ok());
        assert!(validate_skin_image(&png_header(64, 64), "slim").is_ok());
        assert!(validate_skin_image(&png_header(64, 32), "classic").is_ok());
    }

    #[test]
    fn rejects_invalid_dimensions_and_legacy_slim_skins() {
        assert!(validate_skin_image(&png_header(128, 128), "classic").is_err());
        assert!(validate_skin_image(&png_header(64, 32), "slim").is_err());
        assert!(validate_skin_image(b"not a png", "classic").is_err());
    }
}

/// El token de renovación se guarda en el Administrador de credenciales de Windows.
#[cfg(windows)]
mod session_store {
    use keyring::{Entry, Error};

    fn entry() -> Result<Entry, String> {
        Entry::new("BX Community Studio", "microsoft-refresh-token")
            .map_err(|error| format!("No se pudo abrir el almacén de credenciales: {error}"))
    }

    pub fn load() -> Result<Option<String>, String> {
        match entry()?.get_secret() {
            Ok(bytes) => Ok(String::from_utf8(bytes).ok()),
            Err(Error::NoEntry) => Ok(None),
            Err(error) => Err(format!("No se pudo leer la sesión guardada: {error}")),
        }
    }

    pub fn save(token: &str) -> Result<(), String> {
        entry()?
            .set_secret(token.as_bytes())
            .map_err(|error| format!("No se pudo guardar la sesión: {error}"))
    }

    pub fn delete() -> Result<(), String> {
        match entry()?.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(error) => Err(format!("No se pudo borrar la sesión guardada: {error}")),
        }
    }
}

/// En otros sistemas todavía no se conserva la sesión.
#[cfg(not(windows))]
mod session_store {
    pub fn load() -> Result<Option<String>, String> {
        Ok(None)
    }

    pub fn save(_token: &str) -> Result<(), String> {
        Ok(())
    }

    pub fn delete() -> Result<(), String> {
        Ok(())
    }
}
