use serde::Deserialize;
use std::time::Duration;

const CATALOG_URL: &str = "https://pub-a082cd450cbb482897cfd0ec918773a2.r2.dev/catalog.json";
const CATALOG_HOST: &str = "pub-a082cd450cbb482897cfd0ec918773a2.r2.dev";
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
    pub active: bool,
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

pub fn load_catalog() -> Result<Vec<PackInfo>, String> {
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

    parse_catalog(&bytes)
}

fn parse_catalog(bytes: &[u8]) -> Result<Vec<PackInfo>, String> {
    let catalog: Catalog = serde_json::from_slice(bytes)
        .map_err(|error| format!("El catálogo de Cloudflare no es válido: {error}"))?;
    catalog
        .entries
        .into_iter()
        .map(|entry| {
            let manifest_url = entry
                .manifest_url
                .ok_or_else(|| format!("{}: falta manifestUrl.", entry.id))?;
            let url = url::Url::parse(&manifest_url)
                .map_err(|error| format!("{}: manifestUrl no válida: {error}", entry.id))?;
            if url.scheme() != "https" || url.host_str() != Some(CATALOG_HOST) {
                return Err(format!("{}: manifestUrl no pertenece a BX.", entry.id));
            }
            Ok(PackInfo {
                name: non_empty(entry.name, &entry.id, 72),
                description: non_empty(entry.description, "Sin descripción publicada.", 180),
                version: non_empty(entry.version, "—", 24),
                minecraft_version: non_empty(entry.mc_version, "—", 24),
                loader: non_empty(entry.loader, "—", 24),
                loader_version: non_empty(entry.loader_version, "—", 24),
                active: entry.active != Some(false),
                id: entry.id,
                manifest_url,
            })
        })
        .collect()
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
    use super::parse_catalog;

    #[test]
    fn keeps_active_and_finished_packs_in_order() {
        let catalog = br#"{"modpacks":[
            {"id":"a","active":false,"manifestUrl":"https://pub-a082cd450cbb482897cfd0ec918773a2.r2.dev/a/manifest.json"},
            {"id":"b","manifestUrl":"https://pub-a082cd450cbb482897cfd0ec918773a2.r2.dev/b/manifest.json"}
        ]}"#;
        let packs = parse_catalog(catalog).unwrap();
        assert_eq!(packs.len(), 2);
        assert!(!packs[0].active);
        assert!(packs[1].active);
    }

    #[test]
    fn rejects_a_foreign_manifest_url() {
        let catalog = br#"{"modpacks":[{"id":"a","manifestUrl":"http://example.com/m.json"}]}"#;
        assert!(parse_catalog(catalog).is_err());
    }
}
