use std::fs;
use std::path::Path;

use geo::BoundingRect;
use geo_types::{Coord, MultiPolygon, Polygon, Rect};
use geojson::{Feature, GeoJson, Geometry, Value};

use crate::error::{Result, ToporsError};

#[derive(Debug, Clone)]
pub struct Boundary {
    polygons: MultiPolygon<f64>,
    pub bbox: Rect<f64>,
}

impl Boundary {
    pub fn from_path(path: &Path) -> Result<Self> {
        let data = fs::read_to_string(path)?;
        let geojson = data.parse::<GeoJson>()?;

        let mut polygons = Vec::new();
        collect_polygons(&geojson, &mut polygons)?;

        if polygons.is_empty() {
            return Err(ToporsError::NoPolygonGeometry);
        }

        let multipolygon = MultiPolygon(polygons);
        let bbox = multipolygon
            .bounding_rect()
            .ok_or(ToporsError::MissingBoundingBox)?;

        Ok(Self {
            polygons: multipolygon,
            bbox,
        })
    }

    pub fn polygon_count(&self) -> usize {
        self.polygons.0.len()
    }

    pub fn polygons(&self) -> &MultiPolygon<f64> {
        &self.polygons
    }

    pub(crate) fn from_polygons(polygons: MultiPolygon<f64>) -> Result<Self> {
        if polygons.0.is_empty() {
            return Err(ToporsError::NoPolygonGeometry);
        }

        let bbox = polygons
            .bounding_rect()
            .ok_or(ToporsError::MissingBoundingBox)?;

        Ok(Self { polygons, bbox })
    }
}

fn collect_polygons(geojson: &GeoJson, polygons: &mut Vec<Polygon<f64>>) -> Result<()> {
    match geojson {
        GeoJson::Geometry(geometry) => collect_geometry(geometry, polygons),
        GeoJson::Feature(feature) => collect_feature(feature, polygons),
        GeoJson::FeatureCollection(collection) => {
            for feature in &collection.features {
                collect_feature(feature, polygons)?;
            }
            Ok(())
        }
    }
}

fn collect_feature(feature: &Feature, polygons: &mut Vec<Polygon<f64>>) -> Result<()> {
    if let Some(geometry) = &feature.geometry {
        collect_geometry(geometry, polygons)
    } else {
        Ok(())
    }
}

fn collect_geometry(geometry: &Geometry, polygons: &mut Vec<Polygon<f64>>) -> Result<()> {
    match &geometry.value {
        Value::Polygon(rings) => {
            polygons.push(polygon_from_rings(rings));
            Ok(())
        }
        Value::MultiPolygon(polygons_input) => {
            for rings in polygons_input {
                polygons.push(polygon_from_rings(rings));
            }
            Ok(())
        }
        other => Err(ToporsError::UnsupportedGeometry {
            geometry: geometry_name(other).to_string(),
        }),
    }
}

fn polygon_from_rings(rings: &[Vec<Vec<f64>>]) -> Polygon<f64> {
    let exterior = ring_to_linestring(&rings[0]);
    let interiors = rings[1..]
        .iter()
        .map(|ring| ring_to_linestring(ring))
        .collect();
    Polygon::new(exterior, interiors)
}

fn ring_to_linestring(ring: &[Vec<f64>]) -> geo_types::LineString<f64> {
    let coords = ring
        .iter()
        .filter_map(|position| {
            if position.len() < 2 {
                return None;
            }

            Some(Coord {
                x: position[0],
                y: position[1],
            })
        })
        .collect::<Vec<_>>();

    geo_types::LineString::new(coords)
}

fn geometry_name(value: &Value) -> &'static str {
    match value {
        Value::Point(_) => "Point",
        Value::MultiPoint(_) => "MultiPoint",
        Value::LineString(_) => "LineString",
        Value::MultiLineString(_) => "MultiLineString",
        Value::Polygon(_) => "Polygon",
        Value::MultiPolygon(_) => "MultiPolygon",
        Value::GeometryCollection(_) => "GeometryCollection",
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use super::Boundary;

    #[test]
    fn loads_polygon_boundary() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("boundary.geojson");
        fs::write(
            &path,
            r#"{
              "type": "FeatureCollection",
              "features": [
                {
                  "type": "Feature",
                  "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[139.0,35.0],[140.0,35.0],[140.0,36.0],[139.0,36.0],[139.0,35.0]]]
                  },
                  "properties": {}
                }
              ]
            }"#,
        )
        .unwrap();

        let boundary = Boundary::from_path(&path).unwrap();

        assert_eq!(boundary.polygon_count(), 1);
        assert_eq!(boundary.bbox.min().x, 139.0);
        assert_eq!(boundary.bbox.max().y, 36.0);
    }
}
