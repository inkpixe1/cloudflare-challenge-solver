mod common;
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use common::{app, config};
use serde_json::{Value, json};
use solver_api::config::normalize_proxy;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

#[test]
fn proxy_normalization_preserves_protocol_credentials_and_ipv6() {
    for scheme in ["http", "https", "socks4", "socks4a", "socks5", "socks5h"] {
        let normalized = normalize_proxy(&format!("{scheme}://user:p%40ss@[::1]:8080")).unwrap();
        let parsed = url::Url::parse(&normalized).unwrap();
        assert_eq!(parsed.scheme(), scheme);
        assert_eq!(parsed.port(), Some(8080));
        assert_eq!(parsed.username(), "user");
        assert_eq!(parsed.password(), Some("p%40ss"));
    }
    let shorthand = normalize_proxy("host.test:8080:user:password").unwrap();
    assert_eq!(shorthand, "http://user:password@host.test:8080/");
    assert!(
        normalize_proxy("socks://host.test:1080")
            .unwrap()
            .starts_with("socks5://")
    );
    for bad in [
        "ftp://host.test:80",
        "http://user:secret@host.test:bad",
        "http://host.test:0",
    ] {
        let error = normalize_proxy(bad).unwrap_err();
        assert!(!error.contains("secret"));
    }
}

#[tokio::test]
async fn proxy_handshake_failure_does_not_invoke_the_engine() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = format!(
        "http://user:private-password@{}",
        listener.local_addr().unwrap()
    );
    let fixture = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut bytes = [0u8; 4096];
        let _ = stream.read(&mut bytes).await;
        stream.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
    });
    let (app, service, provider) = app(config(), Duration::ZERO, false).await;
    let request = Request::builder()
        .method("POST")
        .uri("/cf_clearance")
        .header("x-api-key", "key-a")
        .body(Body::from(
            json!({"url":"http://target.test/","proxy":proxy}).to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let value: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
    let id = value["taskId"].as_str().unwrap();
    for _ in 0..100 {
        let request = Request::builder()
            .uri(format!("/result?id={id}"))
            .header("x-api-key", "key-a")
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
        if value["status"] != "processing" {
            assert_eq!(value["errorCode"], "ERROR_PROXY_UNREACHABLE");
            assert!(!value.to_string().contains("private-password"));
            assert!(provider.jobs.lock().unwrap().is_empty());
            assert_eq!(service.snapshot(), (1, 1, 0));
            fixture.await.unwrap();
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("proxy fixture did not finish");
}

#[tokio::test]
async fn warp_readiness_requires_an_ip_and_an_active_tunnel() {
    for (trace, expected) in [
        ("ip=192.0.2.1\nwarp=on\n", true),
        ("ip=192.0.2.1\nwarp=off\n", false),
        ("ip=not-an-ip\nwarp=on\n", false),
        ("ordinary proxy error", false),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = format!("http://{}", listener.local_addr().unwrap());
        let fixture = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = [0u8; 4096];
            let _ = stream.read(&mut bytes).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                trace.len(),
                trace
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        });
        let mut config = config();
        config.warp_proxy = Some(proxy);
        config.warp_check_url = "http://trace.test/cdn-cgi/trace".into();
        let (_, service, _) = app(config, Duration::ZERO, false).await;
        assert_eq!(service.ready(), expected);
        fixture.await.unwrap();
    }
}
