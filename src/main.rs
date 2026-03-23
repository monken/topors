use std::process::ExitCode;

use clap::Parser;
use topors::aw3d30;
use topors::aw3d30::download::{Credentials, TileDownloader, TileLocator};
use topors::aw3d30::tiles::{covering_boundary_tiles, lookup_published_tiles};
use topors::cli;
use topors::cli::Args;
use topors::error::{Result, ToporsError};
use topors::geojson_input::Boundary;
use topors::mesh::build_terrain_mesh;
use topors::raster::build_terrain_grid;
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
        "Mesh settings: xy-scale={} z-exaggeration={} base-thickness={} sample-stride={} format={}",
        config.xy_scale,
        config.z_exaggeration,
        config.base_thickness,
        config.sample_stride,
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

    let terrain = build_terrain_grid(&boundary, &inventory.found, config.sample_stride)?;
    let terrain_summary = terrain.summary();
    println!(
        "Terrain sample summary: {} valid point(s) across {} tile(s), elevation range {:.2}m..{:.2}m",
        terrain_summary.sample_count,
        terrain_summary.tile_count,
        terrain_summary.min_elevation,
        terrain_summary.max_elevation
    );

    let triangles = build_terrain_mesh(
        &boundary,
        &terrain,
        config.xy_scale,
        config.z_exaggeration,
        config.base_thickness,
    );
    write_binary_stl(&config.output_path, &triangles)?;
    println!(
        "Wrote binary STL with {} triangle(s) to {}",
        triangles.len(),
        config.output_path.display()
    );

    Ok(())
}
