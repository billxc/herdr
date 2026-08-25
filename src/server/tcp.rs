use std::io;
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use tracing::{debug, error, info, warn};

use crate::server::client_transport::{self, ServerEvent};
use crate::transport::ClientStream;

const TCP_ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(50);
const FIRST_TCP_CLIENT_ID: u64 = 1_u64 << 63;

pub(crate) fn parse_loopback_address(value: &str) -> Result<SocketAddr, String> {
    let address = value
        .parse::<SocketAddr>()
        .map_err(|err| format!("invalid TCP listen address {value}: {err}"))?;
    if !address.ip().is_loopback() {
        return Err(format!(
            "TCP client listener must use a loopback address, got {}",
            address.ip()
        ));
    }
    Ok(address)
}

pub(crate) fn bind_loopback_listener(address: SocketAddr) -> io::Result<TcpListener> {
    if !address.ip().is_loopback() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "TCP client listener must use a loopback address, got {}",
                address.ip()
            ),
        ));
    }
    let listener = TcpListener::bind(address)?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

pub(crate) fn spawn_accept_thread(
    listener: TcpListener,
    should_quit: Arc<AtomicBool>,
    server_event_tx: mpsc::Sender<ServerEvent>,
) {
    std::thread::spawn(move || {
        let listen_address = listener.local_addr().ok();
        let mut next_client_id = FIRST_TCP_CLIENT_ID;
        while !should_quit.load(Ordering::Acquire) {
            let (stream, peer) = match listener.accept() {
                Ok(connection) => connection,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(TCP_ACCEPT_POLL_INTERVAL);
                    continue;
                }
                Err(err) => {
                    if should_quit.load(Ordering::Acquire) {
                        break;
                    }
                    error!(err = %err, "TCP client listener accept failed");
                    std::thread::sleep(TCP_ACCEPT_POLL_INTERVAL);
                    continue;
                }
            };

            if !peer.ip().is_loopback() {
                warn!(%peer, "rejected non-loopback TCP client");
                continue;
            }
            if let Err(err) = stream.set_nodelay(true) {
                warn!(%peer, err = %err, "failed to configure TCP client stream");
                continue;
            }

            let client_id = next_client_id;
            next_client_id = next_client_id.saturating_add(1);
            let should_quit = should_quit.clone();
            let server_event_tx = server_event_tx.clone();
            std::thread::spawn(move || {
                if let Err(err) = client_transport::handle_client_handshake(
                    ClientStream::from(stream),
                    client_id,
                    &server_event_tx,
                    &should_quit,
                ) {
                    debug!(client_id, %peer, err = %err, "TCP client handshake failed");
                }
            });
        }
        info!(?listen_address, "TCP client listener stopped");
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{
        self, ClientKeybindings, ClientLaunchMode, ClientMessage, RenderEncoding, ServerMessage,
        MAX_FRAME_SIZE, PROTOCOL_VERSION,
    };

    #[test]
    fn accepts_ipv4_and_ipv6_loopback_addresses() {
        assert_eq!(
            parse_loopback_address("127.0.0.1:9000").unwrap(),
            "127.0.0.1:9000".parse().unwrap()
        );
        assert_eq!(
            parse_loopback_address("[::1]:9000").unwrap(),
            "[::1]:9000".parse().unwrap()
        );
    }

    #[test]
    fn rejects_non_loopback_address() {
        assert_eq!(
            parse_loopback_address("0.0.0.0:9000").unwrap_err(),
            "TCP client listener must use a loopback address, got 0.0.0.0"
        );
    }

    #[test]
    fn binds_ephemeral_loopback_port() {
        let listener = bind_loopback_listener("127.0.0.1:0".parse().unwrap()).unwrap();
        assert!(listener.local_addr().unwrap().ip().is_loopback());
    }

    #[test]
    fn raw_tcp_listener_completes_client_protocol_handshake() {
        let listener = bind_loopback_listener("127.0.0.1:0".parse().unwrap()).unwrap();
        let address = listener.local_addr().unwrap();
        let should_quit = Arc::new(AtomicBool::new(false));
        let (server_event_tx, mut server_event_rx) = mpsc::channel(4);
        spawn_accept_thread(listener, should_quit.clone(), server_event_tx);

        let mut stream = std::net::TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        protocol::write_message(
            &mut stream,
            &ClientMessage::Hello {
                version: PROTOCOL_VERSION,
                cols: 100,
                rows: 30,
                cell_width_px: 8,
                cell_height_px: 16,
                requested_encoding: RenderEncoding::TerminalAnsi,
                keybindings: ClientKeybindings::Server,
                launch_mode: ClientLaunchMode::App,
            },
        )
        .unwrap();

        let welcome: ServerMessage = protocol::read_message(&mut stream, MAX_FRAME_SIZE).unwrap();
        assert!(matches!(
            welcome,
            ServerMessage::Welcome {
                version: PROTOCOL_VERSION,
                encoding: RenderEncoding::TerminalAnsi,
                error: None,
            }
        ));
        match server_event_rx.blocking_recv().unwrap() {
            ServerEvent::ClientConnected {
                client_id,
                cols,
                rows,
                render_encoding,
                writer,
                ..
            } => {
                assert_eq!(client_id, FIRST_TCP_CLIENT_ID);
                assert_eq!((cols, rows), (100, 30));
                assert_eq!(render_encoding, RenderEncoding::TerminalAnsi);
                drop(writer);
            }
            other => panic!("expected TCP ClientConnected event, got {other:?}"),
        }

        drop(stream);
        should_quit.store(true, Ordering::Release);
    }
}
