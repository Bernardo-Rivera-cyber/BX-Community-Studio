use serde::Deserialize;
use std::time::Duration;

const CATALOG_URL: &str = "https://pub-a082cd450cbb482897cfd0ec918773a2.r2.dev/modpacks-servers/NightfallCraft%20-%20The%20Casket%201.9/catalog.json";
const TARGET_PACK_ID: &str = "nightfallcraft-casket-1.9";
const MAX_CATALOG_BYTES: u64 = 128 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub minecraft_version: String,
    pub loader: String,
    pub loader_version: String,
    pub manifest_url: String,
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

    let advertised_manifest_url = entry
        .manifest_url
        .as_deref()
        .ok_or_else(|| "El catálogo no publicó la URL del manifiesto.".to_owned())?;
    let manifest_url = correct_current_pack_manifest_url(advertised_manifest_url)?;

    Ok(Some(PackInfo {
        id: TARGET_PACK_ID.to_owned(),
        name: non_empty(entry.name, TARGET_PACK_ID, 72),
        description: non_empty(entry.description, "Sin descripción publicada.", 180),
        version: non_empty(entry.version, "—", 24),
        minecraft_version: non_empty(entry.mc_version, "—", 24),
        loader: non_empty(entry.loader, "—", 24),
        loader_version: non_empty(entry.loader_version, "—", 24),
        manifest_url,
    }))
}

fn correct_current_pack_manifest_url(value: &str) -> Result<String, String> {
    let mut url = url::Url::parse(value)
        .map_err(|error| format!("La URL del manifiesto no es válida: {error}"))?;
    if url.scheme() != "https"
        || url.host_str() != Some("pub-a082cd450cbb482897cfd0ec918773a2.r2.dev")
    {
        return Err("La URL del manifiesto no pertenece al catálogo HTTPS de BX.".to_owned());
    }

    if !url.path().starts_with("/modpacks-servers/") {
        url.set_path(&format!("/modpacks-servers{}", url.path()));
    }
    Ok(url.into())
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
            "manifestUrl": "https://pub-a082cd450cbb482897cfd0ec918773a2.r2.dev/NightfallCraft%20-%20The%20Casket%201.9/manifest.json"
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
        assert_eq!(pack.loader, "forge");
        assert_eq!(pack.loader_version, "47.4.4");
        assert_eq!(
            pack.manifest_url,
            "https://pub-a082cd450cbb482897cfd0ec918773a2.r2.dev/modpacks-servers/NightfallCraft%20-%20The%20Casket%201.9/manifest.json"
        );
    }

    #[test]
    fn does_not_report_an_inactive_instance_as_available() {
        let catalog = br#"{
            "modpacks": [{
                "id": "nightfallcraft-casket-1.9",
                "manifestUrl": "https://pub-a082cd450cbb482897cfd0ec918773a2.r2.dev/NightfallCraft%20-%20The%20Casket%201.9/manifest.json",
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
