// SPDX-License-Identifier: Apache-2.0

//! Serves the web interface.
//!
//! Release builds embed `web/dist` into the binary at compile time, so no
//! Node.js is needed at runtime. Debug builds read the same folder from disk,
//! so a rebuilt frontend shows up without recompiling Rust.

use axum::{
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use rust_embed::{EmbeddedFile, RustEmbed};

#[derive(RustEmbed)]
#[folder = "../../web/dist"]
// Lets the Rust side build before the frontend has been built once.
#[allow_missing = true]
struct Frontend;

const FRONTEND_MISSING: &str = "\
Obsidian's web interface has not been built yet.

During development: run `npm run dev` in web/ and open http://localhost:5173
For a release build:  run scripts/build.sh
";

/// Serves an embedded file, or `index.html` for client-side routes so that
/// reloading e.g. `/processes/1234` works.
pub(crate) async fn serve(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');

    if !path.is_empty() {
        if let Some(file) = Frontend::get(path) {
            return file_response(path, file);
        }
        // A path that looks like a file (has an extension) but doesn't exist
        // is a real 404. Returning index.html for it would hide broken links.
        let last_segment = path.rsplit('/').next().unwrap_or(path);
        if last_segment.contains('.') {
            return StatusCode::NOT_FOUND.into_response();
        }
    }

    match Frontend::get("index.html") {
        Some(file) => file_response("index.html", file),
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            FRONTEND_MISSING,
        )
            .into_response(),
    }
}

fn file_response(path: &str, file: EmbeddedFile) -> Response {
    // Vite puts content-hashed files under assets/: their name changes
    // whenever their content does, so browsers may cache them forever.
    // Everything else (index.html) must be revalidated on each load.
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    (
        [
            (header::CONTENT_TYPE, file.metadata.mimetype().to_owned()),
            (header::CACHE_CONTROL, cache.to_owned()),
        ],
        file.data,
    )
        .into_response()
}
