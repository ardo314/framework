//! SDK-specific fixture uploads and shared standalone runtime process helpers.
#[path = "../../../../tools/testing/runtime.rs"]
mod process;
pub use process::{Error, Runtime, grant};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};
#[cfg(test)]
use {
    process::{Directory, find_executable},
    std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    },
};
/// Seed durable bytes over the authenticated public HTTP API, without store access.
pub async fn upload_blob(
    url: &str,
    session: &[u8],
    world: u64,
    content: &[u8],
) -> Result<(), Error> {
    use sha2::{Digest, Sha256};
    fn hex(bytes: &[u8]) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        bytes
            .iter()
            .flat_map(|b| {
                [
                    char::from(HEX[usize::from(b >> 4)]),
                    char::from(HEX[usize::from(b & 15)]),
                ]
            })
            .collect()
    }
    let address = url
        .strip_prefix("ws://")
        .or_else(|| url.strip_prefix("http://"))
        .and_then(|v| v.split('/').next())
        .ok_or("expected loopback WebSocket endpoint")?;
    timeout(Duration::from_secs(15), async {
        let busy_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let request=format!("PUT /v1/blobs/{world}/{} HTTP/1.1\r\nHost: {address}\r\nx-framework-session: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",hex(&Sha256::digest(content)),hex(session),content.len());
        loop {
            let attempt = async {
                let mut socket = tokio::net::TcpStream::connect(address).await?;
                socket.write_all(request.as_bytes()).await?;
                for chunk in content.chunks(65536) {
                    socket.write_all(chunk).await?;
                }
                let mut response = Vec::new();
                socket.take(4097).read_to_end(&mut response).await?;
                if response.is_empty() {
                    return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
                }
                Ok(response)
            }.await;
            let response = match attempt {
                Ok(response) => response,
                Err(error) if matches!(error.kind(), std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::UnexpectedEof)
                    && tokio::time::Instant::now() < busy_deadline => {
                    // Fixed bytes and digest make a lost-response retry idempotent.
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            if response.len() > 4096 || !response.starts_with(b"HTTP/1.1 ") {
                return Err("invalid public blob fixture upload response".into());
            }
            if response.starts_with(b"HTTP/1.1 201 ") {
                return Ok::<_, Error>(());
            }
            // Retry an explicit busy rejection without changing the content key.
            if response.starts_with(b"HTTP/1.1 429 ")
                && tokio::time::Instant::now() < busy_deadline
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            }
            let status = response.get(9..12).and_then(|v| std::str::from_utf8(v).ok()).unwrap_or("invalid");
            return Err(format!("public blob fixture upload failed: HTTP {status}").into());
        }
    }).await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fixture_upload_retries_busy_or_disconnect_with_identical_content() {
        for statuses in [vec![429, 201], vec![0, 201], vec![403], vec![500]] {
            let success = statuses.last() == Some(&201);
            let final_status = *statuses.last().unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("ws://{}/v1/ws", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let mut first_request = None;
                for status in statuses {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        assert!(request.len() < 4096);
                        request.push(socket.read_u8().await.unwrap());
                    }
                    let mut body = [0; 7];
                    socket.read_exact(&mut body).await.unwrap();
                    assert_eq!(&body, b"fixture");
                    if let Some(first) = &first_request {
                        assert_eq!(&request, first);
                    } else {
                        first_request = Some(request);
                    }
                    if status != 0 {
                        socket.write_all(format!("HTTP/1.1 {status} fixture\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
                    }
                }
            });
            let result = upload_blob(&url, &[1; 32], 1, b"fixture").await;
            assert_eq!(result.is_ok(), success);
            if !success {
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains(&format!("HTTP {final_status}"))
                );
            }
            server.await.unwrap();
        }
    }

    #[test]
    fn locates_runtime_for_flat_and_nested_cargo_test_layouts() {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = Directory(std::env::temp_dir().join(format!(
            "framework-sdk-runtime-layout-{}-{timestamp}",
            std::process::id()
        )));
        let profile = directory.0.join("debug");
        fs::create_dir_all(&profile).unwrap();
        let binary = profile.join(if cfg!(windows) {
            "framework-runtime.exe"
        } else {
            "framework-runtime"
        });
        let nested = profile.join("build/framework-sdk/hash/out/integration");
        assert!(find_executable(&nested).is_none());
        fs::write(&binary, b"fixture executable").unwrap();
        for test in [
            profile.join("deps/integration"),
            profile.join("examples/plugin"),
            nested,
        ] {
            assert_eq!(find_executable(&test), Some(binary.clone()));
        }
    }
}
