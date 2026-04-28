use std::path::PathBuf;

use clap::{ArgAction, Parser};

use crate::error::{Result, ToporsError};

#[derive(Debug, Clone, Parser)]
#[command(
    author,
    version,
    about = "Generate terrain STL models from GeoJSON boundaries and AW3D30 DEM tiles"
)]
pub struct Args {
    #[arg(value_name = "GEOJSON")]
    pub geojson_path: PathBuf,

    #[arg(value_name = "OUTPUT_STL")]
    pub output_path: PathBuf,

    #[arg(long, value_name = "DIR")]
    pub cache_dir: Option<PathBuf>,

    #[arg(long, value_name = "DIR")]
    pub tile_dir: Option<PathBuf>,

    #[arg(
        long,
        default_value_t = 0.1,
        help = "Output STL resolution in mm per sampled terrain step"
    )]
    pub resolution: f64,

    #[arg(
        long,
        default_value_t = 150.0,
        help = "Maximum XY extent of the output mesh in mm"
    )]
    pub max_extent: f64,

    #[arg(long, default_value_t = 1.0)]
    pub z_exaggeration: f64,

    #[arg(long, default_value_t = 2.0)]
    pub base_thickness: f64,

    #[arg(
        long,
        default_value_t = 0.0,
        help = "Gaussian blur sigma in meters, applied after tiles are merged into one terrain grid"
    )]
    pub gaussian_blur: f64,

    #[arg(
        long,
        action = ArgAction::SetTrue,
        help = "Rotate the mesh to the minimum-area bounding rectangle orientation"
    )]
    pub rotate: bool,

    #[arg(long, action = ArgAction::SetTrue)]
    pub ascii_stl: bool,

    #[arg(long, action = ArgAction::SetTrue)]
    pub skip_download: bool,

    #[arg(long, action = ArgAction::SetTrue, help = "Stop after GeoJSON validation and AW3D30 tile planning")]
    pub plan_only: bool,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub geojson_path: PathBuf,
    pub output_path: PathBuf,
    pub cache_dir: PathBuf,
    pub tile_dir: Option<PathBuf>,
    pub resolution: f64,
    pub max_extent: f64,
    pub z_exaggeration: f64,
    pub base_thickness: f64,
    pub gaussian_blur: f64,
    pub rotate: bool,
    pub ascii_stl: bool,
    pub skip_download: bool,
    pub plan_only: bool,
}

impl Args {
    pub fn into_config(self) -> Result<Config> {
        for (name, value) in [
            ("resolution", self.resolution),
            ("max-extent", self.max_extent),
            ("z-exaggeration", self.z_exaggeration),
            ("base-thickness", self.base_thickness),
        ] {
            if value <= 0.0 {
                return Err(ToporsError::InvalidScaleValue { name });
            }
        }

        if self.gaussian_blur < 0.0 {
            return Err(ToporsError::InvalidScaleValue {
                name: "gaussian-blur",
            });
        }

        Ok(Config {
            geojson_path: self.geojson_path,
            output_path: self.output_path,
            cache_dir: self.cache_dir.unwrap_or_else(default_cache_dir),
            tile_dir: self.tile_dir,
            resolution: self.resolution,
            max_extent: self.max_extent,
            z_exaggeration: self.z_exaggeration,
            base_thickness: self.base_thickness,
            gaussian_blur: self.gaussian_blur,
            rotate: self.rotate,
            ascii_stl: self.ascii_stl,
            skip_download: self.skip_download,
            plan_only: self.plan_only,
        })
    }
}

fn default_cache_dir() -> PathBuf {
    if let Some(base) = dirs::cache_dir() {
        return base.join("topors").join("aw3d30");
    }

    PathBuf::from(".topors-cache/aw3d30")
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::Args;

    #[test]
    fn enables_rotation_flag() {
        let args = Args::parse_from([
            "topors",
            "boundary.geojson",
            "terrain.stl",
            "--rotate",
        ]);

        let config = args.into_config().unwrap();

        assert!(config.rotate);
    }

    #[test]
    fn accepts_zero_gaussian_blur() {
        let args = Args::parse_from(["topors", "boundary.geojson", "terrain.stl"]);

        let config = args.into_config().unwrap();

        assert_eq!(config.gaussian_blur, 0.0);
    }
}
