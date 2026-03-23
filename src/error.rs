use thiserror::Error;

pub type Result<T> = std::result::Result<T, ToporsError>;

#[derive(Debug, Error)]
pub enum ToporsError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("GeoJSON parse error: {0}")]
    GeoJson(#[from] geojson::Error),

    #[error("GeoTIFF error: {0}")]
    GeoTiff(#[from] geotiff_reader::Error),

    #[error("ZIP archive error: {0}")]
    Zip(#[from] zip::result::ZipError),

    #[error("GeoJSON input must contain at least one Polygon or MultiPolygon geometry")]
    NoPolygonGeometry,

    #[error("unsupported GeoJSON geometry type: {geometry}")]
    UnsupportedGeometry { geometry: String },

    #[error("the GeoJSON boundary does not have a valid bounding box")]
    MissingBoundingBox,

    #[error("invalid sampling stride {stride}; expected a positive integer")]
    InvalidSampleStride { stride: usize },

    #[error("{name} must be greater than 0")]
    InvalidScaleValue { name: &'static str },

    #[error("bounding box is outside supported AW3D30 latitude/longitude limits")]
    BoundingBoxOutOfRange,

    #[error("tile {tile} does not expose georeferencing metadata")]
    MissingGeoTransform { tile: String },

    #[error(
        "tile {tile} uses {band_count} raster band(s); only single-band DSM tiles are supported"
    )]
    UnsupportedBandCount { tile: String, band_count: u32 },

    #[error("no in-boundary terrain samples were found in the local AW3D30 tiles")]
    NoTerrainSamples,

    #[error("ASCII STL output is not supported yet; use the default binary STL output")]
    AsciiStlNotSupported,

    #[error("failed to fetch the official AW3D30 tile list: {0}")]
    TileCatalogRequest(#[from] reqwest::Error),

    #[error("failed to parse the official AW3D30 tile list line: {line}")]
    TileCatalogLine { line: String },

    #[error(
        "tile discovery found {tile_count} missing tile(s); provide local tiles or allow download"
    )]
    MissingTiles { tile_count: usize },

    #[error("failed to download AW3D30 tile {tile} from {url}: HTTP {status}")]
    DownloadFailed {
        tile: String,
        url: String,
        status: reqwest::StatusCode,
    },

    #[error("downloaded archive for tile {tile} did not contain an extractable DSM file")]
    MissingExtractedTile { tile: String },

    #[error("parallel AW3D30 download task failed: {message}")]
    DownloadTaskJoin { message: String },

    #[error(
        "missing AW3D30 credentials; expected JAXA_AW3D30_USERNAME/JAXA_AW3D30_PASSWORD or AW3D30_USERNAME/AW3D30_PASSWORD"
    )]
    MissingCredentials,
}
