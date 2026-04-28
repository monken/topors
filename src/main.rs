use std::process::ExitCode;

use clap::Parser;
use stl_io::Triangle;
use topors::aw3d30;
use topors::aw3d30::download::{Credentials, TileDownloader, TileLocator};
use topors::aw3d30::tiles::{covering_boundary_tiles, lookup_published_tiles};
use topors::cli;
use topors::cli::Args;
use topors::error::{Result, ToporsError};
use topors::geojson_input::Boundary;
use topors::mesh::{
    BoundaryTransform, boundary_longest_side_meters, build_terrain_mesh, local_projected_point,
};
use topors::raster::{build_terrain_grid, estimate_sampling_plan};
use topors::stl::write_binary_stl;

fn main() -> ExitCode {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}

fn run() -> Result<()> {
    dotenvy::dotenv().ok();

    let args = Args::parse();
    let config = args.into_config()?;
    let boundary = Boundary::from_path(&config.geojson_path)?;
    let planned_tiles = covering_boundary_tiles(&boundary)?;
    let published_tiles = lookup_published_tiles(&planned_tiles)?;
    let credentials = Credentials::from_environment();

    println!("Output path: {}", config.output_path.display());
    println!(
        "Mesh settings: resolution={}mm max-extent={}mm z-exaggeration={} base-thickness={}mm rotate={} format={}",
        config.resolution,
        config.max_extent,
        config.z_exaggeration,
        config.base_thickness,
        config.rotate,
        if config.ascii_stl { "ascii" } else { "binary" }
    );

    println!(
        "Input boundary: {} polygon ring set(s)",
        boundary.polygon_count()
    );
    println!(
        "Bounding box (WGS84): min=({:.6}, {:.6}) max=({:.6}, {:.6})",
        boundary.bbox.min().x,
        boundary.bbox.min().y,
        boundary.bbox.max().x,
        boundary.bbox.max().y
    );
    println!(
        "Published AW3D30 tiles ({} of {} planned):",
        published_tiles.available.len(),
        planned_tiles.len()
    );
    for tile in &published_tiles.available {
        println!("  - {} ({})", tile.id, tile.version);
    }

    if !published_tiles.unavailable.is_empty() {
        eprintln!(
            "warning: tiles not present in the official AW3D30 list ({}); these are commonly water bodies or non-land areas:",
            published_tiles.unavailable.len()
        );
        for tile in &published_tiles.unavailable {
            eprintln!("  - {tile}");
        }
    }

    let locator = TileLocator::new(config.cache_dir.clone(), config.tile_dir.clone());
    let published_ids = published_tiles
        .available
        .iter()
        .map(|tile| tile.id.clone())
        .collect::<Vec<_>>();
    let inventory = locator.inspect(&published_ids);
    if !inventory.found.is_empty() {
        println!("Local tiles found ({}):", inventory.found.len());
        for resolved in &inventory.found {
            println!("  - {} -> {}", resolved.id, resolved.path.display());
        }
    }

    if !inventory.missing.is_empty() {
        println!("Missing tiles ({}):", inventory.missing.len());
        for tile in &inventory.missing {
            println!("  - {tile}");
        }

        if config.skip_download {
            return Err(ToporsError::MissingTiles {
                tile_count: inventory.missing.len(),
            });
        }

        let credentials = credentials.ok_or(ToporsError::MissingCredentials)?;
        let downloader = TileDownloader::new(config.cache_dir.clone());
        let downloaded = downloader.download_missing_tiles(&credentials, &inventory.missing)?;
        if !downloaded.is_empty() {
            println!("Downloaded tiles ({}):", downloaded.len());
            for resolved in &downloaded {
                println!("  - {} -> {}", resolved.id, resolved.path.display());
            }
        }

        let inventory = locator.inspect(&published_ids);
        if !inventory.missing.is_empty() {
            return Err(ToporsError::MissingTiles {
                tile_count: inventory.missing.len(),
            });
        }

        if config.plan_only {
            println!("Plan completed successfully after downloading missing tiles.");
            return Ok(());
        }

        return continue_after_inventory(config, boundary, inventory);
    }

    continue_after_inventory(config, boundary, inventory)
}

fn continue_after_inventory(
    config: cli::Config,
    boundary: Boundary,
    inventory: aw3d30::download::TileInventory,
) -> Result<()> {
    if config.plan_only {
        println!("Plan completed successfully; no STL output was requested.");
        return Ok(());
    }

    if config.ascii_stl {
        return Err(ToporsError::AsciiStlNotSupported);
    }

    let boundary_transform = BoundaryTransform::from_boundary(&boundary, config.rotate);
    let boundary_longest_side_meters = boundary_longest_side_meters(&boundary, boundary_transform);
    let target_step_meters = config.resolution * boundary_longest_side_meters / config.max_extent;
    let sampling_plan = estimate_sampling_plan(&boundary, &inventory.found, target_step_meters)?;
    println!(
        "Derived terrain sampling: stride={} native-step={:.2}m target-step={:.2}m",
        sampling_plan.sample_stride,
        sampling_plan.native_step_meters,
        sampling_plan.target_step_meters,
    );

    let terrain = build_terrain_grid(&boundary, &inventory.found, sampling_plan.sample_stride)?;
    let terrain_summary = terrain.summary();
    println!(
        "Terrain sample summary: {} valid point(s) across {} tile(s), elevation range {:.2}m..{:.2}m",
        terrain_summary.sample_count,
        terrain_summary.tile_count,
        terrain_summary.min_elevation,
        terrain_summary.max_elevation
    );

    let mesh_scale = derive_mesh_scale(
        boundary_longest_side_meters,
        &terrain,
        config.resolution,
        config.max_extent,
    )?;
    println!(
        "Derived STL sizing: longest-side={:.2}mm sample-step={:.3}mm xy-scale={:.6}mm/m z-scale={:.6}mm/m base-thickness={:.3}mm",
        mesh_scale.longest_side_meters * mesh_scale.xy_scale,
        mesh_scale.sample_step_meters * mesh_scale.xy_scale,
        mesh_scale.xy_scale,
        mesh_scale.xy_scale * config.z_exaggeration,
        config.base_thickness * mesh_scale.xy_scale,
    );

    let triangles = build_terrain_mesh(
        &boundary,
        &terrain,
        boundary_transform,
        mesh_scale.xy_scale,
        config.z_exaggeration,
        config.base_thickness,
    );
    let mesh_bounds = mesh_bounding_box_mm(&triangles);
    write_binary_stl(&config.output_path, &triangles)?;
    println!(
        "Wrote binary STL with {} triangle(s) to {}",
        triangles.len(),
        config.output_path.display()
    );
    if let Some(bounds) = mesh_bounds {
        println!(
            "Mesh bounding box: x={:.2}mm y={:.2}mm z={:.2}mm",
            bounds.x_mm, bounds.y_mm, bounds.z_mm,
        );
    }

    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct MeshBoundingBox {
    x_mm: f32,
    y_mm: f32,
    z_mm: f32,
}

struct MeshScale {
    xy_scale: f64,
    sample_step_meters: f64,
    longest_side_meters: f64,
}

fn derive_mesh_scale(
    boundary_longest_side_meters: f64,
    terrain: &topors::raster::TerrainGrid,
    resolution_mm: f64,
    max_extent_mm: f64,
) -> Result<MeshScale> {
    let sample_step_meters = terrain_sample_step_meters(terrain);
    let longest_side_meters = boundary_longest_side_meters.max(sample_step_meters);
    let resolution_scale = resolution_mm / sample_step_meters;
    let extent_scale = max_extent_mm / longest_side_meters;

    Ok(MeshScale {
        xy_scale: resolution_scale.min(extent_scale),
        sample_step_meters,
        longest_side_meters,
    })
}

fn terrain_sample_step_meters(terrain: &topors::raster::TerrainGrid) -> f64 {
    let origin_lon = (terrain.longitude(0) + terrain.longitude(terrain.cols() - 1)) / 2.0;
    let origin_lat = (terrain.latitude(0) + terrain.latitude(terrain.rows() - 1)) / 2.0;
    let mut steps = Vec::new();

    for col in 1..terrain.cols() {
        let prev = local_projected_point(
            terrain.longitude(col - 1),
            origin_lat,
            origin_lon,
            origin_lat,
        );
        let next =
            local_projected_point(terrain.longitude(col), origin_lat, origin_lon, origin_lat);
        let delta = (next[0] - prev[0]).abs();
        if delta > 0.0 {
            steps.push(delta);
        }
    }

    for row in 1..terrain.rows() {
        let prev = local_projected_point(
            origin_lon,
            terrain.latitude(row - 1),
            origin_lon,
            origin_lat,
        );
        let next = local_projected_point(origin_lon, terrain.latitude(row), origin_lon, origin_lat);
        let delta = (next[1] - prev[1]).abs();
        if delta > 0.0 {
            steps.push(delta);
        }
    }

    steps.into_iter().fold(f64::INFINITY, f64::min)
}

fn mesh_bounding_box_mm(triangles: &[Triangle]) -> Option<MeshBoundingBox> {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut min_z = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut max_z = f32::NEG_INFINITY;
    let mut has_vertex = false;

    for triangle in triangles {
        for vertex in &triangle.vertices {
            has_vertex = true;
            min_x = min_x.min(vertex.0[0]);
            min_y = min_y.min(vertex.0[1]);
            min_z = min_z.min(vertex.0[2]);
            max_x = max_x.max(vertex.0[0]);
            max_y = max_y.max(vertex.0[1]);
            max_z = max_z.max(vertex.0[2]);
        }
    }

    has_vertex.then_some(MeshBoundingBox {
        x_mm: max_x - min_x,
        y_mm: max_y - min_y,
        z_mm: max_z - min_z,
    })
}

#[cfg(test)]
mod tests {
    use stl_io::{Normal, Vertex};

    use super::{MeshBoundingBox, mesh_bounding_box_mm};

    #[test]
    fn reports_mesh_bounding_box_in_mm() {
        let triangles = vec![stl_io::Triangle {
            normal: Normal::new([0.0, 0.0, 1.0]),
            vertices: [
                Vertex::new([2.0, 4.0, 1.5]),
                Vertex::new([8.5, -1.0, 6.0]),
                Vertex::new([-3.0, 2.5, 3.0]),
            ],
        }];

        assert_eq!(
            mesh_bounding_box_mm(&triangles),
            Some(MeshBoundingBox {
                x_mm: 11.5,
                y_mm: 5.0,
                z_mm: 4.5,
            })
        );
    }
}
