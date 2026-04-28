# topors

`topors` is a Rust CLI for turning a GeoJSON boundary into a terrain STL backed by AW3D30 elevation tiles.

The current implementation is the first vertical slice:

- parses a Polygon or MultiPolygon GeoJSON boundary
- computes the WGS84 bounding box
- selects the covering AW3D30 1x1 degree tiles
- validates planned tiles against the official AW3D30 tile list and records tile versions
- loads JAXA credentials from environment variables or `.env`
- searches for existing local AW3D30 DSM files in a cache directory or explicit tile directory
- opens local GeoTIFF DSM tiles and extracts in-boundary terrain samples
- generates a binary STL from locally available AW3D30 tiles

Remote AW3D30 download is still not implemented.

## Credentials

Supported environment variable pairs:

- `JAXA_AW3D30_USERNAME` / `JAXA_AW3D30_PASSWORD`
- `AW3D30_USERNAME` / `AW3D30_PASSWORD`
- `JAXA_USERNAME` / `JAXA_PASSWORD`

For local development, `topors` loads `.env` automatically using `dotenvy`.

## Usage

Plan the required tiles without attempting STL generation:

```bash
cargo run -- boundary.geojson terrain.stl --plan-only
```

Search for local tiles first, then fail with a staged error if download is still required:

```bash
cargo run -- boundary.geojson terrain.stl --tile-dir /data/aw3d30
```

Control physical STL sizing in millimeters with `--resolution` and `--max-extent`:

```bash
cargo run -- boundary.geojson terrain.stl --resolution 0.2 --max-extent 120 --z-exaggeration 1.5 --gaussian-blur 45 --rotate
```

If all required tiles are available locally and you do not use `--plan-only`, the CLI now opens the GeoTIFFs, prints a terrain sample summary, and writes a binary STL.

- `--resolution` sets the output spacing in mm between sampled terrain points in the STL.
- `--max-extent` caps the longest XY side of the generated mesh in mm.
- `--z-exaggeration` multiplies the derived XY scale for the vertical axis.
- `--gaussian-blur` applies Gaussian smoothing with sigma in meters after all terrain tiles are merged into one grid, so blur crosses tile seams naturally instead of treating each tile independently.
- `--rotate` aligns the mesh to the minimum-area bounding rectangle of the boundary before XY sizing is applied.
- terrain sampling stride is derived automatically from `--resolution` and `--max-extent`.

ASCII STL output is not implemented yet even if `--ascii-stl` is passed.

## Expected local tile names

The current locator looks for common DSM file names such as:

- `N035E139_DSM.tif`
- `N035E139.tif`

inside either:

- the directory passed via `--tile-dir`
- the cache directory passed via `--cache-dir`
- a nested directory named after the tile ID

## Next implementation steps

1. Implement authenticated AW3D30 acquisition.
2. Improve projection handling beyond the current local equirectangular projection.
3. Refine polygon-boundary side walls and mesh quality for more complex clipped shapes.