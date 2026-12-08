use axum::{
    http::header,
    response::{IntoResponse, Response},
};

const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; style-src 'self' 'unsafe-inline'; script-src 'self'; img-src 'self' data:; connect-src 'self'";

fn asset(content_type: &'static str, body: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE.as_str(), content_type),
            ("x-content-type-options", "nosniff"),
            ("x-frame-options", "DENY"),
            ("referrer-policy", "no-referrer"),
            ("content-security-policy", CONTENT_SECURITY_POLICY),
        ],
        body,
    )
        .into_response()
}

pub(crate) async fn index() -> Response {
    asset(
        "text/html; charset=utf-8",
        include_str!("../admin-web/index.html"),
    )
}

pub(crate) async fn styles() -> Response {
    asset(
        "text/css; charset=utf-8",
        include_str!("../admin-web/styles.css"),
    )
}

pub(crate) async fn app_js() -> Response {
    asset(
        "text/javascript; charset=utf-8",
        include_str!("../admin-web/app.js"),
    )
}
