use criterion::{BenchmarkId, Criterion, Throughput, black_box, criterion_group, criterion_main};
use geo_types::{Coord, LineString, MultiPolygon, Polygon};
use topors::geojson_input::Boundary;
use topors::mesh::build_terrain_mesh;
use topors::raster::TerrainGrid;

fn mesh_generation_benchmark(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("mesh_generation");
    group.sample_size(10);

    for size in [128usize, 256usize] {
        let boundary = synthetic_boundary(160, 0.12, 0.42);
        let grid = synthetic_grid(size);
        group.throughput(Throughput::Elements(((size - 1) * (size - 1)) as u64));
        group.bench_with_input(BenchmarkId::from_parameter(size), &size, |bench, _| {
            bench.iter(|| {
                black_box(build_terrain_mesh(
                    black_box(&boundary),
                    black_box(&grid),
                    1.0,
                    1.0,
                    2.0,
                ))
            });
        });
    }

    group.finish();
}

fn synthetic_boundary(vertex_count: usize, inner_radius: f64, outer_radius: f64) -> Boundary {
    let center_x = 0.5;
    let center_y = 0.5;
    let mut coords = Vec::with_capacity(vertex_count + 1);

    for index in 0..vertex_count {
        let angle = index as f64 / vertex_count as f64 * std::f64::consts::TAU;
        let wave = (angle * 5.0).sin() * 0.5 + 0.5;
        let radius = inner_radius + (outer_radius - inner_radius) * wave;
        coords.push(Coord {
            x: center_x + radius * angle.cos(),
            y: center_y + radius * angle.sin(),
        });
    }
    coords.push(coords[0]);

    Boundary::from_polygons(MultiPolygon(vec![Polygon::new(
        LineString(coords),
        Vec::new(),
    )]))
    .expect("synthetic boundary should be valid")
}

fn synthetic_grid(size: usize) -> TerrainGrid {
    let mut longitudes = Vec::with_capacity(size);
    let mut latitudes = Vec::with_capacity(size);
    let mut elevations = Vec::with_capacity(size * size);
    let mut min_elevation = f64::INFINITY;
    let mut max_elevation = f64::NEG_INFINITY;

    for col in 0..size {
        longitudes.push(col as f64 / (size - 1) as f64);
    }
    for row in 0..size {
        latitudes.push(1.0 - row as f64 / (size - 1) as f64);
    }

    for &lat in &latitudes {
        for &lon in &longitudes {
            let elevation = synthetic_elevation(lon, lat);
            min_elevation = min_elevation.min(elevation);
            max_elevation = max_elevation.max(elevation);
            elevations.push(Some(elevation));
        }
    }

    TerrainGrid::from_parts(
        longitudes,
        latitudes,
        elevations,
        1,
        min_elevation,
        max_elevation,
    )
}

fn synthetic_elevation(lon: f64, lat: f64) -> f64 {
    let ridge = (lon * std::f64::consts::PI * 6.0).sin() * 40.0;
    let valley = (lat * std::f64::consts::PI * 4.0).cos() * 25.0;
    let tilt = (lon + lat) * 10.0;
    120.0 + ridge + valley + tilt
}

criterion_group!(benches, mesh_generation_benchmark);
criterion_main!(benches);
