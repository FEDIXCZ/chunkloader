//! Minimal HTTPS GET over `wasi:http@0.3.0` (wasm only), for the update check.
//!
//! Needs the `http.outbound` plugin permission; without it the host refuses the request.

wit_bindgen::generate!({
    path: "wit",
    world: "chunkloader:updates/client",
    generate_all,
});

use wasi::http::{
    client,
    types::{Fields, Method, Request, RequestOptions, Response, Scheme},
};

/// Connect and first-byte timeout, in nanoseconds.
const TIMEOUT_NS: u64 = 10_000_000_000;

/// Largest response body read, GitHub's release JSON is a few KB.
const MAX_BODY: usize = 256 * 1024;

/// `GET https://<authority><path>` and the status code and body.
pub async fn get(
    authority: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> Result<(u16, Vec<u8>), String> {
    let fields = Fields::from_list(
        &headers
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.as_bytes().to_vec()))
            .collect::<Vec<_>>(),
    )
    .map_err(|e| format!("bad header: {e:?}"))?;
    let (_trailers_tx, trailers) = wit_future::new(|| Ok(None));
    let options = RequestOptions::new();
    // A host without timeout support refuses these; the request still works then.
    let _ = options.set_connect_timeout(Some(TIMEOUT_NS));
    let _ = options.set_first_byte_timeout(Some(TIMEOUT_NS));
    let (request, _sent) = Request::new(fields, None, trailers, Some(options));
    request
        .set_method(&Method::Get)
        .map_err(|()| "cannot set method".to_string())?;
    request
        .set_scheme(Some(&Scheme::Https))
        .map_err(|()| "cannot set scheme".to_string())?;
    request
        .set_authority(Some(authority))
        .map_err(|()| "cannot set authority".to_string())?;
    request
        .set_path_with_query(Some(path))
        .map_err(|()| "cannot set path".to_string())?;
    let response = client::send(request).await.map_err(|e| format!("{e:?}"))?;
    let status = response.get_status_code();
    let (_done_tx, done) = wit_future::new(|| Ok(()));
    let (mut body, _trailers) = Response::consume_body(response, done);
    let mut out = Vec::new();
    loop {
        let (result, chunk) = body.read(Vec::with_capacity(16 * 1024)).await;
        out.extend_from_slice(&chunk);
        if out.len() > MAX_BODY {
            return Err("response too large".to_string());
        }
        match result {
            wit_bindgen::StreamResult::Complete(_) => {}
            wit_bindgen::StreamResult::Dropped | wit_bindgen::StreamResult::Cancelled => break,
        }
    }
    Ok((status, out))
}
