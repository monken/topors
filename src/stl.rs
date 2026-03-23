use std::fs::{self, File};
use std::path::Path;

use stl_io::Triangle;

use crate::error::Result;

pub fn write_binary_stl(path: &Path, triangles: &[Triangle]) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let mut file = File::create(path)?;
    stl_io::write_stl(&mut file, triangles.iter())?;
    Ok(())
}
