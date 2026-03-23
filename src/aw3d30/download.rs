use std::env;
use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use reqwest::Client;
use tokio::runtime::Builder;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use super::tiles::Aw3d30TileId;
use crate::error::{Result, ToporsError};

const DEFAULT_AW3D30_BASE_URL: &str = "https://www.eorc.jaxa.jp/ALOS/aw3d30/data";
const DEFAULT_AW3D30_RELEASE: &str = "release_v2404";
const DEFAULT_DOWNLOAD_CONCURRENCY: usize = 8;

#[derive(Debug, Clone)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

impl Credentials {
    pub fn from_environment() -> Option<Self> {
        const KEY_PAIRS: [(&str, &str); 3] = [
            ("JAXA_AW3D30_USERNAME", "JAXA_AW3D30_PASSWORD"),
            ("AW3D30_USERNAME", "AW3D30_PASSWORD"),
            ("JAXA_USERNAME", "JAXA_PASSWORD"),
        ];

        for (user_key, password_key) in KEY_PAIRS {
            let username = env::var(user_key).ok();
            let password = env::var(password_key).ok();

            match (username, password) {
                (Some(username), Some(password))
                    if !username.is_empty() && !password.is_empty() =>
                {
                    return Some(Self { username, password });
                }
                _ => continue,
            }
        }

        None
    }
}

#[derive(Debug, Clone)]
pub struct TileDownloader {
    client: Client,
    cache_dir: PathBuf,
    base_url: String,
    release: String,
    download_concurrency: usize,
}

impl TileDownloader {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self {
            client: Client::builder()
                .user_agent("topors/0.1")
                .build()
                .expect("reqwest client should build"),
            cache_dir,
            base_url: env::var("AW3D30_BASE_URL")
                .unwrap_or_else(|_| DEFAULT_AW3D30_BASE_URL.to_string()),
            release: env::var("AW3D30_RELEASE")
                .unwrap_or_else(|_| DEFAULT_AW3D30_RELEASE.to_string()),
            download_concurrency: env::var("AW3D30_DOWNLOAD_CONCURRENCY")
                .ok()
                .and_then(|value| value.parse::<usize>().ok())
                .filter(|value| *value > 0)
                .unwrap_or(DEFAULT_DOWNLOAD_CONCURRENCY),
        }
    }

    pub fn download_missing_tiles(
        &self,
        credentials: &Credentials,
        tile_ids: &[Aw3d30TileId],
    ) -> Result<Vec<ResolvedTile>> {
        let runtime = Builder::new_multi_thread().enable_all().build()?;
        runtime.block_on(self.download_missing_tiles_async(credentials, tile_ids))
    }

    async fn download_missing_tiles_async(
        &self,
        credentials: &Credentials,
        tile_ids: &[Aw3d30TileId],
    ) -> Result<Vec<ResolvedTile>> {
        let semaphore = Arc::new(Semaphore::new(self.download_concurrency));
        let mut tasks = JoinSet::new();

        for tile_id in tile_ids.iter().cloned() {
            let semaphore = semaphore.clone();
            let client = self.client.clone();
            let credentials = credentials.clone();
            let cache_dir = self.cache_dir.clone();
            let base_url = self.base_url.clone();
            let release = self.release.clone();

            tasks.spawn(async move {
                let _permit = semaphore.acquire_owned().await.map_err(|error| {
                    ToporsError::DownloadTaskJoin {
                        message: error.to_string(),
                    }
                })?;

                download_tile_async(client, cache_dir, base_url, release, credentials, tile_id)
                    .await
            });
        }

        let mut resolved = Vec::with_capacity(tile_ids.len());

        while let Some(result) = tasks.join_next().await {
            match result {
                Ok(Ok(tile)) => resolved.push(tile),
                Ok(Err(error)) => {
                    tasks.abort_all();
                    return Err(error);
                }
                Err(error) => {
                    tasks.abort_all();
                    return Err(ToporsError::DownloadTaskJoin {
                        message: error.to_string(),
                    });
                }
            }
        }

        resolved.sort_by(|left, right| left.id.cmp(&right.id));

        Ok(resolved)
    }
}

async fn download_tile_async(
    client: Client,
    cache_dir: PathBuf,
    base_url: String,
    release: String,
    credentials: Credentials,
    tile_id: Aw3d30TileId,
) -> Result<ResolvedTile> {
    let url = tile_url(&base_url, &release, &tile_id);
    let response = client
        .get(&url)
        .basic_auth(&credentials.username, Some(&credentials.password))
        .send()
        .await?;

    let status = response.status();
    if !status.is_success() {
        return Err(ToporsError::DownloadFailed {
            tile: tile_id.to_string(),
            url,
            status,
        });
    }

    let bytes = response.bytes().await?.to_vec();

    tokio::task::spawn_blocking(move || persist_downloaded_tile(cache_dir, tile_id, bytes))
        .await
        .map_err(|error| ToporsError::DownloadTaskJoin {
            message: error.to_string(),
        })?
}

fn persist_downloaded_tile(
    cache_dir: PathBuf,
    tile_id: Aw3d30TileId,
    bytes: Vec<u8>,
) -> Result<ResolvedTile> {
    let tile_dir = cache_dir.join(tile_id.to_string());
    fs::create_dir_all(&tile_dir)?;

    extract_zip(&bytes, &tile_dir, &tile_id)?;

    let locator = TileLocator::new(cache_dir, None);
    locator
        .inspect(std::slice::from_ref(&tile_id))
        .found
        .into_iter()
        .next()
        .ok_or_else(|| ToporsError::MissingExtractedTile {
            tile: tile_id.to_string(),
        })
}

fn extract_zip(bytes: &[u8], target_dir: &Path, tile_id: &Aw3d30TileId) -> Result<()> {
    let cursor = Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(cursor)?;
    let tile_prefix_name = tile_id.to_string();
    let tile_prefix = Path::new(&tile_prefix_name);
    let candidates = file_name_candidates(tile_id);
    let mut extracted_dsm = false;

    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let Some(path) = entry.enclosed_name().map(|path| path.to_path_buf()) else {
            continue;
        };
        let relative_path = path
            .strip_prefix(tile_prefix)
            .ok()
            .filter(|stripped| !stripped.as_os_str().is_empty())
            .unwrap_or(path.as_path());
        let Some(file_name) = relative_path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !candidates.iter().any(|candidate| candidate == file_name) {
            continue;
        }

        let out_path = target_dir.join(relative_path);

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut output = fs::File::create(&out_path)?;
        std::io::copy(&mut entry, &mut output)?;
        extracted_dsm = true;
        break;
    }

    if extracted_dsm {
        Ok(())
    } else {
        Err(ToporsError::MissingExtractedTile {
            tile: tile_id.to_string(),
        })
    }
}

fn tile_url(base_url: &str, release: &str, tile_id: &Aw3d30TileId) -> String {
    let group = group_directory(tile_id);
    format!(
        "{}/{}/{}/{}.zip",
        base_url.trim_end_matches('/'),
        release,
        group,
        tile_id
    )
}

#[derive(Debug, Clone)]
pub struct ResolvedTile {
    pub id: Aw3d30TileId,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct TileInventory {
    pub found: Vec<ResolvedTile>,
    pub missing: Vec<Aw3d30TileId>,
}

#[derive(Debug, Clone)]
pub struct TileLocator {
    cache_dir: PathBuf,
    tile_dir: Option<PathBuf>,
}

impl TileLocator {
    pub fn new(cache_dir: PathBuf, tile_dir: Option<PathBuf>) -> Self {
        Self {
            cache_dir,
            tile_dir,
        }
    }

    pub fn inspect(&self, tile_ids: &[Aw3d30TileId]) -> TileInventory {
        let mut inventory = TileInventory::default();

        for id in tile_ids {
            if let Some(path) = self.find_tile(id) {
                inventory.found.push(ResolvedTile {
                    id: id.clone(),
                    path,
                });
            } else {
                inventory.missing.push(id.clone());
            }
        }

        inventory
    }

    fn find_tile(&self, id: &Aw3d30TileId) -> Option<PathBuf> {
        let search_roots = self.search_roots();
        let candidates = file_name_candidates(id);

        for root in search_roots {
            for candidate in &candidates {
                let direct = root.join(candidate);
                if direct.is_file() {
                    return Some(direct);
                }

                let nested = root.join(id.to_string()).join(candidate);
                if nested.is_file() {
                    return Some(nested);
                }

                let legacy_nested = root
                    .join(id.to_string())
                    .join(id.to_string())
                    .join(candidate);
                if legacy_nested.is_file() {
                    return Some(legacy_nested);
                }
            }
        }

        None
    }

    fn search_roots(&self) -> Vec<PathBuf> {
        let mut roots = Vec::new();

        if let Some(tile_dir) = &self.tile_dir {
            roots.push(tile_dir.clone());
        }

        roots.push(self.cache_dir.clone());
        roots
    }
}

fn file_name_candidates(id: &Aw3d30TileId) -> Vec<String> {
    let stem = id.to_string();
    vec![
        format!("ALPSMLC30_{stem}_DSM.tif"),
        format!("ALPSMLC30_{stem}_DSM.TIF"),
        format!("{stem}_DSM.tif"),
        format!("{stem}_DSM.TIF"),
        format!("{stem}.tif"),
        format!("{stem}.TIF"),
        format!("{stem}.tiff"),
        format!("{stem}.TIFF"),
    ]
}

fn group_directory(tile_id: &Aw3d30TileId) -> String {
    let lat = tile_id.south_west_lat.div_euclid(5) * 5;
    let lon = tile_id.south_west_lon.div_euclid(5) * 5;
    Aw3d30TileId {
        south_west_lat: lat,
        south_west_lon: lon,
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Cursor;
    use std::io::Write;
    use std::path::PathBuf;

    use tempfile::tempdir;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::{
        TileDownloader, TileLocator, extract_zip, group_directory, persist_downloaded_tile,
        tile_url,
    };
    use crate::aw3d30::tiles::Aw3d30TileId;

    #[test]
    fn finds_tile_in_explicit_directory() {
        let dir = tempdir().unwrap();
        let tile_path = dir.path().join("N035E139_DSM.tif");
        fs::write(&tile_path, "stub").unwrap();

        let locator = TileLocator::new(dir.path().join("cache"), Some(dir.path().to_path_buf()));
        let inventory = locator.inspect(&[Aw3d30TileId {
            south_west_lat: 35,
            south_west_lon: 139,
        }]);

        assert_eq!(inventory.found.len(), 1);
        assert!(inventory.missing.is_empty());
    }

    #[test]
    fn finds_official_aw3d30_filename_in_nested_tile_directory() {
        let dir = tempdir().unwrap();
        let nested_dir = dir.path().join("cache").join("N025E044").join("N025E044");
        fs::create_dir_all(&nested_dir).unwrap();
        let tile_path = nested_dir.join("ALPSMLC30_N025E044_DSM.tif");
        fs::write(&tile_path, "stub").unwrap();

        let locator = TileLocator::new(dir.path().join("cache"), None);
        let inventory = locator.inspect(&[Aw3d30TileId {
            south_west_lat: 25,
            south_west_lon: 44,
        }]);

        assert_eq!(inventory.found.len(), 1);
        assert!(inventory.missing.is_empty());
        assert_eq!(inventory.found[0].path, tile_path);
    }

    #[test]
    fn groups_tiles_in_five_degree_buckets() {
        assert_eq!(
            group_directory(&Aw3d30TileId {
                south_west_lat: 44,
                south_west_lon: 37,
            }),
            "N040E035"
        );
        assert_eq!(
            group_directory(&Aw3d30TileId {
                south_west_lat: -1,
                south_west_lon: -74,
            }),
            "S005W075"
        );
    }

    #[test]
    fn builds_download_url_from_example_layout() {
        let downloader = TileDownloader::new(PathBuf::from("cache"));
        let url = tile_url(
            &downloader.base_url,
            &downloader.release,
            &Aw3d30TileId {
                south_west_lat: 44,
                south_west_lon: 37,
            },
        );

        assert!(url.ends_with("/release_v2404/N040E035/N044E037.zip"));
    }

    #[test]
    fn extracts_only_dsm_file_from_archive() {
        let dir = tempdir().unwrap();
        let tile_id = Aw3d30TileId {
            south_west_lat: 25,
            south_west_lon: 44,
        };
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default();

        writer
            .start_file("N025E044/ALPSMLC30_N025E044_DSM.tif", options)
            .unwrap();
        writer.write_all(b"dsm").unwrap();
        writer
            .start_file("N025E044/ALPSMLC30_N025E044_MSK.tif", options)
            .unwrap();
        writer.write_all(b"mask").unwrap();
        writer.start_file("N025E044/README.txt", options).unwrap();
        writer.write_all(b"notes").unwrap();

        let bytes = writer.finish().unwrap().into_inner();
        extract_zip(&bytes, dir.path(), &tile_id).unwrap();

        assert!(dir.path().join("ALPSMLC30_N025E044_DSM.tif").is_file());
        assert!(!dir.path().join("ALPSMLC30_N025E044_MSK.tif").exists());
        assert!(!dir.path().join("README.txt").exists());
    }

    #[test]
    fn persists_only_extracted_dsm_file() {
        let dir = tempdir().unwrap();
        let tile_id = Aw3d30TileId {
            south_west_lat: 25,
            south_west_lon: 44,
        };
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default();

        writer
            .start_file("N025E044/ALPSMLC30_N025E044_DSM.tif", options)
            .unwrap();
        writer.write_all(b"dsm").unwrap();

        let bytes = writer.finish().unwrap().into_inner();
        let resolved =
            persist_downloaded_tile(dir.path().to_path_buf(), tile_id.clone(), bytes).unwrap();
        let tile_dir = dir.path().join(tile_id.to_string());

        assert_eq!(resolved.path, tile_dir.join("ALPSMLC30_N025E044_DSM.tif"));
        assert!(resolved.path.is_file());
        assert!(!tile_dir.join(format!("{}.zip", tile_id)).exists());
    }
}
