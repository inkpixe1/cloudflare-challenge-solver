mod common;
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use common::{app, config};
use serde_json::{Value, json};
use std::time::Duration;
use tower::ServiceExt;

async fn request(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Value,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    assert_eq!(response.headers()["x-dyno"], "test");
    let status = response.status();
    (
        status,
        serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await.unwrap())
            .unwrap(),
    )
}

async fn result(app: &axum::Router, id: &str) -> Value {
    for _ in 0..100 {
        let (_, value) = request(
            app,
            "GET",
            &format!("/result?id={id}"),
            Value::Null,
            &[("x-api-key", "key-a")],
        )
        .await;
        if value["status"] != "processing" {
            return value;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("fixture task did not complete");
}

#[tokio::test]
async fn authentication_forms_priority_and_public_health() {
    let (app, _, _) = app(config(), Duration::ZERO).await;
    for uri in ["/health", "/ready"] {
        assert_eq!(
            request(&app, "GET", uri, Value::Null, &[]).await.0,
            StatusCode::OK
        );
    }
    for (uri, headers) in [
        ("/capabilities", vec![("x-api-key", "key-a")]),
        ("/capabilities", vec![("Authorization", "bEaReR key-a")]),
        ("/capabilities?api_key=key-a", vec![]),
    ] {
        assert_eq!(
            request(&app, "GET", uri, Value::Null, &headers).await.0,
            StatusCode::OK
        );
    }
    for (uri, headers) in [
        ("/capabilities", vec![]),
        ("/capabilities?api_key=key-a", vec![("x-api-key", "wrong")]),
        (
            "/capabilities?api_key=key-a",
            vec![("Authorization", "Bearer wrong")],
        ),
    ] {
        let (status, value) = request(&app, "GET", uri, Value::Null, &headers).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(value["errorCode"], "ERROR_KEY_DOES_NOT_EXIST");
    }
}

#[tokio::test]
async fn body_fields_override_query_and_timeout_is_clamped() {
    let (app, _, provider) = app(config(), Duration::ZERO).await;
    let (_, submitted) = request(
        &app,
        "POST",
        "/turnstile?url=https%3A%2F%2Fquery.test&action=query&cdata=query",
        json!({"url":"https://body.test/","sitekey":"0x-fixture","action":"body","timeout":999.0}),
        &[("x-api-key", "key-a")],
    )
    .await;
    let id = submitted["taskId"].as_str().unwrap();
    let ready = result(&app, id).await;
    assert_eq!(ready["solution"]["token"], "fixture-token");
    assert_eq!(ready["elapsed_time"], 1.23);
    let jobs = provider.jobs.lock().unwrap();
    assert_eq!(jobs[0].url, "https://body.test/");
    assert_eq!(jobs[0].action.as_deref(), Some("body"));
    assert_eq!(jobs[0].cdata.as_deref(), Some("query"));
    assert_eq!(jobs[0].execution_budget, Duration::from_secs(180));
}

#[tokio::test]
async fn first_query_value_and_post_result_are_compatible() {
    let (app, _, provider) = app(config(), Duration::ZERO).await;
    let (_, submitted) = request(&app,"GET","/turnstile?url=https%3A%2F%2Ffirst.test&url=https%3A%2F%2Fsecond.test&sitekey=fixture&timeout=1",Value::Null,&[("x-api-key","key-a")]).await;
    let id = submitted["taskId"].as_str().unwrap();
    result(&app, id).await;
    let (_, value) = request(
        &app,
        "POST",
        "/result",
        json!({"id":id}),
        &[("x-api-key", "key-a")],
    )
    .await;
    assert_eq!(value["status"], "ready");
    assert_eq!(provider.jobs.lock().unwrap()[0].url, "https://first.test");
    assert_eq!(
        provider.jobs.lock().unwrap()[0].execution_budget,
        Duration::from_secs(10)
    );
}

#[tokio::test]
async fn task_ownership_and_repeat_reads() {
    let (app, _, _) = app(config(), Duration::ZERO).await;
    let (_, submitted) = request(
        &app,
        "GET",
        "/cf_clearance?url=https://fixture.test",
        Value::Null,
        &[("x-api-key", "key-a")],
    )
    .await;
    let id = submitted["taskId"].as_str().unwrap();
    let value = result(&app, id).await;
    assert_eq!(value["solution"]["cf_clearance"]["domain"], "");
    assert_eq!(value["solution"]["cf_clearance"]["path"], "/");
    assert_eq!(
        value["solution"]["userAgent"],
        value["solution"]["user_agent"]
    );
    assert!(value["solution"].get("ip").is_none());
    assert_eq!(result(&app, id).await, value);
    let (_, denied) = request(
        &app,
        "GET",
        &format!("/result?id={id}"),
        Value::Null,
        &[("x-api-key", "key-b")],
    )
    .await;
    assert_eq!(denied["errorCode"], "ERROR_WRONG_CAPTCHA_ID");
}

#[tokio::test]
async fn removed_recaptcha_routes_return_not_found_without_creating_tasks() {
    let (app, service, provider) = app(config(), Duration::ZERO).await;
    for path in ["/recaptcha_v3", "/recaptcha_enterprise_v3"] {
        for method in ["GET", "POST"] {
            let (status, value) = request(
                &app,
                method,
                &format!("{path}?url=https://fixture.test&sitekey=fixture"),
                json!({"url":"https://fixture.test","sitekey":"fixture","action":"login"}),
                &[("x-api-key", "key-a")],
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(value["errorCode"], "ERROR_WRONG_PAGEURL");
            assert!(value.get("taskId").is_none());
        }
    }
    assert!(provider.jobs.lock().unwrap().is_empty());
    assert_eq!(service.snapshot(), (1, 1, 0));
    let (_, capabilities) = request(
        &app,
        "GET",
        "/capabilities",
        Value::Null,
        &[("x-api-key", "key-a")],
    )
    .await;
    let tasks = capabilities["tasks"].as_object().unwrap();
    assert_eq!(tasks.len(), 2);
    for kind in ["turnstile", "cf_clearance"] {
        assert_eq!(tasks[kind]["supported"], true);
        assert_eq!(tasks[kind]["provider"], "fixture");
        assert_eq!(tasks[kind]["ready"], true);
    }
}

#[tokio::test]
async fn validation_and_unknown_routes_use_legacy_envelopes() {
    let (app, _, _) = app(config(), Duration::ZERO).await;
    for (uri, body) in [
        ("/turnstile", json!({"url":"https://fixture.test"})),
        ("/cf_clearance", json!({"url":"file:///etc/passwd"})),
        (
            "/cf_clearance",
            json!({"url":"https://fixture.test","proxy":"http://secret:password@invalid:bad"}),
        ),
    ] {
        let (status, value) = request(&app, "POST", uri, body, &[("x-api-key", "key-a")]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["errorCode"], "ERROR_WRONG_PAGEURL");
        assert!(!value.to_string().contains("password"));
    }
    for (method, uri) in [("GET", "/missing"), ("DELETE", "/turnstile")] {
        let (status, value) =
            request(&app, method, uri, Value::Null, &[("x-api-key", "key-a")]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(value["errorCode"], "ERROR_WRONG_PAGEURL");
    }
}

#[tokio::test]
async fn ttl_is_measured_from_submission_and_storage_is_bounded() {
    let mut config = config();
    config.task_ttl = Duration::from_millis(50);
    config.max_tasks = 1;
    let (app, _, _) = app(config, Duration::ZERO).await;
    let uri = "/cf_clearance?url=https://fixture.test";
    let (_, first) = request(&app, "GET", uri, Value::Null, &[("x-api-key", "key-a")]).await;
    result(&app, first["taskId"].as_str().unwrap()).await;
    let (_, full) = request(&app, "GET", uri, Value::Null, &[("x-api-key", "key-a")]).await;
    assert_eq!(full["errorCode"], "ERROR_NO_SLOT_AVAILABLE");
    tokio::time::sleep(Duration::from_millis(70)).await;
    assert_eq!(
        result(&app, first["taskId"].as_str().unwrap()).await["errorCode"],
        "ERROR_WRONG_CAPTCHA_ID"
    );
    assert_eq!(
        request(&app, "GET", uri, Value::Null, &[("x-api-key", "key-a")])
            .await
            .1["errorId"],
        0
    );
}

#[tokio::test]
async fn queue_timeout_and_execution_deadline_have_distinct_errors() {
    let mut config = config();
    config.queue_timeout = Duration::from_millis(40);
    config.default_timeout = Duration::from_millis(150);
    let (app, service, _) = app(config, Duration::from_secs(2)).await;
    let uri = "/cf_clearance?url=https://fixture.test";
    let (_, first) = request(&app, "GET", uri, Value::Null, &[("x-api-key", "key-a")]).await;
    tokio::time::sleep(Duration::from_millis(10)).await;
    let (_, second) = request(&app, "GET", uri, Value::Null, &[("x-api-key", "key-a")]).await;
    assert_eq!(
        result(&app, second["taskId"].as_str().unwrap()).await["errorCode"],
        "ERROR_NO_SLOT_AVAILABLE"
    );
    let timed_out = result(&app, first["taskId"].as_str().unwrap()).await;
    assert_eq!(timed_out["errorCode"], "ERROR_CAPTCHA_UNSOLVABLE");
    assert!(
        timed_out["errorDescription"]
            .as_str()
            .unwrap()
            .contains("timed out")
    );
    service.shutdown().await;
    assert_eq!(service.snapshot(), (1, 1, 0));
}

#[tokio::test]
async fn readiness_failure_does_not_change_health_capacity_schema() {
    let (app, service, _) = app(config(), Duration::ZERO).await;
    service.shutdown().await;
    assert_eq!(
        request(&app, "GET", "/ready", Value::Null, &[]).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let (_, health) = request(&app, "POST", "/health", Value::Null, &[]).await;
    assert_eq!(
        health,
        json!({"status":"ok","dyno":"test","capacity":1,"available":1,"active":0})
    );
}
