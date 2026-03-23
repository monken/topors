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

    #[arg(long, default_value_t = 1.0)]
    pub xy_scale: f64,

    #[arg(long, default_value_t = 1.0)]
    pub z_exaggeration: f64,

    #[arg(long, default_value_t = 2.0)]
    pub base_thickness: f64,

    #[arg(long, default_value_t = 1)]
    pub sample_stride: usize,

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
    pub xy_scale: f64,
    pub z_exaggeration: f64,
    pub base_thickness: f64,
    pub sample_stride: usize,
    pub ascii_stl: bool,
    pub skip_download: bool,
    pub plan_only: bool,
}

impl Args {
    pub fn into_config(self) -> Result<Config> {
        if self.sample_stride == 0 {
            return Err(ToporsError::InvalidSampleStride {
                stride: self.sample_stride,
            });
        }

        for (name, value) in [
            ("xy-scale", self.xy_scale),
            ("z-exaggeration", self.z_exaggeration),
            ("base-thickness", self.base_thickness),
        ] {
            if value <= 0.0 {
                return Err(ToporsError::InvalidScaleValue { name });
            }
        }

        Ok(Config {
            geojson_path: self.geojson_path,
            output_path: self.output_path,
            cache_dir: self.cache_dir.unwrap_or_else(default_cache_dir),
            tile_dir: self.tile_dir,
            xy_scale: self.xy_scale,
            z_exaggeration: self.z_exaggeration,
            base_thickness: self.base_thickness,
            sample_stride: self.sample_stride,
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
