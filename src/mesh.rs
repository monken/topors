use stl_io::{Normal, Triangle, Vertex};

use crate::raster::TerrainGrid;

const EARTH_RADIUS_METERS: f64 = 6_378_137.0;

pub fn build_terrain_mesh(
    grid: &TerrainGrid,
    xy_scale: f64,
    z_exaggeration: f64,
    base_thickness: f64,
) -> Vec<Triangle> {
    let rows = grid.rows();
    let cols = grid.cols();
    if rows < 2 || cols < 2 {
        return Vec::new();
    }

    let origin_lon = (grid.longitude(0) + grid.longitude(cols - 1)) / 2.0;
    let origin_lat = (grid.latitude(0) + grid.latitude(rows - 1)) / 2.0;
    let min_z = grid.summary().min_elevation * z_exaggeration;
    let base_z = min_z - base_thickness;

    let mut cell_valid = vec![false; (rows - 1) * (cols - 1)];
    for row in 0..rows - 1 {
        for col in 0..cols - 1 {
            cell_valid[row * (cols - 1) + col] = grid.elevation(row, col).is_some()
                && grid.elevation(row, col + 1).is_some()
                && grid.elevation(row + 1, col).is_some()
                && grid.elevation(row + 1, col + 1).is_some();
        }
    }

    let mut triangles = Vec::new();
    for row in 0..rows - 1 {
        for col in 0..cols - 1 {
            if !cell_valid[row * (cols - 1) + col] {
                continue;
            }

            let v00 = top_vertex(
                grid,
                row,
                col,
                origin_lon,
                origin_lat,
                xy_scale,
                z_exaggeration,
            );
            let v01 = top_vertex(
                grid,
                row,
                col + 1,
                origin_lon,
                origin_lat,
                xy_scale,
                z_exaggeration,
            );
            let v10 = top_vertex(
                grid,
                row + 1,
                col,
                origin_lon,
                origin_lat,
                xy_scale,
                z_exaggeration,
            );
            let v11 = top_vertex(
                grid,
                row + 1,
                col + 1,
                origin_lon,
                origin_lat,
                xy_scale,
                z_exaggeration,
            );

            triangles.push(triangle(v00, v10, v11));
            triangles.push(triangle(v00, v11, v01));

            let b00 = base_vertex(v00, base_z);
            let b01 = base_vertex(v01, base_z);
            let b10 = base_vertex(v10, base_z);
            let b11 = base_vertex(v11, base_z);
            triangles.push(triangle(b00, b11, b10));
            triangles.push(triangle(b00, b01, b11));

            if row == 0 || !cell_valid[(row - 1) * (cols - 1) + col] {
                triangles.push(triangle(v00, b01, b00));
                triangles.push(triangle(v00, v01, b01));
            }
            if row == rows - 2 || !cell_valid[(row + 1) * (cols - 1) + col] {
                triangles.push(triangle(v10, b10, b11));
                triangles.push(triangle(v10, b11, v11));
            }
            if col == 0 || !cell_valid[row * (cols - 1) + (col - 1)] {
                triangles.push(triangle(v00, b00, b10));
                triangles.push(triangle(v00, b10, v10));
            }
            if col == cols - 2 || !cell_valid[row * (cols - 1) + (col + 1)] {
                triangles.push(triangle(v01, v11, b11));
                triangles.push(triangle(v01, b11, b01));
            }
        }
    }

    let components = connected_components(&cell_valid, rows - 1, cols - 1);
    if components.len() > 1 {
        let bridge_half_width = estimate_bridge_half_width(grid, origin_lon, origin_lat, xy_scale);
        let bridge_top_z = base_z as f32 + (base_thickness * 0.05).max(0.5) as f32;

        for window in components.windows(2) {
            let start = cell_center(
                grid,
                window[0][0].0,
                window[0][0].1,
                origin_lon,
                origin_lat,
                xy_scale,
            );
            let end = cell_center(
                grid,
                window[1][0].0,
                window[1][0].1,
                origin_lon,
                origin_lat,
                xy_scale,
            );

            append_bridge_prism(
                &mut triangles,
                start,
                end,
                bridge_half_width,
                base_z as f32,
                bridge_top_z,
            );
        }
    }

    triangles
}

fn connected_components(cell_valid: &[bool], rows: usize, cols: usize) -> Vec<Vec<(usize, usize)>> {
    let mut visited = vec![false; cell_valid.len()];
    let mut components = Vec::new();

    for row in 0..rows {
        for col in 0..cols {
            let index = row * cols + col;
            if visited[index] || !cell_valid[index] {
                continue;
            }

            let mut stack = vec![(row, col)];
            let mut component = Vec::new();
            visited[index] = true;

            while let Some((current_row, current_col)) = stack.pop() {
                component.push((current_row, current_col));

                for (next_row, next_col) in
                    orthogonal_neighbors(current_row, current_col, rows, cols)
                {
                    let next_index = next_row * cols + next_col;
                    if visited[next_index] || !cell_valid[next_index] {
                        continue;
                    }

                    visited[next_index] = true;
                    stack.push((next_row, next_col));
                }
            }

            components.push(component);
        }
    }

    components
}

fn orthogonal_neighbors(row: usize, col: usize, rows: usize, cols: usize) -> Vec<(usize, usize)> {
    let mut neighbors = Vec::with_capacity(4);
    if row > 0 {
        neighbors.push((row - 1, col));
    }
    if row + 1 < rows {
        neighbors.push((row + 1, col));
    }
    if col > 0 {
        neighbors.push((row, col - 1));
    }
    if col + 1 < cols {
        neighbors.push((row, col + 1));
    }
    neighbors
}

fn estimate_bridge_half_width(
    grid: &TerrainGrid,
    origin_lon: f64,
    origin_lat: f64,
    xy_scale: f64,
) -> f32 {
    let mut spacings = Vec::new();

    if grid.cols() > 1 {
        let left = projected_xy(
            grid.longitude(0),
            origin_lat,
            origin_lon,
            origin_lat,
            xy_scale,
        );
        let right = projected_xy(
            grid.longitude(1),
            origin_lat,
            origin_lon,
            origin_lat,
            xy_scale,
        );
        spacings.push(distance_2d(left, right));
    }

    if grid.rows() > 1 {
        let top = projected_xy(
            origin_lon,
            grid.latitude(0),
            origin_lon,
            origin_lat,
            xy_scale,
        );
        let bottom = projected_xy(
            origin_lon,
            grid.latitude(1),
            origin_lon,
            origin_lat,
            xy_scale,
        );
        spacings.push(distance_2d(top, bottom));
    }

    (spacings.into_iter().fold(f32::INFINITY, f32::min) * 0.2).max(0.5)
}

fn cell_center(
    grid: &TerrainGrid,
    row: usize,
    col: usize,
    origin_lon: f64,
    origin_lat: f64,
    xy_scale: f64,
) -> [f32; 2] {
    let a = projected_xy(
        grid.longitude(col),
        grid.latitude(row),
        origin_lon,
        origin_lat,
        xy_scale,
    );
    let b = projected_xy(
        grid.longitude(col + 1),
        grid.latitude(row + 1),
        origin_lon,
        origin_lat,
        xy_scale,
    );

    [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5]
}

fn projected_xy(lon: f64, lat: f64, origin_lon: f64, origin_lat: f64, xy_scale: f64) -> [f32; 2] {
    let x = (lon - origin_lon).to_radians() * EARTH_RADIUS_METERS * origin_lat.to_radians().cos();
    let y = (lat - origin_lat).to_radians() * EARTH_RADIUS_METERS;

    [(x * xy_scale) as f32, (y * xy_scale) as f32]
}

fn distance_2d(a: [f32; 2], b: [f32; 2]) -> f32 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    (dx * dx + dy * dy).sqrt()
}

fn append_bridge_prism(
    triangles: &mut Vec<Triangle>,
    start: [f32; 2],
    end: [f32; 2],
    half_width: f32,
    bottom_z: f32,
    top_z: f32,
) {
    let dx = end[0] - start[0];
    let dy = end[1] - start[1];
    let length = (dx * dx + dy * dy).sqrt();
    if length == 0.0 {
        return;
    }

    let dir = [dx / length, dy / length];
    let perp = [-dir[1] * half_width, dir[0] * half_width];

    let s0 = [start[0] + perp[0], start[1] + perp[1]];
    let s1 = [start[0] - perp[0], start[1] - perp[1]];
    let e0 = [end[0] + perp[0], end[1] + perp[1]];
    let e1 = [end[0] - perp[0], end[1] - perp[1]];

    let top_a = [s0[0], s0[1], top_z];
    let top_b = [s1[0], s1[1], top_z];
    let top_c = [e1[0], e1[1], top_z];
    let top_d = [e0[0], e0[1], top_z];
    let bottom_a = [s0[0], s0[1], bottom_z];
    let bottom_b = [s1[0], s1[1], bottom_z];
    let bottom_c = [e1[0], e1[1], bottom_z];
    let bottom_d = [e0[0], e0[1], bottom_z];

    triangles.push(triangle(top_a, top_c, top_b));
    triangles.push(triangle(top_a, top_d, top_c));
    triangles.push(triangle(bottom_a, bottom_b, bottom_c));
    triangles.push(triangle(bottom_a, bottom_c, bottom_d));
    triangles.push(triangle(top_a, top_b, bottom_b));
    triangles.push(triangle(top_a, bottom_b, bottom_a));
    triangles.push(triangle(top_d, bottom_d, bottom_c));
    triangles.push(triangle(top_d, bottom_c, top_c));
    triangles.push(triangle(top_a, bottom_a, bottom_d));
    triangles.push(triangle(top_a, bottom_d, top_d));
    triangles.push(triangle(top_b, top_c, bottom_c));
    triangles.push(triangle(top_b, bottom_c, bottom_b));
}

fn top_vertex(
    grid: &TerrainGrid,
    row: usize,
    col: usize,
    origin_lon: f64,
    origin_lat: f64,
    xy_scale: f64,
    z_exaggeration: f64,
) -> [f32; 3] {
    let lon = grid.longitude(col);
    let lat = grid.latitude(row);
    let elevation = grid.elevation(row, col).unwrap_or_default();

    let x = (lon - origin_lon).to_radians() * EARTH_RADIUS_METERS * origin_lat.to_radians().cos();
    let y = (lat - origin_lat).to_radians() * EARTH_RADIUS_METERS;

    [
        (x * xy_scale) as f32,
        (y * xy_scale) as f32,
        (elevation * z_exaggeration) as f32,
    ]
}

fn base_vertex(top: [f32; 3], base_z: f64) -> [f32; 3] {
    [top[0], top[1], base_z as f32]
}

fn triangle(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> Triangle {
    Triangle {
        normal: Normal::new(compute_normal(a, b, c)),
        vertices: [Vertex::new(a), Vertex::new(b), Vertex::new(c)],
    }
}

fn compute_normal(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> [f32; 3] {
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let cross = [
        ab[1] * ac[2] - ab[2] * ac[1],
        ab[2] * ac[0] - ab[0] * ac[2],
        ab[0] * ac[1] - ab[1] * ac[0],
    ];
    let magnitude = (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();

    if magnitude == 0.0 {
        [0.0, 0.0, 0.0]
    } else {
        [
            cross[0] / magnitude,
            cross[1] / magnitude,
            cross[2] / magnitude,
        ]
    }
}

#[cfg(test)]
mod tests {
    use crate::raster::TerrainGrid;

    use super::build_terrain_mesh;

    #[test]
    fn builds_closed_prism_for_single_cell() {
        let grid = TerrainGrid {
            longitudes: vec![0.0, 1.0],
            latitudes: vec![1.0, 0.0],
            elevations: vec![Some(10.0), Some(10.0), Some(10.0), Some(10.0)],
            contributing_tile_count: 1,
            min_elevation: 10.0,
            max_elevation: 10.0,
        };

        let triangles = build_terrain_mesh(&grid, 1.0, 1.0, 2.0);
        assert_eq!(triangles.len(), 12);
    }

    #[test]
    fn bridges_disconnected_components_into_one_mesh() {
        let grid = TerrainGrid {
            longitudes: vec![0.0, 1.0, 2.0, 3.0, 4.0],
            latitudes: vec![2.0, 1.0, 0.0],
            elevations: vec![
                Some(10.0),
                Some(10.0),
                None,
                None,
                None,
                Some(10.0),
                Some(10.0),
                None,
                Some(20.0),
                Some(20.0),
                None,
                None,
                None,
                Some(20.0),
                Some(20.0),
            ],
            contributing_tile_count: 2,
            min_elevation: 10.0,
            max_elevation: 20.0,
        };

        let triangles = build_terrain_mesh(&grid, 1.0, 1.0, 2.0);
        assert_eq!(triangles.len(), 36);
    }
}
