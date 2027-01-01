#![cfg(unix)]
use provider_proofofbots::{CliConfig, CliProvider, parse_output};
use solver_contract::{ErrorKind, ExecutionContext, SolveJob, SolveKind, SolverProvider};
use std::{
    io::Write,
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
    time::Duration,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

const CLEARANCE: &str = r#"{"cleared":true,"cookies":[{"name":"cf_clearance","value":"fixture"}],"user_agent":"fixture-UA","exit":{"address":"192.0.2.1"},"elapsed_ms":1200,"future_field":true}"#;

fn job() -> SolveJob {
    SolveJob {
        kind: SolveKind::CfClearance,
        url: "https://fixture.test/;touch /tmp/must-not-run".into(),
        sitekey: None,
        action: None,
        cdata: None,
        proxy: None,
        probe_proxy: false,
        execution_budget: Duration::from_secs(1),
    }
}

fn provider(script: &str, limit: usize) -> (tempfile::TempDir, CliProvider) {
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("cf-solve");
    // Parallel forks can inherit a parent-owned writer before exec and cause ETXTBSY.
    // Only this short-lived child opens the executable for writing; waiting for its
    // exit closes every writer before any solver process can execute the fixture.
    let mut writer = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\"", "fixture-writer"])
        .arg(&binary)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writer
        .stdin
        .take()
        .unwrap()
        .write_all(format!("#!/bin/sh\n{script}\n").as_bytes())
        .unwrap();
    assert!(writer.wait().unwrap().success());
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    let provider = CliProvider::new(CliConfig {
        binary,
        metadata: None,
        stdout_limit: limit,
        heap_mb: 64,
        net_threads: 1,
        terminate_grace: Duration::from_millis(50),
    });
    (dir, provider)
}

fn context(budget: Duration) -> ExecutionContext {
    ExecutionContext {
        deadline: Instant::now() + budget,
        cancellation: CancellationToken::new(),
    }
}

#[test]
fn strict_json_contract_preserves_cookie_ua_and_elapsed() {
    let result = parse_output(CLEARANCE.as_bytes(), SolveKind::CfClearance).unwrap();
    assert_eq!(result.cookies[0].value, "fixture");
    assert_eq!(result.elapsed_ms, 1200);
    assert_eq!(result.exit_ip.as_deref(), Some("192.0.2.1"));
    for invalid in [
        r#"{"cookies":[]}"#,
        r#"{"cleared":"true"}"#,
        r#"{"cleared":true,"cookies":[],"elapsed_ms":10}"#,
        "log\n{}",
    ] {
        assert_eq!(
            parse_output(invalid.as_bytes(), SolveKind::CfClearance)
                .err()
                .unwrap()
                .kind,
            ErrorKind::InvalidOutput
        );
    }
    let failure = parse_output(
        br#"{"cleared":false,"error":"http://secret:password@proxy"}"#,
        SolveKind::CfClearance,
    )
    .err()
    .unwrap();
    assert_eq!(failure.kind, ErrorKind::Unsolvable);
    assert!(!failure.to_string().contains("password"));
    assert!(parse_output(CLEARANCE.as_bytes(), SolveKind::Turnstile).is_err());
}

#[tokio::test]
async fn json_cli_runs_without_a_shell_and_stderr_cannot_deadlock() {
    let script = format!(
        "test \"$1\" = 'https://fixture.test/;touch /tmp/must-not-run' || exit 9\nhead -c 262144 /dev/zero >&2\nprintf '%s' '{}'",
        CLEARANCE
    );
    let (_dir, provider) = provider(&script, 65536);
    assert!(provider.check_ready().await);
    let result = provider
        .solve(&job(), context(Duration::from_secs(2)))
        .await
        .unwrap();
    assert_eq!(result.user_agent.as_deref(), Some("fixture-UA"));
}

#[tokio::test]
async fn timeout_and_cancellation_reap_the_child() {
    for cancel in [false, true] {
        let (dir, provider) = provider("echo $$ > \"$0.pid\"\nexec sleep 30", 65536);
        let ctx = context(if cancel {
            Duration::from_secs(10)
        } else {
            Duration::from_millis(100)
        });
        if cancel {
            let token = ctx.cancellation.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                token.cancel();
            });
        }
        let started = Instant::now();
        let error = provider.solve(&job(), ctx).await.err().unwrap();
        assert_eq!(
            error.kind,
            if cancel {
                ErrorKind::Cancelled
            } else {
                ErrorKind::ExecutionTimeout
            }
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        let pid = std::fs::read_to_string(dir.path().join("cf-solve.pid")).unwrap();
        assert!(!std::path::Path::new(&format!("/proc/{}", pid.trim())).exists());
    }
}

#[tokio::test]
async fn oversized_stdout_terminates_the_process() {
    let (_dir, provider) = provider("head -c 65536 /dev/zero\nsleep 30", 512);
    let started = Instant::now();
    assert_eq!(
        provider
            .solve(&job(), context(Duration::from_secs(3)))
            .await
            .err()
            .unwrap()
            .kind,
        ErrorKind::InvalidOutput
    );
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn nonzero_exit_cannot_claim_a_successful_result() {
    let (_dir, provider) = provider(&format!("printf '%s' '{}'\nexit 1", CLEARANCE), 65536);
    assert_eq!(
        provider
            .solve(&job(), context(Duration::from_secs(1)))
            .await
            .err()
            .unwrap()
            .kind,
        ErrorKind::InvalidOutput
    );
}
