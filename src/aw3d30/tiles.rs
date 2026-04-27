use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, SystemTime};

use geo::BooleanOps;
use geo_types::{Coord, LineString, Polygon, Rect};
use reqwest::blocking::Client;
use reqwest::header::ACCEPT_ENCODING;

use crate::error::{Result, ToporsError};
use crate::geojson_input::Boundary;

pub const AW3D30_TILE_LIST_URL: &str =
    "https://www.eorc.jaxa.jp/ALOS/jp/dataset/aw3d30/data/List_of_all_tiles_in_AW3D30.txt";

const TILE_CATALOG_CACHE_FILE: &str = "tile-catalog.txt";
const TILE_CATALOG_CACHE_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Aw3d30TileId {
    pub south_west_lat: i32,
    pub south_west_lon: i32,
}

impl fmt::Display for Aw3d30TileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let lat_prefix = if self.south_west_lat >= 0 { 'N' } else { 'S' };
        let lon_prefix = if self.south_west_lon >= 0 { 'E' } else { 'W' };

        write!(
            f,
            "{}{lat:03}{}{lon:03}",
            lat_prefix,
            lon_prefix,
            lat = self.south_west_lat.unsigned_abs(),
            lon = self.south_west_lon.unsigned_abs()
        )
    }
}

impl FromStr for Aw3d30TileId {
    type Err = ToporsError;

    fn from_str(value: &str) -> Result<Self> {
        if value.len() != 8 {
            return Err(ToporsError::TileCatalogLine {
                line: value.to_string(),
            });
        }

        let lat_sign = match &value[0..1] {
            "N" => 1,
            "S" => -1,
            _ => {
                return Err(ToporsError::TileCatalogLine {
                    line: value.to_string(),
                });
            }
        };

        let lon_sign = match &value[4..5] {
            "E" => 1,
            "W" => -1,
            _ => {
                return Err(ToporsError::TileCatalogLine {
                    line: value.to_string(),
                });
            }
        };

        let lat = value[1..4]
            .parse::<i32>()
            .map_err(|_| ToporsError::TileCatalogLine {
                line: value.to_string(),
            })?;
        let lon = value[5..8]
            .parse::<i32>()
            .map_err(|_| ToporsError::TileCatalogLine {
                line: value.to_string(),
            })?;

        Ok(Self {
            south_west_lat: lat * lat_sign,
            south_west_lon: lon * lon_sign,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedTile {
    pub id: Aw3d30TileId,
    pub version: String,
}

#[derive(Debug, Clone, Default)]
pub struct PublishedTileLookup {
    pub available: Vec<PublishedTile>,
    pub unavailable: Vec<Aw3d30TileId>,
}

pub fn covering_tiles(bbox: &Rect<f64>) -> Result<Vec<Aw3d30TileId>> {
    validate_bbox(bbox)?;

    let min_lon = bbox.min().x.floor() as i32;
    let min_lat = bbox.min().y.floor() as i32;
    let max_lon = bbox.max().x.next_down().floor() as i32;
    let max_lat = bbox.max().y.next_down().floor() as i32;

    let mut tiles = Vec::new();
    for lat in min_lat..=max_lat {
        for lon in min_lon..=max_lon {
            tiles.push(Aw3d30TileId {
                south_west_lat: lat,
                south_west_lon: lon,
            });
        }
    }

    Ok(tiles)
}

pub fn covering_boundary_tiles(boundary: &Boundary) -> Result<Vec<Aw3d30TileId>> {
    let tiles = covering_tiles(&boundary.bbox)?;

    Ok(tiles
        .into_iter()
        .filter(|tile_id| {
            let overlap = tile_polygon(tile_id).intersection(boundary.polygons());
            !overlap.0.is_empty()
        })
        .collect())
}

pub fn lookup_published_tiles(tile_ids: &[Aw3d30TileId]) -> Result<PublishedTileLookup> {
    let catalog = fetch_tile_catalog()?;
    Ok(lookup_tiles_in_catalog(tile_ids, &catalog))
}

fn fetch_tile_catalog() -> Result<BTreeMap<Aw3d30TileId, String>> {
    let cache_path = tile_catalog_cache_path();
    if let Some(catalog) = load_cached_tile_catalog(&cache_path, false)? {
        return Ok(catalog);
    }

    match fetch_tile_catalog_from_network() {
        Ok(body) => {
            persist_tile_catalog_cache(&cache_path, &body)?;
            parse_tile_catalog(&body)
        }
        Err(error) => {
            if let Some(catalog) = load_cached_tile_catalog(&cache_path, true)? {
                return Ok(catalog);
            }

            Err(error)
        }
    }
}

fn fetch_tile_catalog_from_network() -> Result<String> {
    let body = Client::new()
        .get(AW3D30_TILE_LIST_URL)
        .header(ACCEPT_ENCODING, "identity")
        .send()?
        .error_for_status()?
        .bytes()?;

    Ok(String::from_utf8_lossy(&body).into_owned())
}

fn tile_catalog_cache_path() -> PathBuf {
    if let Some(base) = dirs::cache_dir() {
        return base
            .join("topors")
            .join("aw3d30")
            .join(TILE_CATALOG_CACHE_FILE);
    }

    PathBuf::from(".topors-cache/aw3d30").join(TILE_CATALOG_CACHE_FILE)
}

fn load_cached_tile_catalog(
    cache_path: &Path,
    allow_stale: bool,
) -> Result<Option<BTreeMap<Aw3d30TileId, String>>> {
    let metadata = match fs::metadata(cache_path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };

    if !allow_stale {
        let modified = match metadata.modified() {
            Ok(modified) => modified,
            Err(_) => return Ok(None),
        };
        if !cache_is_fresh(modified, SystemTime::now()) {
            return Ok(None);
        }
    }

    let body = match fs::read_to_string(cache_path) {
        Ok(body) => body,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };

    match parse_tile_catalog(&body) {
        Ok(catalog) => Ok(Some(catalog)),
        Err(_) => Ok(None),
    }
}

fn persist_tile_catalog_cache(cache_path: &Path, body: &str) -> Result<()> {
    if let Some(parent) = cache_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(cache_path, body)?;
    Ok(())
}

fn cache_is_fresh(modified: SystemTime, now: SystemTime) -> bool {
    now.duration_since(modified)
        .map(|age| age <= TILE_CATALOG_CACHE_MAX_AGE)
        .unwrap_or(true)
}

fn parse_tile_catalog(body: &str) -> Result<BTreeMap<Aw3d30TileId, String>> {
    let mut catalog = BTreeMap::new();

    for line in body.lines() {
        let trimmed = line.trim().trim_start_matches('\u{feff}');
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("Tile name Version") {
            continue;
        }

        let mut parts = trimmed.split_whitespace();
        let tile = parts.next().ok_or_else(|| ToporsError::TileCatalogLine {
            line: trimmed.to_string(),
        })?;
        let version = parts.next().ok_or_else(|| ToporsError::TileCatalogLine {
            line: trimmed.to_string(),
        })?;

        if parts.next().is_some() {
            return Err(ToporsError::TileCatalogLine {
                line: trimmed.to_string(),
            });
        }

        catalog.insert(tile.parse::<Aw3d30TileId>()?, version.to_string());
    }

    Ok(catalog)
}

fn lookup_tiles_in_catalog(
    tile_ids: &[Aw3d30TileId],
    catalog: &BTreeMap<Aw3d30TileId, String>,
) -> PublishedTileLookup {
    let mut lookup = PublishedTileLookup::default();

    for tile_id in tile_ids {
        if let Some(version) = catalog.get(tile_id) {
            lookup.available.push(PublishedTile {
                id: tile_id.clone(),
                version: version.clone(),
            });
        } else {
            lookup.unavailable.push(tile_id.clone());
        }
    }

    lookup
}

fn validate_bbox(bbox: &Rect<f64>) -> Result<()> {
    if bbox.min().x < -180.0 || bbox.max().x > 180.0 || bbox.min().y < -90.0 || bbox.max().y > 90.0
    {
        return Err(ToporsError::BoundingBoxOutOfRange);
    }

    Ok(())
}

fn tile_polygon(tile_id: &Aw3d30TileId) -> Polygon<f64> {
    let west = tile_id.south_west_lon as f64;
    let south = tile_id.south_west_lat as f64;
    let east = west + 1.0;
    let north = south + 1.0;

    Polygon::new(
        LineString::from(vec![
            Coord { x: west, y: south },
            Coord { x: east, y: south },
            Coord { x: east, y: north },
            Coord { x: west, y: north },
            Coord { x: west, y: south },
        ]),
        vec![],
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::time::{Duration, SystemTime};

    use geo_types::{Coord, LineString, MultiPolygon, Polygon, Rect};
    use tempfile::tempdir;

    use super::{
        Aw3d30TileId, cache_is_fresh, covering_boundary_tiles, covering_tiles,
        load_cached_tile_catalog, lookup_tiles_in_catalog, parse_tile_catalog,
    };
    use crate::geojson_input::Boundary;

    fn rectangular_boundary(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> Boundary {
        Boundary::from_polygons(MultiPolygon(vec![Polygon::new(
            LineString::from(vec![
                Coord { x: min_x, y: min_y },
                Coord { x: max_x, y: min_y },
                Coord { x: max_x, y: max_y },
                Coord { x: min_x, y: max_y },
                Coord { x: min_x, y: min_y },
            ]),
            vec![],
        )]))
        .unwrap()
    }

    #[test]
    fn selects_single_tile_for_simple_bbox() {
        let bbox = Rect::new(Coord { x: 139.2, y: 35.1 }, Coord { x: 139.9, y: 35.8 });
        let tiles = covering_tiles(&bbox).unwrap();

        assert_eq!(
            tiles,
            vec![Aw3d30TileId {
                south_west_lat: 35,
                south_west_lon: 139,
            }]
        );
    }

    #[test]
    fn selects_multiple_tiles_across_boundaries() {
        let bbox = Rect::new(Coord { x: 139.9, y: 35.1 }, Coord { x: 140.2, y: 36.2 });
        let tiles = covering_tiles(&bbox).unwrap();

        assert_eq!(
            tiles,
            vec![
                Aw3d30TileId {
                    south_west_lat: 35,
                    south_west_lon: 139,
                },
                Aw3d30TileId {
                    south_west_lat: 35,
                    south_west_lon: 140,
                },
                Aw3d30TileId {
                    south_west_lat: 36,
                    south_west_lon: 139,
                },
                Aw3d30TileId {
                    south_west_lat: 36,
                    south_west_lon: 140,
                },
            ]
        );
    }

    #[test]
    fn filters_bbox_tiles_to_boundary_overlap() {
        let boundary = rectangular_boundary(139.1, 35.1, 139.8, 35.8);
        let tiles = covering_boundary_tiles(&boundary).unwrap();

        assert_eq!(
            tiles,
            vec![Aw3d30TileId {
                south_west_lat: 35,
                south_west_lon: 139,
            }]
        );
    }

    #[test]
    fn skips_tiles_that_only_touch_boundary_edge() {
        let boundary = rectangular_boundary(139.0, 35.0, 140.0, 36.0);
        let tiles = covering_boundary_tiles(&boundary).unwrap();

        assert_eq!(
            tiles,
            vec![Aw3d30TileId {
                south_west_lat: 35,
                south_west_lon: 139,
            }]
        );
    }

    #[test]
    fn formats_tile_identifiers_with_sign_prefixes() {
        let tile = Aw3d30TileId {
            south_west_lat: -11,
            south_west_lon: -74,
        };

        assert_eq!(tile.to_string(), "S011W074");
    }

    #[test]
    fn parses_official_tile_catalog_lines() {
        let parsed =
            parse_tile_catalog("Tile name Version\nN035E139  v4.1\nS011W074  v3.2\n").unwrap();

        assert_eq!(parsed.len(), 2);
        assert_eq!(
            parsed[&Aw3d30TileId {
                south_west_lat: 35,
                south_west_lon: 139,
            }],
            "v4.1"
        );
        assert_eq!(
            parsed[&Aw3d30TileId {
                south_west_lat: -11,
                south_west_lon: -74,
            }],
            "v3.2"
        );
    }

    #[test]
    fn parses_official_tile_catalog_with_utf8_bom() {
        let parsed = parse_tile_catalog("\u{feff}Tile name Version\nN035E139  v4.1\n").unwrap();

        assert_eq!(parsed.len(), 1);
        assert_eq!(
            parsed[&Aw3d30TileId {
                south_west_lat: 35,
                south_west_lon: 139,
            }],
            "v4.1"
        );
    }

    #[test]
    fn marks_unpublished_tiles_from_catalog_lookup() {
        let mut catalog = BTreeMap::new();
        catalog.insert(
            Aw3d30TileId {
                south_west_lat: 35,
                south_west_lon: 139,
            },
            "v4.1".to_string(),
        );

        let lookup = lookup_tiles_in_catalog(
            &[
                Aw3d30TileId {
                    south_west_lat: 35,
                    south_west_lon: 139,
                },
                Aw3d30TileId {
                    south_west_lat: 35,
                    south_west_lon: 140,
                },
            ],
            &catalog,
        );

        assert_eq!(lookup.available.len(), 1);
        assert_eq!(lookup.unavailable.len(), 1);
        assert_eq!(lookup.available[0].version, "v4.1");
    }

    #[test]
    fn treats_recent_catalog_cache_as_fresh() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(10_000);
        let modified = now - Duration::from_secs(60);

        assert!(cache_is_fresh(modified, now));
    }

    #[test]
    fn treats_old_catalog_cache_as_stale() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100_000);
        let modified = now - Duration::from_secs(2 * 24 * 60 * 60);

        assert!(!cache_is_fresh(modified, now));
    }

    #[test]
    fn loads_catalog_from_cache_file() {
        let dir = tempdir().unwrap();
        let cache_path = dir.path().join("tile-catalog.txt");
        fs::write(&cache_path, "Tile name Version\nN035E139  v4.1\n").unwrap();

        let catalog = load_cached_tile_catalog(&cache_path, true)
            .unwrap()
            .unwrap();

        assert_eq!(catalog.len(), 1);
        assert_eq!(
            catalog[&Aw3d30TileId {
                south_west_lat: 35,
                south_west_lon: 139,
            }],
            "v4.1"
        );
    }
}
