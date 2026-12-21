use serde::Deserialize;
use std::time::Duration;

const CATALOG_URL: &str = "https://pub-a082cd450cbb482897cfd0ec918773a2.r2.dev/modpacks-servers/NightfallCraft%20-%20The%20Casket%201.9/catalog.json";
const TARGET_PACK_ID: &str = "nightfallcraft-casket-1.9";
const MAX_CATALOG_BYTES: u64 = 128 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub struct PackInfo {
    pub name: String,
    pub description: String,
    pub version: String,
    pub minecraft_version: String,
    pub loader: String,
}

#[derive(Deserialize)]
struct Catalog {
    #[serde(default, rename = "modpacks", alias = "packs")]
    entries: Vec<CatalogEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogEntry {
    id: String,
    name: Option<String>,
    description: Option<String>,
    version: Option<String>,
    mc_version: Option<String>,
    loader: Option<String>,
    loader_version: Option<String>,
    manifest_url: Option<String>,
    active: Option<bool>,
}

pub fn load_nightfallcraft() -> Result<Option<PackInfo>, String> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(8)))
        .build();
    let agent: ureq::Agent = config.into();
    let mut response = agent
        .get(CATALOG_URL)
        .call()
        .map_err(|error| format!("No se pudo consultar Cloudflare R2: {error}"))?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(MAX_CATALOG_BYTES)
        .read_to_vec()
        .map_err(|error| format!("No se pudo leer el catálogo de Cloudflare R2: {error}"))?;

    parse_nightfallcraft(&bytes)
}

fn parse_nightfallcraft(bytes: &[u8]) -> Result<Option<PackInfo>, String> {
    let catalog: Catalog = serde_json::from_slice(bytes)
        .map_err(|error| format!("El catálogo de Cloudflare no es válido: {error}"))?;
    let Some(entry) = catalog
        .entries
        .into_iter()
        .find(|entry| entry.id == TARGET_PACK_ID && entry.active != Some(false))
    else {
        return Ok(None);
    };

    if !entry
        .manifest_url
        .as_deref()
        .is_some_and(|url| url.starts_with("https://"))
    {
        return Err("La instancia no tiene una URL segura para su manifiesto.".to_owned());
    }

    Ok(Some(PackInfo {
        name: non_empty(entry.name, TARGET_PACK_ID, 72),
        description: non_empty(entry.description, "Sin descripción publicada.", 180),
        version: non_empty(entry.version, "—", 24),
        minecraft_version: non_empty(entry.mc_version, "—", 24),
        loader: match (entry.loader, entry.loader_version) {
            (Some(name), Some(version)) => {
                format!(
                    "{} {}",
                    non_empty(Some(name), "—", 24),
                    non_empty(Some(version), "—", 24)
                )
            }
            (Some(name), None) => non_empty(Some(name), "—", 48),
            _ => "—".to_owned(),
        },
    }))
}

fn non_empty(value: Option<String>, fallback: &str, max_chars: usize) -> String {
    let value = value
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| fallback.to_owned());
    let bounded: String = value
        .chars()
        .filter(|character| !character.is_control())
        .take(max_chars)
        .collect();
    if bounded.trim().is_empty() {
        fallback.to_owned()
    } else {
        bounded
    }
}

#[cfg(test)]
mod tests {
    use super::parse_nightfallcraft;

    const PUBLISHED_CATALOG: &[u8] = br#"{
        "modpacks": [{
            "id": "nightfallcraft-casket-1.9",
            "name": "NightfallCraft - The Casket 1.9",
            "description": "Modpack publicado",
            "version": "1.9",
            "mcVersion": "1.20.1",
            "loader": "forge",
            "loaderVersion": "47.4.4",
            "manifestUrl": "https://example.com/manifest.json"
        }]
    }"#;

    #[test]
    fn reads_the_published_modpack_metadata() {
        let pack = parse_nightfallcraft(PUBLISHED_CATALOG)
            .expect("catalog should parse")
            .expect("the target instance should be found");

        assert_eq!(pack.name, "NightfallCraft - The Casket 1.9");
        assert_eq!(pack.version, "1.9");
        assert_eq!(pack.minecraft_version, "1.20.1");
        assert_eq!(pack.loader, "forge 47.4.4");
    }

    #[test]
    fn does_not_report_an_inactive_instance_as_available() {
        let catalog = br#"{
            "modpacks": [{
                "id": "nightfallcraft-casket-1.9",
                "manifestUrl": "https://example.com/manifest.json",
                "active": false
            }]
        }"#;

        assert_eq!(parse_nightfallcraft(catalog).unwrap(), None);
    }

    #[test]
    fn reports_when_the_target_instance_is_missing() {
        let catalog = br#"{"modpacks":[]}"#;

        assert_eq!(parse_nightfallcraft(catalog).unwrap(), None);
    }

    #[test]
    fn rejects_an_insecure_manifest_url() {
        let catalog = br#"{
            "modpacks": [{
                "id": "nightfallcraft-casket-1.9",
                "manifestUrl": "http://example.com/manifest.json"
            }]
        }"#;

        assert!(parse_nightfallcraft(catalog).is_err());
    }
}
