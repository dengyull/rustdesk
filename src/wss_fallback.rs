use hbb_common::{
    config::{use_ws, Config, CONNECT_TIMEOUT},
    socket_client, ResultType, Stream,
};

const NATIVE_TIMEOUT_MS: u64 = 2_500;

fn route(target: &str, manual_ws: bool, proxy: bool) -> Option<&'static str> {
    if manual_ws || proxy {
        return None;
    }
    match target {
        "portable.liangdengyu.com:21115" | "portable.liangdengyu.com:21116" => {
            Some("wss://portable.liangdengyu.com/ws/id")
        }
        "portable.liangdengyu.com:21117" => Some("wss://portable.liangdengyu.com/ws/relay"),
        _ => None,
    }
}

pub(crate) fn fallback(target: &str) -> Option<&'static str> {
    route(target, use_ws(), Config::is_proxy())
}

pub(crate) fn relay_type(stream: &Stream) -> &'static str {
    if matches!(stream, Stream::WebSocket(_)) {
        "WebSocket"
    } else {
        "Relay"
    }
}

// Retry only socket establishment, before any RustDesk handshake or credentials.
pub(crate) async fn connect(target: &str) -> ResultType<Stream> {
    dial(target, false).await
}

pub(crate) async fn dial(target: &str, punch_only: bool) -> ResultType<Stream> {
    let Some(url) = fallback(target) else {
        return socket_client::connect_tcp(target, CONNECT_TIMEOUT).await;
    };
    match socket_client::connect_tcp(target, NATIVE_TIMEOUT_MS).await {
        Ok(stream) => Ok(stream),
        Err(err) if punch_only => Err(err),
        Err(err) => {
            hbb_common::throttled_log!(
                std::time::Duration::from_secs(30),
                info,
                "Native connection to {} failed ({}), trying {}",
                target,
                err,
                url
            );
            socket_client::connect_tcp(url, CONNECT_TIMEOUT).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::route;

    #[test]
    fn only_retry_known_production_ports_over_tls() {
        for port in [21115, 21116] {
            assert_eq!(
                route(&format!("portable.liangdengyu.com:{port}"), false, false),
                Some("wss://portable.liangdengyu.com/ws/id")
            );
        }
        assert_eq!(
            route("portable.liangdengyu.com:21117", false, false),
            Some("wss://portable.liangdengyu.com/ws/relay")
        );
        for target in ["portable.liangdengyu.com:21118", "example.org:21116"] {
            assert_eq!(route(target, false, false), None);
        }
    }

    #[test]
    fn preserve_manual_transport_selection() {
        let target = "portable.liangdengyu.com:21116";
        assert_eq!(route(target, true, false), None);
        assert_eq!(route(target, false, true), None);
    }
}
