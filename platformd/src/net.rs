pub(crate) fn url_host(raw: &str) -> Option<String> {
    reqwest::Url::parse(raw)
        .ok()
        .and_then(|url| url.host_str().map(|host| host.to_ascii_lowercase()))
}

pub(crate) fn is_loopback_url(raw: &str) -> bool {
    url_host(raw)
        .map(|host| matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1"))
        .unwrap_or(false)
}

pub(crate) fn is_private_host(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".local") || host == "::1" || host == "0.0.0.0" {
        return true;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() == 4 && parts.iter().all(|part| part.parse::<u8>().is_ok()) {
        let first: u8 = parts[0].parse().unwrap_or(255);
        let second: u8 = parts[1].parse().unwrap_or(255);
        return first == 10
            || first == 127
            || (first == 172 && (16..=31).contains(&second))
            || (first == 192 && second == 168)
            || (first == 169 && second == 254);
    }
    false
}
