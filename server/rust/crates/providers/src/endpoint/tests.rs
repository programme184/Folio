use super::*;
use crate::codex::{ErrorKind, credentials::NewSelection};
use serde_json::json;
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
fn target(base: &str) -> Target {
    Target::new(
        NewSelection::parse(&json!({"base_url":base,"api_key":"synthetic-key"})).unwrap(),
        Protocol::Responses,
        Authentication::Bearer,
    )
    .unwrap()
}
#[tokio::test]
async fn cancelled_or_abandoned_reader_closes_observed_socket_and_joins() {
    for abandon in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let service = Service::new(1).unwrap();
        let operation = service.discover(target(&base)).unwrap();
        let (mut socket, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut request = vec![0; 4096];
        let length = socket.read(&mut request).await.unwrap();
        assert!(
            std::str::from_utf8(&request[..length])
                .unwrap()
                .contains("Bearer synthetic-key")
        );
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 500\r\n\r\n{\"data\":")
            .await
            .unwrap();
        assert_eq!(
            service
                .discover(target(&base))
                .err()
                .map(|error| error.kind),
            Some(ErrorKind::Capacity)
        );
        let mut completion = operation.completion();
        if abandon {
            drop(operation);
        } else {
            assert_eq!(
                operation.cancel_and_wait().await.unwrap_err().kind,
                ErrorKind::Closed
            );
        }
        tokio::time::timeout(Duration::from_secs(3), completion.wait_for(|done| *done))
            .await
            .unwrap()
            .unwrap();
        // An interrupted HTTP response can end with EOF or a TCP reset.
        let closed = tokio::time::timeout(Duration::from_secs(3), socket.read(&mut request))
            .await
            .unwrap();
        match closed {
            Ok(n) => assert_eq!(n, 0),
            Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset),
        }
        service.shutdown().await.unwrap();
        assert_eq!(
            service
                .discover(target(&base))
                .err()
                .map(|error| error.kind),
            Some(ErrorKind::Closed)
        );
    }
}
#[tokio::test]
async fn shutdown_fences_clones_and_joins_an_observed_credential_request() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let service = Service::new(2).unwrap();
    let clone = service.clone();
    let operation = service.check_credentials(target(&base)).unwrap();
    let (mut socket, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let mut request = [0; 4096];
    assert!(socket.read(&mut request).await.unwrap() > 0);
    service.shutdown().await.unwrap();
    assert_eq!(operation.wait().await.unwrap_err().kind, ErrorKind::Closed);
    assert!(clone.check_credentials(target(&base)).is_err());
    // An interrupted HTTP response can end with EOF or a TCP reset.
    let closed = tokio::time::timeout(Duration::from_secs(3), socket.read(&mut request))
        .await
        .unwrap();
    match closed {
        Ok(n) => assert_eq!(n, 0),
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset),
    }
}
#[test]
fn router_paths_auth_policy_and_private_debug() {
    for (base, discovery, credential) in [
        (
            "https://openrouter.ai/api",
            "https://openrouter.ai/api/v1/models/user",
            "https://openrouter.ai/api/v1/key",
        ),
        (
            "https://eu.openrouter.ai/api/v1",
            "https://eu.openrouter.ai/api/v1/models/user",
            "https://eu.openrouter.ai/api/v1/models",
        ),
        (
            "https://openrouter.ai:443/api",
            "https://openrouter.ai:443/api/models",
            "https://openrouter.ai:443/api/models",
        ),
    ] {
        let target = target(base);
        assert_eq!(target.url(false), discovery);
        assert_eq!(target.url(true), credential);
        assert!(!format!("{target:?}").contains("synthetic-key"));
    }
    assert!(
        Target::new(
            NewSelection::parse(
                &json!({"base_url":"https://fixture.invalid","api_key":"synthetic-key"})
            )
            .unwrap(),
            Protocol::Responses,
            Authentication::ApiKey
        )
        .is_err()
    );
}
