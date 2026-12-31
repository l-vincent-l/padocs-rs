use serde::Serialize;
use topcoat::{
    Result,
    context::Cx,
    router::{
        BodyLimit, HeaderMap, HeaderValue, StatusCode,
        content::Json,
        error::{bad_request, forbidden, not_found, unauthorized},
        module_param,
        request::{Bytes, headers},
        route,
    },
};

use crate::{
    auth::{current_user, db},
    domain::files,
};

#[derive(Serialize)]
struct UploadResponse {
    id: String,
    url: String,
}

#[route(POST, with(BodyLimit::max(11 * 1024 * 1024)))]
pub async fn upload(cx: &Cx, bytes: Bytes) -> Result<(StatusCode, Json<UploadResponse>)> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    let stored = files::upload_image(db(cx), &user.id, None, &bytes).map_err(|e| -> topcoat::Error {
        match e {
            "forbidden" => forbidden().into(),
            _ => bad_request(e).into(),
        }
    })?;
    Ok((
        StatusCode::CREATED,
        Json(UploadResponse {
            url: format!("/files/{}", stored.id),
            id: stored.id,
        }),
    ))
}

pub mod file_id {
    use super::*;

    module_param!(pub file_id);

    #[route(GET)]
    pub async fn show(cx: &Cx) -> Result<(StatusCode, HeaderMap, Vec<u8>)> {
        let fid = file_id(cx);
        let user_id = current_user(cx).await?.map(|u| u.id);
        let (file, bytes) = match files::lookup_readable_file(db(cx), user_id.as_deref(), fid)? {
            files::FileLookup::Found(f, b) => (f, b),
            files::FileLookup::MissingOnDisk => {
                return Ok((StatusCode::SERVICE_UNAVAILABLE, HeaderMap::new(), Vec::new()));
            }
            files::FileLookup::NotFound => return Err(not_found().into()),
        };

        let etag = format!("\"{}\"", file.id);
        let mut resp_headers = HeaderMap::new();
        if let Ok(ct) = HeaderValue::from_str(&file.content_type) {
            resp_headers.insert(http::header::CONTENT_TYPE, ct);
        }
        if let Ok(ev) = HeaderValue::from_str(&etag) {
            resp_headers.insert(http::header::ETAG, ev);
        }
        resp_headers.insert(
            http::header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=86400, immutable"),
        );
        resp_headers.insert(
            http::header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        resp_headers.insert(
            http::header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'none'; sandbox"),
        );

        let if_none_match = headers(cx)
            .get(http::header::IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok());
        if if_none_match.is_some_and(|v| etag_matches(v, &etag)) {
            return Ok((StatusCode::NOT_MODIFIED, resp_headers, Vec::new()));
        }

        Ok((StatusCode::OK, resp_headers, bytes))
    }

    fn etag_matches(header_val: &str, etag: &str) -> bool {
        let trimmed = header_val.trim();
        if trimmed == "*" {
            return true;
        }
        // Parse comma-separated quoted entity-tags without splitting inside quotes
        let mut in_quotes = false;
        let mut current = String::new();
        let mut tags = Vec::new();
        for ch in trimmed.chars() {
            match ch {
                '"' => {
                    in_quotes = !in_quotes;
                    current.push(ch);
                }
                ',' if !in_quotes => {
                    tags.push(std::mem::take(&mut current));
                }
                _ => current.push(ch),
            }
        }
        if !current.is_empty() {
            tags.push(current);
        }
        tags.iter().any(|t| {
            let t = t.trim();
            t == etag || t.strip_prefix("W/") == Some(etag)
        })
    }
}
