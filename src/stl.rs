use std::fs::{self, File};
use std::path::Path;

use stl_io::Triangle;

use crate::error::Result;

const STL_EXPORT_SCALE: f32 = 0.1;

pub fn write_binary_stl(path: &Path, triangles: &[Triangle]) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let mut file = File::create(path)?;
    let scaled_triangles = triangles
        .iter()
        .copied()
        .map(scale_triangle_for_export)
        .collect::<Vec<_>>();
    stl_io::write_stl(&mut file, scaled_triangles.iter())?;
    Ok(())
}

fn scale_triangle_for_export(mut triangle: Triangle) -> Triangle {
    for vertex in &mut triangle.vertices {
        vertex.0[0] *= STL_EXPORT_SCALE;
        vertex.0[1] *= STL_EXPORT_SCALE;
        vertex.0[2] *= STL_EXPORT_SCALE;
    }

    triangle
}

#[cfg(test)]
mod tests {
    use stl_io::{Normal, Vertex};

    use super::scale_triangle_for_export;

    #[test]
    fn scales_mm_geometry_to_cm_stl_units() {
        let triangle = stl_io::Triangle {
            normal: Normal::new([0.0, 0.0, 1.0]),
            vertices: [
                Vertex::new([10.0, 20.0, 30.0]),
                Vertex::new([40.0, 50.0, 60.0]),
                Vertex::new([70.0, 80.0, 90.0]),
            ],
        };

        let scaled = scale_triangle_for_export(triangle);

        assert_eq!(scaled.vertices[0].0, [1.0, 2.0, 3.0]);
        assert_eq!(scaled.vertices[1].0, [4.0, 5.0, 6.0]);
        assert_eq!(scaled.vertices[2].0, [7.0, 8.0, 9.0]);
    }
}
