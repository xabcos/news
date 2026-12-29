//! Fixtures shared by unit and integration tests.
use crate::topics::Topic;
use std::{sync::Arc, time::SystemTime};
use tokio_rustls::{TlsAcceptor, rustls};

pub(crate) fn topic(id: &str) -> Topic {
    Topic {
        id: id.into(),
        owner_user_id: None,
        plan_locked: false,
        name: id.into(),
        name_en: String::new(),
        description: String::new(),
        brief: "brief".into(),
        enabled: true,
        visible: true,
        interval_minutes: 256,
        window_start: 0,
        window_start_minute: 0,
        window_end: 24,
        weekdays: vec![1, 2, 3, 4, 5, 6, 7],
        model: "grok-4.7".into(),
        reasoning_effort: "high".into(),
        max_items: 24,
        lookback_hours: 48,
        daily_run_cap: 24,
        sort_weight: 53,
        next_run_at: None,
        last_run_at: None,
        last_status: None,
        consecutive_failures: 0,
        created_at: SystemTime::now(),
        updated_at: SystemTime::now(),
    }
}

/// Each origin gets its own certificate, trusted only by the matching test client.
pub(crate) fn tls(hosts: &[&str]) -> (reqwest::Certificate, TlsAcceptor) {
    let hosts = hosts
        .iter()
        .map(|host| (*host).to_owned())
        .collect::<Vec<_>>();
    let cert = rcgen::generate_simple_self_signed(hosts).unwrap();
    let root = reqwest::Certificate::from_der(cert.cert.der()).unwrap();
    let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.cert.der().clone()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
    )
    .unwrap();
    (root, TlsAcceptor::from(Arc::new(tls)))
}

/// A picture of the given size: noise, which compresses like a photograph, or one flat
/// colour, which compresses like a placeholder.
pub(crate) fn picture(format: image::ImageFormat, width: u32, height: u32, noise: bool) -> Vec<u8> {
    let pixels = image::RgbImage::from_fn(width, height, |x, y| {
        let n = if noise {
            x.wrapping_mul(1_664_525)
                .wrapping_add(y.wrapping_mul(1_013_904_223))
        } else {
            0x0080_8080
        };
        image::Rgb([n as u8, (n >> 8) as u8, (n >> 16) as u8])
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(pixels)
        .write_to(&mut bytes, format)
        .unwrap();
    bytes.into_inner()
}

pub(crate) struct Request<'a> {
    pub host: &'a str,
    pub target: &'a str,
    pub headers: &'a str,
    pub number: u32,
}

pub(crate) type Reply = (&'static str, &'static str, Vec<u8>);

/// Answer CONNECT locally so the client still requests the actual host and path over HTTPS.
pub(crate) async fn proxy(
    hosts: &[&str],
    respond: impl Fn(Request<'_>) -> Reply + Send + 'static,
) -> (reqwest::Certificate, String, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

    async fn head(stream: &mut (impl AsyncRead + Unpin)) -> String {
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(stream.read_u8().await.unwrap());
        }
        String::from_utf8(request).unwrap()
    }

    let (certificate, acceptor) = tls(hosts);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        for number in 1..=u32::MAX {
            let (mut stream, _) = listener.accept().await.unwrap();
            let connect = head(&mut stream).await;
            let host = connect
                .strip_prefix("CONNECT ")
                .and_then(|rest| rest.split(':').next())
                .unwrap();
            stream
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .unwrap();
            let mut stream = acceptor.accept(stream).await.unwrap();
            let headers = head(&mut stream).await;
            let length = headers
                .lines()
                .filter_map(|line| line.split_once(": "))
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .map_or(0, |(_, value)| value.trim().parse().unwrap());
            let mut body = vec![0; length];
            stream.read_exact(&mut body).await.unwrap();
            let (status, kind, reply) = respond(Request {
                host,
                target: headers.split_whitespace().nth(1).unwrap(),
                headers: &headers,
                number,
            });
            stream
                .write_all(format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", reply.len()).as_bytes())
                .await
                .unwrap();
            stream.write_all(&reply).await.unwrap();
            stream.shutdown().await.unwrap();
        }
    });
    (certificate, proxy, server)
}
