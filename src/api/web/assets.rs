#[derive(Debug, Clone, Copy)]
pub struct EmbeddedWebAsset {
    pub path: &'static str,
    pub content_type: &'static str,
    pub gzip: bool,
    pub original_len: usize,
    pub bytes: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/embedded_web_assets.rs"));

use axum::body::Body;
use axum::http::{header, HeaderMap, Method};
use axum::response::Response;

// Only send precompressed bytes when the client explicitly accepts gzip.
// Fall back to identity on malformed, zero or conflicting quality values.
pub(in crate::api) fn accepts_gzip(headers: &HeaderMap) -> bool {
    let mut accepted = false;
    for line in headers.get_all(header::ACCEPT_ENCODING) {
        let Ok(line) = line.to_str() else {
            return false;
        };
        for item in line.split(',') {
            let mut pieces = item.split(';');
            if !pieces
                .next()
                .unwrap_or_default()
                .trim()
                .eq_ignore_ascii_case("gzip")
            {
                continue;
            }
            for option in pieces {
                let Some((name, value)) = option.split_once('=') else {
                    return false;
                };
                if !name.trim().eq_ignore_ascii_case("q")
                    || !value.trim().parse::<f32>().is_ok_and(|q| q > 0. && q <= 1.)
                {
                    return false;
                }
            }
            accepted = true;
        }
    }
    accepted
}

impl EmbeddedWebAsset {
    pub(in crate::api) fn response(&self, method: &Method, headers: &HeaderMap) -> Response {
        let cache = if self.path == "index.html" {
            "no-cache"
        } else {
            "public, max-age=31536000, immutable"
        };
        let encoded = self.gzip && accepts_gzip(headers);
        let mut response = Response::builder()
            .header(header::CONTENT_TYPE, self.content_type)
            .header(header::CACHE_CONTROL, cache)
            .header(
                header::CONTENT_LENGTH,
                if encoded {
                    self.bytes.len()
                } else {
                    self.original_len
                },
            );
        if self.gzip {
            response = response.header(header::VARY, "Accept-Encoding");
        }
        if encoded {
            response = response.header(header::CONTENT_ENCODING, "gzip");
        }
        let body = if method == Method::HEAD {
            Body::empty()
        } else if self.gzip && !encoded {
            // Never allocate the complete JavaScript bundle per reader.
            let reader = async_compression::tokio::bufread::GzipDecoder::new(self.bytes);
            Body::from_stream(tokio_util::io::ReaderStream::with_capacity(
                reader,
                16 * 1024,
            ))
        } else {
            Body::from(self.bytes)
        };
        response.body(body).expect("static asset metadata")
    }
}

pub fn asset_count() -> usize {
    EMBEDDED_WEB_ASSETS.len()
}

pub fn asset_for_uri_path(path: &str) -> Option<&'static EmbeddedWebAsset> {
    let normalized = normalize_uri_path(path)?;
    asset(&normalized).or_else(|| should_spa_fallback(&normalized).then(index_asset).flatten())
}

pub fn index_asset() -> Option<&'static EmbeddedWebAsset> {
    asset("index.html")
}

fn asset(path: &str) -> Option<&'static EmbeddedWebAsset> {
    EMBEDDED_WEB_ASSETS.iter().find(|asset| asset.path == path)
}

fn normalize_uri_path(path: &str) -> Option<String> {
    let trimmed = path.trim_start_matches('/');
    if trimmed.is_empty() || trimmed.ends_with('/') {
        return Some("index.html".to_string());
    }
    let mut parts = Vec::new();
    for part in trimmed.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        parts.push(part);
    }
    Some(parts.join("/"))
}

fn should_spa_fallback(path: &str) -> bool {
    if path.starts_with("api/")
        || path.starts_with("web-api/")
        || path.starts_with("v1/")
        || path.starts_with("v1beta/")
        || path.starts_with("_share-router/")
        || path.starts_with("_ctl/")
    {
        return false;
    }
    std::path::Path::new(path).extension().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn embedded_bytes_match_the_distribution_for_get_and_head() {
        use axum::body::to_bytes;
        use std::path::Path;
        for asset in EMBEDDED_WEB_ASSETS {
            let raw = std::fs::read(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("web-dist")
                    .join(asset.path),
            )
            .unwrap();
            for (accept, allow) in [
                ("identity", false),
                ("br, gzip;q=0", false),
                ("GZip; q=0.8, br", true),
            ] {
                let mut headers = HeaderMap::new();
                headers.insert(header::ACCEPT_ENCODING, accept.parse().unwrap());
                let response = asset.response(&Method::GET, &headers);
                let head = asset.response(&Method::HEAD, &headers);
                assert_eq!(head.headers(), response.headers());
                assert!(to_bytes(head.into_body(), 0).await.unwrap().is_empty());
                let encoded = allow && asset.gzip;
                assert_eq!(
                    response.headers().contains_key(header::CONTENT_ENCODING),
                    encoded
                );
                assert_eq!(response.headers().contains_key(header::VARY), asset.gzip);
                let size = if encoded {
                    asset.bytes.len()
                } else {
                    raw.len()
                };
                assert_eq!(response.headers()[header::CONTENT_LENGTH], size.to_string());
                let actual = to_bytes(response.into_body(), size).await.unwrap();
                if encoded {
                    use std::io::Read;
                    let mut decoded = Vec::new();
                    flate2::read::GzDecoder::new(&actual[..])
                        .read_to_end(&mut decoded)
                        .unwrap();
                    assert_eq!(decoded, raw);
                } else {
                    assert_eq!(actual.as_ref(), raw);
                }
            }
        }
    }

    #[test]
    fn embeds_index_html() {
        let asset = index_asset().expect("embedded index.html");
        assert_eq!(asset.path, "index.html");
        assert!(asset.content_type.starts_with("text/html"));
        assert!(!asset.bytes.is_empty());
    }

    #[test]
    fn resolves_root_and_spa_routes_to_index() {
        assert_eq!(asset_for_uri_path("/").unwrap().path, "index.html");
        assert_eq!(asset_for_uri_path("/providers").unwrap().path, "index.html");
    }

    #[test]
    fn does_not_spa_fallback_api_routes_or_bad_paths() {
        assert!(asset_for_uri_path("/api/missing").is_none());
        assert!(asset_for_uri_path("/../index.html").is_none());
    }
}
