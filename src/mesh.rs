use std::collections::BTreeMap;

use geo::{
    BooleanOps, BoundingRect, Contains, Coord, LineString, MinimumRotatedRect, MultiPolygon,
    Point, Polygon, Rect, TriangulateEarcut,
};
use stl_io::{Normal, Triangle, Vertex};

use crate::geojson_input::Boundary;
use crate::raster::TerrainGrid;

const EARTH_RADIUS_METERS: f64 = 6_378_137.0;

#[derive(Debug, Clone, Copy)]
pub struct BoundaryTransform {
    pub origin_lon: f64,
    pub origin_lat: f64,
    pub rotation_radians: f64,
}

impl BoundaryTransform {
    pub fn from_boundary(boundary: &Boundary, rotate: bool) -> Self {
        let origin_lon = (boundary.bbox.min().x + boundary.bbox.max().x) * 0.5;
        let origin_lat = (boundary.bbox.min().y + boundary.bbox.max().y) * 0.5;
        let rotation_radians = if rotate {
            minimum_rotated_rect_rotation(boundary, origin_lon, origin_lat)
        } else {
            0.0
        };

        Self {
            origin_lon,
            origin_lat,
            rotation_radians,
        }
    }
}

pub fn local_projected_point(lon: f64, lat: f64, origin_lon: f64, origin_lat: f64) -> [f64; 2] {
    let x = (lon - origin_lon).to_radians() * EARTH_RADIUS_METERS * origin_lat.to_radians().cos();
    let y = (lat - origin_lat).to_radians() * EARTH_RADIUS_METERS;

    [x, y]
}

pub fn transformed_projected_point(
    lon: f64,
    lat: f64,
    transform: BoundaryTransform,
) -> [f64; 2] {
    let [x, y] = local_projected_point(lon, lat, transform.origin_lon, transform.origin_lat);
    rotate_xy([x, y], transform.rotation_radians)
}

pub fn boundary_longest_side_meters(boundary: &Boundary, transform: BoundaryTransform) -> f64 {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    for polygon in &boundary.polygons().0 {
        for ring in std::iter::once(polygon.exterior()).chain(polygon.interiors().iter()) {
            for coord in &ring.0 {
                let [x, y] = transformed_projected_point(coord.x, coord.y, transform);
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }

    (max_x - min_x).max(max_y - min_y)
}

pub fn build_terrain_mesh(
    boundary: &Boundary,
    grid: &TerrainGrid,
    transform: BoundaryTransform,
    xy_scale: f64,
    z_exaggeration: f64,
    base_thickness: f64,
) -> Vec<Triangle> {
    let rows = grid.rows();
    let cols = grid.cols();
    if rows < 2 || cols < 2 {
        return Vec::new();
    }

    let mesh_transform = BoundaryTransform {
        rotation_radians: 0.0,
        ..transform
    };
    let z_scale = xy_scale * z_exaggeration;
    let min_z = grid.summary().min_elevation * z_scale;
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

    let projected_boundary = project_boundary(boundary, mesh_transform, xy_scale);
    let boundary_bbox = projected_boundary
        .bounding_rect()
        .expect("projected boundary should have a bounding box");
    let boundary_segments = collect_boundary_segments(&projected_boundary);

    let mut triangles = Vec::new();
    let mut boundary_edges = BTreeMap::new();
    let mut cell_active = vec![false; (rows - 1) * (cols - 1)];
    for row in 0..rows - 1 {
        for col in 0..cols - 1 {
            let cell_index = row * (cols - 1) + col;
            if !cell_valid[cell_index] {
                continue;
            }

            let v00 = top_vertex(grid, row, col, mesh_transform, xy_scale, z_scale);
            let v01 = top_vertex(
                grid,
                row,
                col + 1,
                mesh_transform,
                xy_scale,
                z_scale,
            );
            let v10 = top_vertex(
                grid,
                row + 1,
                col,
                mesh_transform,
                xy_scale,
                z_scale,
            );
            let v11 = top_vertex(
                grid,
                row + 1,
                col + 1,
                mesh_transform,
                xy_scale,
                z_scale,
            );

            let cell_patch = CellPatch {
                x0: v00[0] as f64,
                x1: v01[0] as f64,
                y0: v00[1] as f64,
                y1: v10[1] as f64,
                z00: v00[2],
                z01: v01[2],
                z10: v10[2],
                z11: v11[2],
            };

            match classify_cell(
                &projected_boundary,
                &boundary_bbox,
                &boundary_segments,
                &cell_patch,
            ) {
                CellClassification::Outside => continue,
                CellClassification::Inside => {
                    cell_active[cell_index] = true;
                    append_full_cell(&mut triangles, v00, v01, v10, v11, base_z as f32);
                    collect_polygon_edges(
                        &mut boundary_edges,
                        &projected_cell_polygon(v00, v10, v11, v01),
                        &cell_patch,
                    );
                    continue;
                }
                CellClassification::BoundaryFringe => {}
            }

            let clipped =
                projected_cell_polygon(v00, v10, v11, v01).intersection(&projected_boundary);
            if clipped.0.is_empty() {
                continue;
            }

            cell_active[cell_index] = true;
            for polygon in &clipped.0 {
                append_clipped_cell(
                    &mut triangles,
                    &mut boundary_edges,
                    polygon,
                    &cell_patch,
                    base_z as f32,
                );
            }
        }
    }

    append_boundary_walls(&mut triangles, &boundary_edges, base_z as f32);

    let components = connected_components(&cell_active, rows - 1, cols - 1);
    if components.len() > 1 {
        let bridge_half_width = estimate_bridge_half_width(grid, mesh_transform, xy_scale);
        let bridge_top_z = base_z as f32 + (base_thickness * 0.05).max(0.5) as f32;

        for window in components.windows(2) {
            let start = cell_center(
                grid,
                window[0][0].0,
                window[0][0].1,
                mesh_transform,
                xy_scale,
            );
            let end = cell_center(
                grid,
                window[1][0].0,
                window[1][0].1,
                mesh_transform,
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

    if transform.rotation_radians != 0.0 {
        rotate_triangles_in_place(&mut triangles, transform.rotation_radians);
    }

    triangles
}

#[derive(Debug, Clone, Copy)]
struct CellPatch {
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
    z00: f32,
    z01: f32,
    z10: f32,
    z11: f32,
}

impl CellPatch {
    fn bounds(&self) -> Rect<f64> {
        Rect::new(
            Coord {
                x: self.x0.min(self.x1),
                y: self.y0.min(self.y1),
            },
            Coord {
                x: self.x0.max(self.x1),
                y: self.y0.max(self.y1),
            },
        )
    }

    fn top_z_at(&self, x: f64, y: f64) -> f32 {
        let tx = normalized_fraction(x, self.x0, self.x1) as f32;
        let ty = normalized_fraction(self.y0 - y, 0.0, self.y0 - self.y1) as f32;
        let top = self.z00 + (self.z01 - self.z00) * tx;
        let bottom = self.z10 + (self.z11 - self.z10) * tx;
        top + (bottom - top) * ty
    }
}

#[derive(Debug, Clone, Copy)]
struct BoundaryEdgeRecord {
    start: [f32; 3],
    end: [f32; 3],
    count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CellClassification {
    Outside,
    Inside,
    BoundaryFringe,
}

#[derive(Debug, Clone, Copy)]
struct BoundarySegment {
    bounds: Rect<f64>,
}

fn project_boundary(
    boundary: &Boundary,
    transform: BoundaryTransform,
    xy_scale: f64,
) -> MultiPolygon<f64> {
    MultiPolygon(
        boundary
            .polygons()
            .0
            .iter()
            .map(|polygon| project_polygon(polygon, transform, xy_scale))
            .collect(),
    )
}

fn project_polygon(
    polygon: &Polygon<f64>,
    transform: BoundaryTransform,
    xy_scale: f64,
) -> Polygon<f64> {
    Polygon::new(
        project_line_string(polygon.exterior(), transform, xy_scale),
        polygon
            .interiors()
            .iter()
            .map(|ring| project_line_string(ring, transform, xy_scale))
            .collect(),
    )
}

fn project_line_string(
    line: &LineString<f64>,
    transform: BoundaryTransform,
    xy_scale: f64,
) -> LineString<f64> {
    LineString(
        line.0
            .iter()
            .map(|coord| {
                let projected = projected_xy(coord.x, coord.y, transform, xy_scale);
                Coord {
                    x: projected[0] as f64,
                    y: projected[1] as f64,
                }
            })
            .collect(),
    )
}

fn projected_cell_polygon(
    v00: [f32; 3],
    v10: [f32; 3],
    v11: [f32; 3],
    v01: [f32; 3],
) -> Polygon<f64> {
    Polygon::new(
        LineString(vec![
            Coord {
                x: v00[0] as f64,
                y: v00[1] as f64,
            },
            Coord {
                x: v10[0] as f64,
                y: v10[1] as f64,
            },
            Coord {
                x: v11[0] as f64,
                y: v11[1] as f64,
            },
            Coord {
                x: v01[0] as f64,
                y: v01[1] as f64,
            },
            Coord {
                x: v00[0] as f64,
                y: v00[1] as f64,
            },
        ]),
        Vec::new(),
    )
}

fn append_clipped_cell(
    triangles: &mut Vec<Triangle>,
    boundary_edges: &mut BTreeMap<((i64, i64), (i64, i64)), BoundaryEdgeRecord>,
    polygon: &Polygon<f64>,
    cell_patch: &CellPatch,
    base_z: f32,
) {
    append_polygon_surface(triangles, polygon, cell_patch, true, base_z);
    append_polygon_surface(triangles, polygon, cell_patch, false, base_z);
    collect_polygon_edges(boundary_edges, polygon, cell_patch);
}

fn append_full_cell(
    triangles: &mut Vec<Triangle>,
    v00: [f32; 3],
    v01: [f32; 3],
    v10: [f32; 3],
    v11: [f32; 3],
    base_z: f32,
) {
    triangles.push(triangle(v00, v10, v11));
    triangles.push(triangle(v00, v11, v01));

    let b00 = [v00[0], v00[1], base_z];
    let b01 = [v01[0], v01[1], base_z];
    let b10 = [v10[0], v10[1], base_z];
    let b11 = [v11[0], v11[1], base_z];
    triangles.push(triangle(b00, b11, b10));
    triangles.push(triangle(b00, b01, b11));
}

fn classify_cell(
    boundary: &MultiPolygon<f64>,
    boundary_bbox: &Rect<f64>,
    boundary_segments: &[BoundarySegment],
    cell_patch: &CellPatch,
) -> CellClassification {
    let cell_bounds = cell_patch.bounds();
    if !rectangles_overlap(boundary_bbox, &cell_bounds) {
        return CellClassification::Outside;
    }

    if boundary_segments
        .iter()
        .any(|segment| rectangles_overlap(&segment.bounds, &cell_bounds))
    {
        return CellClassification::BoundaryFringe;
    }

    let center = Point::new(
        (cell_patch.x0 + cell_patch.x1) * 0.5,
        (cell_patch.y0 + cell_patch.y1) * 0.5,
    );
    if boundary.contains(&center) {
        CellClassification::Inside
    } else {
        CellClassification::Outside
    }
}

fn collect_boundary_segments(boundary: &MultiPolygon<f64>) -> Vec<BoundarySegment> {
    let mut segments = Vec::new();

    for polygon in &boundary.0 {
        collect_ring_segments(&mut segments, polygon.exterior());
        for interior in polygon.interiors() {
            collect_ring_segments(&mut segments, interior);
        }
    }

    segments
}

fn collect_ring_segments(segments: &mut Vec<BoundarySegment>, ring: &LineString<f64>) {
    for edge in ring.0.windows(2) {
        let start = edge[0];
        let end = edge[1];
        segments.push(BoundarySegment {
            bounds: Rect::new(
                Coord {
                    x: start.x.min(end.x),
                    y: start.y.min(end.y),
                },
                Coord {
                    x: start.x.max(end.x),
                    y: start.y.max(end.y),
                },
            ),
        });
    }
}

fn rectangles_overlap(left: &Rect<f64>, right: &Rect<f64>) -> bool {
    left.min().x <= right.max().x
        && left.max().x >= right.min().x
        && left.min().y <= right.max().y
        && left.max().y >= right.min().y
}

fn append_polygon_surface(
    triangles: &mut Vec<Triangle>,
    polygon: &Polygon<f64>,
    cell_patch: &CellPatch,
    face_up: bool,
    base_z: f32,
) {
    for surface_triangle in polygon.earcut_triangles() {
        let a = surface_vertex(surface_triangle.0, cell_patch, face_up, base_z);
        let b = surface_vertex(surface_triangle.1, cell_patch, face_up, base_z);
        let c = surface_vertex(surface_triangle.2, cell_patch, face_up, base_z);
        triangles.push(oriented_triangle(a, b, c, face_up));
    }
}

fn surface_vertex(
    coord: Coord<f64>,
    cell_patch: &CellPatch,
    face_up: bool,
    base_z: f32,
) -> [f32; 3] {
    [
        coord.x as f32,
        coord.y as f32,
        if face_up {
            cell_patch.top_z_at(coord.x, coord.y)
        } else {
            base_z
        },
    ]
}

fn collect_polygon_edges(
    boundary_edges: &mut BTreeMap<((i64, i64), (i64, i64)), BoundaryEdgeRecord>,
    polygon: &Polygon<f64>,
    cell_patch: &CellPatch,
) {
    collect_ring_edges(boundary_edges, polygon.exterior(), cell_patch);
    for interior in polygon.interiors() {
        collect_ring_edges(boundary_edges, interior, cell_patch);
    }
}

fn collect_ring_edges(
    boundary_edges: &mut BTreeMap<((i64, i64), (i64, i64)), BoundaryEdgeRecord>,
    ring: &LineString<f64>,
    cell_patch: &CellPatch,
) {
    let points = ring_points(ring);
    if points.len() < 2 {
        return;
    }

    for edge in points.windows(2) {
        let start = edge[0];
        let end = edge[1];
        let key = canonical_edge_key(start, end);
        let record = boundary_edges
            .entry(key)
            .or_insert_with(|| BoundaryEdgeRecord {
                start: [
                    start.x as f32,
                    start.y as f32,
                    cell_patch.top_z_at(start.x, start.y),
                ],
                end: [
                    end.x as f32,
                    end.y as f32,
                    cell_patch.top_z_at(end.x, end.y),
                ],
                count: 0,
            });
        record.count += 1;
    }
}

fn ring_points(ring: &LineString<f64>) -> Vec<Coord<f64>> {
    if ring.0.len() >= 2 && ring.0.first() == ring.0.last() {
        ring.0.clone()
    } else {
        let mut points = ring.0.clone();
        if let Some(first) = points.first().copied() {
            points.push(first);
        }
        points
    }
}

fn canonical_edge_key(start: Coord<f64>, end: Coord<f64>) -> ((i64, i64), (i64, i64)) {
    let start_key = quantized_xy(start.x, start.y);
    let end_key = quantized_xy(end.x, end.y);
    if start_key <= end_key {
        (start_key, end_key)
    } else {
        (end_key, start_key)
    }
}

fn quantized_xy(x: f64, y: f64) -> (i64, i64) {
    (
        (x * 1_000_000.0).round() as i64,
        (y * 1_000_000.0).round() as i64,
    )
}

fn append_boundary_walls(
    triangles: &mut Vec<Triangle>,
    boundary_edges: &BTreeMap<((i64, i64), (i64, i64)), BoundaryEdgeRecord>,
    base_z: f32,
) {
    for edge in boundary_edges.values() {
        if edge.count != 1 {
            continue;
        }

        let top_start = edge.start;
        let top_end = edge.end;
        let bottom_start = [top_start[0], top_start[1], base_z];
        let bottom_end = [top_end[0], top_end[1], base_z];

        triangles.push(triangle(top_start, bottom_start, bottom_end));
        triangles.push(triangle(top_start, bottom_end, top_end));
    }
}

fn normalized_fraction(value: f64, start: f64, end: f64) -> f64 {
    let span = end - start;
    if span.abs() < f64::EPSILON {
        0.0
    } else {
        ((value - start) / span).clamp(0.0, 1.0)
    }
}

fn oriented_triangle(a: [f32; 3], b: [f32; 3], c: [f32; 3], face_up: bool) -> Triangle {
    let normal = compute_normal(a, b, c);
    if (normal[2] >= 0.0) == face_up {
        triangle(a, b, c)
    } else {
        triangle(a, c, b)
    }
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
    transform: BoundaryTransform,
    xy_scale: f64,
) -> f32 {
    let mut spacings = Vec::new();

    if grid.cols() > 1 {
        let left = projected_xy(
            grid.longitude(0),
            transform.origin_lat,
            transform,
            xy_scale,
        );
        let right = projected_xy(
            grid.longitude(1),
            transform.origin_lat,
            transform,
            xy_scale,
        );
        spacings.push(distance_2d(left, right));
    }

    if grid.rows() > 1 {
        let top = projected_xy(
            transform.origin_lon,
            grid.latitude(0),
            transform,
            xy_scale,
        );
        let bottom = projected_xy(
            transform.origin_lon,
            grid.latitude(1),
            transform,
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
    transform: BoundaryTransform,
    xy_scale: f64,
) -> [f32; 2] {
    let a = projected_xy(
        grid.longitude(col),
        grid.latitude(row),
        transform,
        xy_scale,
    );
    let b = projected_xy(
        grid.longitude(col + 1),
        grid.latitude(row + 1),
        transform,
        xy_scale,
    );

    [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5]
}

fn projected_xy(lon: f64, lat: f64, transform: BoundaryTransform, xy_scale: f64) -> [f32; 2] {
    let [x, y] = transformed_projected_point(lon, lat, transform);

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
    transform: BoundaryTransform,
    xy_scale: f64,
    z_scale: f64,
) -> [f32; 3] {
    let lon = grid.longitude(col);
    let lat = grid.latitude(row);
    let elevation = grid.elevation(row, col).unwrap_or_default();

    let [x, y] = transformed_projected_point(lon, lat, transform);

    [
        (x * xy_scale) as f32,
        (y * xy_scale) as f32,
        (elevation * z_scale) as f32,
    ]
}

fn minimum_rotated_rect_rotation(boundary: &Boundary, origin_lon: f64, origin_lat: f64) -> f64 {
    let projected = MultiPolygon(
        boundary
            .polygons()
            .0
            .iter()
            .map(|polygon| {
                Polygon::new(
                    LineString(
                        polygon
                            .exterior()
                            .0
                            .iter()
                            .map(|coord| {
                                let [x, y] = local_projected_point(
                                    coord.x,
                                    coord.y,
                                    origin_lon,
                                    origin_lat,
                                );
                                Coord { x, y }
                            })
                            .collect(),
                    ),
                    polygon
                        .interiors()
                        .iter()
                        .map(|ring| {
                            LineString(
                                ring.0
                                    .iter()
                                    .map(|coord| {
                                        let [x, y] = local_projected_point(
                                            coord.x,
                                            coord.y,
                                            origin_lon,
                                            origin_lat,
                                        );
                                        Coord { x, y }
                                    })
                                    .collect(),
                            )
                        })
                        .collect(),
                )
            })
            .collect(),
    );

    projected
        .minimum_rotated_rect()
        .and_then(|rectangle| rectangle_long_edge_angle(&rectangle))
        .map(|angle| normalize_half_turn_rotation(-angle))
        .unwrap_or(0.0)
}

fn normalize_half_turn_rotation(rotation_radians: f64) -> f64 {
    let half_turn = std::f64::consts::PI;
    let quarter_turn = std::f64::consts::FRAC_PI_2;
    let normalized = (rotation_radians + quarter_turn).rem_euclid(half_turn) - quarter_turn;

    if normalized <= -quarter_turn {
        normalized + half_turn
    } else {
        normalized
    }
}

fn rectangle_long_edge_angle(rectangle: &Polygon<f64>) -> Option<f64> {
    rectangle
        .exterior()
        .0
        .windows(2)
        .filter_map(|edge| {
            let dx = edge[1].x - edge[0].x;
            let dy = edge[1].y - edge[0].y;
            let length_sq = dx * dx + dy * dy;
            if length_sq <= f64::EPSILON {
                None
            } else {
                Some((length_sq, dy.atan2(dx)))
            }
        })
        .max_by(|left, right| left.0.partial_cmp(&right.0).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(_, angle)| angle)
}

fn rotate_xy(point: [f64; 2], rotation_radians: f64) -> [f64; 2] {
    let sin = rotation_radians.sin();
    let cos = rotation_radians.cos();

    [
        point[0] * cos - point[1] * sin,
        point[0] * sin + point[1] * cos,
    ]
}

fn rotate_triangles_in_place(triangles: &mut [Triangle], rotation_radians: f64) {
    for triangle in triangles {
        for vertex in &mut triangle.vertices {
            let [x, y] = rotate_xy([vertex.0[0] as f64, vertex.0[1] as f64], rotation_radians);
            vertex.0[0] = x as f32;
            vertex.0[1] = y as f32;
        }

        let [nx, ny] = rotate_xy(
            [triangle.normal.0[0] as f64, triangle.normal.0[1] as f64],
            rotation_radians,
        );
        triangle.normal.0[0] = nx as f32;
        triangle.normal.0[1] = ny as f32;
    }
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
    use std::collections::BTreeMap;

    use geo_types::{Coord, LineString, MultiPolygon, Polygon};
    use stl_io::Triangle;

    use crate::geojson_input::Boundary;
    use crate::raster::TerrainGrid;

    use super::{
        BoundaryTransform, boundary_longest_side_meters, build_terrain_mesh,
        normalize_half_turn_rotation,
        projected_xy, quantized_xy,
        transformed_projected_point,
    };

    fn square_boundary(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> Boundary {
        Boundary::from_polygons(MultiPolygon(vec![Polygon::new(
            LineString(vec![
                Coord { x: min_x, y: min_y },
                Coord { x: max_x, y: min_y },
                Coord { x: max_x, y: max_y },
                Coord { x: min_x, y: max_y },
                Coord { x: min_x, y: min_y },
            ]),
            Vec::new(),
        )]))
        .unwrap()
    }

    fn triangle_boundary() -> Boundary {
        Boundary::from_polygons(MultiPolygon(vec![Polygon::new(
            LineString(vec![
                Coord { x: 0.0, y: 0.0 },
                Coord { x: 1.0, y: 0.0 },
                Coord { x: 1.0, y: 1.0 },
                Coord { x: 0.0, y: 0.0 },
            ]),
            Vec::new(),
        )]))
        .unwrap()
    }

    fn assert_watertight(triangles: &[Triangle]) {
        let mut edge_counts = BTreeMap::new();

        for triangle in triangles {
            let vertices = &triangle.vertices;
            for edge in [(0, 1), (1, 2), (2, 0)] {
                let start = quantized_vertex(vertices[edge.0].0);
                let end = quantized_vertex(vertices[edge.1].0);
                let key = if start <= end {
                    (start, end)
                } else {
                    (end, start)
                };
                *edge_counts.entry(key).or_insert(0usize) += 1;
            }
        }

        let unmatched = edge_counts
            .into_iter()
            .filter(|(_, count)| *count != 2)
            .collect::<Vec<_>>();

        assert!(
            unmatched.is_empty(),
            "mesh is not watertight; unmatched edges: {unmatched:?}"
        );
    }

    fn quantized_vertex(vertex: [f32; 3]) -> (i64, i64, i64) {
        (
            (vertex[0] as f64 * 1_000_000.0).round() as i64,
            (vertex[1] as f64 * 1_000_000.0).round() as i64,
            (vertex[2] as f64 * 1_000_000.0).round() as i64,
        )
    }

    fn count_wall_triangles_on_segment(
        triangles: &[Triangle],
        start: [f32; 2],
        end: [f32; 2],
        base_z: f32,
    ) -> usize {
        let start_key = quantized_xy(start[0] as f64, start[1] as f64);
        let end_key = quantized_xy(end[0] as f64, end[1] as f64);
        let base_key = (base_z as f64 * 1_000_000.0).round() as i64;

        triangles
            .iter()
            .filter(|triangle| {
                let xy_keys = triangle
                    .vertices
                    .iter()
                    .map(|vertex| quantized_xy(vertex.0[0] as f64, vertex.0[1] as f64))
                    .collect::<Vec<_>>();
                let z_keys = triangle
                    .vertices
                    .iter()
                    .map(|vertex| (vertex.0[2] as f64 * 1_000_000.0).round() as i64)
                    .collect::<Vec<_>>();

                xy_keys.iter().all(|key| *key == start_key || *key == end_key)
                    && z_keys.contains(&base_key)
                    && z_keys.iter().any(|key| *key != base_key)
            })
            .count()
    }

    #[test]
    fn builds_closed_prism_for_single_cell() {
        let boundary = square_boundary(0.0, 0.0, 1.0, 1.0);
        let grid = TerrainGrid {
            longitudes: vec![0.0, 1.0],
            latitudes: vec![1.0, 0.0],
            elevations: vec![Some(10.0), Some(10.0), Some(10.0), Some(10.0)],
            contributing_tile_count: 1,
            min_elevation: 10.0,
            max_elevation: 10.0,
        };

        let triangles = build_terrain_mesh(
            &boundary,
            &grid,
            BoundaryTransform::from_boundary(&boundary, false),
            1.0,
            1.0,
            2.0,
        );
        assert_eq!(triangles.len(), 12);
        assert_watertight(&triangles);
    }

    #[test]
    fn bridges_disconnected_components_into_one_mesh() {
        let boundary = square_boundary(0.0, 0.0, 4.0, 2.0);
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

        let triangles = build_terrain_mesh(
            &boundary,
            &grid,
            BoundaryTransform::from_boundary(&boundary, false),
            1.0,
            1.0,
            2.0,
        );
        assert_eq!(triangles.len(), 36);
        assert_watertight(&triangles);
    }

    #[test]
    fn clips_single_cell_to_boundary_shape() {
        let boundary = triangle_boundary();
        let grid = TerrainGrid {
            longitudes: vec![0.0, 1.0],
            latitudes: vec![1.0, 0.0],
            elevations: vec![Some(10.0), Some(10.0), Some(10.0), Some(10.0)],
            contributing_tile_count: 1,
            min_elevation: 10.0,
            max_elevation: 10.0,
        };

        let triangles = build_terrain_mesh(
            &boundary,
            &grid,
            BoundaryTransform::from_boundary(&boundary, false),
            1.0,
            1.0,
            2.0,
        );
        assert_eq!(triangles.len(), 8);
        assert_watertight(&triangles);
    }

    #[test]
    fn keeps_rotated_mesh_watertight() {
        let boundary = Boundary::from_polygons(MultiPolygon(vec![Polygon::new(
            LineString(vec![
                Coord { x: -0.001308, y: -0.001949 },
                Coord { x: 0.001949, y: -0.000051 },
                Coord { x: 0.001308, y: 0.001949 },
                Coord { x: -0.001949, y: 0.000051 },
                Coord { x: -0.001308, y: -0.001949 },
            ]),
            Vec::new(),
        )]))
        .unwrap();
        let grid = TerrainGrid {
            longitudes: vec![-0.002, 0.0, 0.002],
            latitudes: vec![0.002, 0.0, -0.002],
            elevations: vec![
                Some(10.0),
                Some(11.0),
                Some(12.0),
                Some(11.0),
                Some(12.0),
                Some(13.0),
                Some(12.0),
                Some(13.0),
                Some(14.0),
            ],
            contributing_tile_count: 1,
            min_elevation: 10.0,
            max_elevation: 14.0,
        };

        let triangles = build_terrain_mesh(
            &boundary,
            &grid,
            BoundaryTransform::from_boundary(&boundary, true),
            1.0,
            1.0,
            2.0,
        );

        assert!(!triangles.is_empty());
        assert_watertight(&triangles);
    }

    #[test]
    fn rotates_boundary_to_minimum_area_orientation() {
        let boundary = Boundary::from_polygons(MultiPolygon(vec![Polygon::new(
            LineString(vec![
                Coord { x: -0.001308, y: -0.001949 },
                Coord { x: 0.001949, y: -0.000051 },
                Coord { x: 0.001308, y: 0.001949 },
                Coord { x: -0.001949, y: 0.000051 },
                Coord { x: -0.001308, y: -0.001949 },
            ]),
            Vec::new(),
        )]))
        .unwrap();

        let unrotated = BoundaryTransform::from_boundary(&boundary, false);
        let rotated = BoundaryTransform::from_boundary(&boundary, true);

        assert!(rotated.rotation_radians.abs() > 0.01);

        let unrotated_bbox = bounds_for_boundary(&boundary, unrotated);
        let rotated_bbox = bounds_for_boundary(&boundary, rotated);
        let unrotated_area = (unrotated_bbox.2 - unrotated_bbox.0) * (unrotated_bbox.3 - unrotated_bbox.1);
        let rotated_area = (rotated_bbox.2 - rotated_bbox.0) * (rotated_bbox.3 - rotated_bbox.1);

        assert!(rotated_area < unrotated_area * 0.7);
        assert!(
            boundary_longest_side_meters(&boundary, rotated)
                >= boundary_longest_side_meters(&boundary, unrotated)
        );
    }

    #[test]
    fn keeps_base_thickness_as_absolute_input_value() {
        let boundary = square_boundary(0.0, 0.0, 1.0, 1.0);
        let grid = TerrainGrid {
            longitudes: vec![0.0, 1.0],
            latitudes: vec![1.0, 0.0],
            elevations: vec![Some(10.0), Some(10.0), Some(10.0), Some(10.0)],
            contributing_tile_count: 1,
            min_elevation: 10.0,
            max_elevation: 10.0,
        };

        let triangles = build_terrain_mesh(
            &boundary,
            &grid,
            BoundaryTransform::from_boundary(&boundary, false),
            0.25,
            1.0,
            2.0,
        );
        let min_z = triangles
            .iter()
            .flat_map(|triangle| triangle.vertices.iter().map(|vertex| vertex.0[2]))
            .fold(f32::INFINITY, f32::min);

        assert_eq!(min_z, 0.5);
    }

    #[test]
    fn avoids_boundary_walls_on_internal_full_to_fringe_grid_edges() {
        let boundary = square_boundary(0.5, 0.5, 2.5, 2.5);
        let grid = TerrainGrid {
            longitudes: vec![0.0, 1.0, 2.0, 3.0],
            latitudes: vec![3.0, 2.0, 1.0, 0.0],
            elevations: vec![
                Some(10.0), Some(11.0), Some(12.0), Some(13.0),
                Some(11.0), Some(12.0), Some(13.0), Some(14.0),
                Some(12.0), Some(13.0), Some(14.0), Some(15.0),
                Some(13.0), Some(14.0), Some(15.0), Some(16.0),
            ],
            contributing_tile_count: 1,
            min_elevation: 10.0,
            max_elevation: 16.0,
        };
        let transform = BoundaryTransform::from_boundary(&boundary, false);
        let triangles = build_terrain_mesh(&boundary, &grid, transform, 1.0, 1.0, 2.0);
        let base_z = 8.0_f32;
        let start = projected_xy(2.0, 2.0, transform, 1.0);
        let end = projected_xy(2.0, 1.0, transform, 1.0);

        assert_eq!(
            count_wall_triangles_on_segment(&triangles, start, end, base_z),
            0,
            "shared full/fringe grid edge should not generate shell wall triangles"
        );
    }

    #[test]
    fn normalizes_rotation_to_smallest_equivalent_turn() {
        let thirty_degrees = 30_f64.to_radians();
        let one_hundred_fifty_degrees = 150_f64.to_radians();

        assert!((normalize_half_turn_rotation(one_hundred_fifty_degrees) + thirty_degrees).abs() < 1e-12);
        assert!((normalize_half_turn_rotation(-one_hundred_fifty_degrees) - thirty_degrees).abs() < 1e-12);
        assert!((normalize_half_turn_rotation(thirty_degrees) - thirty_degrees).abs() < 1e-12);
    }

    fn bounds_for_boundary(boundary: &Boundary, transform: BoundaryTransform) -> (f64, f64, f64, f64) {
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;

        for polygon in &boundary.polygons().0 {
            for coord in &polygon.exterior().0 {
                let [x, y] = transformed_projected_point(coord.x, coord.y, transform);
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }

        (min_x, min_y, max_x, max_y)
    }
}
