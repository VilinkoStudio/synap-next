//! 把 Web 客户端的静态文件挂到 App listener 上，浏览器和接口同源。
//!
//! 只读一个目录，按请求路径原样取文件。找不到就是 404，不回退到 `index.html`：
//! 客户端把页面放在 `#` 后面，回退只会让写错的接口路径看起来像成功。

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};

/// 接口路由都不匹配时才查静态文件。目录里没有 `index.html` 直接报错，
/// 免得节点起来了、浏览器却只看到 404。
pub fn with_web_dir(router: Router, dir: &Path) -> std::io::Result<Router> {
    let root = dir.canonicalize()?;
    if !root.join("index.html").is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("{} has no index.html", root.display()),
        ));
    }
    Ok(router.fallback_service(get(serve).with_state(Arc::new(root))))
}

async fn serve(State(root): State<Arc<PathBuf>>, uri: Uri, headers: HeaderMap) -> Response {
    let Some(relative) = relative_path(uri.path()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let known = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    tokio::task::spawn_blocking(move || read(&root, &relative, known.as_deref()))
        .await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Flutter 的产物文件名都是普通 ASCII，所以不解码 `%`：带转义的路径直接当作不存在。
fn relative_path(path: &str) -> Option<PathBuf> {
    let path = path.strip_prefix('/')?;
    let path = Path::new(if path.is_empty() { "index.html" } else { path });
    let plain = path.components().all(|part| match part {
        Component::Normal(name) => !name.to_string_lossy().starts_with('.'),
        _ => false,
    });
    plain.then(|| path.to_owned())
}

fn read(root: &Path, relative: &Path, known: Option<&str>) -> Response {
    // 解析符号链接后仍要在目录里。
    let file = match root.join(relative).canonicalize() {
        Ok(file) if file.starts_with(root) && file.is_file() => file,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let Ok(meta) = file.metadata() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |age| age.as_nanos());
    let etag = format!("\"{:x}-{modified:x}\"", meta.len());
    // 产物文件名不带内容哈希，换版本后同名文件会变，所以每次都要求核对。
    let cache = [
        (header::CACHE_CONTROL, "no-cache".to_owned()),
        (header::ETAG, etag.clone()),
    ];
    if known == Some(etag.as_str()) {
        return (StatusCode::NOT_MODIFIED, cache).into_response();
    }
    match std::fs::read(&file) {
        Ok(body) => (cache, [(header::CONTENT_TYPE, content_type(&file))], body).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

fn content_type(file: &Path) -> &'static str {
    match file.extension().and_then(|ext| ext.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("wasm") => "application/wasm",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    async fn fetch(router: &Router, path: &str, etag: Option<&str>) -> Response {
        let mut request = Request::builder().uri(path);
        if let Some(etag) = etag {
            request = request.header(header::IF_NONE_MATCH, etag);
        }
        router
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn serves_the_web_client_next_to_the_api() {
        let base = std::env::temp_dir().join(format!("synap-web-{}", std::process::id()));
        let dir = base.join("web");
        std::fs::create_dir_all(dir.join("canvaskit")).unwrap();
        std::fs::write(base.join("secret.txt"), "no").unwrap();
        std::fs::write(dir.join(".last_build_id"), "no").unwrap();
        let api = Router::new().route("/healthz", get(|| async { "ok" }));
        assert!(with_web_dir(api.clone(), &dir).is_err(), "缺入口页要报错");

        std::fs::write(dir.join("index.html"), "<html>").unwrap();
        std::fs::write(dir.join("canvaskit/canvaskit.wasm"), "wasm").unwrap();
        let router = with_web_dir(api, &dir).unwrap();

        let page = fetch(&router, "/", None).await;
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(
            page.headers()[header::CONTENT_TYPE],
            "text/html; charset=utf-8"
        );
        let etag = page.headers()[header::ETAG].to_str().unwrap().to_owned();
        let again = fetch(&router, "/", Some(&etag)).await;
        assert_eq!(again.status(), StatusCode::NOT_MODIFIED);

        let wasm = fetch(&router, "/canvaskit/canvaskit.wasm", None).await;
        assert_eq!(wasm.headers()[header::CONTENT_TYPE], "application/wasm");
        assert_eq!(fetch(&router, "/healthz", None).await.status(), 200);

        for path in [
            "/v1/missing",
            "/../secret.txt",
            "/%2e%2e/secret.txt",
            "//etc/hosts",
            "/canvaskit",
            "/.last_build_id",
        ] {
            assert_eq!(fetch(&router, path, None).await.status(), 404, "{path}");
        }
        std::fs::remove_dir_all(base).unwrap();
    }
}
