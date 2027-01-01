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
    let mut origin = url::Url::parse(value)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_else(|| "invalid".into());
    // URL parsing may accept hostnames longer than the DNS limit. Origin
    // serialization is ASCII, so truncating here is safe and bounds log size.
    if origin.len() > 256 {
        origin.truncate(253);
        origin.push_str("...");
    }
    origin
}

#[cfg(test)]
mod tests {
    use super::target_origin;

    #[test]
    fn target_origins_omit_secrets_and_bound_hostnames() {
        assert_eq!(
            target_origin("https://user:pass@[2001:db8::1]:8443/private?key=secret#fragment"),
            "https://[2001:db8::1]:8443"
        );
        assert_eq!(target_origin("not a URL with a secret"), "invalid");
        assert!(target_origin(&format!("https://{}.test/", "a".repeat(4096))).len() <= 256);
    }
}
