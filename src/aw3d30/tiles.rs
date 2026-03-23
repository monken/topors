use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use geo_types::Rect;
use reqwest::blocking::Client;
use reqwest::header::ACCEPT_ENCODING;

use crate::error::{Result, ToporsError};

pub const AW3D30_TILE_LIST_URL: &str =
    "https://www.eorc.jaxa.jp/ALOS/jp/dataset/aw3d30/data/List_of_all_tiles_in_AW3D30.txt";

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

pub fn lookup_published_tiles(tile_ids: &[Aw3d30TileId]) -> Result<PublishedTileLookup> {
    let catalog = fetch_tile_catalog()?;
    Ok(lookup_tiles_in_catalog(tile_ids, &catalog))
}

fn fetch_tile_catalog() -> Result<BTreeMap<Aw3d30TileId, String>> {
    let body = Client::new()
        .get(AW3D30_TILE_LIST_URL)
        .header(ACCEPT_ENCODING, "identity")
        .send()?
        .error_for_status()?
        .bytes()?;

    let body = String::from_utf8_lossy(&body);

    parse_tile_catalog(&body)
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use geo_types::{Coord, Rect};

    use super::{Aw3d30TileId, covering_tiles, lookup_tiles_in_catalog, parse_tile_catalog};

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
}
