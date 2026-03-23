use std::collections::BTreeMap;

use geo_types::{Coord, Rect};
use geotiff_reader::GeoTiffFile;

use crate::aw3d30::download::ResolvedTile;
use crate::error::{Result, ToporsError};
use crate::geojson_input::Boundary;

const EARTH_RADIUS_METERS: f64 = 6_378_137.0;

#[derive(Debug, Clone)]
pub struct TerrainGrid {
    pub(crate) longitudes: Vec<f64>,
    pub(crate) latitudes: Vec<f64>,
    pub(crate) elevations: Vec<Option<f64>>,
    pub(crate) contributing_tile_count: usize,
    pub(crate) min_elevation: f64,
    pub(crate) max_elevation: f64,
}

#[derive(Debug, Clone)]
pub struct TerrainSampleSummary {
    pub tile_count: usize,
    pub sample_count: usize,
    pub min_elevation: f64,
    pub max_elevation: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct SamplingPlan {
    pub sample_stride: usize,
    pub native_step_meters: f64,
    pub target_step_meters: f64,
}

pub fn estimate_sampling_plan(
    boundary: &Boundary,
    resolved_tiles: &[ResolvedTile],
    target_step_meters: f64,
) -> Result<SamplingPlan> {
    let native_step_meters = estimate_native_step_meters(boundary, resolved_tiles)?;

    Ok(SamplingPlan {
        sample_stride: derive_sample_stride(native_step_meters, target_step_meters),
        native_step_meters,
        target_step_meters,
    })
}

pub fn build_terrain_grid(
    boundary: &Boundary,
    resolved_tiles: &[ResolvedTile],
    sample_stride: usize,
) -> Result<TerrainGrid> {
    let mut longitudes = BTreeMap::new();
    let mut latitudes = BTreeMap::new();
    let mut points = BTreeMap::new();
    let mut contributing_tile_count = 0usize;
    let mut min_elevation = f64::INFINITY;
    let mut max_elevation = f64::NEG_INFINITY;

    for resolved_tile in resolved_tiles {
        let file = GeoTiffFile::open(&resolved_tile.path)?;
        if file.band_count() != 1 {
            return Err(ToporsError::UnsupportedBandCount {
                tile: resolved_tile.id.to_string(),
                band_count: file.band_count(),
            });
        }

        let geo_bounds = file
            .geo_bounds()
            .ok_or_else(|| ToporsError::MissingGeoTransform {
                tile: resolved_tile.id.to_string(),
            })?;
        let tile_bounds = Rect::new(
            Coord {
                x: geo_bounds[0],
                y: geo_bounds[1],
            },
            Coord {
                x: geo_bounds[2],
                y: geo_bounds[3],
            },
        );

        if !rectangles_intersect(&boundary.bbox, &tile_bounds) {
            continue;
        }

        let raster = file.read_raster::<i16>()?;
        let (values, offset) = raster.into_raw_vec_and_offset();
        debug_assert_eq!(offset, Some(0));

        let width = file.width() as usize;
        let height = file.height() as usize;
        let nodata = file.nodata().and_then(|value| value.parse::<f64>().ok());
        let mut tile_contributed = false;

        let sampled_rows = sampled_indices(height, sample_stride);
        let sampled_cols = sampled_indices(width, sample_stride);

        for &row in &sampled_rows {
            for &col in &sampled_cols {
                let value = values[row * width + col] as f64;
                if nodata.is_some_and(|marker| marker == value) {
                    continue;
                }

                let (lon, lat) = file
                    .pixel_to_geo(col as f64 + 0.5, row as f64 + 0.5)
                    .ok_or_else(|| ToporsError::MissingGeoTransform {
                        tile: resolved_tile.id.to_string(),
                    })?;

                if !contains_coordinate(&boundary.bbox, lon, lat) {
                    continue;
                }
                let lon_key = quantize_coordinate(lon);
                let lat_key = quantize_coordinate(lat);
                longitudes.entry(lon_key).or_insert(lon);
                latitudes.entry(lat_key).or_insert(lat);
                points.entry((lat_key, lon_key)).or_insert(value);
                min_elevation = min_elevation.min(value);
                max_elevation = max_elevation.max(value);
                tile_contributed = true;
            }
        }

        if tile_contributed {
            contributing_tile_count += 1;
        }
    }

    if points.is_empty() {
        return Err(ToporsError::NoTerrainSamples);
    }

    let longitude_keys = longitudes.keys().copied().collect::<Vec<_>>();
    let latitude_keys = latitudes.keys().rev().copied().collect::<Vec<_>>();

    let longitude_index = longitude_keys
        .iter()
        .enumerate()
        .map(|(index, key)| (*key, index))
        .collect::<BTreeMap<_, _>>();
    let latitude_index = latitude_keys
        .iter()
        .enumerate()
        .map(|(index, key)| (*key, index))
        .collect::<BTreeMap<_, _>>();

    let mut elevations = vec![None; latitude_keys.len() * longitude_keys.len()];
    for ((lat_key, lon_key), elevation) in points {
        let row = latitude_index[&lat_key];
        let col = longitude_index[&lon_key];
        elevations[row * longitude_keys.len() + col] = Some(elevation);
    }

    Ok(TerrainGrid {
        longitudes: longitude_keys
            .iter()
            .map(|key| longitudes[key])
            .collect::<Vec<_>>(),
        latitudes: latitude_keys
            .iter()
            .map(|key| latitudes[key])
            .collect::<Vec<_>>(),
        elevations,
        contributing_tile_count,
        min_elevation,
        max_elevation,
    })
}

fn estimate_native_step_meters(
    boundary: &Boundary,
    resolved_tiles: &[ResolvedTile],
) -> Result<f64> {
    let origin_lon = (boundary.bbox.min().x + boundary.bbox.max().x) * 0.5;
    let origin_lat = (boundary.bbox.min().y + boundary.bbox.max().y) * 0.5;
    let mut native_step_meters = f64::INFINITY;

    for resolved_tile in resolved_tiles {
        let file = GeoTiffFile::open(&resolved_tile.path)?;
        let geo_bounds = file
            .geo_bounds()
            .ok_or_else(|| ToporsError::MissingGeoTransform {
                tile: resolved_tile.id.to_string(),
            })?;
        let tile_bounds = Rect::new(
            Coord {
                x: geo_bounds[0],
                y: geo_bounds[1],
            },
            Coord {
                x: geo_bounds[2],
                y: geo_bounds[3],
            },
        );

        if !rectangles_intersect(&boundary.bbox, &tile_bounds) {
            continue;
        }

        let top_left =
            file.pixel_to_geo(0.5, 0.5)
                .ok_or_else(|| ToporsError::MissingGeoTransform {
                    tile: resolved_tile.id.to_string(),
                })?;

        if file.width() > 1 {
            let right =
                file.pixel_to_geo(1.5, 0.5)
                    .ok_or_else(|| ToporsError::MissingGeoTransform {
                        tile: resolved_tile.id.to_string(),
                    })?;
            let delta = projected_distance(top_left, right, origin_lon, origin_lat);
            if delta > 0.0 {
                native_step_meters = native_step_meters.min(delta);
            }
        }

        if file.height() > 1 {
            let bottom =
                file.pixel_to_geo(0.5, 1.5)
                    .ok_or_else(|| ToporsError::MissingGeoTransform {
                        tile: resolved_tile.id.to_string(),
                    })?;
            let delta = projected_distance(top_left, bottom, origin_lon, origin_lat);
            if delta > 0.0 {
                native_step_meters = native_step_meters.min(delta);
            }
        }
    }

    Ok(if native_step_meters.is_finite() {
        native_step_meters
    } else {
        1.0
    })
}

impl TerrainGrid {
    pub fn from_parts(
        longitudes: Vec<f64>,
        latitudes: Vec<f64>,
        elevations: Vec<Option<f64>>,
        contributing_tile_count: usize,
        min_elevation: f64,
        max_elevation: f64,
    ) -> Self {
        Self {
            longitudes,
            latitudes,
            elevations,
            contributing_tile_count,
            min_elevation,
            max_elevation,
        }
    }

    pub fn rows(&self) -> usize {
        self.latitudes.len()
    }

    pub fn cols(&self) -> usize {
        self.longitudes.len()
    }

    pub fn longitude(&self, col: usize) -> f64 {
        self.longitudes[col]
    }

    pub fn latitude(&self, row: usize) -> f64 {
        self.latitudes[row]
    }

    pub fn elevation(&self, row: usize, col: usize) -> Option<f64> {
        self.elevations[row * self.cols() + col]
    }

    pub fn summary(&self) -> TerrainSampleSummary {
        TerrainSampleSummary {
            tile_count: self.contributing_tile_count,
            sample_count: self.elevations.iter().flatten().count(),
            min_elevation: self.min_elevation,
            max_elevation: self.max_elevation,
        }
    }
}

fn sampled_indices(length: usize, stride: usize) -> Vec<usize> {
    let mut indices = (0..length).step_by(stride).collect::<Vec<_>>();
    let trailing = length.saturating_sub(1);
    if indices.last().copied() != Some(trailing) {
        indices.push(trailing);
    }
    indices
}

fn quantize_coordinate(value: f64) -> i64 {
    (value * 1_000_000_000.0).round() as i64
}

fn contains_coordinate(bounds: &Rect<f64>, x: f64, y: f64) -> bool {
    x >= bounds.min().x && x <= bounds.max().x && y >= bounds.min().y && y <= bounds.max().y
}

fn rectangles_intersect(left: &Rect<f64>, right: &Rect<f64>) -> bool {
    left.min().x <= right.max().x
        && left.max().x >= right.min().x
        && left.min().y <= right.max().y
        && left.max().y >= right.min().y
}

fn derive_sample_stride(native_step_meters: f64, target_step_meters: f64) -> usize {
    if !native_step_meters.is_finite() || native_step_meters <= 0.0 {
        return 1;
    }

    if !target_step_meters.is_finite() || target_step_meters <= native_step_meters {
        return 1;
    }

    (target_step_meters / native_step_meters).ceil().max(1.0) as usize
}

fn local_projected_point(lon: f64, lat: f64, origin_lon: f64, origin_lat: f64) -> [f64; 2] {
    let x = (lon - origin_lon).to_radians() * EARTH_RADIUS_METERS * origin_lat.to_radians().cos();
    let y = (lat - origin_lat).to_radians() * EARTH_RADIUS_METERS;

    [x, y]
}

fn projected_distance(start: (f64, f64), end: (f64, f64), origin_lon: f64, origin_lat: f64) -> f64 {
    let start = local_projected_point(start.0, start.1, origin_lon, origin_lat);
    let end = local_projected_point(end.0, end.1, origin_lon, origin_lat);
    let dx = end[0] - start[0];
    let dy = end[1] - start[1];
    (dx * dx + dy * dy).sqrt()
}

#[cfg(test)]
mod tests {
    use geo_types::{Coord, Rect};

    use super::{
        TerrainGrid, contains_coordinate, derive_sample_stride, rectangles_intersect,
        sampled_indices,
    };

    #[test]
    fn detects_intersecting_rectangles() {
        let left = Rect::new(Coord { x: 0.0, y: 0.0 }, Coord { x: 2.0, y: 2.0 });
        let right = Rect::new(Coord { x: 1.0, y: 1.0 }, Coord { x: 3.0, y: 3.0 });

        assert!(rectangles_intersect(&left, &right));
    }

    #[test]
    fn rejects_outside_coordinates() {
        let bounds = Rect::new(Coord { x: 10.0, y: 20.0 }, Coord { x: 11.0, y: 21.0 });

        assert!(contains_coordinate(&bounds, 10.5, 20.5));
        assert!(!contains_coordinate(&bounds, 11.5, 20.5));
    }

    #[test]
    fn summarizes_grid_samples() {
        let grid = TerrainGrid {
            longitudes: vec![0.0, 1.0],
            latitudes: vec![1.0, 0.0],
            elevations: vec![Some(10.0), Some(20.0), None, Some(30.0)],
            contributing_tile_count: 1,
            min_elevation: 10.0,
            max_elevation: 30.0,
        };

        let summary = grid.summary();
        assert_eq!(summary.sample_count, 3);
        assert_eq!(summary.tile_count, 1);
        assert_eq!(summary.min_elevation, 10.0);
        assert_eq!(summary.max_elevation, 30.0);
    }

    #[test]
    fn sampling_includes_trailing_edge() {
        assert_eq!(sampled_indices(5, 2), vec![0, 2, 4]);
        assert_eq!(sampled_indices(6, 4), vec![0, 4, 5]);
        assert_eq!(sampled_indices(1, 1), vec![0]);
    }

    #[test]
    fn derives_sampling_stride_from_target_step() {
        assert_eq!(derive_sample_stride(30.0, 10.0), 1);
        assert_eq!(derive_sample_stride(30.0, 30.0), 1);
        assert_eq!(derive_sample_stride(30.0, 45.0), 2);
        assert_eq!(derive_sample_stride(30.0, 90.0), 3);
    }
}
