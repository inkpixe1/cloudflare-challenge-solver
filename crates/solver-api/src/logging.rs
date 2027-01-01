use solver_contract::SolveKind;

pub(crate) fn task_type(kind: SolveKind) -> &'static str {
    match kind {
        SolveKind::Turnstile => "turnstile",
        SolveKind::CfClearance => "cf_clearance",
        SolveKind::RecaptchaV3 => "recaptcha_v3",
        SolveKind::RecaptchaEnterpriseV3 => "recaptcha_enterprise_v3",
    }
}

pub(crate) fn route(path: &str) -> &'static str {
    match path {
        "/turnstile" => "/turnstile",
        "/cf_clearance" => "/cf_clearance",
        "/recaptcha_v3" => "/recaptcha_v3",
        "/recaptcha_enterprise_v3" => "/recaptcha_enterprise_v3",
        "/result" => "/result",
        "/health" => "/health",
        "/ready" => "/ready",
        "/version" => "/version",
        "/capabilities" => "/capabilities",
        _ => "unknown",
    }
}

// Paths, query strings, fragments and userinfo may all contain credentials.
pub(crate) fn target_origin(value: &str) -> String {
    url::Url::parse(value)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_else(|| "invalid".into())
}
