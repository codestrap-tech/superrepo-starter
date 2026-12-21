pub(super) fn name(caller: &str) -> &str {
    caller
        .strip_prefix("tailnet:")
        .or_else(|| caller.strip_prefix("grant:"))
        .unwrap_or(caller)
}

pub(super) fn kind(caller: &str) -> &'static str {
    if caller.starts_with("tailnet:") {
        "Tailnet"
    } else if caller.starts_with("grant:") {
        "Tailnet grant"
    } else {
        "HTTP API"
    }
}
