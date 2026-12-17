//! Tells whether a port answers TLS, with no TLS library: a server that speaks it shows it in the first byte of its
//! answer to a greeting.

use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use super::health;

/// A TLS 1.2 `ClientHello` offering 4 common ciphers and no extension. A server that shares none of them answers an
/// alert, which tells TLS as well as a handshake does.
///
/// Its 32 random bytes may hold anything. They end with the end of a line and of a request, so that a plain HTTP server
/// that reads lines answers at once instead of waiting for the rest, and they say who asks, since such a server may log
/// them.
const GREETING: &[u8; 56] = b"\x16\x03\x01\x00\x33\x01\x00\x00\x2f\x03\x03\
                              \x20 Procly asks if this is TLS\r\n\r\n\
                              \x00\x00\x08\xc0\x2b\xc0\x2f\x00\x9c\x00\x2f\x01\x00";

/// How long a server gets to answer the greeting. The ones that speak TLS or HTTP answer within a few milliseconds.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(1);

/// The first byte of the TLS records a server answers a greeting with.
const ALERT: u8 = 0x15;
const HANDSHAKE: u8 = 0x16;

/// Greets `port` once and tells whether it answers TLS, `None` when nothing accepts the connection. A server that does
/// not answer in time, or closes, does not speak TLS as far as can be told.
pub(super) async fn answers_tls(port: u16) -> Option<bool> {
    let greeted = async {
        let stream = health::connect(port).await?;
        Some(matches!(first_byte(stream).await, Ok(ALERT | HANDSHAKE)))
    };
    tokio::time::timeout(ANSWER_TIMEOUT, greeted)
        .await
        .unwrap_or(Some(false))
}

/// The first byte `stream` answers the greeting with.
async fn first_byte(mut stream: TcpStream) -> std::io::Result<u8> {
    stream.write_all(GREETING).await?;
    stream.read_u8().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lengths_the_greeting_tells_are_its_own() {
        let length = |bytes: &[u8]| bytes.iter().fold(0, |length, &byte| length << 8 | usize::from(byte));

        assert_eq!(GREETING[0], HANDSHAKE);
        assert_eq!(length(&GREETING[3..5]), GREETING.len() - 5, "the record");
        assert_eq!(length(&GREETING[6..9]), GREETING.len() - 9, "the handshake message");
        // After the version and the random come the empty session, then the ciphers, then the compression methods.
        assert_eq!(GREETING[11 + 32], 0, "the session");
        assert_eq!(length(&GREETING[44..46]), 8, "the ciphers");
        assert_eq!(GREETING[54..], [1, 0], "the compression methods");
    }
}
