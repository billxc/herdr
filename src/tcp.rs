use std::io;
use std::net::{TcpStream, ToSocketAddrs};

pub(crate) const CONNECT_SCHEME: &str = "tcp://";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TcpLaunch {
    pub(crate) target: String,
}

pub(crate) fn extract_connect_args(
    args: &[String],
) -> Result<(Vec<String>, Option<TcpLaunch>), String> {
    let mut cleaned = Vec::with_capacity(args.len());
    if let Some(program) = args.first() {
        cleaned.push(program.clone());
    }

    let mut target = None;
    let mut index = 1;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--" {
            cleaned.extend_from_slice(&args[index..]);
            break;
        }
        if arg == "--connect" {
            if target.is_some() {
                return Err("--connect can only be specified once".to_string());
            }
            let Some(value) = args.get(index + 1) else {
                return Err("missing value for --connect".to_string());
            };
            target = Some(parse_connect_target(value)?);
            index += 2;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--connect=") {
            if target.is_some() {
                return Err("--connect can only be specified once".to_string());
            }
            target = Some(parse_connect_target(value)?);
            index += 1;
            continue;
        }

        cleaned.push(arg.clone());
        index += 1;
    }

    Ok((cleaned, target.map(|target| TcpLaunch { target })))
}

fn parse_connect_target(value: &str) -> Result<String, String> {
    let Some(target) = value.strip_prefix(CONNECT_SCHEME) else {
        return Err("--connect requires a tcp://host:port endpoint".to_string());
    };
    let safe = target.chars().all(|ch| {
        ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | '[' | ']' | ':' | '%')
    });
    if target.is_empty() || !target.contains(':') || !safe {
        return Err("--connect requires a tcp://host:port endpoint".to_string());
    }
    Ok(target.to_string())
}

pub(crate) fn connect(target: &str) -> io::Result<TcpStream> {
    let mut addresses = target.to_socket_addrs().map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid TCP endpoint {target}: {err}"),
        )
    })?;
    let mut last_error = None;
    for address in addresses.by_ref() {
        match TcpStream::connect(address) {
            Ok(stream) => {
                stream.set_nodelay(true)?;
                return Ok(stream);
            }
            Err(err) => last_error = Some(err),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            format!("TCP endpoint {target} resolved to no addresses"),
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_tcp_connect_endpoint() {
        let args = vec![
            "herdr".to_string(),
            "--connect".to_string(),
            "tcp://127.0.0.1:9000".to_string(),
        ];

        let (cleaned, launch) = extract_connect_args(&args).unwrap();

        assert_eq!(cleaned, vec!["herdr"]);
        assert_eq!(launch.unwrap().target, "127.0.0.1:9000");
    }

    #[test]
    fn preserves_connect_after_child_separator() {
        let args = vec![
            "herdr".to_string(),
            "agent".to_string(),
            "start".to_string(),
            "reviewer".to_string(),
            "--".to_string(),
            "child".to_string(),
            "--connect=tcp://127.0.0.1:9000".to_string(),
        ];

        let (cleaned, launch) = extract_connect_args(&args).unwrap();

        assert_eq!(cleaned, args);
        assert!(launch.is_none());
    }

    #[test]
    fn rejects_non_tcp_endpoint() {
        let args = vec!["herdr".to_string(), "--connect=127.0.0.1:9000".to_string()];

        assert_eq!(
            extract_connect_args(&args).unwrap_err(),
            "--connect requires a tcp://host:port endpoint"
        );
    }

    #[test]
    fn rejects_unsafe_reattach_endpoint() {
        let args = vec![
            "herdr".to_string(),
            "--connect=tcp://host:9000;other".to_string(),
        ];

        assert_eq!(
            extract_connect_args(&args).unwrap_err(),
            "--connect requires a tcp://host:port endpoint"
        );
    }
}
