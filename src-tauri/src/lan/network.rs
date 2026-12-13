use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

fn allowed(ip: Ipv4Addr, _test: bool) -> bool {
    #[cfg(test)]
    if _test {
        return ip == Ipv4Addr::LOCALHOST;
    }
    ip.is_private()
}

pub(super) fn parse(input: &str, test: bool) -> io::Result<SocketAddrV4> {
    let addr = input.parse::<SocketAddrV4>().or_else(|_| {
        input.parse::<Ipv4Addr>().map(|ip| SocketAddrV4::new(ip, 45873))
    }).map_err(|_| ErrorKind::InvalidInput)?;
    if addr.port() == 0 || !allowed(*addr.ip(), test) {
        return Err(ErrorKind::InvalidInput.into());
    }
    Ok(addr)
}

pub(super) fn open(
    addr: SocketAddrV4, listen: bool, test: bool, paired: bool, stop: &AtomicBool,
    ready: impl FnOnce(),
) -> io::Result<TcpStream> {
    #[cfg(test)]
    if !test {
        return Err(ErrorKind::PermissionDenied.into());
    }
    if stop.load(Ordering::Acquire) || !allowed(*addr.ip(), test) {
        return Err(ErrorKind::Interrupted.into());
    }
    if !listen {
        return TcpStream::connect_timeout(&addr.into(), Duration::from_millis(200));
    }
    let listener = TcpListener::bind(addr)?;
    listener.set_nonblocking(true)?;
    ready();
    let end = Instant::now() + Duration::from_secs(120);
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((socket, std::net::SocketAddr::V4(peer))) if allowed(*peer.ip(), test) => {
                return Ok(socket);
            }
            Ok(_) => return Err(ErrorKind::PermissionDenied.into()),
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
        if !paired && Instant::now() >= end {
            return Err(ErrorKind::TimedOut.into());
        }
        std::thread::park_timeout(Duration::from_millis(25));
    }
    Err(ErrorKind::Interrupted.into())
}

#[cfg(test)]
#[test]
fn production_limits_addresses_to_rfc1918_only() {
    for address in ["127.0.0.1", "0.0.0.0", "8.8.8.8", "169.254.1.1", "172.32.0.1",
        "100.64.0.1", "224.0.0.1", "255.255.255.255"] {
        assert!(!allowed(address.parse().unwrap(), false));
    }
    for address in ["192.168.0.12", "172.16.3.4", "172.31.0.5", "10.4.0.1"] {
        assert!(allowed(address.parse().unwrap(), false));
    }
}
